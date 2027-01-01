use super::{
    missing,
    provider::{Failure, HandwrittenBillOcrProvider},
};
use crate::{
    chain::BusinessChainExecutor as Chain,
    error::{Error, Result},
    identity::Actor,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Input {
    Text { text: String },
    Voice { audio: String },
}

fn valid_text(text: &str, max: usize) -> bool {
    !text.trim().is_empty()
        && text.encode_utf16().count() <= max
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r'))
}

impl Input {
    fn validate(self) -> Result<Self> {
        let valid = match &self {
            Self::Text { text } => valid_text(text, 300),
            Self::Voice { audio } => {
                audio.len() <= 60 * 1024
                    && STANDARD.decode(audio).is_ok_and(|bytes| {
                        bytes.len() >= 512
                            && (bytes.starts_with(b"ID3")
                                || (bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0))
                    })
            }
        };
        valid.then_some(self).ok_or(Error::Invalid)
    }
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum Suggestion {
    Plan(Plan),
    Transcript { text: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    steps: Vec<Step>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    range: Option<[u8; 2]>,
    action: Action,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Column {
    From,
    To,
    Shipper,
    VehicleCargo,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Action {
    Swap {
        field: Column,
        other: Column,
    },
    Replace {
        field: Column,
        old: String,
        value: String,
    },
    Set {
        field: Column,
        value: String,
    },
}

impl Step {
    fn valid(&self, text: &str) -> bool {
        if self.range.is_some_and(|[a, b]| a == 0 || b < a || b > 100) {
            return false;
        }
        let literal = |field: &Column, value: &str| {
            let max = if matches!(field, Column::From | Column::To) {
                64
            } else {
                120
            };
            valid_text(value, max)
                && value == value.trim()
                && !value.chars().any(char::is_control)
                && text.contains(value)
        };
        match &self.action {
            Action::Swap { field, other } => field != other,
            Action::Replace { field, old, value } => {
                old != value && literal(field, old) && literal(field, value)
            }
            Action::Set { field, value } => literal(field, value),
        }
    }
}

impl Suggestion {
    // Treat model responses as untrusted data. Only literal corrections and typed operations can leave the server.
    pub(super) fn parse(input: &Input, content: &str) -> std::result::Result<Self, Failure> {
        match input {
            Input::Text { text } => {
                let plan: Plan = serde_json::from_str(content).map_err(|_| Failure::Invalid)?;
                if plan.steps.len() > 6 || !plan.steps.iter().all(|s| s.valid(text)) {
                    return Err(Failure::Invalid);
                }
                Ok(Self::Plan(plan))
            }
            Input::Voice { .. } if valid_text(content, 300) => Ok(Self::Transcript {
                text: content.trim().into(),
            }),
            _ => Err(Failure::Invalid),
        }
    }
}

pub async fn suggest(
    pool: &PgPool,
    actor: &Actor,
    id: String,
    input: Input,
    provider: &impl HandwrittenBillOcrProvider,
) -> Result<Suggestion> {
    Chain::start(input)
        .handle(Input::validate)?
        .run(async |input| {
            let ready: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM ocr_tasks WHERE tenant_id=$1 AND public_id=$2 AND status='succeeded')",
            )
            .bind(&actor.user.tenant_id)
            .bind(id)
            .fetch_one(pool)
            .await?;
            ready.then_some(input).ok_or_else(missing)
        })
        .await?
        .run(async |input| {
            provider.suggest(&input).await.map_err(|failure| Error::OcrAssist(failure.detail().0))
        })
        .await?
        .finish(Ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limited_to_valid_user_instructions() {
        let input = Input::Text {
            text: "把第2到4笔的目的地江门改成江阴，再交换起终点".into(),
        };
        let good = r#"{"steps":[{"range":[2,4],"action":{"op":"replace","field":"to","old":"江门","value":"江阴"}},{"action":{"op":"swap","field":"from","other":"to"}}]}"#;
        assert!(Suggestion::parse(&input, good).is_ok());
        for bad in [
            good.replace("江阴", "广州"),
            good.replace("2,4", "4,2"),
            good.replace("2,4", "0,4"),
            good.replace("2,4", "1,101"),
            good.replace("replace", "pay"),
            good.replace("from", "to"),
            good.replace("from", "amount"),
            good.replace("from", "__proto__"),
            good.replace("from", "date"),
            good.replace("from", "status"),
            good.replace("\"steps\"", "\"ignored\":true,\"steps\""),
        ] {
            assert!(Suggestion::parse(&input, &bad).is_err());
        }
    }

    #[test]
    fn reject_extra_data_or_remote_audio_and_bound_both_directions() {
        assert!(serde_json::from_str::<Input>(r#"{"kind":"text","text":"a","bills":[]}"#).is_err());
        for text in [" ".into(), "字".repeat(301)] {
            assert!(Input::Text { text }.validate().is_err());
        }
        for audio in [
            "https://invalid.example".into(),
            STANDARD.encode([0; 600]),
            "A".repeat(62000),
        ] {
            assert!(Input::Voice { audio }.validate().is_err());
        }
        let mut bytes = vec![0; 1024];
        bytes[..3].copy_from_slice(b"ID3");
        let input = Input::Voice {
            audio: STANDARD.encode(bytes),
        }
        .validate()
        .unwrap();
        assert!(Suggestion::parse(&input, "   ").is_err());
        assert!(Suggestion::parse(&input, "颠倒起终点").is_ok());
    }
}
