mod admin;
mod billing;
mod chain;
mod config;
mod db;
mod error;
mod http_v1;
mod identity;
mod maintenance;
mod ocr;

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::net::SocketAddr;
use tokio::net::TcpListener;

use config::{Kind, Role};
use ocr::storage::Storage;

#[derive(Clone)]
struct Health {
    pool: PgPool,
    storage: Storage,
    kind: Kind,
}
async fn readiness(State(state): State<Health>) -> (StatusCode, Json<Value>) {
    if db::ready(&state.pool, state.kind).await.is_ok() && state.storage.probe().is_ok() {
        (StatusCode::OK, Json(json!({"status":"UP"})))
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status":"DOWN"})),
        )
    }
}

#[tokio::main]
async fn main() -> Result<(), &'static str> {
    let cfg = config::Config::load()?;
    let kind = cfg.role.kind();
    let storage = Storage::open(cfg.root).map_err(|_| "OCR volume unavailable or not private")?;
    let pool = db::connect(cfg.database, kind)
        .await
        .map_err(|_| "database unreachable, incompatible schema or unsafe runtime privileges")?;
    let management = Router::new()
        .route("/health", get(async || Json(json!({"status":"UP"}))))
        .route("/ready", get(readiness))
        .layer(axum::middleware::from_fn_with_state(cfg.probe_key, protect))
        .with_state(Health {
            pool: pool.clone(),
            storage: storage.clone(),
            kind,
        });
    let ops = TcpListener::bind(cfg.management)
        .await
        .map_err(|_| "management bind failed")?;
    let run = async move {
        match cfg.role {
            Role::Api(exchange) => {
                let api = TcpListener::bind(cfg.bind)
                    .await
                    .map_err(|_| "API bind failed")?;
                let service = http_v1::router(pool, exchange, storage);
                axum::serve(
                    api,
                    service.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .await
                .map_err(|_| "API stopped")
            }
            Role::Admin(grant) => {
                let api = TcpListener::bind(cfg.bind)
                    .await
                    .map_err(|_| "admin bind failed")?;
                let service = admin::router(pool, storage, grant);
                axum::serve(
                    api,
                    service.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .await
                .map_err(|_| "admin stopped")
            }
            Role::Maintenance => {
                maintenance::run(&pool, &storage).await;
                Err("maintenance stopped")
            }
            Role::Worker(provider) => {
                ocr::worker::run(&pool, &storage, &provider).await;
                Err("worker stopped")
            }
        }
    };
    tokio::select! {
        result=run=>result,
        _=axum::serve(ops,management)=>Err("management stopped"),
        _=tokio::signal::ctrl_c()=>Ok(()),
    }
}

async fn protect(
    State(key): State<Option<[u8; 32]>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    use subtle::ConstantTimeEq;
    if let Some(key) = key {
        let supplied = request
            .headers()
            .get("authorization")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .unwrap_or_default();
        if !bool::from(key.ct_eq(&admin::digest(supplied))) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
    }
    next.run(request).await
}
