use super::worker::Claim;
use crate::billing::Money;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Number, Value, json};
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
    async fn recognize(&self, job: &Claim, bytes: &[u8], memory: String) -> Recognition {
        let image = format!(
            "data:{};base64,{}",
            job.content_type,
            STANDARD.encode(bytes)
        );
        let request = json!({"model":MODEL,"temperature":0,"max_tokens":4096,"messages":[
            {"role":"system","content":include_str!("system.txt")},
            {"role":"user","content":[{"type":"text","text":format!("{}\n{memory}",include_str!("user.txt"))},
            {"type":"text","text":format!("客户补充说明（仅供视觉消歧参考）：\n{}",job.hint)},
            {"type":"image_url","image_url":{"url":image}}]}]});
        let mut res = self
            .client
            .post(&self.url)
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
            if body.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err(Failure::Invalid);
            }
            body.extend_from_slice(&chunk);
        }
        let response: Value = serde_json::from_slice(&body).map_err(|_| Failure::Permanent)?;
        parse(response, &job.public_id)
    }
}

fn text(v: &Value, max: usize) -> Result<Option<&str>, Failure> {
    if v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or(Failure::Permanent)?.trim();
    if s.contains('\0') || s.encode_utf16().count() > max {
        return Err(Failure::Invalid);
    }
    Ok((!s.is_empty()).then_some(s))
}

fn number(v: &Value) -> Result<String, Failure> {
    match v {
        Value::Number(n) => Ok(n.to_string()),
        Value::String(s) => Ok(s.trim().replace([',', '¥'], "")),
        _ => Err(Failure::Permanent),
    }
}

fn confidence(v: &Value) -> Result<Number, Failure> {
    let n = number(v)?
        .parse::<Number>()
        .map_err(|_| Failure::Permanent)?;
    if !n.as_f64().is_some_and(|c| (0.0..=1.0).contains(&c)) {
        return Err(Failure::Invalid);
    }
    Ok(n)
}

fn parse(response: Value, id: &str) -> Recognition {
    let content = response["choices"][0]["message"]["content"]
        .as_str()
        .ok_or(Failure::Permanent)?
        .trim();
    let raw = content
        .strip_prefix("```json")
        .or_else(|| content.strip_prefix("```"))
        .unwrap_or(content)
        .trim_end_matches("```");
    let obj: Value = serde_json::from_str(raw).map_err(|_| Failure::Permanent)?;
    let rows = obj["bills"].as_array().ok_or(Failure::Permanent)?;
    if rows.len() > 100 {
        return Err(Failure::Invalid);
    }
    let mut result = json!({"provider":MODEL,"bills":rows.iter().enumerate().map(|(i,v)|candidate(v,id,i+1)).collect::<Result<Vec<_>,_>>()?});
    if let Some(request) = text(&response["id"], 160)? {
        result["providerRequestId"] = json!(request)
    }
    if result.to_string().len() > 1_048_576 {
        return Err(Failure::Invalid);
    }
    Ok(result)
}

fn candidate(v: &Value, id: &str, index: usize) -> Recognition {
    if !v.is_object() {
        return Err(Failure::Permanent);
    }
    let status = text(&v["status"], 32)?
        .unwrap_or("unpaid")
        .to_ascii_lowercase();
    if !matches!(status.as_str(), "paid" | "unpaid" | "partially_paid") {
        return Err(Failure::Permanent);
    }
    let mut row = json!({"status":status,"externalId":text(&v["externalId"],160)?.map(str::to_owned).unwrap_or_else(||format!("{id}-{index}")),"fieldConfidences":{}});
    for (name, max) in [
        ("code", 64),
        ("shipper", 120),
        ("vehicleCargo", 120),
        ("from", 64),
        ("to", 64),
    ] {
        if let Some(s) = text(&v[name], max)? {
            row[name] = json!(s)
        }
    }
    if let Some(s) = text(&v["date"], 10)? {
        row["date"] = json!(
            s.parse::<chrono::NaiveDate>()
                .map_err(|_| Failure::Permanent)?
        );
    }
    if !v["amount"].is_null() {
        let raw = number(&v["amount"])?;
        let raw = if raw.contains('.') && !raw.contains(['e', 'E']) {
            raw.trim_end_matches('0').trim_end_matches('.')
        } else {
            &raw
        };
        if !raw.is_empty() {
            row["amount"] = Value::Number(Money::yuan(raw).map_err(|_| Failure::Invalid)?.number())
        }
    }
    let fields = &v["fieldConfidences"];
    if !fields.is_null() {
        let values = fields.as_object().ok_or(Failure::Permanent)?;
        if values.len() > 50 {
            return Err(Failure::Invalid);
        }
        for (field, n) in values {
            if field.contains('\0') || field.encode_utf16().count() > 80 {
                return Err(Failure::Invalid);
            }
            row["fieldConfidences"][field] = Value::Number(confidence(n)?)
        }
    }
    let core = ["shipper", "vehicleCargo", "date", "from", "to", "amount"];
    let mut score = if v["confidence"].is_null() {
        None
    } else {
        Some(confidence(&v["confidence"])?)
    };
    let caps = if core.iter().any(|k| row[k].is_null()) {
        vec![Number::from_f64(0.60).unwrap()]
    } else {
        core.iter()
            .filter_map(|k| row["fieldConfidences"][k].as_number().cloned())
            .collect()
    };
    for cap in caps {
        if score.as_ref().is_none_or(|s| s.as_f64() > cap.as_f64()) {
            score = Some(cap)
        }
    }
    if let Some(n) = score {
        row["confidence"] = Value::Number(n)
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calibrates_and_preserves_decimal_and_position() {
        let row = candidate(&json!({"amount":"¥1,234.500","confidence":0.99}), "id", 2).unwrap();
        assert_eq!(row["externalId"], "id-2");
        assert_eq!(row["amount"].to_string(), "1234.50");
        assert_eq!(row["confidence"], 0.6);
        assert!(candidate(&json!({"amount":"1.005"}), "id", 1).is_err());
        assert_eq!(Failure::http(429), Failure::Quota);
        assert_eq!(Failure::http(503), Failure::Retry);
        assert_eq!(Failure::http(415), Failure::Input);
    }
}
