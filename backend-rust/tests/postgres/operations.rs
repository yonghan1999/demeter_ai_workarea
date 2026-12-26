use super::ocr::{Process, upload};
use super::*;
use reqwest::redirect::Policy;

struct Console {
    _process: Process,
    client: Client,
    base: String,
    session: String,
    csrf: String,
}
fn client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(6))
        .redirect(Policy::none())
        .build()
        .unwrap()
}
fn form_token(html: &str) -> String {
    html.split_once("name=\"_csrf\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap()
        .to_string()
}
fn cookie(response: &Response) -> String {
    let s = response.headers()["set-cookie"].to_str().unwrap();
    assert!(s.contains("HttpOnly") && s.contains("Path=/admin") && s.contains("SameSite=Lax"));
    s.split(';').next().unwrap().to_string()
}
fn address() -> String {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string()
}

async fn launch(
    role: &str,
    scope: &str,
    access: &str,
    secret: &str,
) -> (Process, String, RequestBuilder) {
    let bind = address();
    let ops = address();
    let probe = uuid::Uuid::new_v4().to_string();
    let db = env::var(format!("DEMETER_TEST_{}", role.to_uppercase())).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_demeter"));
    command
        .env_clear()
        .env("DEMETER_DATABASE_URL", db)
        .env("DEMETER_OCR_ROOT", env::var("DEMETER_OCR_ROOT").unwrap())
        .env("DEMETER_ENV", "development")
        .env("DEMETER_ROLE", role)
        .env("DEMETER_BIND", &bind)
        .env("DEMETER_MANAGEMENT", &ops)
        .env("DEMETER_MANAGEMENT_TOKEN", &probe)
        .env("TOKIO_WORKER_THREADS", "2");
    if role == "admin" {
        command
            .env("DEMETER_ADMIN_ACCESS_TOKEN", secret)
            .env("DEMETER_ADMIN_SCOPE", scope)
            .env("DEMETER_ADMIN_ACCESS", access);
    }
    let mut child = Process(command.spawn().unwrap());
    let http = client();
    let ready = format!("http://{ops}/ready");
    for _ in 0..100 {
        assert!(child.0.try_wait().unwrap().is_none(), "{role} stopped");
        if let Ok(res) = http.get(&ready).send().await {
            assert_eq!(res.status(), 401);
            let probe_request = http.get(&ready).bearer_auth(&probe);
            if role == "admin" {
                assert_eq!(
                    probe_request
                        .try_clone()
                        .unwrap()
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    200
                );
            }
            return (child, format!("http://{bind}/admin"), probe_request);
        }
        sleep(Duration::from_millis(40)).await;
    }
    panic!("startup timeout")
}
impl Console {
    async fn new(scope: &str, access: &str) -> Self {
        let key = uuid::Uuid::new_v4().to_string();
        let (process, base, _) = launch("admin", scope, access, &key).await;
        let http = client();
        assert_eq!(http.get(&base).send().await.unwrap().status(), 303);
        let path = format!("{base}/login");
        let login = http.get(&path).send().await.unwrap();
        let anonymous = cookie(&login);
        let csrf = form_token(&login.text().await.unwrap());
        let submit = || http.post(&path).header("Cookie", &anonymous);
        assert_eq!(
            submit()
                .form(&[("accessToken", &key)])
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
        let reply = submit()
            .form(&[("_csrf", &csrf), ("accessToken", &key)])
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 303);
        let session = cookie(&reply);
        let home = http
            .get(&base)
            .header("Cookie", &session)
            .send()
            .await
            .unwrap();
        assert_eq!(home.status(), 200);
        let csrf = form_token(&home.text().await.unwrap());
        Self {
            _process: process,
            client: http,
            base,
            session,
            csrf,
        }
    }
    fn get(&self, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}{path}", self.base))
            .header("Cookie", &self.session)
    }
    async fn page(&self, path: &str) -> String {
        let res = self.get(path).send().await.unwrap();
        assert_eq!(res.status(), 200, "{path}");
        assert_eq!(res.headers()["cache-control"], "no-store");
        res.text().await.unwrap()
    }
    fn post(&self, path: &str, fields: &str) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.base))
            .header("Cookie", &self.session)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(fields.to_string())
    }
    fn action(&self, path: &str, key: &str, extra: &str) -> RequestBuilder {
        self.post(
            path,
            &format!(
                "_csrf={}&reason=synthetic&idempotencyKey={key}&{extra}",
                self.csrf
            ),
        )
    }
    async fn run(&self, path: &str, key: &str, extra: &str, status: u16) {
        assert_eq!(
            self.action(path, key, extra)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            status,
            "{path}"
        );
    }
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn all_console_routes_and_tenant_access() {
    let app = Server::new().await;
    let a = app.token("console-a").await;
    let b = app.token("console-b").await;
    let user = send(app.get(&a, "/users/me"), 200).await;
    let tenant = user["tenantId"].as_str().unwrap();
    let uid = user["id"].as_i64().unwrap();
    let mut data = bill();
    data["shipper"] = json!("<script>demo</script>ＡＢＣ");
    let x = send(app.post(&a, "/bills", "one", &data), 201).await["id"]
        .as_i64()
        .unwrap();
    let y = app.create(&b, "one").await;
    let admin = Console::new("*", "operate").await;
    let scoped = Console::new(tenant, "operate").await;
    let read_only = Console::new(tenant, "read").await;
    let del = format!("/bills/{x}/delete");
    let restore = format!("/bills/{x}/restore");
    assert_eq!(
        admin
            .post(&del, "idempotencyKey=x&reason=bad")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        admin
            .post(&del, &format!("_csrf={}&idempotencyKey=x", admin.csrf))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    read_only.run(&del, "forbid", "", 403).await;
    assert_eq!(
        scoped
            .get(&format!("/bills/{y}"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    scoped
        .run(&format!("/bills/{y}/delete"), "outside", "", 404)
        .await;
    scoped
        .run(
            "/bills/batch-delete",
            "mixed",
            &format!("billIds={x}&billIds={y}"),
            404,
        )
        .await;
    assert_eq!(
        send(app.get(&a, &format!("/bills/{x}")), 200).await["version"],
        0
    );
    let html = scoped.page("/bills?status=UNPAID&keyword=demo").await;
    assert!(html.contains("demo") && !html.contains("<script>demo") && !html.contains("测试车队"));
    assert!(
        scoped
            .page("/bills?keyword=ａｂｃ")
            .await
            .contains("ＡＢＣ")
    );
    let task = send(upload(&app, &a, "failed", "internal-hint", false), 202).await;
    let ocr = task["id"].as_str().unwrap();
    sqlx::query("UPDATE ocr_tasks SET status='failed',completed_at=now() WHERE public_id=$1")
        .bind(ocr)
        .execute(&app.db)
        .await
        .unwrap();
    for path in [
        "/admin.css",
        "/admin.js",
        "/tenants?status=ACTIVE",
        "/users?keyword=1",
        "/audit",
        "/bills",
        "/payments",
        "/payment-reconciliation",
        "/maintenance",
        "/ocr?status=FAILED",
    ] {
        let html = admin.page(path).await;
        assert!(!html.contains("internal-hint") && !html.contains("fake-console-a"));
    }
    admin.page(&format!("/bills/{x}")).await;
    let profile = scoped.page("/users?keyword=fake-console-a").await;
    assert!(profile.contains("fake-con…"));
    let failed = scoped.page(&format!("/ocr?taskId={ocr}")).await;
    assert!(failed.contains("保留中") && failed.contains("到期后等待分钟"));
    let retry = format!("/ocr/{ocr}/retry");
    admin.run(&retry, "retry", "", 303).await;
    admin.run(&retry, "retry", "", 303).await;
    assert_eq!(
        send(app.get(&a, &format!("/ocr/tasks/{ocr}")), 200).await["status"],
        "pending"
    );
    // Keep this fixture out of the independent worker competition.
    sqlx::query("UPDATE ocr_tasks SET status='failed',completed_at=now() WHERE public_id=$1")
        .bind(ocr)
        .execute(&app.db)
        .await
        .unwrap();
    admin.run(&del, "delete", "", 303).await;
    admin.run(&del, "delete", "", 303).await;
    admin
        .run(&format!("/bills/{y}/delete"), "delete", "", 409)
        .await;
    admin.run(&restore, "undo", "", 303).await;
    let both = format!("billIds={y}&billIds={x}&billIds={x}");
    admin.run("/bills/batch-delete", "batch", &both, 303).await;
    admin
        .run(
            "/bills/batch-delete",
            "batch",
            &format!("billIds={x}&billIds={y}"),
            303,
        )
        .await;
    send(app.get(&a, &format!("/bills/{x}")), 404).await;
    send(app.get(&b, &format!("/bills/{y}")), 404).await;
    let events:Vec<i64>=sqlx::query_scalar("SELECT id FROM audit_events WHERE action='ADMIN_BILLS_BATCH_DELETED' AND actor_kind='admin' AND user_id IS NULL").fetch_all(&app.db).await.unwrap();
    assert_eq!(events.len(), 2);
    let groups: Vec<(String, String, Value)> = sqlx::query_as(
        "SELECT tenant_id,details->>'aggregateId',details->'ids' FROM audit_events
        WHERE action='ADMIN_BILLS_BATCH_DELETED' AND details->>'aggregateType'='BILL_BATCH'",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].1, groups[1].1);
    for (owner, batch, ids) in groups {
        assert!(batch.starts_with("batch:"));
        assert_eq!(ids, json!([if owner == tenant { x } else { y }]));
    }
    assert!(
        admin
            .page(&format!("/audit/{}", events[0]))
            .await
            .contains("synthetic")
    );
    for (kind, who, off, on) in [
        ("users", uid.to_string(), "disable", "enable"),
        ("tenants", tenant.into(), "suspend", "activate"),
    ] {
        let target = format!("/{kind}/{who}");
        let t = app.token("console-a").await;
        admin.run(&format!("{target}/{off}"), off, "", 303).await;
        send(app.get(&t, "/users/me"), 401).await;
        send(app.get(&b, "/users/me"), 200).await;
        for _ in 0..2 {
            send(app.post(&t, "/auth/logout", "end", &json!({})), 200).await;
        }
        admin.run(&format!("{target}/{on}"), on, "", 303).await;
        send(app.get(&t, "/users/me"), 401).await;
        send(app.post(&t, "/bills", "must-not-create", &bill()), 401).await;
        send(app.get(&b, "/users/me"), 200).await;
        let t = app.token("console-a").await;
        admin
            .run(&format!("{target}/revoke-sessions"), kind, "", 303)
            .await;
        send(app.get(&t, "/users/me"), 401).await;
    }
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE tenant_id=$1 AND user_id=$2 AND action='AUTH_LOGOUT'",
    ).bind(tenant).bind(uid).fetch_one(&app.db).await.unwrap();
    assert_eq!(events, 2);
    admin.run("/logout", "exit", "", 303).await;
    assert_eq!(admin.get("/bills").send().await.unwrap().status(), 303);
    admin.run(&restore, "after-logout", "", 403).await;
    let mut status = 0;
    for _ in 0..10 {
        status = admin
            .post("/login", "accessToken=bad")
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }
    assert_eq!(status, 429);
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn admin_reversal_and_user_payment_share_the_bill_lock() {
    let app = Server::new().await;
    let token = app.token("concurrent-admin").await;
    let id = app.create(&token, "concurrent").await;
    let payment = send(app.payment(&token, id, "original", "70"), 201).await;
    let pid = payment["id"].as_i64().unwrap();
    let admin = Console::new("*", "operate").await;
    let path = format!("/payments/{pid}/reverse");
    let args = format!("billId={id}");
    let mut blocker = app.db.begin().await.unwrap();
    sqlx::query("SELECT FROM bills WHERE id=$1 FOR UPDATE")
        .bind(id)
        .execute(&mut *blocker)
        .await
        .unwrap();
    let reverse = tokio::spawn(admin.action(&path, "reverse", &args).send());
    timeout(Duration::from_millis(1400), async {
        loop {
            let admin_waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM pg_locks l JOIN pg_stat_activity a USING(pid)
                WHERE a.usename='sandbox_admin' AND NOT l.granted)",
            )
            .fetch_one(&app.db)
            .await
            .unwrap();
            if admin_waiting {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let later = tokio::spawn(app.payment(&token, id, "later", "40").send());
    wait_for_blocked(&app.db, 1).await;
    blocker.commit().await.unwrap();
    assert_eq!(reverse.await.unwrap().unwrap().status(), 303);
    read(later.await.unwrap().unwrap(), 201).await;
    admin.run(&path, "reverse", &args, 303).await;
    let user_reverse = format!("/bills/{id}/payments/{pid}/reversal");
    send(
        app.post(&token, &user_reverse, "again", &json!({"reason":"double"})),
        409,
    )
    .await;
    let result = send(app.get(&token, &format!("/bills/{id}")), 200).await;
    assert_eq!(result["version"], 3);
    assert_eq!(result["paidAmount"].to_string(), "40.00");
    let counts:(i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM reversals WHERE payment_id=$1 AND created_by IS NULL),
        (SELECT count(*) FROM audit_events WHERE action='ADMIN_PAYMENT_REVERSED' AND resource_id=$1)").bind(pid).fetch_one(&app.db).await.unwrap();
    assert_eq!(counts, (1, 1));

    // The export must link a system reversal via its administrator command.
    let ledger: Vec<String> = sqlx::query_scalar(include_str!("../../ops/target-ledger.sql"))
        .fetch_all(&app.db)
        .await
        .unwrap();
    let rows: Vec<Value> = ledger
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|r| r[4] == id && r[5] == pid && r[2] != "PAYMENT")
        .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][2], "ADMIN_REVERSAL");
    assert_eq!(rows[0][6], 7000);
    use sha2::{Digest, Sha256};
    assert_eq!(rows[0][7], format!("{:x}", Sha256::digest(b"reverse")));
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn maintenance_mutex_retention_and_reconciliation_alerts() {
    let app = Server::new().await;
    let token = app.token("maintenance").await;
    let id = app.create(&token, "reconcile").await;
    let user = send(app.get(&token, "/users/me"), 200).await;
    let tenant = user["tenantId"].as_str().unwrap();
    let task = send(upload(&app, &token, "old", "", false), 202).await;
    let public = task["id"].as_str().unwrap();
    sqlx::query("UPDATE ocr_tasks SET status='failed',completed_at=now()-interval '31 days' WHERE public_id=$1").bind(public).execute(&app.db).await.unwrap();
    let dir = std::path::PathBuf::from(env::var("DEMETER_OCR_ROOT").unwrap());
    let file = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .find(|f| f.file_name().to_string_lossy().contains(public))
        .unwrap()
        .path();
    let orphan = dir.join(format!("{}-{}.image", "a".repeat(64), uuid::Uuid::new_v4()));
    std::fs::File::create_new(&orphan)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(10000))
        .unwrap();
    let recent = dir.join(format!("{}-{}.image", "b".repeat(64), uuid::Uuid::new_v4()));
    std::fs::File::create_new(&recent).unwrap();
    let old = app.token("maintenance").await;
    send(app.post(&old, "/auth/logout", "bye", &json!({})), 200).await;
    sqlx::query("UPDATE sessions SET revoked_at=now()-interval '8 days' WHERE tenant_id=$1 AND revoked_at IS NOT NULL").bind(tenant).execute(&app.db).await.unwrap();
    // A migrator-only fixture simulates an inconsistent manual import.
    send(app.payment(&token, id, "before-corruption", "100"), 201).await;
    sqlx::query("UPDATE bills SET amount_cents=amount_cents-1 WHERE id=$1")
        .bind(id)
        .execute(&app.db)
        .await
        .unwrap();
    // A historical upload may have been manually retried today. Backlog is
    // measured from when the work actually became due, including expired leases.
    for key in ["fresh-retry", "future-lease", "overdue", "expired-lease"] {
        send(upload(&app, &token, key, "", false), 202).await;
    }
    sqlx::query(
        "UPDATE ocr_tasks SET created_at=now()-interval '1 week',
        status=CASE WHEN upload_key LIKE '%lease' THEN 'processing' ELSE 'retrying' END,
        lease_until=CASE upload_key WHEN 'future-lease' THEN now()+interval '1 minute'
                      WHEN 'expired-lease' THEN now()-interval '2 hours' END,
        next_attempt_at=CASE upload_key WHEN 'overdue' THEN now()-interval '2 hours' ELSE now() END
        WHERE tenant_id=$1 AND status='pending'",
    )
    .bind(tenant)
    .execute(&app.db)
    .await
    .unwrap();
    let mut held = app.db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('cleanup',73))")
        .execute(&mut *held)
        .await
        .unwrap();
    let (_p, _, probe) = launch("maintenance", "", "", "").await;
    let wait = |job: &'static str| {
        let db = app.db.clone();
        async move {
            timeout(Duration::from_secs(5), async {
                loop {
                    let record: Option<(String, Option<String>, Value)> = sqlx::query_as(
                        "SELECT status,alert,counts FROM maintenance_runs
                    WHERE job=$1 AND finished_at IS NOT NULL ORDER BY id DESC LIMIT 1",
                    )
                    .bind(job)
                    .fetch_optional(&db)
                    .await
                    .unwrap();
                    if let Some(r) = record {
                        return r;
                    }
                    sleep(Duration::from_millis(40)).await;
                }
            })
            .await
            .unwrap()
        }
    };
    let (_, alert, counts) = wait("reconcile").await;
    assert_eq!(alert.as_deref(), Some("LEDGER_MISMATCH"));
    assert_eq!(
        probe.try_clone().unwrap().send().await.unwrap().status(),
        503
    );
    assert_eq!(counts["abnormal"], 1);
    assert_eq!(counts["stalled"], 2);
    sleep(Duration::from_millis(180)).await;
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM maintenance_runs WHERE job='cleanup'")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(runs, 0);
    assert!(file.exists());
    held.commit().await.unwrap();
    let (_again, _, _) = launch("maintenance", "", "", "").await;
    let (status, _, counts) = wait("cleanup").await;
    assert_eq!(status, "SUCCEEDED");
    assert_eq!(counts["images"], 1);
    assert_eq!(counts["sessions"], 1);
    assert!(!file.exists() && !orphan.exists() && recent.exists());
    send(
        app.post(
            &token,
            &format!("/ocr/tasks/{public}/retry"),
            "retry",
            &json!({}),
        ),
        400,
    )
    .await;
    let admin = Console::new("*", "operate").await;
    assert!(admin.page("/maintenance").await.contains("LEDGER_MISMATCH"));
    // A new cleanup success cannot hide a failed, unrelated reconciliation.
    for (job, state, age, expected) in [
        ("cleanup", "SUCCEEDED", 0, 503),
        ("reconcile", "SUCCEEDED", 0, 200),
        ("cleanup", "FAILED", 0, 503),
        ("cleanup", "RUNNING", 0, 200),
        ("cleanup", "RUNNING", 5, 503),
        ("cleanup", "SUCCEEDED", 0, 200),
    ] {
        sqlx::query("INSERT INTO maintenance_runs(job,status,started_at,finished_at)
            VALUES ($1,$2,now()-make_interval(hours=>$3),CASE WHEN $2='RUNNING' THEN NULL ELSE now() END)")
            .bind(job).bind(state).bind(age).execute(&app.db).await.unwrap();
        assert_eq!(
            probe.try_clone().unwrap().send().await.unwrap().status(),
            expected,
            "{job}/{state}"
        );
        assert_eq!(
            app.client
                .get(format!("{}/ready", app.management))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }
    let expired = admin.page(&format!("/ocr?taskId={public}")).await;
    assert!(expired.contains("已开始清理") && !expired.contains(&format!("/{public}/retry")));
    admin
        .run(&format!("/ocr/{public}/retry"), "expired", "", 409)
        .await;
    let db = PgPool::connect_with(options("DEMETER_TEST_MAINTENANCE", "sandbox_maintenance"))
        .await
        .unwrap();
    assert!(
        sqlx::query("UPDATE bills SET amount_cents=1")
            .execute(&db)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("SELECT token_digest FROM sessions")
            .fetch_all(&db)
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn imported_receipt_requires_the_original_command_on_commit() {
    let app = Server::new().await;
    let token = app.token("cutover").await;
    let id = app.create(&token, "new").await;
    let saved = send(app.payment(&token, id, "original", "30"), 201).await;
    for sql in [
        "DELETE FROM commands WHERE operation='PAYMENT_RECORDED' AND bill_id=$1",
        "UPDATE commands SET command_key='wrong' WHERE operation='PAYMENT_RECORDED' AND bill_id=$1",
    ] {
        let mut tx = app.db.begin().await.unwrap();
        assert_eq!(
            sqlx::query(sql)
                .bind(id)
                .execute(&mut *tx)
                .await
                .unwrap()
                .rows_affected(),
            1
        );
        let err = tx.commit().await.unwrap_err();
        assert_eq!(
            err.as_database_error().unwrap().constraint(),
            Some("receipt_command")
        );
        let retry = send(app.payment(&token, id, "original", "30.00"), 201).await;
        assert_eq!(retry, saved);
        totals(&app, &token, id, 3000).await;
    }
    let err = sqlx::query("UPDATE bills SET due_date=transport_date-1 WHERE id=$1")
        .bind(id)
        .execute(&app.db)
        .await
        .unwrap_err();
    assert_eq!(
        err.as_database_error().unwrap().constraint(),
        Some("valid_due_date")
    );
    let admin = PgPool::connect_with(options("DEMETER_TEST_ADMIN", "sandbox_admin"))
        .await
        .unwrap();
    let err = sqlx::query("SELECT source_key FROM payments")
        .execute(&admin)
        .await
        .unwrap_err();
    assert_eq!(
        err.as_database_error().unwrap().code().as_deref(),
        Some("42501")
    );
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn scoped_console_reports_live_bills_and_auditable_receipts() {
    let app = Server::new().await;
    let user = send(
        app.login("context")
            .json(&json!({"code":"context","displayName":"管理样本"})),
        200,
    )
    .await;
    let token = user["accessToken"].as_str().unwrap();
    let tenant = user["user"]["tenantId"].as_str().unwrap();
    let uid = user["user"]["id"].as_i64().unwrap();
    let admin = Console::new(tenant, "read").await;
    assert!(
        admin
            .page("/tenants?keyword=管理样本")
            .await
            .contains("管理样本的账本")
    );
    let x = app.create(token, "x").await;
    let y = app.create(token, "y").await;
    let z = app.create(token, "z").await;
    let mut pid = 0;
    for (amount, at) in [
        ("10.01", "2023-01-02T00:00:00Z"),
        ("20.02", "2020-02-01T00:00:00Z"),
    ] {
        let payment = send(
            app.post(
                token,
                &format!("/bills/{x}/payments"),
                amount,
                &json!({"method":"cash","amount":amount,"paidAt":at}),
            ),
            201,
        )
        .await;
        pid = payment["id"].as_i64().unwrap();
    }
    let reverse = format!("/bills/{x}/payments/{pid}/reversal");
    for _ in 0..2 {
        send(
            app.post(token, &reverse, "undo", &json!({"reason":"auditMarker"})),
            200,
        )
        .await;
    }
    let audit: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id,details->>'reason' FROM audit_events
        WHERE action='PAYMENT_REVERSED' AND tenant_id=$1 AND user_id=$2 AND resource_id=$3",
    )
    .bind(tenant)
    .bind(uid)
    .bind(pid)
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].1, "auditMarker");
    let event = admin.page(&format!("/audit/{}", audit[0].0)).await;
    assert!(event.contains("auditMarker") && event.contains(&format!("user #{uid}")));
    let details = admin.page(&format!("/bills/{x}")).await;
    for snippet in [
        "10.01",
        "20.02",
        "BILL_CREATED",
        "PAYMENT_REVERSED",
        "auditMarker",
    ] {
        assert!(details.contains(snippet), "{snippet}");
    }
    let ledger = admin.page(&format!("/payments?billId={x}")).await;
    assert!(ledger.find("10.01").unwrap() < ledger.find("20.02").unwrap());
    assert!(admin.page("/bills?status=unpaid").await.contains("共 2 条"));
    send(
        app.post(
            token,
            "/bills/batch-delete",
            "batch",
            &json!({"ids":[z,y,z],"reason":"撤单"}),
        ),
        200,
    )
    .await;
    let dashboard = admin.page("").await;
    for card in [
        "1</b><span>有效账单",
        "3</b><span>历史账单（含已删）",
        "0</b><span>未支付",
        "1</b><span>部分支付",
    ] {
        assert!(dashboard.contains(card), "{card}");
    }
    let batch = admin.page("/audit?aggregateType=BILL_BATCH").await;
    assert!(batch.contains("共 1 条") && batch.contains("batch:"));
    assert!(
        admin
            .page(&format!("/bills/{z}"))
            .await
            .contains("BILLS_BATCH_DELETED")
    );
    assert!(
        admin
            .page("/bills?deletion=deleted&page=99")
            .await
            .contains("共 2 条")
    );
    let mut data = bill();
    data["shipper"] = json!("recent-change");
    data["status"] = json!("partially_paid");
    send(app.edit(token, x, "edit", 3, &data), 200).await;
    let bills = admin.page("/bills?page=-1").await;
    assert!(bills.find("recent-change").unwrap() < bills.find("测试车队").unwrap());
}
