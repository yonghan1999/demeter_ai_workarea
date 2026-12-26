use crate::{
    chain::BusinessChainExecutor as Chain,
    error::{Error, Result},
    ocr::storage::Storage,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::{fs, path::PathBuf, time::Duration};
use tokio::time::{Instant, sleep};

// Readiness only. A failed last run must not prevent a restart from repairing it.
pub async fn check_runs(pool: &PgPool) -> Result<()> {
    let healthy: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (
            SELECT FROM (
                SELECT DISTINCT ON (job) status,started_at FROM maintenance_runs
                ORDER BY job,id DESC
            ) latest WHERE status IN ('FAILED','PARTIAL_FAILURE')
              OR (status='RUNNING' AND started_at < now()-interval '2 hours')
        )",
    )
    .fetch_one(pool)
    .await?;
    healthy.then_some(()).ok_or(Error::Internal)
}

pub async fn run(pool: &PgPool, storage: &Storage) {
    let mut next_cleanup = Instant::now();
    loop {
        if cycle(pool, storage, "reconcile").await.is_err() {
            eprintln!("alert=maintenance_failure job=reconcile")
        }
        if Instant::now() >= next_cleanup {
            if cycle(pool, storage, "cleanup").await.is_err() {
                eprintln!("alert=maintenance_failure job=cleanup")
            }
            next_cleanup = Instant::now() + Duration::from_secs(6 * 3600);
        }
        sleep(Duration::from_secs(3600)).await;
    }
}

async fn cycle(pool: &PgPool, storage: &Storage, job: &str) -> Result<()> {
    // Detach so every return path closes the backend holding the session lock.
    let mut conn = pool.acquire().await?.detach();
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1,73))")
        .bind(job)
        .fetch_one(&mut conn)
        .await?;
    if !locked {
        return Ok(());
    }
    sqlx::query("UPDATE maintenance_runs SET status='FAILED',alert='INTERRUPTED',finished_at=clock_timestamp()
        WHERE job=$1 AND status='RUNNING'").bind(job).execute(&mut conn).await?;
    let id: i64 = sqlx::query_scalar("INSERT INTO maintenance_runs(job) VALUES ($1) RETURNING id")
        .bind(job)
        .fetch_one(&mut conn)
        .await?;
    let result = Chain::start(())
        .run(async |()| {
            if job == "cleanup" {
                cleanup(&mut conn, storage).await
            } else {
                reconcile(&mut conn).await
            }
        })
        .await;
    let (counts, status, alert) = match result {
        Ok(done) => {
            let (counts, alert) = done.into_inner();
            (
                counts,
                if alert.is_some() {
                    "PARTIAL_FAILURE"
                } else {
                    "SUCCEEDED"
                },
                alert,
            )
        }
        Err(_) => (json!({}), "FAILED", Some("JOB_FAILED")),
    };
    if let Some(code) = alert {
        eprintln!("alert={code} job={job} run_id={id}")
    }
    sqlx::query("UPDATE maintenance_runs SET finished_at=clock_timestamp(),counts=$2,status=$3,alert=$4 WHERE id=$1")
        .bind(id).bind(counts).bind(status).bind(alert).execute(&mut conn).await?;
    Ok(())
}

type Report = (Value, Option<&'static str>);

async fn reconcile(conn: &mut PgConnection) -> Result<Report> {
    // Include deleted bills. Compare independent ledger sums in one MVCC snapshot.
    let (bills,total,received,anomalies,payments,reversed,stalled):(i64,String,String,i64,String,String,i64)=sqlx::query_as(
        "WITH ledger AS (
            SELECT p.tenant_id,p.bill_id,p.amount_cents,r.payment_id IS NOT NULL AS reversed
            FROM payments p LEFT JOIN reversals r ON (p.tenant_id,p.bill_id,p.id)=(r.tenant_id,r.bill_id,r.payment_id)
        ), net AS (SELECT tenant_id,bill_id,sum(amount_cents) paid FROM ledger WHERE NOT reversed GROUP BY tenant_id,bill_id)
        SELECT count(*),coalesce(sum(b.amount_cents),0)::text,coalesce(sum(n.paid),0)::text,
            count(*) FILTER (WHERE n.paid<0 OR n.paid>b.amount_cents),
            (SELECT coalesce(sum(amount_cents),0)::text FROM payments),
            (SELECT coalesce(sum(amount_cents),0)::text FROM ledger WHERE reversed),
            (SELECT count(*) FROM ocr_tasks WHERE (status IN ('pending','retrying') AND next_attempt_at<now()-interval '1 hour')
              OR (status='processing' AND lease_until<now()-interval '1 hour'))
        FROM bills b LEFT JOIN net n ON (n.tenant_id,n.bill_id)=(b.tenant_id,b.id)"
    ).fetch_one(conn).await?;
    let cents = |s: &str| s.parse::<i128>().map_err(|_| Error::Internal);
    let alert = if anomalies > 0 || cents(&payments)? - cents(&reversed)? != cents(&received)? {
        Some("LEDGER_MISMATCH")
    } else if stalled > 0 {
        Some("OCR_BACKLOG")
    } else {
        None
    };
    Ok((
        json!({"bills":bills,"amountCents":total,"grossCents":payments,"reversedCents":reversed,"netCents":received,"abnormal":anomalies,"stalled":stalled}),
        alert,
    ))
}

async fn cleanup(conn: &mut PgConnection, storage: &Storage) -> Result<Report> {
    storage.probe()?;
    let mut expired = 0;
    for table in ["sessions", "admin_sessions"] {
        let sql = format!(
            "DELETE FROM {table} WHERE id IN (SELECT id FROM {table}
            WHERE least(expires_at,revoked_at)<statement_timestamp()-interval '7 days' LIMIT 1000)"
        );
        expired += sqlx::query(&sql).execute(&mut *conn).await?.rows_affected();
    }
    let old =
        sqlx::query("DELETE FROM maintenance_runs WHERE finished_at<now()-interval '180 days'")
            .execute(&mut *conn)
            .await?
            .rows_affected();
    let (images, mut errors) = retained(conn, storage).await?;
    let (orphans, failed) = orphans(conn, storage.clone()).await?;
    errors += failed;
    Ok((
        json!({"sessions":expired,"runs":old,"images":images,"orphans":orphans,"errors":errors}),
        (errors > 0).then_some("STORAGE_CLEANUP_FAILED"),
    ))
}

async fn retained(conn: &mut PgConnection, storage: &Storage) -> Result<(usize, usize)> {
    // Claim and commit before unlink. Retry refuses a claim even after a crash.
    let rows:Vec<(i64,String,String)>=sqlx::query_as("WITH due AS (
        SELECT id FROM ocr_tasks WHERE completed_at<statement_timestamp()-interval '30 days'
            AND status IN ('failed','succeeded') AND storage_deleted_at IS NULL
        ORDER BY completed_at,id LIMIT 1000 FOR UPDATE SKIP LOCKED)
        UPDATE ocr_tasks t SET cleanup_started_at=coalesce(cleanup_started_at,statement_timestamp()),updated_at=statement_timestamp()
        FROM due WHERE t.id=due.id RETURNING t.id,t.tenant_id,t.public_id").fetch_all(&mut *conn).await?;
    let mut failed = 0;
    for (id, tenant, public) in &rows {
        if let Err(e) = fs::remove_file(storage.path(tenant, public)?)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            failed += 1;
            continue;
        }
        storage.root()?;
        sqlx::query("UPDATE ocr_tasks SET storage_deleted_at=statement_timestamp(),updated_at=statement_timestamp()
            WHERE id=$1 AND tenant_id=$2 AND cleanup_started_at IS NOT NULL")
            .bind(id).bind(tenant).execute(&mut *conn).await?;
    }
    Ok((rows.len() - failed, failed))
}

async fn orphans(conn: &mut PgConnection, storage: Storage) -> Result<(usize, usize)> {
    let volume = storage.clone();
    let entries = tokio::task::spawn_blocking(move || scan(volume))
        .await
        .map_err(|_| Error::Internal)??;
    let mut removed = 0;
    let mut failed = 0;
    for (public, path) in entries {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT FROM ocr_tasks WHERE public_id=$1)")
                .bind(public)
                .fetch_one(&mut *conn)
                .await?;
        if !exists {
            storage.root()?;
            if fs::remove_file(path).is_ok() {
                removed += 1
            } else {
                failed += 1
            }
            if removed + failed >= 1000 {
                break;
            }
        }
    }
    Ok((removed, failed))
}

fn scan(storage: Storage) -> Result<Vec<(String, PathBuf)>> {
    let mut entries = vec![];
    for item in fs::read_dir(storage.root()?).map_err(|_| Error::Internal)? {
        let item = item.map_err(|_| Error::Internal)?;
        let name = item.file_name();
        let Some((hash, id)) = name
            .to_str()
            .and_then(|s| s.strip_suffix(".image"))
            .and_then(|s| s.split_once('-'))
        else {
            continue;
        };
        if hash.len() != 64
            || !hash.bytes().all(|c| c.is_ascii_hexdigit())
            || id.len() != 36
            || uuid::Uuid::parse_str(id).is_err()
        {
            continue;
        }
        let metadata = item.metadata().map_err(|_| Error::Internal)?;
        if metadata.is_file()
            && metadata
                .modified()
                .ok()
                .and_then(|d| d.elapsed().ok())
                .is_some_and(|d| d >= Duration::from_secs(7200))
        {
            entries.push((id.into(), item.path()));
        }
    }
    Ok(entries)
}
