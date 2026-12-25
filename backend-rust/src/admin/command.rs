use super::{ACTIVE, App, Params, denied, missing, param};
use crate::{
    billing::{self, Deletion},
    chain::BusinessChainExecutor as Chain,
    db,
    error::{Error, Result},
    ocr,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::collections::BTreeMap;

#[derive(Serialize)]
enum Change {
    Tenant(String, Option<bool>),
    User(i64, Option<bool>),
    Delete(Vec<i64>),
    Restore(i64),
    Reverse(i64, i64),
    Retry(String),
}
struct Command<'a> {
    action: &'static str,
    change: Change,
    key: &'a str,
    reason: &'a str,
}
fn id(s: &str) -> Result<i64> {
    s.parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or(Error::Invalid)
}

impl<'a> Command<'a> {
    fn parse(path: &str, params: &'a Params) -> Result<Self> {
        let key = param(params, "idempotencyKey");
        let reason = param(params, "reason");
        if reason.is_empty()
            || reason.encode_utf16().count() > 240
            || !(1..=128).contains(&key.len())
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._~:-".contains(&c))
        {
            return Err(Error::Invalid);
        }
        let parts = path
            .trim_start_matches("/admin/")
            .split('/')
            .collect::<Vec<_>>();
        let (action, change) = match parts.as_slice() {
            ["tenants", raw, op] => {
                let tenant = form_urlencoded::parse(format!("t={raw}").as_bytes())
                    .next()
                    .ok_or(Error::Invalid)?
                    .1
                    .into_owned();
                let (action, state) = match *op {
                    "suspend" => ("ADMIN_TENANT_SUSPENDED", Some(false)),
                    "activate" => ("ADMIN_TENANT_ACTIVATED", Some(true)),
                    "revoke-sessions" => ("ADMIN_TENANT_SESSIONS_REVOKED", None),
                    _ => return Err(missing()),
                };
                (action, Change::Tenant(tenant, state))
            }
            ["users", raw, op] => {
                let (action, state) = match *op {
                    "disable" => ("ADMIN_USER_DISABLED", Some(false)),
                    "enable" => ("ADMIN_USER_ENABLED", Some(true)),
                    "revoke-sessions" => ("ADMIN_USER_SESSIONS_REVOKED", None),
                    _ => return Err(missing()),
                };
                (action, Change::User(id(raw)?, state))
            }
            ["bills", raw, "delete"] => ("ADMIN_BILL_DELETED", Change::Delete(vec![id(raw)?])),
            ["bills", raw, "restore"] => ("ADMIN_BILL_RESTORED", Change::Restore(id(raw)?)),
            ["bills", "batch-delete"] => {
                let ids = params
                    .iter()
                    .filter(|(k, _)| k == "billIds")
                    .map(|(_, v)| id(v))
                    .collect::<Result<Vec<_>>>()?;
                (
                    "ADMIN_BILLS_BATCH_DELETED",
                    Change::Delete(Deletion::new(ids, true, Some(reason.into()))?.ids()),
                )
            }
            ["payments", raw, "reverse"] => (
                "ADMIN_PAYMENT_REVERSED",
                Change::Reverse(id(param(params, "billId"))?, id(raw)?),
            ),
            ["ocr", raw, "retry"] => (
                "ADMIN_OCR_TASK_RETRIED",
                Change::Retry(
                    uuid::Uuid::parse_str(raw)
                        .map_err(|_| Error::Invalid)?
                        .to_string(),
                ),
            ),
            _ => return Err(missing()),
        };
        Ok(Self {
            action,
            change,
            key,
            reason,
        })
    }
    fn redirect(&self) -> &'static str {
        match self.change {
            Change::Tenant(..) => "/admin/tenants",
            Change::User(..) => "/admin/users",
            Change::Reverse(..) => "/admin/payments",
            Change::Retry(..) => "/admin/ocr",
            _ => "/admin/bills",
        }
    }

    async fn reserve(&self, conn: &mut PgConnection, scope: &Option<String>) -> Result<bool> {
        let payload =
            serde_json::to_vec(&(&self.change, self.reason, scope)).map_err(|_| Error::Internal)?;
        let hash = Sha256::digest(payload);
        let payment = match self.change {
            Change::Reverse(_, id) => Some(id),
            _ => None,
        };
        let n = sqlx::query(
            "INSERT INTO admin_commands(operation,command_key,fingerprint,reversed_payment_id)
             VALUES($1,$2,$3,$4) ON CONFLICT (operation,command_key) DO NOTHING",
        )
        .bind(self.action)
        .bind(self.key)
        .bind(hash.as_slice())
        .bind(payment)
        .execute(&mut *conn)
        .await?
        .rows_affected();
        if n == 1 {
            return Ok(true);
        }
        let previous: Vec<u8> = sqlx::query_scalar(
            "SELECT fingerprint FROM admin_commands WHERE operation=$1 AND command_key=$2",
        )
        .bind(self.action)
        .bind(self.key)
        .fetch_one(conn)
        .await?;
        if previous == hash.as_slice() {
            Ok(false)
        } else {
            Err(Error::Conflict("Administrator command differs"))
        }
    }

    async fn apply(&self, conn: &mut PgConnection, app: &App) -> Result<Vec<Event>> {
        let scope = &app.grant.scope;
        let mut events = vec![];
        match &self.change {
            Change::Tenant(t, state) => {
                if scope.as_ref().is_some_and(|s| s != t) {
                    return Err(missing());
                }
                events.push(identity(conn, t.clone(), None, *state).await?);
            }
            Change::User(user, state) => {
                let t=sqlx::query_scalar("SELECT tenant_id FROM accounts WHERE id=$1 AND ($2::text IS NULL OR tenant_id=$2)")
                    .bind(user).bind(scope).fetch_optional(&mut *conn).await?.ok_or_else(missing)?;
                events.push(identity(conn, t, Some(*user), *state).await?);
            }
            Change::Delete(ids) => {
                let batch = (self.action == "ADMIN_BILLS_BATCH_DELETED")
                    .then(|| billing::lifecycle::batch_id(ids));
                for (t, group) in lock_bills(conn, ids, scope).await? {
                    let change = Deletion::new(group.clone(), true, Some(self.reason.into()))?;
                    change.check(conn, &t).await?;
                    change.apply(conn, &t, None).await?;
                    let mut details = json!({"ids":group});
                    if let Some(key) = &batch {
                        details["aggregateType"] = json!("BILL_BATCH");
                        details["aggregateId"] = json!(key);
                    }
                    events.push((t, group[0], details));
                }
            }
            Change::Restore(id) => {
                let t = lock_one(conn, *id, scope).await?;
                billing::lifecycle::restore(conn, &t, None, *id).await?;
                events.push((t, *id, json!({})));
            }
            Change::Reverse(bill, payment) => {
                let t = lock_one(conn, *bill, scope).await?;
                billing::reverse(conn, &t, *bill, *payment, self.reason).await?;
                events.push((t, *payment, json!({"billId":bill})));
            }
            Change::Retry(public) => {
                let (id,t):(i64,String)=sqlx::query_as("SELECT id,tenant_id FROM ocr_tasks WHERE public_id=$1 AND ($2::text IS NULL OR tenant_id=$2) FOR UPDATE")
                    .bind(public).bind(scope).fetch_optional(&mut *conn).await?.ok_or_else(missing)?;
                if !app.storage.path(&t, public)?.is_file() {
                    return Err(Error::Conflict("OCR document missing"));
                }
                ocr::requeue(conn, &t, id).await?;
                events.push((t, id, json!({"task":public})));
            }
        }
        Ok(events)
    }
}

type Event = (String, i64, Value);
async fn identity(
    conn: &mut PgConnection,
    tenant: String,
    user: Option<i64>,
    state: Option<bool>,
) -> Result<Event> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,42))")
        .bind(&tenant)
        .execute(&mut *conn)
        .await?;
    sqlx::query("SELECT tenant_id FROM tenants WHERE tenant_id=$1 FOR UPDATE")
        .bind(&tenant)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(missing)?;
    let mut details = json!({"tenantId":tenant});
    if let Some(active) = state {
        let result = if let Some(id) = user {
            sqlx::query("UPDATE accounts SET active=$1 WHERE tenant_id=$2 AND id=$3 AND active<>$1")
                .bind(active)
                .bind(&tenant)
                .bind(id)
                .execute(conn)
                .await?
        } else {
            sqlx::query("UPDATE tenants SET active=$1 WHERE tenant_id=$2 AND active<>$1")
                .bind(active)
                .bind(&tenant)
                .execute(conn)
                .await?
        };
        if result.rows_affected() != 1 {
            return Err(Error::Conflict("Already in requested state"));
        }
    } else {
        let n=sqlx::query("UPDATE sessions SET revoked_at=statement_timestamp()
            WHERE tenant_id=$1 AND ($2::bigint IS NULL OR user_id=$2) AND revoked_at IS NULL AND expires_at>statement_timestamp()")
            .bind(&tenant).bind(user).execute(conn).await?.rows_affected();
        details["revokedCount"] = json!(n);
    }
    Ok((tenant, user.unwrap_or(0), details))
}
async fn lock_bills(
    conn: &mut PgConnection,
    ids: &[i64],
    scope: &Option<String>,
) -> Result<BTreeMap<String, Vec<i64>>> {
    let rows:Vec<(String,i64)>=sqlx::query_as("SELECT tenant_id,id FROM bills WHERE id=ANY($1) AND ($2::text IS NULL OR tenant_id=$2) ORDER BY id FOR UPDATE")
        .bind(ids).bind(scope).fetch_all(conn).await?;
    if ids.len() != rows.len() {
        return Err(missing());
    }
    let mut groups = BTreeMap::<String, Vec<i64>>::new();
    for (t, id) in rows {
        groups.entry(t).or_default().push(id)
    }
    Ok(groups)
}
async fn lock_one(conn: &mut PgConnection, id: i64, scope: &Option<String>) -> Result<String> {
    lock_bills(conn, &[id], scope)
        .await?
        .into_keys()
        .next()
        .ok_or_else(missing)
}

pub(super) async fn execute(
    app: &App,
    path: &str,
    fields: &Params,
    hash: &[u8],
    rid: &str,
) -> Result<&'static str> {
    let cmd = Command::parse(path, fields)?;
    let mut tx = db::write(&app.pool).await?;
    let reserved = Chain::start(())
        .run(async |()| {
            sqlx::query(&format!("{ACTIVE} FOR SHARE"))
                .bind(hash)
                .bind(app.grant.binding.as_slice())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(denied)?;
            Ok(())
        })
        .await?
        .run(async |()| cmd.reserve(&mut tx, &app.grant.scope).await)
        .await?
        .into_inner();
    if reserved {
        Chain::start(())
            .run(async |()| cmd.apply(&mut tx, app).await)
            .await?
            .run(async |events| audit(&mut tx, &cmd, events, rid).await)
            .await?;
    }
    tx.commit().await?;
    Ok(cmd.redirect())
}

async fn audit(
    conn: &mut PgConnection,
    cmd: &Command<'_>,
    events: Vec<Event>,
    rid: &str,
) -> Result<()> {
    for (tenant, id, mut details) in events {
        details["reason"] = json!(cmd.reason);
        sqlx::query(
            "INSERT INTO audit_events(tenant_id,actor_kind,action,resource_id,request_id,details)
             VALUES($1,'admin',$2,$3,$4,$5)",
        )
        .bind(tenant)
        .bind(cmd.action)
        .bind(id)
        .bind(rid)
        .bind(details)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}
