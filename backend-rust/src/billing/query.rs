use super::{Bill, Page, Payment, Sort};
use crate::{
    chain::BusinessChainExecutor,
    db,
    error::{Error, Result},
    identity::Actor,
};
use sqlx::{PgConnection, PgPool};

const BILL: &str = "SELECT b.*,
    (SELECT COALESCE(sum(p.amount_cents),0)::bigint FROM payments p
     WHERE p.tenant_id=b.tenant_id AND p.bill_id=b.id AND NOT EXISTS (
        SELECT FROM reversals r WHERE (r.tenant_id,r.bill_id,r.payment_id)=(p.tenant_id,p.bill_id,p.id)
     )) AS paid
    FROM bills b WHERE b.deleted_at IS NULL AND b.tenant_id=";

const PAYMENT: &str = "SELECT p.id,p.bill_id,p.amount_cents,p.method,p.paid_at,p.reference_no,
    p.note,p.created_at,r.reversed_at,r.reason FROM payments p
    LEFT JOIN reversals r ON (r.tenant_id,r.bill_id,r.payment_id)=(p.tenant_id,p.bill_id,p.id)
    WHERE p.tenant_id=$1 AND p.bill_id=$2";

pub(super) async fn bill(conn: &mut PgConnection, tenant: &str, id: i64) -> Result<Bill> {
    let row: Bill = sqlx::query_as(&format!("{BILL}$1 AND b.id=$2"))
        .bind(tenant)
        .bind(id)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Error::bill(id))?;
    row.outstanding()?;
    Ok(row)
}

pub(super) async fn payment(
    conn: &mut PgConnection,
    tenant: &str,
    bill: i64,
    id: i64,
) -> Result<Payment> {
    if let Some(row) = sqlx::query_as(&format!("{PAYMENT} AND p.id=$3"))
        .bind(tenant)
        .bind(bill)
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
    {
        return Ok(row);
    }
    let other: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM payments WHERE tenant_id=$1 AND id=$2)")
            .bind(tenant)
            .bind(id)
            .fetch_one(conn)
            .await?;
    Err(Error::NotFound(if other {
        format!("Payment {id} does not exist for bill {bill}")
    } else {
        format!("Payment {id} does not exist")
    }))
}

pub async fn get(pool: &PgPool, actor: &Actor, id: i64) -> Result<Bill> {
    let mut conn = pool.acquire().await?;
    BusinessChainExecutor::start(id)
        .run(async |id| bill(&mut conn, &actor.user.tenant_id, id).await)
        .await?
        .finish(Ok)
}

#[derive(Default)]
pub struct Filters {
    pub keyword: Option<String>,
    pub code: Option<String>,
    pub shipper: Option<String>,
    pub tag: Option<String>,
    pub status: Option<String>,
    pub start: Option<chrono::NaiveDate>,
    pub end: Option<chrono::NaiveDate>,
}

impl Filters {
    // Use the same predicate for both queries. Array membership and EXISTS
    // cannot multiply a bill with several matching tags.
    fn query<'a>(&'a self, tenant: &'a str, count: bool) -> sqlx::QueryBuilder<'a, sqlx::Postgres> {
        let mut q = sqlx::QueryBuilder::new(if count {
            "SELECT count(*) FROM ("
        } else {
            "SELECT * FROM ("
        });
        q.push(BILL).push_bind(tenant);
        if let Some(s) = &self.keyword {
            q.push(" AND EXISTS (SELECT FROM unnest(ARRAY[b.shipper,b.code,b.vehicle_cargo,b.origin,b.destination,
                b.origin||' → '||b.destination,b.origin||'到'||b.destination]::text[] || b.tags) v
                WHERE ");
            db::push_literal_match(&mut q, "v", s);
            q.push(")");
        }
        for (field, value) in [("b.code", &self.code), ("b.shipper", &self.shipper)] {
            if let Some(s) = value {
                q.push(" AND ");
                db::push_literal_match(&mut q, field, s);
            }
        }
        if let Some(s) = &self.tag {
            q.push(" AND ").push_bind(s).push("=ANY(b.tags)");
        }
        if let Some(d) = self.start {
            q.push(" AND b.transport_date>=").push_bind(d);
        }
        if let Some(d) = self.end {
            q.push(" AND b.transport_date<=").push_bind(d);
        }
        q.push(") ledger");
        match self.status.as_deref() {
            Some("paid") => q.push(" WHERE paid=amount_cents"),
            Some("unpaid") => q.push(" WHERE paid=0"),
            Some("partially_paid") => q.push(" WHERE paid>0 AND paid<amount_cents"),
            _ => &mut q,
        };
        q
    }
}

pub async fn list_bills(
    pool: &PgPool,
    actor: &Actor,
    page: Page,
    sort: Sort,
    filters: Filters,
) -> Result<(Vec<Bill>, i64)> {
    let mut tx = db::read(pool).await?;
    let tenant = &actor.user.tenant_id;
    let result = BusinessChainExecutor::start(page)
        .handle(Page::offset)?
        .run(async |offset| {
            let total = filters
                .query(tenant, true)
                .build_query_scalar()
                .fetch_one(&mut *tx)
                .await?;
            let mut q = filters.query(tenant, false);
            q.push(" ORDER BY ").push(sort.column);
            if matches!(sort.column, "shipper" | "code") {
                q.push(" COLLATE \"C\"");
            }
            q.push(if sort.descending { " DESC" } else { " ASC" })
                .push(",id DESC LIMIT ")
                .push_bind(page.size)
                .push(" OFFSET ")
                .push_bind(offset);
            let rows = q.build_query_as().fetch_all(&mut *tx).await?;
            Ok((rows, total))
        })
        .await?;
    tx.commit().await?;
    result.finish(Ok)
}

pub async fn list_payments(
    pool: &PgPool,
    actor: &Actor,
    id: i64,
    page: Page,
) -> Result<(Bill, Vec<Payment>, i64)> {
    let mut tx = db::read(pool).await?;
    let tenant = &actor.user.tenant_id;
    let result = BusinessChainExecutor::start(page)
        .handle(Page::offset)?
        .run(async |offset| {
            let parent = bill(&mut tx, tenant, id).await?;
            let total = sqlx::query_scalar(
                "SELECT count(*) FROM payments WHERE tenant_id=$1 AND bill_id=$2",
            )
            .bind(tenant)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            let rows = sqlx::query_as(&format!(
                "{PAYMENT} ORDER BY p.paid_at DESC,p.id DESC LIMIT $3 OFFSET $4"
            ))
            .bind(tenant)
            .bind(id)
            .bind(page.size)
            .bind(offset)
            .fetch_all(&mut *tx)
            .await?;
            Ok((parent, rows, total))
        })
        .await?;
    tx.commit().await?;
    result.finish(Ok)
}
