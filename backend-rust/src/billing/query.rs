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
    FROM bills b WHERE b.tenant_id=$1";

const PAYMENT: &str = "SELECT p.*,r.reversed_at,r.reason FROM payments p
    LEFT JOIN reversals r ON (r.tenant_id,r.bill_id,r.payment_id)=(p.tenant_id,p.bill_id,p.id)
    WHERE p.tenant_id=$1 AND p.bill_id=$2";

pub(super) async fn bill(conn: &mut PgConnection, tenant: &str, id: i64) -> Result<Bill> {
    let row: Bill = sqlx::query_as(&format!("{BILL} AND b.id=$2"))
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

pub async fn list_bills(
    pool: &PgPool,
    actor: &Actor,
    page: Page,
    sort: Sort,
) -> Result<(Vec<Bill>, i64)> {
    let mut tx = db::read(pool).await?;
    let tenant = &actor.user.tenant_id;
    let result = BusinessChainExecutor::start(page)
        .handle(Page::offset)?
        .run(async |offset| {
            let total = sqlx::query_scalar("SELECT count(*) FROM bills WHERE tenant_id=$1")
                .bind(tenant)
                .fetch_one(&mut *tx)
                .await?;
            // Sort::parse maps to static SQL fragments only.
            let direction = if sort.descending { "DESC" } else { "ASC" };
            let sql = format!(
                "{BILL} ORDER BY b.{} {direction},b.id DESC LIMIT $2 OFFSET $3",
                sort.column
            );
            let rows = sqlx::query_as(&sql)
                .bind(tenant)
                .bind(page.size)
                .bind(offset)
                .fetch_all(&mut *tx)
                .await?;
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
