use super::*;
use axum::{Json, Router, http::StatusCode, routing::post};
use base64::{Engine, engine::general_purpose::STANDARD};
use tokio::sync::{mpsc, oneshot};

pub(super) fn upload(
    app: &Server,
    token: &str,
    key: &str,
    hint: &str,
    oversize: bool,
) -> RequestBuilder {
    let mut bytes=STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=").unwrap();
    if oversize {
        bytes[16..20].copy_from_slice(&10000_u32.to_be_bytes());
        bytes[20..24].copy_from_slice(&6000_u32.to_be_bytes());
    }
    let mut data=b"--file\r\nContent-Disposition: form-data; name=\"image\"; filename=\"../../bad.png\"\r\nContent-Type: image/png\r\n\r\n".to_vec();
    data.extend(bytes);
    data.extend(format!("\r\n--file\r\nContent-Disposition: form-data; name=\"recognitionHint\"\r\n\r\n{hint}\r\n--file--\r\n").as_bytes());
    app.client
        .post(format!("{}/ocr/tasks", app.base))
        .bearer_auth(token)
        .header("Idempotency-Key", key)
        .header("Content-Type", "multipart/form-data; boundary=file")
        .body(data)
}
fn images() -> usize {
    std::fs::read_dir(env::var("DEMETER_OCR_ROOT").unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|s| s == "image"))
        .count()
}
#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn compensation_and_cleanup_race() {
    let app = Server::new().await;
    let t = app.token("storage").await;
    let initial = images();
    assert_eq!(
        send(upload(&app, &t, "bad", "", true), 400).await["detail"],
        "识别图片尺寸超过允许范围"
    );
    sqlx::query("ALTER TABLE audit_events ADD CONSTRAINT inject_ocr CHECK (request_id <> 'fail-ocr') NOT VALID").execute(&app.db).await.unwrap();
    send(
        upload(&app, &t, "one", "", false).header("X-Request-Id", "fail-ocr"),
        409,
    )
    .await;
    assert_eq!(images(), initial);
    let (a, b) = tokio::join!(
        send(upload(&app, &t, "one", "", false), 202),
        send(upload(&app, &t, "one", "", false), 202)
    );
    assert_eq!(a, b);
    assert_eq!(a["originalFilename"], "bad.png");
    assert_eq!(images(), initial + 1);
    let id = a["id"].as_str().unwrap();
    sqlx::query("UPDATE ocr_tasks SET status='failed',completed_at=now(),cleanup_started_at=now() WHERE public_id=$1").bind(id).execute(&app.db).await.unwrap();
    let mut lock = app.db.begin().await.unwrap();
    sqlx::query("SELECT FROM ocr_tasks WHERE public_id=$1 FOR UPDATE")
        .bind(id)
        .execute(&mut *lock)
        .await
        .unwrap();
    let retry = tokio::spawn(
        app.post(&t, &format!("/ocr/tasks/{id}/retry"), "retry", &json!({}))
            .send(),
    );
    wait_for_blocked(&app.db, 1).await;
    lock.commit().await.unwrap();
    assert_eq!(
        read(retry.await.unwrap().unwrap(), 400).await["detail"],
        "The OCR source image retention period has expired"
    );
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM ocr_retries WHERE task_id=(SELECT id FROM ocr_tasks WHERE public_id=$1)").bind(id).fetch_one(&app.db).await.unwrap();
    assert_eq!(n, 0);
}

pub(super) struct Process(pub Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn worker(port: u16) -> Process {
    let management = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_demeter"))
        .env_clear()
        .env(
            "DEMETER_DATABASE_URL",
            env::var("DEMETER_TEST_WORKER").unwrap(),
        )
        .env("DEMETER_OCR_ROOT", env::var("DEMETER_OCR_ROOT").unwrap())
        .env("DEMETER_MANAGEMENT", management.to_string())
        .env("DEMETER_ENV", "development")
        .env("DEMETER_ROLE", "worker")
        .env("DEMETER_OCR_PROVIDER", "local")
        .env("DEMETER_TEST_PORT", port.to_string())
        .env("TOKIO_WORKER_THREADS", "2")
        .spawn()
        .unwrap();
    Process(child)
}

type Calls = mpsc::Receiver<(Value, oneshot::Sender<(StatusCode, Json<Value>)>)>;
async fn next(rx: &mut Calls) -> (Value, oneshot::Sender<(StatusCode, Json<Value>)>) {
    timeout(Duration::from_secs(6), rx.recv())
        .await
        .unwrap()
        .unwrap()
}
async fn wait_status(app: &Server, token: &str, id: &str, status: &str) -> Value {
    timeout(Duration::from_secs(4), async {
        loop {
            let t = send(app.get(token, &format!("/ocr/tasks/{id}")), 200).await;
            if t["status"] == status {
                return t;
            }
            sleep(Duration::from_millis(80)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn workers_skip_locks_fence_late_results_and_isolate_memory() {
    let app = Server::new().await;
    let worker_db = PgPool::connect_with(options("DEMETER_TEST_WORKER", "sandbox_worker"))
        .await
        .unwrap();
    for sql in [
        "SELECT * FROM sessions",
        "SELECT * FROM payments",
        "UPDATE bills SET version=0",
        "SELECT * FROM accounts",
    ] {
        assert!(sqlx::query(sql).execute(&worker_db).await.is_err());
    }
    let a = app.token("worker-a").await;
    let b = app.token("worker-b").await;
    app.create(&a, "only-a").await;
    let first = send(upload(&app, &a, "same", "private-a", false), 202).await;
    let second = send(upload(&app, &b, "same", "private-b", false), 202).await;
    let x = first["id"].as_str().unwrap();
    let y = second["id"].as_str().unwrap();
    assert_ne!(x, y);
    let mut blocker = app.db.begin().await.unwrap();
    sqlx::query("SELECT FROM ocr_tasks WHERE public_id=$1 FOR UPDATE")
        .bind(x)
        .execute(&mut *blocker)
        .await
        .unwrap();
    let (tx, mut rx) = mpsc::channel(8);
    let router = Router::new().route(
        "/compatible-mode/v1/chat/completions",
        post(move |Json(value): Json<Value>| {
            let tx = tx.clone();
            async move {
                let (reply, response) = oneshot::channel::<(StatusCode, Json<Value>)>();
                tx.send((value, reply)).await.unwrap();
                response.await.unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let _one = worker(port);
    let _two = worker(port);
    let (body, call) = next(&mut rx).await;
    let memory = body["messages"][1]["content"][0]["text"].as_str().unwrap();
    assert!(
        memory.contains("private-b")
            && !memory.contains("private-a")
            && !memory.contains("测试车队")
    );
    assert!(
        timeout(Duration::from_millis(300), rx.recv())
            .await
            .is_err()
    );
    blocker.commit().await.unwrap();
    let (body, late) = next(&mut rx).await;
    assert!(body.to_string().contains("private-a") && !body.to_string().contains("private-b"));
    call.send((
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error":"must never persist"})),
    ))
    .unwrap();
    assert_eq!(
        wait_status(&app, &b, y, "retrying").await["errorCode"],
        "OCR_PROVIDER_RETRYABLE"
    );
    let backoff:bool=sqlx::query_scalar("SELECT next_attempt_at-updated_at>=interval '30 seconds' FROM ocr_tasks WHERE public_id=$1").bind(y).fetch_one(&app.db).await.unwrap();
    assert!(backoff);
    sqlx::query("UPDATE ocr_tasks SET lease_until=now()-interval '1 second' WHERE public_id=$1")
        .bind(x)
        .execute(&app.db)
        .await
        .unwrap();
    let (_, current) = next(&mut rx).await;
    let success = |id: &str| {
        (
            StatusCode::OK,
            Json(
                json!({"id":id,"choices":[{"message":{"content":include_str!("../candidates.json")}}]}),
            ),
        )
    };
    current.send(success("current")).unwrap();
    let done = wait_status(&app, &a, x, "succeeded").await;
    assert_eq!(done["providerRequestId"], "current");
    assert_eq!(done["attemptCount"], 2);
    late.send(success("stale")).unwrap();
    sqlx::query("UPDATE ocr_tasks SET status='processing',attempt_count=max_attempts,lease_until=now()-interval '1 second' WHERE public_id=$1").bind(y).execute(&app.db).await.unwrap();
    assert_eq!(
        wait_status(&app, &b, y, "failed").await["errorCode"],
        "OCR_ATTEMPTS_EXHAUSTED"
    );
    assert_eq!(wait_status(&app, &a, x, "succeeded").await, done);
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE request_id=$1 AND action='OCR_TASK_SUCCEEDED'",
    )
    .bind(x)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(n, 1);
    server.abort();
}
