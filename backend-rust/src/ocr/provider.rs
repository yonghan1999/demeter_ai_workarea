use super::{
    assist::{Input, Suggestion},
    worker::Claim,
};
mod assist;
mod parse;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::time::Duration;

const MODEL: &str = "qwen3-vl-plus";
const ENDPOINT: &str = "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Input,
    Quota,
    Permanent,
    Retry,
    Document,
    Invalid,
    Exhausted,
}

impl Failure {
    pub fn detail(self) -> (&'static str, &'static str, bool) {
        match self {
            Self::Input => (
                "OCR_PROVIDER_INVALID_INPUT",
                "The OCR provider rejected the image input",
                false,
            ),
            Self::Quota => (
                "OCR_PROVIDER_QUOTA_EXCEEDED",
                "OCR provider quota is unavailable",
                false,
            ),
            Self::Permanent => (
                "OCR_PROVIDER_PERMANENT",
                "The OCR provider permanently rejected the request",
                false,
            ),
            Self::Retry => (
                "OCR_PROVIDER_RETRYABLE",
                "OCR provider is temporarily unavailable",
                true,
            ),
            Self::Document => (
                "OCR_DOCUMENT_UNAVAILABLE",
                "The OCR image could not be loaded",
                true,
            ),
            Self::Invalid => (
                "OCR_INVALID_RESPONSE",
                "OCR provider returned an invalid result",
                false,
            ),
            Self::Exhausted => (
                "OCR_ATTEMPTS_EXHAUSTED",
                "OCR task exhausted its attempts while recovering an expired lease",
                false,
            ),
        }
    }
    fn http(status: u16) -> Self {
        match status {
            400 | 413 | 415 | 422 => Self::Input,
            429 => Self::Quota,
            408 | 409 | 425 | 500 | 502 | 503 | 504 => Self::Retry,
            _ => Self::Permanent,
        }
    }
}

pub type Recognition = Result<Value, Failure>;
pub trait HandwrittenBillOcrProvider {
    async fn recognize(&self, job: &Claim, bytes: &[u8], memory: String) -> Recognition;
    async fn suggest(&self, input: &Input) -> Result<Suggestion, Failure>;
}
pub struct Qwen {
    client: reqwest::Client,
    key: String,
    url: String,
}

impl Qwen {
    pub fn new(local: Option<u16>, key: String) -> Result<Self, &'static str> {
        let url = match local {
            Some(port) => format!("http://127.0.0.1:{port}/compatible-mode/v1/chat/completions"),
            None => ENDPOINT.into(),
        };
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(600))
            .build()
            .map_err(|_| "OCR client initialization failed")?;
        Ok(Self { client, key, url })
    }
}

impl HandwrittenBillOcrProvider for Qwen {
    async fn suggest(&self, input: &Input) -> Result<Suggestion, Failure> {
        assist::suggest(self, input).await
    }

    async fn recognize(&self, job: &Claim, bytes: &[u8], memory: String) -> Recognition {
        let image = format!(
            "data:{};base64,{}",
            job.content_type,
            STANDARD.encode(bytes)
        );
        // Leave space for per-trip source boxes without a second vision request.
        let request = json!({"model":MODEL,"temperature":0,"max_tokens":6144,"messages":[
            {"role":"system","content":include_str!("system.txt")},
            {"role":"user","content":[{"type":"text","text":format!("{}\n{memory}",include_str!("user.txt"))},
            {"type":"text","text":format!("客户补充说明（仅供视觉消歧参考）：\n{}",job.hint)},
            {"type":"image_url","image_url":{"url":image}}]}]});
        let response = self
            .complete(request, Duration::from_secs(600), 2 * 1024 * 1024)
            .await?;
        parse::response(response, &job.public_id)
    }
}

impl Qwen {
    async fn complete(&self, request: Value, timeout: Duration, limit: usize) -> Recognition {
        let mut res = self
            .client
            .post(&self.url)
            .timeout(timeout)
            .bearer_auth(&self.key)
            .json(&request)
            .send()
            .await
            .map_err(|_| Failure::Retry)?;
        if !res.status().is_success() {
            return Err(Failure::http(res.status().as_u16()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|_| Failure::Retry)? {
            if body.len() + chunk.len() > limit {
                return Err(Failure::Invalid);
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|_| Failure::Invalid)
    }
}
