mod bills;
mod input;
pub(crate) mod limit;
mod ocr;
mod output;
mod problem;

use crate::{
    billing::{self, Command},
    chain::BusinessChainExecutor,
    error::{Error, Result},
    identity::{self, Actor, wechat::Exchange},
    ocr::{provider::Qwen, storage::Storage},
};
use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{ConnectInfo, MatchedPath, Path, Request, State, rejection::PathRejection},
    http::Method,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use limit::{Limits, Subject};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{net::SocketAddr, sync::Arc, time::Instant};

const MAX_BODY: usize = 64 * 1024;
const LOGIN: &str = "/api/v1/auth/wechat/login";
const LOGOUT: &str = "/api/v1/auth/logout";

#[derive(Clone)]
struct App {
    pool: PgPool,
    storage: Storage,
    uploads: Arc<tokio::sync::Semaphore>,
    assistant: Option<Arc<Qwen>>,
    suggestions: Arc<tokio::sync::Semaphore>,
    exchange: Arc<Exchange>,
    limits: Arc<Limits>,
}

#[derive(Clone)]
struct Trace(String);

pub fn router(
    pool: PgPool,
    exchange: Exchange,
    storage: Storage,
    assistant: Option<Arc<Qwen>>,
) -> Router {
    let state = App {
        pool,
        storage,
        uploads: Arc::new(tokio::sync::Semaphore::new(4)),
        assistant,
        suggestions: Arc::new(tokio::sync::Semaphore::new(2)),
        exchange: Arc::new(exchange),
        limits: Arc::default(),
    };
    Router::new()
        .route("/api/v1/ocr/tasks", get(ocr::list).post(ocr::create))
        .route("/api/v1/ocr/tasks/{id}", get(ocr::get))
        .route("/api/v1/ocr/tasks/{id}/image", get(ocr::original))
        .route("/api/v1/ocr/tasks/{id}/retry", post(ocr::retry))
        .layer(axum::extract::DefaultBodyLimit::max(11 * 1024 * 1024))
        .route("/api/v1/ocr/tasks/{id}/assist", post(ocr::assist))
        .route(LOGIN, post(login))
        .route(LOGOUT, post(logout))
        .route("/api/v1/users/me", get(profile))
        .route("/api/v1/bills", get(list).post(create))
        .route(
            "/api/v1/bills/{id}",
            get(detail).put(update).delete(bills::delete),
        )
        .route(
            "/api/v1/users/me/nickname",
            axum::routing::put(bills::nickname),
        )
        .route("/api/v1/bills/batch-delete", post(bills::batch))
        .route("/api/v1/bills/{id}/restore", post(bills::restore))
        .route("/api/v1/bills/shipper-suggestions", get(bills::shippers))
        .route("/api/v1/bills/search-suggestions", get(bills::suggestions))
        .route("/api/v1/bills/resolve-shipper", post(bills::resolve))
        .route("/api/v1/bills/{billId}/payments", get(payments).post(pay))
        .route(
            "/api/v1/bills/{billId}/payments/{paymentId}/reversal",
            post(reverse),
        )
        .fallback(async || Error::NotFound("The requested resource does not exist".into()))
        .method_not_allowed_fallback(async |method: Method| Error::Method(method.to_string()))
        .layer(middleware::from_fn_with_state(state.clone(), boundary))
        .with_state(state)
}

async fn boundary(State(app): State<App>, req: Request, next: Next) -> Response {
    let start = Instant::now();
    let id = input::header(req.headers(), "x-request-id")
        .filter(|s| {
            (1..=64).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
        .map(str::to_owned)
        .unwrap_or_else(|| {
            identity::random_string::<18>().unwrap_or_else(|_| "unavailable".into())
        });
    let path = req.uri().path().to_string();
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map_or("unknown", |p| p.as_str())
        .to_owned();
    let may_have_body = req.headers().contains_key("transfer-encoding")
        || input::header(req.headers(), "content-length").is_some_and(|s| s != "0");
    let upload = req.method() == Method::POST && path == "/api/v1/ocr/tasks";
    let permit = upload.then(|| app.uploads.try_acquire());
    let prepared = if matches!(permit, Some(Err(_))) {
        Err(Error::Limited(1))
    } else {
        prepare(&app, req, &id, upload).await
    };
    let close = may_have_body && prepared.is_err();
    let mut res = match prepared {
        Ok(req) => next.run(req).await,
        Err(err) => err.into_response(),
    };
    if let Some(error) = res.extensions_mut().remove::<Error>() {
        res = problem::problem(error, &path, &id);
    }
    let headers = res.headers_mut();
    // An early HTTP/1 rejection can leave unread bytes. Prevent a client from
    // racing the transport shutdown by reusing that connection for a retry.
    if close {
        headers.insert("connection", "close".parse().unwrap());
    }
    headers.insert("x-request-id", id.parse().unwrap());
    for (name, value) in [
        ("cache-control", "no-store"),
        ("pragma", "no-cache"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        (
            "content-security-policy",
            "default-src 'none'; frame-ancestors 'none'",
        ),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=()",
        ),
        ("x-frame-options", "DENY"),
    ] {
        headers.insert(name, value.parse().unwrap());
    }
    eprintln!(
        "request_id={id} route={route} status={} elapsed_ms={}",
        res.status().as_u16(),
        start.elapsed().as_millis()
    );
    res
}

async fn prepare(app: &App, mut req: Request, id: &str, upload: bool) -> Result<Request> {
    let ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .ok_or(Error::Internal)?
        .0
        .ip();
    let login = req.method() == Method::POST && req.uri().path() == LOGIN;
    let logout = req.method() == Method::POST && req.uri().path() == LOGOUT;
    if login {
        app.limits.check(Subject::Login(ip))?;
    }
    let maximum = if upload { 11 * 1024 * 1024 } else { MAX_BODY };
    if input::header(req.headers(), "content-length")
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|n| n > maximum as u64)
    {
        return Err(Error::BodyLimit);
    }
    req.extensions_mut().insert(Trace(id.into()));
    if !login {
        if req.headers().get_all("authorization").iter().count() > 1 {
            return Err(Error::Unauthorized("Authentication is required"));
        }
        let token = bearer(&req);
        let actor = BusinessChainExecutor::start(())
            .run(async |()| {
                identity::authenticate(&app.pool, app.exchange.app_id(), token, id).await
            })
            .await?
            .handle(|actor| {
                let subject = match &actor {
                    Some(a) => Subject::Account(a.user.tenant_id.clone(), a.user.id),
                    None => Subject::Anonymous(ip),
                };
                app.limits.check(subject)?;
                Ok(actor)
            })?
            .into_inner();
        match actor {
            Some(actor) => {
                if upload {
                    app.limits
                        .check(Subject::Upload(actor.user.tenant_id.clone(), actor.user.id))?;
                } else if req.uri().path().starts_with("/api/v1/ocr/tasks/")
                    && req.uri().path().ends_with("/retry")
                {
                    app.limits
                        .check(Subject::Retry(actor.user.tenant_id.clone(), actor.user.id))?;
                }
                req.extensions_mut().insert(actor);
            }
            None if !logout => return Err(Error::Unauthorized("Authentication is required")),
            None if !req.headers().contains_key("authorization") => {
                return Err(Error::Missing("Authorization"));
            }
            None if token.is_empty() => {
                return Err(Error::Unauthorized("Bearer token is required"));
            }
            None => {}
        }
    }
    let (parts, body) = req.into_parts();
    let bytes = tokio::time::timeout(
        std::time::Duration::from_secs(if upload { 60 } else { 10 }),
        axum::body::to_bytes(body, maximum),
    )
    .await
    .map_err(|_| {
        if upload {
            Error::UploadTimeout
        } else {
            Error::Malformed
        }
    })?
    .map_err(|_| Error::BodyLimit)?;
    let req = Request::from_parts(parts, Body::from(bytes));
    if input::header(req.headers(), "accept").is_some_and(|v| {
        !v.split(',').any(|s| {
            let mime = s.split(';').next().unwrap_or("").trim();
            if req.uri().path().ends_with("/image") && mime.starts_with("image/") {
                return true;
            }
            [
                "*/*",
                "application/*",
                "application/json",
                "application/*+json",
            ]
            .iter()
            .any(|supported| mime.eq_ignore_ascii_case(supported))
        })
    }) {
        return Err(Error::NotAcceptable);
    }
    Ok(req)
}

async fn login(
    State(app): State<App>,
    Extension(trace): Extension<Trace>,
    req: Request,
) -> Result<Json<identity::Login>> {
    let data: input::Login = input::body(req).await?;
    identity::login(
        &app.pool,
        &app.exchange,
        trace.0,
        data.code.unwrap_or_default(),
        data.display_name,
    )
    .await
    .map(Json)
}

fn bearer(req: &Request) -> &str {
    input::header(req.headers(), "authorization")
        .and_then(|s| s.strip_prefix("Bearer "))
        .unwrap_or("")
        .trim()
}

async fn logout(
    State(app): State<App>,
    Extension(trace): Extension<Trace>,
    req: Request,
) -> Result<Json<Value>> {
    identity::logout(&app.pool, app.exchange.app_id(), bearer(&req), trace.0).await?;
    Ok(Json(json!({"ok":true})))
}

async fn profile(Extension(actor): Extension<Actor>) -> Json<identity::User> {
    BusinessChainExecutor::start(actor).finish(|actor| Json(actor.user))
}

async fn list(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    req: Request,
) -> Result<Json<Value>> {
    let (page, sort, filters) = input::page(req.uri(), false)?;
    let (rows, total) = billing::list_bills(&app.pool, &actor, page, sort, filters).await?;
    Ok(output::page(
        page,
        total,
        rows.iter().map(output::bill).collect::<Result<_>>()?,
    ))
}

type RouteId = std::result::Result<Path<String>, PathRejection>;

fn parse_id(path: RouteId, name: &str) -> Result<i64> {
    input::id(&path.map_err(|_| Error::Malformed)?.0, name)
}

async fn detail(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    path: RouteId,
) -> Result<Response> {
    let id = parse_id(path, "get.id")?;
    output::detail(&billing::get(&app.pool, &actor, id).await?)
}

async fn payments(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    path: RouteId,
    req: Request,
) -> Result<Json<Value>> {
    let bill = parse_id(path, "list.billId")?;
    let (page, _, _) = input::page(req.uri(), true)?;
    let (parent, rows, total) = billing::list_payments(&app.pool, &actor, bill, page).await?;
    Ok(output::page(
        page,
        total,
        rows.iter()
            .map(|p| output::payment(p, &parent))
            .collect::<Result<_>>()?,
    ))
}

async fn save(app: App, actor: Actor, key: String, command: Command) -> Result<Response> {
    let created = matches!(command, Command::Create(_) | Command::Pay { .. });
    output::outcome(
        billing::execute(&app.pool, &actor, &key, command).await?,
        created,
    )
}

async fn create(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    req: Request,
) -> Result<Response> {
    let key = input::key(req.headers(), "createBill")?;
    let fields = input::body::<input::Bill>(req).await?.normalize()?;
    save(app, actor, key, Command::Create(fields)).await
}

async fn update(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    path: RouteId,
    req: Request,
) -> Result<Response> {
    let bill = parse_id(path, "update.id")?;
    let key = input::key(req.headers(), "update")?;
    let version = input::version(req.headers())?;
    let fields = input::body::<input::Bill>(req).await?.normalize()?;
    save(
        app,
        actor,
        key,
        Command::Update {
            bill,
            version,
            fields,
        },
    )
    .await
}

async fn pay(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    path: RouteId,
    req: Request,
) -> Result<Response> {
    let bill = parse_id(path, "create.billId")?;
    let key = input::key(req.headers(), "create")?;
    let receipt = input::body::<input::Pay>(req).await?.normalize()?;
    save(app, actor, key, Command::Pay { bill, receipt }).await
}

async fn reverse(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    path: std::result::Result<Path<(String, String)>, PathRejection>,
    req: Request,
) -> Result<Response> {
    let Path((bill, payment)) = path.map_err(|_| Error::Malformed)?;
    let bill = input::id(&bill, "reverse.billId")?;
    let payment = input::id(&payment, "reverse.paymentId")?;
    let key = input::key(req.headers(), "reverse")?;
    let reason = input::body::<input::Reversal>(req).await?.reason()?;
    save(
        app,
        actor,
        key,
        Command::Reverse {
            bill,
            payment,
            reason,
        },
    )
    .await
}
