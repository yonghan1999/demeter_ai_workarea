mod billing;
mod chain;
mod config;
mod db;
mod error;
mod http_v1;
mod identity;

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::net::SocketAddr;
use tokio::net::TcpListener;

async fn readiness(State(pool): State<PgPool>) -> (StatusCode, Json<Value>) {
    if db::ready(&pool).await.is_ok() {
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
    let pool = db::connect(cfg.database)
        .await
        .map_err(|_| "database unreachable, incompatible schema or unsafe runtime privileges")?;
    let service = http_v1::router(pool.clone(), cfg.exchange);
    let management = Router::new()
        .route("/health", get(async || Json(json!({"status":"UP"}))))
        .route("/ready", get(readiness))
        .with_state(pool);
    let api = TcpListener::bind(cfg.bind)
        .await
        .map_err(|_| "API bind failed")?;
    let ops = TcpListener::bind(cfg.management)
        .await
        .map_err(|_| "management bind failed")?;
    eprintln!("api={} management={}", cfg.bind, cfg.management);
    tokio::select! {
        _=axum::serve(api,service.into_make_service_with_connect_info::<SocketAddr>())=>Err("API stopped"),
        _=axum::serve(ops,management)=>Err("management stopped"),
        _=tokio::signal::ctrl_c()=>Ok(()),
    }
}
