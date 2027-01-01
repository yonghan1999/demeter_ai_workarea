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
mod probe;

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{net::SocketAddr, path::Path, sync::Arc};
use tokio::{net::TcpListener, task::JoinSet};

use config::{Kind, Role, Service};
use ocr::{provider::Qwen, storage::Storage};

struct Health {
    pool: PgPool,
    storage: Storage,
    kind: Kind,
}

type Checks = Arc<[Health]>;

async fn readiness(State(checks): State<Checks>) -> (StatusCode, Json<Value>) {
    health(ready(&checks, false).await)
}
async fn ocr_readiness(State(checks): State<Checks>) -> (StatusCode, Json<Value>) {
    health(ready(&checks, true).await)
}
async fn ready(checks: &[Health], ocr: bool) -> bool {
    for check in checks {
        let requires_volume = ocr || matches!(check.kind, Kind::Worker | Kind::Maintenance);
        if db::ready(&check.pool, check.kind).await.is_err()
            || (requires_volume && check.storage.probe().is_err())
        {
            return false;
        }
    }
    !checks.is_empty()
}
fn health(ready: bool) -> (StatusCode, Json<Value>) {
    if ready {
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
    let mut args = std::env::args_os().skip(1);
    if let Some(command) = args.next() {
        if command == "probe" && args.next().is_none() {
            return probe::run().await;
        }
        return Err("unexpected arguments");
    }
    let cfg = config::Config::load()?;
    let single = cfg.services.len() > 1;
    let ops = TcpListener::bind(cfg.management)
        .await
        .map_err(|_| "management bind failed")?;
    // Validate every role and reserve every port before any request or job can run.
    let mut checks = vec![];
    let mut tasks = vec![];
    // Share the existing worker client only in a live single-process deployment.
    let assistant = cfg.services.iter().find_map(|service| match &service.role {
        Role::Worker(client) if single && cfg.jobs_enabled => Some(client.clone()),
        _ => None,
    });
    for service in cfg.services {
        let (check, task) = prepare(service, &cfg.root, single, assistant.clone()).await?;
        if cfg.jobs_enabled || matches!(task, Task::Http(..)) {
            tasks.push(task);
        }
        checks.push(check);
    }
    let management = Router::new()
        .route("/health", get(async || Json(json!({"status":"UP"}))))
        .route("/ready", get(readiness))
        .route("/ready/ocr", get(ocr_readiness))
        .layer(axum::middleware::from_fn_with_state(cfg.probe_key, protect))
        .with_state(Checks::from(checks));
    let mut running = JoinSet::new();
    for task in tasks {
        running.spawn(task.run());
    }
    tokio::select! {
        result=running.join_next()=>Err(match result {
            Some(Ok(reason)) => reason,
            _ => "application task failed",
        }),
        _=axum::serve(ops,management)=>Err("management stopped"),
        _=tokio::signal::ctrl_c()=>Ok(()),
    }
}

enum Task {
    Http(TcpListener, Router),
    Maintenance(PgPool, Storage),
    Worker(PgPool, Storage, Arc<Qwen>),
}

impl Task {
    async fn run(self) -> &'static str {
        match self {
            Self::Http(listener, router) => {
                let service = router.into_make_service_with_connect_info::<SocketAddr>();
                let _ = axum::serve(listener, service).await;
                "HTTP service stopped"
            }
            Self::Maintenance(pool, storage) => {
                maintenance::run(&pool, &storage).await;
                "maintenance stopped"
            }
            Self::Worker(pool, storage, provider) => {
                ocr::worker::run(&pool, &storage, provider.as_ref()).await;
                "worker stopped"
            }
        }
    }
}

async fn prepare(
    service: Service,
    root: &Path,
    single: bool,
    assistant: Option<Arc<Qwen>>,
) -> Result<(Health, Task), &'static str> {
    let kind = service.role.kind();
    let pool = db::connect(service.database, kind, single)
        .await
        .map_err(|_| "database unreachable, incompatible schema or unsafe runtime privileges")?;
    let id: String = sqlx::query_scalar("SELECT volume_id::text FROM ocr_volume")
        .fetch_one(&pool)
        .await
        .map_err(|_| "OCR volume not registered")?;
    let storage = Storage::open(
        root.to_owned(),
        id.parse().map_err(|_| "invalid OCR volume registration")?,
    )
    .map_err(|_| "OCR volume missing, mismatched or not private")?;
    let check = Health {
        pool: pool.clone(),
        storage: storage.clone(),
        kind,
    };
    let task = match service.role {
        Role::Api(bind, exchange) => Task::Http(
            TcpListener::bind(bind)
                .await
                .map_err(|_| "API bind failed")?,
            http_v1::router(pool, exchange, storage, assistant),
        ),
        Role::Admin(bind, grant) => Task::Http(
            TcpListener::bind(bind)
                .await
                .map_err(|_| "admin bind failed")?,
            admin::router(pool, storage, grant),
        ),
        Role::Maintenance => Task::Maintenance(pool, storage),
        Role::Worker(provider) => Task::Worker(pool, storage, provider),
    };
    Ok((check, task))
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
