pub mod wechat;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};

use crate::{
    chain::BusinessChainExecutor,
    db,
    error::{Error, Result},
};
use wechat::Exchange;

#[derive(Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: i64,
    pub tenant_id: String,
    display_name: String,
}

#[derive(Clone)]
pub struct Actor {
    pub user: User,
    pub request_id: String,
    session_id: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Login {
    access_token: String,
    token_type: &'static str,
    expires_at: DateTime<Utc>,
    user: User,
}

pub fn random_string<const N: usize>() -> Result<String> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|_| Error::Internal)?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

pub async fn login(
    pool: &PgPool,
    adapter: &Exchange,
    request_id: String,
    code: String,
    display_name: Option<String>,
) -> Result<Login> {
    let identity = BusinessChainExecutor::start(code)
        .handle(|code| {
            if code.trim().is_empty()
                || code.encode_utf16().count() > 256
                || display_name
                    .as_ref()
                    .is_some_and(|v| v.encode_utf16().count() > 120 || v.contains('\0'))
            {
                return Err(Error::Invalid);
            }
            Ok(code.trim().to_owned())
        })?
        .run(async |code| adapter.exchange(&code).await)
        .await?;
    // Never hold a connection during code exchange.
    let mut tx = db::write(pool).await?;
    let display_name = display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("微信用户");
    let token = random_string::<32>()?;
    let result = identity
        .run(async |openid| bind_account(&mut tx, adapter.app_id(), &openid, display_name).await)
        .await?
        .run(async |(user, new_user)| {
            let (session_id, expires_at) = issue_session(&mut tx, &user, &token).await?;
            Ok((
                Actor {
                    user,
                    request_id,
                    session_id,
                },
                expires_at,
                new_user,
            ))
        })
        .await?
        .run(async |(actor, expires_at, new_user)| {
            db::audit(
                &mut tx,
                &actor,
                "AUTH_LOGIN",
                actor.user.id,
                json!({"newUser":new_user}),
            )
            .await?;
            Ok((actor.user, expires_at))
        })
        .await?
        .finish(|(user, expires_at)| Login {
            user,
            expires_at,
            access_token: token,
            token_type: "Bearer",
        });
    tx.commit().await?;
    Ok(result)
}

async fn bind_account(
    conn: &mut PgConnection,
    app_id: &str,
    open_id: &str,
    display_name: &str,
) -> Result<(User, bool)> {
    // Serialize initial creation and session eviction even before an account row exists.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1 || ':' || $2, 0))")
        .bind(app_id)
        .bind(open_id)
        .execute(&mut *conn)
        .await?;
    let existing: Option<(i64, String, String, bool)> = sqlx::query_as(
        "SELECT a.id, a.tenant_id, a.display_name, a.active AND t.active
         FROM accounts a JOIN tenants t USING (tenant_id) WHERE a.app_id=$1 AND a.open_id=$2",
    )
    .bind(app_id)
    .bind(open_id)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((id, tenant_id, display_name, enabled)) = existing {
        authorization_lock(conn, &tenant_id).await?;
        let available: bool = sqlx::query_scalar(
            "SELECT a.active AND t.active FROM accounts a JOIN tenants t USING (tenant_id)
             WHERE a.id=$1 AND a.tenant_id=$2",
        )
        .bind(id)
        .bind(&tenant_id)
        .fetch_one(&mut *conn)
        .await?;
        if !enabled || !available {
            return Err(Error::Unauthorized("The account is not available"));
        }
        return Ok((
            User {
                id,
                tenant_id,
                display_name,
            },
            false,
        ));
    }
    let tenant: String = sqlx::query_scalar(
        "INSERT INTO tenants(name) VALUES (left($1,117)||'的账本') RETURNING tenant_id",
    )
    .bind(display_name)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query("INSERT INTO bill_sequences (tenant_id) VALUES ($1)")
        .bind(&tenant)
        .execute(&mut *conn)
        .await?;
    let user = sqlx::query_as(
        "INSERT INTO accounts(tenant_id,app_id,open_id,display_name)
        VALUES ($1,$2,$3,$4) RETURNING id,tenant_id,display_name",
    )
    .bind(tenant)
    .bind(app_id)
    .bind(open_id)
    .bind(display_name)
    .fetch_one(conn)
    .await?;
    Ok((user, true))
}

async fn issue_session(
    conn: &mut PgConnection,
    user: &User,
    token: &str,
) -> Result<(i64, DateTime<Utc>)> {
    let session = sqlx::query_as(
        "INSERT INTO sessions(tenant_id,user_id,token_digest,expires_at)
        VALUES ($1,$2,$3,clock_timestamp()+interval '720 hours') RETURNING id,expires_at",
    )
    .bind(&user.tenant_id)
    .bind(user.id)
    .bind(Sha256::digest(token).as_slice())
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE sessions SET revoked_at=statement_timestamp()
        WHERE tenant_id=$1 AND user_id=$2 AND id IN (
            SELECT id FROM sessions WHERE tenant_id=$1 AND user_id=$2 AND revoked_at IS NULL
            AND expires_at>statement_timestamp() ORDER BY id DESC OFFSET 10)",
    )
    .bind(&user.tenant_id)
    .bind(user.id)
    .execute(conn)
    .await?;
    Ok(session)
}

pub async fn authenticate(
    pool: &PgPool,
    app_id: &str,
    token: &str,
    request_id: &str,
) -> Result<Option<Actor>> {
    if token.is_empty() || token.len() > 512 {
        return Ok(None);
    }
    let row: Option<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT a.id, a.tenant_id, a.display_name, s.id FROM sessions s
         JOIN accounts a ON (s.tenant_id,s.user_id)=(a.tenant_id,a.id)
         JOIN tenants t ON t.tenant_id=a.tenant_id
         WHERE s.token_digest=$1 AND s.revoked_at IS NULL AND s.expires_at>statement_timestamp()
         AND a.active AND t.active AND a.app_id=$2",
    )
    .bind(Sha256::digest(token).as_slice())
    .bind(app_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id, tenant_id, display_name, session_id)| Actor {
        user: User {
            id,
            tenant_id,
            display_name,
        },
        session_id,
        request_id: request_id.to_owned(),
    }))
}

pub async fn logout(pool: &PgPool, app_id: &str, token: &str, request_id: String) -> Result<()> {
    // A suspended account cannot authenticate, but must still be able to revoke
    // its own session. Only the transaction that revoked it writes the audit.
    let mut tx = db::write(pool).await?;
    BusinessChainExecutor::start(Sha256::digest(token))
        .run(async |digest| {
            let owner: Option<(i64, i64, String, String)> = sqlx::query_as(
                "UPDATE sessions s SET revoked_at=clock_timestamp() FROM accounts a
                 WHERE (s.tenant_id,s.user_id)=(a.tenant_id,a.id)
                   AND a.app_id=$1 AND s.token_digest=$2 AND s.revoked_at IS NULL
                   AND s.expires_at>clock_timestamp()
                 RETURNING s.id,a.id,a.tenant_id,a.display_name",
            )
            .bind(app_id)
            .bind(digest.as_slice())
            .fetch_optional(&mut *tx)
            .await?;
            Ok(owner)
        })
        .await?
        .run(async |owner| {
            if let Some((session_id, id, tenant_id, display_name)) = owner {
                let actor = Actor {
                    session_id,
                    request_id,
                    user: User {
                        id,
                        tenant_id,
                        display_name,
                    },
                };
                db::audit(&mut tx, &actor, "AUTH_LOGOUT", id, json!({})).await?;
            }
            Ok(())
        })
        .await?;
    tx.commit().await?;
    Ok(())
}

impl Actor {
    /// Recheck after waiting for the business lock. Hold the session until commit
    /// so that logout and a write have an unambiguous order.
    pub async fn authorize_write(&self, conn: &mut PgConnection) -> Result<()> {
        authorization_lock(conn, &self.user.tenant_id).await?;
        sqlx::query(
            "SELECT s.id FROM sessions s
            JOIN accounts a ON (a.tenant_id,a.id)=(s.tenant_id,s.user_id)
            JOIN tenants t ON t.tenant_id=s.tenant_id
            WHERE s.tenant_id=$1 AND s.user_id=$2 AND s.id=$3 AND a.active AND t.active
              AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp() FOR SHARE OF s",
        )
        .bind(&self.user.tenant_id)
        .bind(self.user.id)
        .bind(self.session_id)
        .fetch_optional(conn)
        .await?
        .ok_or(Error::Unauthorized("Authentication is required"))?;
        Ok(())
    }
}

pub async fn nickname(pool: &PgPool, actor: Actor, name: String) -> Result<User> {
    let mut tx = db::write(pool).await?;
    let user = BusinessChainExecutor::start(name)
        .handle(|name| {
            if name.trim().is_empty() || name.encode_utf16().count() > 120 || name.contains('\0') {
                return Err(Error::Invalid);
            }
            Ok(name.trim().to_string())
        })?
        .run(async |name| {
            actor.authorize_write(&mut tx).await?;
            let previous: String = sqlx::query_scalar(
                "SELECT display_name FROM accounts
                WHERE tenant_id=$1 AND id=$2 AND active FOR UPDATE",
            )
            .bind(&actor.user.tenant_id)
            .bind(actor.user.id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Unauthorized("The account is not available"))?;
            Ok((previous != name, name))
        })
        .await?
        .run(async |(changed, name)| {
            if changed {
                sqlx::query("UPDATE accounts SET display_name=$3 WHERE tenant_id=$1 AND id=$2")
                    .bind(&actor.user.tenant_id)
                    .bind(actor.user.id)
                    .bind(&name)
                    .execute(&mut *tx)
                    .await?;
            }
            Ok((changed, name))
        })
        .await?
        .run(async |(changed, name)| {
            if changed {
                db::audit(
                    &mut tx,
                    &actor,
                    "USER_NICKNAME_UPDATED",
                    actor.user.id,
                    json!({}),
                )
                .await?;
            }
            Ok(name)
        })
        .await?
        .finish(|display_name| User {
            display_name,
            ..actor.user
        });
    tx.commit().await?;
    Ok(user)
}

// Serialize grants/revocation with login and ledger writes without giving API
// identities UPDATE privilege on tenant state. A fresh statement follows the wait.
async fn authorization_lock(conn: &mut PgConnection, tenant: &str) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1,42))")
        .bind(tenant)
        .execute(conn)
        .await?;
    Ok(())
}
