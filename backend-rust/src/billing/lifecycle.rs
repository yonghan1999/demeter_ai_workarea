use crate::error::{Error, Result};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

/// Java CanonicalValues.addCollection uses a big-endian count and length-prefixed IDs.
/// The caller supplies the sorted, deduplicated set used to lock the bills.
pub(crate) fn batch_id(ids: &[i64]) -> String {
    let mut hash = Sha256::new();
    hash.update([2]);
    hash.update((ids.len() as u32).to_be_bytes());
    for id in ids {
        let text = id.to_string();
        hash.update([1]);
        hash.update((text.len() as u32).to_be_bytes());
        hash.update(text.as_bytes());
    }
    let digest = format!("{:x}", hash.finalize());
    format!("batch:{}", &digest[..32])
}

#[derive(serde::Serialize)]
pub struct Deletion {
    ids: Vec<i64>,
    batch: bool,
    pub reason: String,
}

impl Deletion {
    pub fn new(mut ids: Vec<i64>, batch: bool, reason: Option<String>) -> Result<Self> {
        if !(1..=100).contains(&ids.len())
            || ids.iter().any(|v| *v <= 0)
            || (!batch && ids.len() != 1)
        {
            return Err(Error::Invalid);
        }
        ids.sort_unstable();
        ids.dedup();
        Ok(Self {
            ids,
            batch,
            reason: reason.unwrap_or_else(|| "用户删除".into()),
        })
    }

    pub(super) fn action(&self) -> &'static str {
        if self.batch {
            "BILLS_BATCH_DELETED"
        } else {
            "BILL_DELETED"
        }
    }

    pub(crate) fn ids(&self) -> Vec<i64> {
        self.ids.clone()
    }

    pub(crate) async fn lock(&self, conn: &mut PgConnection, tenant: &str) -> Result<()> {
        // Lock including deleted rows so a waiting duplicate can recheck its key.
        sqlx::query(
            "SELECT id FROM bills WHERE tenant_id=$1 AND id=ANY($2) ORDER BY id FOR UPDATE",
        )
        .bind(tenant)
        .bind(&self.ids)
        .fetch_all(conn)
        .await?;
        Ok(())
    }

    pub(crate) async fn check(&self, conn: &mut PgConnection, tenant: &str) -> Result<()> {
        let missing: Vec<i64> = sqlx::query_scalar(
            "SELECT n FROM unnest($2::bigint[]) n
            WHERE NOT EXISTS (SELECT FROM bills WHERE tenant_id=$1 AND id=n AND deleted_at IS NULL)
            ORDER BY n",
        )
        .bind(tenant)
        .bind(&self.ids)
        .fetch_all(conn)
        .await?;
        if !missing.is_empty() {
            return Err(Error::NotFound(format!("Bills do not exist: {missing:?}")));
        }
        Ok(())
    }

    pub(crate) async fn apply(
        &self,
        conn: &mut PgConnection,
        tenant: &str,
        user: Option<i64>,
    ) -> Result<()> {
        let updated = sqlx::query(
            "UPDATE bills SET deleted_at=statement_timestamp(),deleted_by=$3,
            delete_reason=$4,updated_at=statement_timestamp(),updated_by=$3,version=version+1
            WHERE tenant_id=$1 AND id=ANY($2) AND deleted_at IS NULL",
        )
        .bind(tenant)
        .bind(&self.ids)
        .bind(user)
        .bind(&self.reason)
        .execute(conn)
        .await?;
        if updated.rows_affected() != self.ids.len() as u64 {
            return Err(Error::Contention);
        }
        Ok(())
    }
}

pub(crate) async fn restore(
    conn: &mut PgConnection,
    tenant: &str,
    user: Option<i64>,
    id: i64,
) -> Result<()> {
    let updated = sqlx::query(
        "UPDATE bills SET deleted_at=NULL,deleted_by=NULL,delete_reason=NULL,
        updated_at=statement_timestamp(),updated_by=$3,version=version+1
        WHERE tenant_id=$1 AND id=$2 AND deleted_at IS NOT NULL",
    )
    .bind(tenant)
    .bind(id)
    .bind(user)
    .execute(conn)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(Error::Conflict("The bill is not deleted"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn java_batch_identifier() {
        assert_eq!(
            super::batch_id(&[2, 3]),
            "batch:a71e072831942141e79bde57e0da13ca"
        );
    }
}
