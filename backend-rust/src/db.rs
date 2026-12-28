use crate::config::Kind;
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

pub async fn connect(options: PgConnectOptions, kind: Kind, single: bool) -> Result<PgPool> {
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
        .max_connections(match (single, kind) {
            (false, _) => 8,
            (true, Kind::Api) => 4,
            (true, _) => 2,
        })
        .acquire_timeout(Duration::from_secs(4))
        .connect_with(options)
        .await?;
    check_database(&db, kind).await?;
    Ok(db)
}

pub async fn ready(pool: &PgPool, kind: Kind) -> Result<()> {
    check_database(pool, kind).await?;
    if matches!(kind, Kind::Maintenance) {
        crate::maintenance::check_runs(pool).await?;
    }
    Ok(())
}

const REQUIRED_SCHEMA: i32 = 8;

async fn check_database(pool: &PgPool, kind: Kind) -> Result<()> {
    let group = match kind {
        Kind::Api => "demeter_app",
        Kind::Worker => "demeter_worker",
        Kind::Admin => "demeter_admin",
        Kind::Maintenance => "demeter_maintenance",
    };
    let safe: bool = sqlx::query_scalar(
        "SELECT current_setting('server_version_num')::int >= 160000
          AND NOT EXISTS (SELECT FROM pg_roles WHERE rolname=current_user
                          AND (rolsuper OR rolcreaterole OR rolcreatedb OR rolbypassrls OR rolreplication))
          AND NOT pg_has_role(current_user,(SELECT nspowner FROM pg_namespace WHERE nspname='demeter'),'SET')
          AND NOT has_database_privilege(current_database(),'CREATE,TEMP')
          AND NOT has_schema_privilege('demeter','CREATE')
          AND NOT has_schema_privilege('public','CREATE')
          AND NOT has_table_privilege('demeter.flyway_schema_history','DELETE,TRUNCATE')
          AND NOT has_any_column_privilege('demeter.flyway_schema_history','SELECT,INSERT,UPDATE')
          AND ($1='demeter_app' OR NOT has_column_privilege('payments','source_key','SELECT'))
          AND NOT has_table_privilege('audit_events','DELETE,TRUNCATE')
          AND NOT has_table_privilege('bills','DELETE,TRUNCATE')
          AND NOT has_table_privilege('payments','DELETE,TRUNCATE')
          AND NOT has_table_privilege('reversals','DELETE,TRUNCATE')
          AND NOT EXISTS (SELECT FROM unnest(ARRAY['demeter_admin','demeter_app','demeter_worker','demeter_maintenance']) r
                WHERE r<>$1 AND pg_has_role(current_user,r,'SET'))
          AND pg_has_role(current_user,$1,'USAGE')
          AND ($1='demeter_admin' OR NOT has_any_column_privilege('audit_events','SELECT'))
          AND ($1='demeter_admin' OR NOT has_column_privilege('admin_sessions','token_digest','SELECT'))
          AND ($1='demeter_app' OR NOT has_column_privilege('sessions','token_digest','SELECT'))
          AND ($1='demeter_app' OR NOT has_column_privilege('accounts','open_id','SELECT'))
          AND NOT EXISTS (
              SELECT FROM unnest(ARRAY['payments','reversals','audit_events','commands']) t
              WHERE has_any_column_privilege(t,'UPDATE'))
          AND has_table_privilege('ocr_volume','SELECT')
          AND NOT has_any_column_privilege('ocr_volume','INSERT,UPDATE')
          AND NOT has_table_privilege('ocr_volume','DELETE,TRUNCATE')
          AND has_column_privilege('ocr_tasks','id','SELECT')
          AND NOT has_table_privilege('ocr_tasks','DELETE,TRUNCATE')",
    ).bind(group).fetch_one(pool).await?;
    if !safe {
        return Err(Error::Internal);
    }
    if matches!(kind, Kind::Api | Kind::Admin) {
        let unicode: bool = sqlx::query_scalar(
            r#"SELECT lower('ＡＢＣ' COLLATE pg_catalog."und-x-icu") = 'ａｂｃ'"#,
        )
        .fetch_one(pool)
        .await?;
        if !unicode {
            return Err(Error::Internal);
        }
    }
    let required: bool = sqlx::query_scalar(include_str!("db/required.sql"))
        .bind(group)
        .bind(REQUIRED_SCHEMA)
        .fetch_one(pool)
        .await?;
    if !required {
        return Err(Error::Internal);
    }

    // Capabilities that must remain unavailable, even via inherited grants.
    let check = match kind {
        Kind::Admin => {
            "SELECT NOT has_any_column_privilege('payments','INSERT')
            AND NOT has_column_privilege('bills','amount_cents','UPDATE')
            AND NOT has_column_privilege('ocr_tasks','result','SELECT')"
        }
        Kind::Maintenance => {
            "SELECT NOT has_any_column_privilege('bills','UPDATE')
            AND NOT has_any_column_privilege('payments','INSERT')"
        }
        Kind::Worker => {
            "SELECT NOT has_any_column_privilege('sessions','SELECT')
            AND NOT has_any_column_privilege('payments','INSERT')"
        }
        Kind::Api => {
            "SELECT NOT has_column_privilege('ocr_tasks','result','UPDATE')
            AND NOT has_any_column_privilege('tenants','UPDATE')
            AND NOT has_column_privilege('accounts','active','UPDATE')
            AND NOT EXISTS (
                SELECT FROM unnest(ARRAY['tenants','accounts','bill_sequences','sessions','bills',
                                         'payments','reversals','commands','audit_events']) t
                WHERE has_table_privilege(t,'DELETE,TRUNCATE'))"
        }
    };
    let safe: bool = sqlx::query_scalar(check).fetch_one(pool).await?;
    safe.then_some(()).ok_or(Error::Internal)
}

/// Only pass column names from the static query definitions. Keep %, _ and
/// backslash literal and use the same Unicode rules regardless of LC_CTYPE.
pub fn push_literal_match<'a>(
    query: &mut sqlx::QueryBuilder<'a, Postgres>,
    column: &'static str,
    value: &'a str,
) {
    query
        .push("strpos(lower(")
        .push(column)
        .push(r#" COLLATE pg_catalog."und-x-icu"),lower("#)
        .push_bind(value)
        .push(r#" COLLATE pg_catalog."und-x-icu"))>0"#);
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
