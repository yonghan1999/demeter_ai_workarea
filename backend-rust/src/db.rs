use crate::{
    error::{Error, Result},
    identity::Actor,
};
use serde_json::Value;
use sqlx::{
    ConnectOptions, PgConnection, PgPool, Postgres, Transaction,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::time::Duration;

pub async fn connect(options: PgConnectOptions) -> Result<PgPool> {
    let options = options
        .disable_statement_logging()
        .application_name("demeter")
        .options([
            ("search_path", "demeter"),
            ("lock_timeout", "2s"),
            ("statement_timeout", "6s"),
            ("idle_in_transaction_session_timeout", "10s"),
        ]);
    let db = PgPoolOptions::new()
        .max_connections(8)
        .acquire_timeout(Duration::from_secs(4))
        .connect_with(options)
        .await?;
    ready(&db).await?;
    Ok(db)
}

pub async fn ready(pool: &PgPool) -> Result<()> {
    let safe: bool = sqlx::query_scalar(
        "SELECT current_setting('server_version_num')::int >= 160000
          AND pg_has_role(current_user,'demeter_app','USAGE')
          AND NOT EXISTS (SELECT FROM pg_roles WHERE rolname=current_user
                          AND (rolsuper OR rolcreaterole OR rolcreatedb OR rolbypassrls OR rolreplication))
          AND NOT pg_has_role(current_user,(SELECT nspowner FROM pg_namespace WHERE nspname='demeter'),'SET')
          AND NOT has_database_privilege(current_database(),'CREATE,TEMP')
          AND NOT has_schema_privilege('demeter','CREATE')
          AND NOT has_schema_privilege('public','CREATE')
          AND NOT has_table_privilege('demeter.flyway_schema_history','INSERT,UPDATE,DELETE')
          AND NOT has_table_privilege('demeter.audit_events','SELECT')
          AND NOT EXISTS (
              SELECT FROM unnest(ARRAY['payments','reversals','audit_events','commands']) t
              WHERE has_any_column_privilege(t,'UPDATE'))
          AND has_column_privilege('bills','version','UPDATE')
          AND has_column_privilege('bills','deleted_at','UPDATE')
          AND has_column_privilege('accounts','display_name','UPDATE')
          AND NOT has_any_column_privilege('tenants','UPDATE')
          AND NOT has_column_privilege('accounts','active','UPDATE')
          AND has_column_privilege('sessions','revoked_at','UPDATE')
          AND NOT EXISTS (
              SELECT FROM unnest(ARRAY['tenants','accounts','bill_sequences','sessions','bills',
                                       'payments','reversals','commands','audit_events']) t
              WHERE NOT has_any_column_privilege(t,'INSERT')
                 OR (t <> 'audit_events' AND NOT has_table_privilege(t,'SELECT'))
                 OR has_table_privilege(t,'DELETE,TRUNCATE'))",
    ).fetch_one(pool).await?;
    safe.then_some(()).ok_or(Error::Internal)
}

pub async fn write(pool: &PgPool) -> Result<Transaction<'static, Postgres>> {
    Ok(pool
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE")
        .await?)
}

pub async fn read(pool: &PgPool) -> Result<Transaction<'static, Postgres>> {
    // Count, page and balances must agree even when a concurrent writer commits.
    Ok(pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?)
}

pub async fn audit(
    conn: &mut PgConnection,
    actor: &Actor,
    action: &str,
    resource_id: i64,
    details: Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO audit_events(tenant_id,user_id,action,resource_id,request_id,details)
                VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(&actor.user.tenant_id)
    .bind(actor.user.id)
    .bind(action)
    .bind(resource_id)
    .bind(&actor.request_id)
    .bind(details)
    .execute(conn)
    .await?;
    Ok(())
}
