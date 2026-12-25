//! All queries for a page share its read-only snapshot and authorization scope.
use super::{AUDIT, Filter, LEDGER, Section, apply, missing, row, view};
use crate::error::{Error, Result};
use serde_json::Value;
use sqlx::{PgConnection, Postgres, QueryBuilder};

pub(super) struct Selection<'a> {
    pub kind: &'a str,
    pub source: &'static str,
    pub scope: Option<&'a str>,
    pub filters: &'a [Filter],
    pub detail: Option<i64>,
}

impl Selection<'_> {
    fn filtered(&self, select: &'static str) -> QueryBuilder<'_, Postgres> {
        let mut q = QueryBuilder::new(select);
        q.push(" FROM (").push(self.source).push(") t WHERE true");
        if let Some(tenant) = self.scope {
            q.push(" AND tenant_id=").push_bind(tenant);
        }
        if let Some(id) = self.detail {
            q.push(" AND id=").push_bind(id);
        }
        for filter in self.filters {
            apply(&mut q, filter, self.kind == "/admin/users");
        }
        q
    }

    pub(super) async fn load(
        &self,
        conn: &mut PgConnection,
        page: i64,
        size: i64,
    ) -> Result<(Vec<Value>, i64)> {
        if self.kind == "/admin/maintenance" && self.scope.is_some() {
            return Err(super::super::denied());
        }
        let order = match self.kind {
            "/admin/bills" => "updated_at DESC,id DESC",
            "/admin/payments" => "paid_at DESC,id DESC",
            "/admin/maintenance" => "started_at DESC,id DESC",
            "/admin/payment-reconciliation" => "id DESC",
            _ => "created_at DESC,id DESC",
        };
        let mut query = self.filtered("SELECT to_jsonb(t),count(*) OVER()");
        query
            .push(" ORDER BY ")
            .push(order)
            .push(" LIMIT ")
            .push_bind(size)
            .push(" OFFSET ")
            .push_bind(page * size);
        let data: Vec<(Value, i64)> = query.build_query_as().fetch_all(&mut *conn).await?;
        let total = match data.first() {
            Some((_, total)) => *total,
            None if self.detail.is_some() => return Err(missing()),
            None if page > 0 => {
                self.filtered("SELECT count(*)")
                    .build_query_scalar()
                    .fetch_one(conn)
                    .await?
            }
            None => 0,
        };
        Ok((data.into_iter().map(|(v, _)| v).collect(), total))
    }
}

pub(super) async fn dashboard(
    conn: &mut PgConnection,
    tenant: Option<&str>,
) -> Result<Vec<(&'static str, i64)>> {
    let (active, unpaid, partial, paid): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE status='UNPAID'),
         count(*) FILTER (WHERE status='PARTIALLY_PAID'), count(*) FILTER (WHERE status='PAID')
         FROM bill_balances WHERE deleted_at IS NULL AND ($1::text IS NULL OR tenant_id=$1)",
    )
    .bind(tenant)
    .fetch_one(&mut *conn)
    .await?;
    let mut cards = vec![
        ("有效账单", active),
        ("未支付", unpaid),
        ("部分支付", partial),
        ("已支付", paid),
    ];
    for (name, table) in [
        ("历史账单（含已删）", "bills"),
        ("租户", "tenants"),
        ("用户", "accounts"),
        ("收款流水", "payments"),
        ("识别任务", "ocr_tasks"),
    ] {
        let n = sqlx::query_scalar(&format!(
            "SELECT count(tenant_id) FROM {table} WHERE ($1::text IS NULL OR tenant_id=$1)"
        ))
        .bind(tenant)
        .fetch_one(&mut *conn)
        .await?;
        cards.push((name, n));
    }
    Ok(cards)
}

pub(super) async fn bill_context(conn: &mut PgConnection, bill: &Value) -> Result<Vec<Section>> {
    // Parent was selected inside the grant scope. Bind both keys on every child query.
    let tenant = bill["tenant_id"].as_str().ok_or(Error::Internal)?;
    let id = bill["id"].as_i64().ok_or(Error::Internal)?;
    let mut sections = vec![];
    for (path, sql) in [
        (
            "/admin/payments",
            format!(
                "SELECT to_jsonb(t) FROM ({LEDGER}) t WHERE tenant_id=$1 AND bill_id=$2
             ORDER BY paid_at DESC,id DESC LIMIT 50"
            ),
        ),
        (
            "/admin/audit",
            format!(
                "SELECT to_jsonb(t) FROM ({AUDIT}) t WHERE tenant_id=$1 AND (
               (aggregate_type='BILL' AND resource_id=$2) OR
               (aggregate_type='BILL_BATCH' AND details->'ids' @> jsonb_build_array($2::bigint)) OR
               (aggregate_type='PAYMENT' AND details->'billId'=to_jsonb($2::bigint)))
             ORDER BY created_at DESC,id DESC LIMIT 50"
            ),
        ),
    ] {
        let spec = view(path)?;
        let rows = sqlx::query_scalar::<_, Value>(&sql)
            .bind(tenant)
            .bind(id)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|v| row(path, v, &spec, false))
            .collect();
        sections.push(Section {
            title: spec.title,
            columns: spec.columns.iter().map(|(_, label)| *label).collect(),
            rows,
        });
    }
    Ok(sections)
}
