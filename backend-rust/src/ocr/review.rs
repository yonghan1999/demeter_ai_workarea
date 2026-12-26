//! Optional review metadata. A lost response or another device must not turn
//! a booked row into an unbooked one. The public task ID and array position
//! form the original idempotency key, independent of the display order.
use super::{Storage, Task, get};
use crate::{
    chain::BusinessChainExecutor as Chain,
    error::{Error, Result},
    identity::Actor,
};
use chrono::Utc;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::HashMap;

impl Task {
    pub(super) fn expired(&self) -> bool {
        self.cleanup_started_at.is_some()
            || self
                .completed_at
                .is_some_and(|at| at <= Utc::now() - chrono::Duration::days(30))
    }

    fn count(&self) -> i32 {
        self.candidate_count.unwrap_or_else(|| {
            self.result
                .as_ref()
                .and_then(|r| r["bills"].as_array())
                .map_or(0, |rows| rows.len() as i32)
        })
    }
}

pub async fn responses(
    pool: &PgPool,
    actor: &Actor,
    tasks: &[Task],
    summary: bool,
    review: bool,
) -> Result<Vec<Value>> {
    if !review {
        return Ok(tasks.iter().map(|t| t.response(summary)).collect());
    }
    let (ids, counts): (Vec<_>, Vec<_>) = tasks.iter().map(|t| (&t.public_id, t.count())).unzip();
    let mut links: HashMap<String, Vec<Value>> = HashMap::new();
    if !ids.is_empty() {
        let matches: Vec<(String, Value)> = sqlx::query_as(include_str!("booked.sql"))
            .bind(&actor.user.tenant_id)
            .bind(ids)
            .bind(counts)
            .fetch_all(pool)
            .await?;
        for (id, entry) in matches {
            links.entry(id).or_default().push(entry)
        }
    }
    Ok(tasks
        .iter()
        .map(|t| {
            let mut view = t.response(summary);
            let retained = !t.expired();
            view["review"] = json!({
                "candidateCount":t.count(),
                "incomplete":t.result.as_ref().is_some_and(|r|r["incomplete"]==true),
                "retained":retained,"retryable":retained && t.status=="failed",
                "booked":links.remove(&t.public_id).unwrap_or_default()
            });
            view
        })
        .collect())
}

pub async fn original(
    pool: &PgPool,
    storage: &Storage,
    actor: &Actor,
    id: String,
) -> Result<(String, Vec<u8>)> {
    Chain::start(id)
        .run(async |id| get(pool, actor, id).await)
        .await?
        .handle(|t| {
            if t.expired() {
                return Err(Error::NotFound("识别原图已过保留期".into()));
            }
            if !matches!(
                t.content_type.as_str(),
                "image/jpeg" | "image/png" | "image/webp" | "image/heif" | "image/heic"
            ) {
                return Err(Error::OcrStorage);
            }
            Ok(t)
        })?
        .run(async |t| {
            let bytes = storage.read(&actor.user.tenant_id, &t.public_id).await?;
            if bytes.len() as i64 != t.size_bytes || Sha256::digest(&bytes).as_slice() != t.digest {
                return Err(Error::OcrStorage);
            }
            Ok((t.content_type, bytes))
        })
        .await?
        .finish(Ok)
}
