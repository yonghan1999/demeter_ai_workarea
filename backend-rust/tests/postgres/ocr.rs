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
#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn assist_is_tenant_scoped_and_only_returns_suggestions() {
    // The single process also starts maintenance. Keep the shared test cluster's job history intact.
    let mut held = PgPool::connect_with(options("DEMETER_TEST_OWNER", "sandbox_migrator"))
        .await
        .unwrap()
        .begin()
        .await
        .unwrap();
    for job in ["cleanup", "reconcile"] {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,73))")
            .bind(job)
            .execute(&mut *held)
            .await
            .unwrap();
    }
    let (tx, mut rx) = mpsc::channel(4);
    let router = Router::new().route(
        "/compatible-mode/v1/chat/completions",
        post(move |Json(value): Json<Value>| {
            let tx = tx.clone();
            async move {
                let content = match value["model"].as_str().unwrap() {
                    "qwen3-vl-plus" => include_str!("../candidates.json"),
                    "qwen3-asr-flash" => "起点和终点反了",
                    "qwen-plus" => r#"{"steps":[{"action":{"op":"swap","field":"from","other":"to"}}]}"#,
                    _ => panic!("unexpected model"),
                };
                tx.send(value).await.unwrap();
                Json(json!({"id":"synthetic","choices":[{"finish_reason":"stop","message":{"content":content}}]}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mock = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let app = Server::start(Some(port)).await;
    let a = app.token("assist-a").await;
    let b = app.token("assist-b").await;
    let task = send(upload(&app, &a, "assist", "original-only", false), 202).await;
    let id = task["id"].as_str().unwrap();
    let before = wait_status(&app, &a, id, "succeeded").await;
    assert_eq!(rx.recv().await.unwrap()["model"], "qwen3-vl-plus");
    let url = format!("{}/ocr/tasks/{id}/assist", app.base);
    let ask = |token: &str, body: Value| app.client.post(&url).bearer_auth(token).json(&body);
    let instruction = json!({"kind":"text","text":"起点和终点反了"});
    send(app.client.post(&url).json(&instruction), 401).await;
    send(ask(&b, instruction.clone()), 404).await;
    send(
        ask(
            &a,
            json!({"kind":"voice","audio":"https://invalid.example"}),
        ),
        400,
    )
    .await;
    assert!(rx.try_recv().is_err());
    let plan = send(ask(&a, instruction), 200).await;
    assert_eq!(plan["steps"][0]["action"]["op"], "swap");
    let sent = rx.recv().await.unwrap();
    assert_eq!(sent["messages"][1]["content"], "起点和终点反了");
    assert!(!sent.to_string().contains("original-only"));
    let mut bytes = vec![0; 1024];
    bytes[..3].copy_from_slice(b"ID3");
    let transcript = send(
        ask(&a, json!({"kind":"voice","audio":STANDARD.encode(bytes)})),
        200,
    )
    .await;
    assert_eq!(transcript, json!({"text":"起点和终点反了"}));
    let sent = rx.recv().await.unwrap();
    assert!(
        sent["messages"][0]["content"][0]["input_audio"]["data"]
            .as_str()
            .unwrap()
            .starts_with("data:audio/mpeg;base64,")
    );
    assert_eq!(
        send(app.get(&a, &format!("/ocr/tasks/{id}")), 200).await,
        before
    );
    mock.abort();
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
        !memory.contains("private-b")
            && body["messages"][1]["content"][1]["text"]
                .as_str()
                .unwrap()
                .ends_with("private-b")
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
    let (request, current) = next(&mut rx).await;
    assert!(
        request["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("rowBox")
    );
    let mut sample: Value = serde_json::from_str(include_str!("../candidates.json")).unwrap();
    sample["bills"][0]["rowBox"] = json!([31, 210, 934, 286]);
    sample["bills"][0]["rowBoxConfidence"] = json!(0.96);
    sample["bills"][1]["rowBox"] = json!([50, 288, 962, 356]);
    sample["bills"][1]["rowBoxConfidence"] = json!(0.45);
    let success = |id: &str| {
        (
            StatusCode::OK,
            Json(json!({"id":id,"choices":[{"message":{"content":sample.to_string()}}]})),
        )
    };
    current.send(success("current")).unwrap();
    let done = wait_status(&app, &a, x, "succeeded").await;
    assert_eq!(
        done["result"]["bills"][0]["rowBox"],
        sample["bills"][0]["rowBox"]
    );
    assert!(done["result"]["bills"][1].get("rowBox").is_none());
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
        "SELECT count(*) FROM audit_events WHERE request_id=$1 AND action='OCR_TASK_SUCCEEDED' AND details->>'task'=$1 AND details->>'billCount'='2'",
    )
    .bind(x)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(n, 1);
    server.abort();
}
#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn review_links_by_position_and_protects_originals() {
    let app = Server::new().await;
    let a = app.token("review-a").await;
    let b = app.token("review-b").await;
    let task = send(upload(&app, &a, "paper", "", false), 202).await;
    let id = task["id"].as_str().unwrap();
    let image = format!("/ocr/tasks/{id}/image");
    let detail = format!("/ocr/tasks/{id}?review=true");
    send(app.get(&b, &image), 404).await;
    send(app.get(&b, &detail), 404).await;
    send(app.get("expired", &image), 401).await;
    let pic = app
        .get(&a, &image)
        .header("Accept", "image/*")
        .send()
        .await
        .unwrap();
    assert_eq!(pic.headers()["content-type"], "image/png");
    assert_eq!(pic.headers()["cache-control"], "no-store");
    assert!(pic.bytes().await.unwrap().starts_with(b"\x89PNG"));
    sqlx::query(
        "UPDATE ocr_tasks SET status='succeeded', completed_at=now(),result=$2 WHERE public_id=$1",
    )
    .bind(id)
    .bind(json!({"bills":[{"status":"paid"},{"status":"partially_paid"}]}))
    .execute(&app.db)
    .await
    .unwrap();
    let first = app.create(&a, &format!("ocr-merge-{id}-2")).await;
    app.create(&b, &format!("ocr-merge-{id}-1")).await;
    let fresh = send(app.get(&a, &detail), 200).await;
    assert_eq!(fresh["result"]["bills"][0]["status"], "unpaid");
    assert_eq!(fresh["review"]["candidateCount"], 2);
    assert_eq!(
        fresh["review"]["booked"],
        json!([{"index":1,"billId":first,"deleted":false}])
    );
    assert_eq!(fresh["review"]["retained"], true);
    let extra = app.create(&a, &format!("ocr-merge-{id}-extra-row-1")).await;
    app.create(&a, &format!("ocr-merge-{id}-0")).await;
    app.create(&a, &format!("ocr-merge-{id}-3")).await;
    app.create(&a, &format!("ocr-merge-{id}-02")).await;
    app.create(&a, &format!("ocr-merge-{id}xextra-unrelated"))
        .await;
    app.create(&b, &format!("ocr-merge-{id}-extra-row-2")).await;
    let check = send(app.get(&a, &detail), 200).await;
    assert_eq!(
        check["review"]["booked"],
        json!([
            {"index":1,"billId":first,"deleted":false},
            {"manualId":"extra-row-1","billId":extra,"deleted":false}
        ])
    );
    let pay = send(
        app.payment(&a, first, &format!("ocr-payment-{id}-2"), "100"),
        201,
    )
    .await;
    let list = "/ocr/tasks?page=%200&size=1&size=7&status=SUCCEEDED&status=FAILED&review=true";
    let page = send(app.get(&a, list), 200).await;
    assert_eq!(page["size"], 1);
    assert!(page["content"][0].get("result").is_none());
    assert_eq!(page["content"][0]["review"]["candidateCount"], 2);
    assert_eq!(
        page["content"][0]["review"]["booked"][0]["payment"],
        "active"
    );
    let path = format!("/bills/{first}/payments/{}/reversal", pay["id"]);
    send(
        app.post(&a, &path, "review-reverse", &json!({"reason":"合成冲正"})),
        200,
    )
    .await;
    assert_eq!(
        send(app.get(&a, &detail), 200).await["review"]["booked"][0]["payment"],
        "reversed"
    );
    sqlx::query("UPDATE ocr_tasks SET digest=sha256('corrupt'::bytea) WHERE public_id=$1")
        .bind(id)
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(
        send(app.get(&a, &image), 503).await["code"],
        "OCR_STORAGE_UNAVAILABLE"
    );
    sqlx::query("UPDATE ocr_tasks SET completed_at=now()-interval '31 days',storage_deleted_at=now(),cleanup_started_at=now() WHERE public_id=$1")
      .bind(id).execute(&app.db).await.unwrap();
    send(app.get(&a, &image), 404).await;
    assert_eq!(
        send(app.get(&a, &detail), 200).await["review"]["retained"],
        false
    );
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn wrong_volume_blocks_storage_but_keeps_ledger_online() {
    let app = Server::new().await;
    let t = app.token("wrong-volume").await;
    let root = std::path::PathBuf::from(env::var("DEMETER_OCR_ROOT").unwrap());
    let marker = root.join(".demeter-volume");
    let original = std::fs::read(&marker).unwrap();
    let count = images();
    std::fs::write(&marker, format!("{}\n", uuid::Uuid::new_v4())).unwrap();
    let upload_status = upload(&app, &t, "no-volume", "", false)
        .send()
        .await
        .unwrap();
    let ledger = app.get(&t, "/bills").send().await.unwrap();
    let health = |path: &str| app.client.get(format!("{}{path}", app.management)).send();
    let ready = health("/ready").await.unwrap();
    let ocr = health("/ready/ocr").await.unwrap();
    let mut blocked = Vec::new();
    for role in ["api", "worker", "maintenance"] {
        let key = if role == "api" {
            "DEMETER_DATABASE_URL".to_owned()
        } else {
            format!("DEMETER_TEST_{}", role.to_uppercase())
        };
        let mut child = Command::new(env!("CARGO_BIN_EXE_demeter"));
        child
            .env_clear()
            .env("DEMETER_DATABASE_URL", env::var(key).unwrap())
            .env("DEMETER_OCR_ROOT", &root)
            .env("DEMETER_MANAGEMENT", "127.0.0.1:31917")
            .env("DEMETER_ENV", "development")
            .env("DEMETER_ROLE", role)
            .stderr(Stdio::piped());
        if role == "api" {
            child.env("DEMETER_WECHAT", "fake");
        } else if role == "worker" {
            child
                .env("DEMETER_OCR_PROVIDER", "local")
                .env("DEMETER_TEST_PORT", "31313");
        }
        let mut proc = Process(child.spawn().unwrap());
        let status = timeout(Duration::from_secs(3), async {
            loop {
                if let Some(exit) = proc.0.try_wait().unwrap() {
                    return exit;
                }
                sleep(Duration::from_millis(30)).await;
            }
        })
        .await;
        if status.is_ok_and(|exit| !exit.success()) {
            use std::io::Read;
            let mut err = String::new();
            proc.0
                .stderr
                .take()
                .unwrap()
                .read_to_string(&mut err)
                .unwrap();
            if err.contains("OCR volume missing, mismatched") {
                blocked.push(role);
            }
        }
    }
    std::fs::write(marker, original).unwrap();
    assert_eq!(ready.status(), 200);
    assert_eq!(ocr.status(), 503);
    assert_eq!(health("/ready/ocr").await.unwrap().status(), 200);
    assert_eq!(ledger.status(), 200);
    assert_eq!(
        read(upload_status, 503).await["code"],
        "OCR_STORAGE_UNAVAILABLE"
    );
    assert_eq!(count, images());
    assert_eq!(blocked, ["api", "worker", "maintenance"]);
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn reject_expired_upload_before_reading_body() {
    let app = Server::new().await;
    let url = reqwest::Url::parse(&app.base).unwrap();
    let response=tokio::task::spawn_blocking(move||{
        use std::io::{Read,Write};
        let mut socket=std::net::TcpStream::connect(("127.0.0.1",url.port().unwrap())).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        socket.write_all(b"POST /api/v1/ocr/tasks HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer stale\r\nContent-Type: multipart/form-data; boundary=b\r\nContent-Length: 5000\r\n\r\n--b\r\n").unwrap();
        let mut text=String::new();
        socket.read_to_string(&mut text).unwrap();
        text
    }).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 401"));
    assert!(response.contains("UNAUTHORIZED"));
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn compatible_multipart_and_scalar_query_binding_reject_incomplete_images() {
    let app = Server::new().await;
    let t = app.token("multipart").await;
    let initial = images();
    let png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=").unwrap();
    let form = |bytes: &[u8], parts: usize| {
        let mut body = Vec::new();
        for _ in 0..parts {
            body.extend(b"--mixed\r\nContent-Disposition: form-data; name=\"image\"\r\nContent-Type: Image/PNG\r\n\r\n");
            body.extend_from_slice(bytes);
            body.extend(b"\r\n");
        }
        body.extend(b"--mixed\r\nContent-Disposition: form-data; name=\"clientVersion\"\r\n\r\nignored\r\n--mixed--\r\n");
        app.client
            .post(format!("{}/ocr/tasks", app.base))
            .bearer_auth(&t)
            .header("Content-Type", "Multipart/Form-Data; boundary=mixed")
            .header("Idempotency-Key", "mixed-upload")
            .body(body)
    };
    send(form(&png[..24], 1), 400).await;
    send(form(&png, 2), 400).await;
    send(form(&png, 0), 400).await;
    assert_eq!(images(), initial);
    let task = send(form(&png, 1), 202).await;
    assert_eq!(task["originalFilename"], "ocr-image");
    assert_eq!(task["contentType"], "image/png");
    assert_eq!(images(), initial + 1);
    let list = send(
        app.get(
            &t,
            "/ocr/tasks?page=%200&size=1&size=2&status=PENDING&status=FAILED&review=true",
        ),
        200,
    )
    .await;
    assert_eq!(list["size"], 1);
    assert_eq!(list["totalElements"], 1);
    assert_eq!(list["content"][0]["id"], task["id"]);
    assert_eq!(list["content"][0]["review"]["candidateCount"], 0);
    send(app.get(&t, "/ocr/tasks?unknown=ALL"), 400).await;
    send(app.get(&t, "/ocr/tasks?review=invalid"), 400).await;
    sqlx::query("UPDATE ocr_tasks SET status='failed',completed_at=now() WHERE public_id=$1")
        .bind(task["id"].as_str().unwrap())
        .execute(&app.db)
        .await
        .unwrap();
}
