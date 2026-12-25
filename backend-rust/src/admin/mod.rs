mod command;
mod pages;

use crate::{
    chain::BusinessChainExecutor as Chain,
    error::{Error, Result},
    http_v1::limit::{Limits, Subject},
    identity,
    ocr::storage::Storage,
};
use askama::Template;
use axum::{
    Router,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{net::SocketAddr, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;

const SESSION: &str = "DEMETER_ADMIN_SESSION";
const LOGIN: &str = "DEMETER_ADMIN_LOGIN";

pub fn digest(s: &str) -> [u8; 32] {
    Sha256::digest(s).into()
}

pub struct Grant {
    pub key: [u8; 32],
    binding: [u8; 32],
    scope: Option<String>,
    operate: bool,
    secure: bool,
}
impl Grant {
    pub fn load(
        get: impl Fn(&str) -> Option<String>,
        secure: bool,
    ) -> std::result::Result<Self, &'static str> {
        let key = digest(
            &get("DEMETER_ADMIN_ACCESS_TOKEN")
                .filter(|s| s.len() >= 32 && s.bytes().all(|c| c.is_ascii_graphic()))
                .ok_or("missing administrator credential")?,
        );
        let operate = match get("DEMETER_ADMIN_ACCESS").as_deref() {
            Some("operate") => true,
            Some("read") => false,
            _ => return Err("explicit admin access required"),
        };
        let scope = match get("DEMETER_ADMIN_SCOPE") {
            Some(t) if t == "*" => None,
            Some(t) if !t.trim().is_empty() && t.chars().count() <= 64 => Some(t),
            _ => return Err("explicit administrator tenant scope required"),
        };
        let binding = Sha256::new()
            .chain_update(key)
            .chain_update([u8::from(operate)])
            .chain_update(scope.as_deref().unwrap_or("*"))
            .finalize()
            .into();
        Ok(Self {
            key,
            binding,
            scope,
            operate,
            secure,
        })
    }
}

struct App {
    pool: PgPool,
    storage: Storage,
    grant: Grant,
    limit: Limits,
}
type Params = Vec<(String, String)>;
fn param<'a>(p: &'a Params, k: &str) -> &'a str {
    p.iter()
        .find(|(name, _)| name == k)
        .map_or("", |(_, v)| v.trim())
}
fn parse(raw: &[u8]) -> Result<Params> {
    let mut params = Vec::new();
    for (k, v) in form_urlencoded::parse(raw) {
        if params.len() >= 110
            || k.contains('\0')
            || v.contains('\0')
            || (k != "billIds" && params.iter().any(|(name, _): &(String, String)| name == &k))
        {
            return Err(Error::Invalid);
        }
        params.push((k.into_owned(), v.into_owned()))
    }
    Ok(params)
}

pub fn router(pool: PgPool, storage: Storage, grant: Grant) -> Router {
    Router::new().fallback(dispatch).with_state(Arc::new(App {
        pool,
        storage,
        grant,
        limit: Limits::default(),
    }))
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers
        .get_all("cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(';'))
        .filter_map(|p| p.trim().split_once('='))
        .filter(|(k, _)| *k == name);
    let v = values.next()?.1;
    (values.next().is_none()
        && v.len() == 43
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)))
    .then_some(v)
}
fn set_cookie(res: &mut Response, name: &str, value: &str, age: u64, secure: bool) {
    let flag = if secure { "; Secure" } else { "" };
    let header =
        format!("{name}={value}; Path=/admin; HttpOnly; SameSite=Lax; Max-Age={age}{flag}");
    res.headers_mut()
        .append("set-cookie", header.parse().unwrap());
}
fn csrf(session: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest(&format!("csrf:{session}")))
}
fn check_csrf(params: &Params, session: &str) -> bool {
    !session.is_empty()
        && bool::from(
            csrf(session)
                .as_bytes()
                .ct_eq(param(params, "_csrf").as_bytes()),
        )
}

async fn dispatch(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let rid = uuid::Uuid::new_v4().to_string();
    let mut res = match handle(&app, peer, req, &rid).await {
        Ok(res) => res,
        Err(Error::Limited(n)) => (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", n.to_string())],
            "操作频繁，请稍后重试",
        )
            .into_response(),
        Err(Error::Unauthorized(_)) => StatusCode::FORBIDDEN.into_response(),
        Err(Error::NotFound(_)) => (StatusCode::NOT_FOUND, "记录不存在或不可访问").into_response(),
        Err(Error::Conflict(_) | Error::Contention | Error::DataConflict) => {
            (StatusCode::CONFLICT, "状态或命令冲突，请刷新后核对").into_response()
        }
        Err(Error::Internal | Error::Timeout) => {
            (StatusCode::SERVICE_UNAVAILABLE, "服务暂时不可用").into_response()
        }
        Err(_) => (StatusCode::BAD_REQUEST, "请检查输入、操作原因和幂等键").into_response(),
    };
    for (k, v) in [
        ("x-request-id", rid.as_str()),
        ("cache-control", "no-store"),
        ("pragma", "no-cache"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("x-frame-options", "DENY"),
        (
            "content-security-policy",
            "default-src 'none'; style-src 'self'; script-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
        ),
    ] {
        res.headers_mut().insert(k, v.parse().unwrap());
    }
    eprintln!(
        "request_id={rid} role=admin status={}",
        res.status().as_u16()
    );
    res
}

fn denied() -> Error {
    Error::Unauthorized("admin access denied")
}
fn missing() -> Error {
    Error::NotFound("not found".into())
}

async fn handle(app: &App, peer: SocketAddr, req: Request, rid: &str) -> Result<Response> {
    let post = req.method() == Method::POST;
    if !post && req.method() != Method::GET {
        return Ok(StatusCode::METHOD_NOT_ALLOWED.into_response());
    }
    let (parts, body) = req.into_parts();
    let path = parts.uri.path();
    if !post {
        match path {
            "/admin/admin.css" => {
                return Ok((
                    [("content-type", "text/css; charset=utf-8")],
                    include_str!("../../templates/admin.css"),
                )
                    .into_response());
            }
            "/admin/admin.js" => {
                return Ok((
                    [("content-type", "application/javascript")],
                    include_str!("../../templates/admin.js"),
                )
                    .into_response());
            }
            "/admin/login" => {
                let challenge = identity::random_string::<32>()?;
                let mut res = html(pages::Login {
                    csrf: csrf(&challenge),
                    error: parts.uri.query() == Some("error"),
                })?;
                set_cookie(&mut res, LOGIN, &challenge, 600, app.grant.secure);
                return Ok(res);
            }
            _ => {}
        }
    }
    if path != "/admin" && !path.starts_with("/admin/") {
        return Err(missing());
    }
    if post && path == "/admin/login" {
        app.limit.check(Subject::Login(peer.ip()))?
    }
    let fields = if post {
        if parts
            .headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            != Some("application/x-www-form-urlencoded")
        {
            return Err(Error::Invalid);
        }
        let bytes = tokio::time::timeout(
            Duration::from_secs(8),
            axum::body::to_bytes(body, 32 * 1024),
        )
        .await
        .map_err(|_| Error::Invalid)?
        .map_err(|_| Error::Invalid)?;
        parse(&bytes)?
    } else {
        parse(parts.uri.query().unwrap_or_default().as_bytes())?
    };
    if post && path == "/admin/login" {
        let challenge = cookie(&parts.headers, LOGIN).ok_or_else(denied)?;
        if !check_csrf(&fields, challenge) {
            return Err(denied());
        }
        return login(app, &fields).await;
    }
    let Some(session) = cookie(&parts.headers, SESSION) else {
        return Ok(Redirect::to("/admin/login").into_response());
    };
    let hash = digest(session);
    if post && !check_csrf(&fields, session) {
        return Err(denied());
    }
    if post && path == "/admin/logout" {
        sqlx::query("UPDATE admin_sessions SET revoked_at=clock_timestamp() WHERE token_digest=$1 AND grant_digest=$2 AND revoked_at IS NULL")
            .bind(hash.as_slice()).bind(app.grant.binding.as_slice()).execute(&app.pool).await?;
        let mut res = Redirect::to("/admin/login").into_response();
        set_cookie(&mut res, SESSION, "", 0, app.grant.secure);
        return Ok(res);
    }
    if post {
        if !app.grant.operate {
            return Err(denied());
        }
        let target = command::execute(app, path, &fields, &hash, rid).await?;
        return Ok(Redirect::to(target).into_response());
    }
    let active = sqlx::query(ACTIVE)
        .bind(hash.as_slice())
        .bind(app.grant.binding.as_slice())
        .fetch_optional(&app.pool)
        .await?;
    if active.is_none() {
        return Ok(Redirect::to("/admin/login").into_response());
    }
    Chain::start(())
        .run(async |()| pages::page(app, path, &fields, csrf(session)).await)
        .await?
        .finish(html)
}
const ACTIVE: &str = "SELECT 1 FROM admin_sessions WHERE token_digest=$1 AND grant_digest=$2 AND revoked_at IS NULL AND expires_at>clock_timestamp()";

async fn login(app: &App, fields: &Params) -> Result<Response> {
    if !bool::from(app.grant.key.ct_eq(&digest(param(fields, "accessToken")))) {
        return Ok(Redirect::to("/admin/login?error").into_response());
    }
    let token=Chain::start(identity::random_string::<32>()?).run(async |token|{
        sqlx::query("INSERT INTO admin_sessions(token_digest,grant_digest,expires_at) VALUES($1,$2,clock_timestamp()+interval '2 hours')")
            .bind(digest(&token).as_slice()).bind(app.grant.binding.as_slice()).execute(&app.pool).await?;
        Ok(token)
    }).await?.into_inner();
    let mut res = Redirect::to("/admin").into_response();
    set_cookie(&mut res, SESSION, &token, 7200, app.grant.secure);
    set_cookie(&mut res, LOGIN, "", 0, app.grant.secure);
    Ok(res)
}

fn html(page: impl Template) -> Result<Response> {
    Ok(Html(page.render().map_err(|_| Error::Internal)?).into_response())
}
