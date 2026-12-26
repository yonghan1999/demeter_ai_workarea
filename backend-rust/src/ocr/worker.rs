use super::{
    provider::{Failure, HandwrittenBillOcrProvider, Recognition},
    storage::Storage,
};
use crate::{chain::BusinessChainExecutor as Chain, db, error::Result};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::time::Duration;
use tokio::time::{sleep, timeout};

#[derive(sqlx::FromRow)]
pub struct Claim {
    id: i64,
    version: i64,
    tenant_id: String,
    created_by: i64,
    pub public_id: String,
    pub content_type: String,
    pub hint: String,
    digest: Vec<u8>,
    exhausted: bool,
    attempt_count: i32,
    max_attempts: i32,
}

async fn claim(pool: &PgPool) -> Result<Option<Claim>> {
    // One statement, one short autocommit transaction. Never hold a connection during inference.
    Ok(sqlx::query_as("WITH next AS (
          SELECT id,attempt_count>=max_attempts AS exhausted FROM ocr_tasks
          WHERE (status IN ('pending','retrying') AND next_attempt_at<=statement_timestamp())
             OR (status='processing' AND lease_until<=statement_timestamp())
          ORDER BY coalesce(lease_until,next_attempt_at),id LIMIT 1 FOR UPDATE SKIP LOCKED
        )
        UPDATE ocr_tasks t SET status='processing', version=version+1,attempt_count=least(attempt_count+1,max_attempts),
            started_at=statement_timestamp(),lease_until=statement_timestamp()+interval '25 minutes',
            updated_at=statement_timestamp(),error_code=NULL,error_message=NULL
        FROM next WHERE t.id=next.id RETURNING t.*, next.exhausted").fetch_optional(pool).await?)
}

async fn memory(pool: &PgPool, tenant: &str) -> Result<String> {
    let mut lines = vec!["当前租户历史账单记忆（仅作视觉消歧候选，不得臆测）：".to_string()];
    for (field, name) in [
        ("shipper", "托运人"),
        ("origin", "出发地"),
        ("destination", "目的地"),
        ("vehicle_cargo", "车型/货物"),
    ] {
        let sql = format!(
            "SELECT DISTINCT {field} FROM bills WHERE tenant_id=$1 AND deleted_at IS NULL
             AND {field} IS NOT NULL ORDER BY 1 LIMIT 100"
        );
        let values: Vec<String> = sqlx::query_scalar(&sql)
            .bind(tenant)
            .fetch_all(pool)
            .await?;
        lines.push(format!("{name}候选: {}", values.join("、")));
    }
    // A note belongs only to this upload. The client may explicitly reuse a
    // layout; neither failed tasks nor unrelated old notes enter future prompts.
    Ok(lines.join("\n"))
}

async fn recognize(
    pool: &PgPool,
    storage: &Storage,
    provider: &impl HandwrittenBillOcrProvider,
    job: &Claim,
) -> Recognition {
    if job.exhausted {
        return Err(Failure::Exhausted);
    }
    let data = storage
        .read(&job.tenant_id, &job.public_id)
        .await
        .map_err(|_| Failure::Document)?;
    if Sha256::digest(&data).as_slice() != job.digest {
        return Err(Failure::Document);
    }
    let context = memory(pool, &job.tenant_id)
        .await
        .map_err(|_| Failure::Retry)?;
    timeout(
        Duration::from_secs(600),
        provider.recognize(job, &data, context),
    )
    .await
    .map_err(|_| Failure::Retry)?
}

async fn complete(pool: &PgPool, job: &Claim, result: Recognition) -> Result<()> {
    let (status, action, code, message, value) = match result {
        Ok(value) => ("succeeded", "OCR_TASK_SUCCEEDED", None, None, Some(value)),
        Err(f) => {
            let (code, message, retry) = f.detail();
            let (status, action) = if retry && job.attempt_count < job.max_attempts {
                ("retrying", "OCR_TASK_RETRY_SCHEDULED")
            } else {
                ("failed", "OCR_TASK_FAILED")
            };
            (status, action, Some(code), Some(message), None)
        }
    };
    let delay = (30_i32 << job.attempt_count.saturating_sub(1)).min(900);
    let count = value
        .as_ref()
        .and_then(|v| v["bills"].as_array())
        .map(|v| v.len() as i32);
    let mut tx = db::write(pool).await?;
    sqlx::query("SELECT id FROM ocr_tasks WHERE tenant_id=$1 AND id=$2 FOR UPDATE")
        .bind(&job.tenant_id)
        .bind(job.id)
        .fetch_optional(&mut *tx)
        .await?;
    let rows=sqlx::query("UPDATE ocr_tasks SET status=$4,error_code=$5,error_message=$6,result=$7,
        version=version+1,updated_at=statement_timestamp(),lease_until=NULL,
        completed_at=CASE WHEN $4='retrying' THEN NULL ELSE statement_timestamp() END,
        next_attempt_at=statement_timestamp()+CASE WHEN $4='retrying' THEN $8::int ELSE 0 END * interval '1 second'
        WHERE tenant_id=$1 AND id=$2 AND version=$3 AND status='processing' AND lease_until>clock_timestamp()")
        .bind(&job.tenant_id).bind(job.id).bind(job.version).bind(status).bind(code).bind(message).bind(value).bind(delay)
        .execute(&mut *tx).await?.rows_affected();
    if rows == 1 {
        sqlx::query("INSERT INTO audit_events(tenant_id,user_id,action,resource_id,request_id,details)
            VALUES ($1,$2,$3,$4,$5,jsonb_strip_nulls(jsonb_build_object('actor','worker','task',$5::text,'attempt',$6::int,'errorCode',$7::text,'billCount',$8::int)))")
            .bind(&job.tenant_id).bind(job.created_by).bind(action).bind(job.id).bind(&job.public_id)
            .bind(job.attempt_count).bind(code).bind(count).execute(&mut *tx).await?;
    } else {
        eprintln!("event=ocr_lease_lost")
    }
    tx.commit().await?;
    Ok(())
}

enum Poll {
    Idle,
    Completed(Option<Failure>),
}

async fn process(
    pool: &PgPool,
    storage: &Storage,
    provider: &impl HandwrittenBillOcrProvider,
) -> Result<Poll> {
    storage.root()?;
    let Some(job) = Chain::start(())
        .run(async |()| claim(pool).await)
        .await?
        .into_inner()
    else {
        return Ok(Poll::Idle);
    };
    Chain::start(())
        .run(async |()| Ok(recognize(pool, storage, provider, &job).await))
        .await?
        .run(async |result| {
            let failure = result.as_ref().err().copied();
            complete(pool, &job, result).await?;
            Ok(failure)
        })
        .await?
        .finish(|failure| Ok(Poll::Completed(failure)))
}

fn cooldown(streak: &mut u8, reason: Option<Failure>) -> bool {
    *streak = if reason == Some(Failure::Retry) {
        *streak + 1
    } else {
        0
    };
    if reason == Some(Failure::Quota) || *streak >= 3 {
        *streak = 0;
        return true;
    }
    false
}

pub async fn run(pool: &PgPool, storage: &Storage, provider: &impl HandwrittenBillOcrProvider) {
    let mut failures = 0u8;
    loop {
        match process(pool, storage, provider).await {
            Ok(Poll::Completed(reason)) => {
                if cooldown(&mut failures, reason) {
                    eprintln!("event=ocr_provider_cooldown");
                    sleep(Duration::from_secs(60)).await;
                }
                continue;
            }
            Ok(Poll::Idle) => {}
            Err(_) => eprintln!("event=ocr_poll_failed"),
        }
        sleep(Duration::from_secs(1)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_pauses_immediately_but_only_consecutive_transient_failures_accumulate() {
        let mut streak = 0;
        for (reason, wait) in [
            (Some(Failure::Quota), true),
            (Some(Failure::Retry), false),
            (Some(Failure::Retry), false),
            (None, false),
            (Some(Failure::Retry), false),
            (Some(Failure::Document), false),
            (Some(Failure::Retry), false),
            (Some(Failure::Retry), false),
            (Some(Failure::Retry), true),
            (Some(Failure::Retry), false),
        ] {
            assert_eq!(cooldown(&mut streak, reason), wait);
        }
    }
}
