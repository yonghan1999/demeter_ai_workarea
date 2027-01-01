//! Run with scripts/sandbox.sh test. These tests require a disposable, migrated PG cluster.
use reqwest::{Client, RequestBuilder, Response};
use serde_json::{Value, json};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::{
    env,
    net::TcpListener,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::time::{sleep, timeout};

struct Server {
    child: Child,
    client: Client,
    base: String,
    management: String,
    db: PgPool,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn options(name: &str, role: &str) -> PgConnectOptions {
    let url = env::var(name).expect("run via scripts/sandbox.sh test");
    let parsed = url.parse::<PgConnectOptions>().unwrap();
    assert_eq!(parsed.get_host(), "127.0.0.1");
    assert_eq!(parsed.get_username(), role);
    assert_eq!(parsed.get_database(), Some("phase1_sandbox"));
    parsed.options([("search_path", "demeter")])
}

impl Server {
    async fn new() -> Self {
        Self::start(None).await
    }

    async fn start(provider_port: Option<u16>) -> Self {
        let db = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options("DEMETER_TEST_OWNER", "sandbox_migrator"))
            .await
            .unwrap();
        options("DEMETER_DATABASE_URL", "sandbox_runner");
        let api = TcpListener::bind("127.0.0.1:0").unwrap();
        let ops = TcpListener::bind("127.0.0.1:0").unwrap();
        let bind = api.local_addr().unwrap().to_string();
        let management = ops.local_addr().unwrap().to_string();
        drop((api, ops));
        let mut command = Command::new(env!("CARGO_BIN_EXE_demeter"));
        command.env_clear();
        if let Some(port) = provider_port {
            command
                .env("DEMETER_ROLE", "single")
                .env("DEMETER_JOBS_ENABLED", "true")
                .env("DEMETER_OCR_PROVIDER", "local")
                .env("DEMETER_TEST_PORT", port.to_string())
                .env(
                    "DEMETER_WORKER_DATABASE_URL",
                    env::var("DEMETER_TEST_WORKER").unwrap(),
                )
                .env(
                    "DEMETER_MAINTENANCE_DATABASE_URL",
                    env::var("DEMETER_TEST_MAINTENANCE").unwrap(),
                );
        }
        let child = command
            .env("DEMETER_BIND", &bind)
            .env("DEMETER_MANAGEMENT", &management)
            .env(
                "DEMETER_DATABASE_URL",
                env::var("DEMETER_DATABASE_URL").unwrap(),
            )
            .env("DEMETER_OCR_ROOT", env::var("DEMETER_OCR_ROOT").unwrap())
            .env("DEMETER_ENV", "development")
            .env("DEMETER_WECHAT", "fake")
            .env("TOKIO_WORKER_THREADS", "2")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let client = Client::builder()
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap();
        let mut app = Self {
            child,
            client,
            base: format!("http://{bind}/api/v1"),
            management: format!("http://{management}"),
            db,
        };
        for _ in 0..100 {
            assert!(
                app.child.try_wait().unwrap().is_none(),
                "business process stopped"
            );
            if app
                .client
                .get(format!("http://{management}/ready"))
                .send()
                .await
                .is_ok_and(|r| r.status() == 200)
            {
                let health = app
                    .client
                    .get(format!("http://{management}/health"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(health.status(), 200);
                return app;
            }
            sleep(Duration::from_millis(30)).await;
        }
        panic!("business process did not become ready")
    }

    fn login(&self, code: &str) -> RequestBuilder {
        self.client
            .post(format!("{}/auth/wechat/login", self.base))
            .json(&json!({"code":code}))
    }
    async fn token(&self, code: &str) -> String {
        send(self.login(code), 200).await["accessToken"]
            .as_str()
            .unwrap()
            .into()
    }
    fn get(&self, token: &str, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}{path}", self.base))
            .bearer_auth(token)
    }
    fn post(&self, token: &str, path: &str, key: &str, body: &Value) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.base))
            .bearer_auth(token)
            .header("Idempotency-Key", key)
            .json(body)
    }
    fn payment(&self, token: &str, bill: i64, key: &str, amount: &str) -> RequestBuilder {
        self.post(
            token,
            &format!("/bills/{bill}/payments"),
            key,
            &json!({"amount":amount,"method":"cash"}),
        )
    }
    fn edit(
        &self,
        token: &str,
        bill: i64,
        key: &str,
        version: i64,
        body: &Value,
    ) -> RequestBuilder {
        self.client
            .put(format!("{}/bills/{bill}", self.base))
            .bearer_auth(token)
            .header("Idempotency-Key", key)
            .header("If-Match", format!("\"{version}\""))
            .json(body)
    }
    async fn create(&self, token: &str, key: &str) -> i64 {
        send(self.post(token, "/bills", key, &bill()), 201).await["id"]
            .as_i64()
            .unwrap()
    }
}

fn bill() -> Value {
    json!({"shipper":"测试车队","from":"成都","to":"武汉","amount":100,"status":"unpaid","date":"2025-01-02","tags":[]})
}

async fn read(response: Response, expected: u16) -> Value {
    assert_eq!(response.status().as_u16(), expected);
    let request_id = response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(response.headers()["cache-control"], "no-store");
    if expected >= 400 {
        assert_eq!(
            response.headers()["content-type"],
            "application/problem+json"
        );
    }
    let value: Value = response.json().await.unwrap();
    if expected >= 400 && value["type"] != "about:blank" {
        assert_eq!(value["requestId"], request_id);
    }
    value
}

async fn send(builder: RequestBuilder, expected: u16) -> Value {
    read(builder.send().await.unwrap(), expected).await
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn grants_schema_and_http_boundaries() {
    let app = Server::new().await;
    let runtime = PgPool::connect_with(options("DEMETER_DATABASE_URL", "sandbox_runner"))
        .await
        .unwrap();
    let version: String = sqlx::query_scalar(
        "SELECT version FROM flyway_schema_history WHERE success AND version IS NOT NULL ORDER BY installed_rank DESC LIMIT 1",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(version, "8");
    for sql in [
        "CREATE TABLE demeter.forbidden (n int)",
        "SELECT * FROM flyway_schema_history",
        "UPDATE flyway_schema_history SET success=true",
        "UPDATE payments SET amount_cents=1",
        "DELETE FROM reversals",
        "TRUNCATE commands",
        "DELETE FROM ocr_volume",
        "UPDATE ocr_volume SET volume_id=gen_random_uuid()",
        "UPDATE accounts SET active=true",
        "UPDATE tenants SET active=true",
        "DELETE FROM bills",
        "SELECT * FROM audit_events",
        "UPDATE audit_events SET action='other'",
        "DELETE FROM commands",
    ] {
        let err = sqlx::query(sql).execute(&runtime).await.unwrap_err();
        assert_eq!(
            err.as_database_error().unwrap().code().as_deref(),
            Some("42501"),
            "{sql}"
        );
    }
    let ready = format!("{}/ready", app.management);
    sqlx::query("GRANT UPDATE ON payments TO sandbox_runner")
        .execute(&app.db)
        .await
        .unwrap();
    let drift = app.client.get(&ready).send().await.unwrap();
    sqlx::query("REVOKE UPDATE ON payments FROM sandbox_runner")
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(drift.status(), 503);
    assert_eq!(app.client.get(&ready).send().await.unwrap().status(), 200);
    let read_only: bool = sqlx::query_scalar(
        "SELECT NOT has_table_privilege('runtime_schema_status','INSERT,UPDATE,DELETE')
             AND failures=0 FROM runtime_schema_status",
    )
    .fetch_one(&runtime)
    .await
    .unwrap();
    assert!(read_only);
    for (break_it, repair) in [
        (
            "UPDATE flyway_schema_history SET success=false WHERE version='4'",
            "UPDATE flyway_schema_history SET success=true WHERE version='4'",
        ),
        (
            "UPDATE flyway_schema_history SET version='90' WHERE version='3'",
            "UPDATE flyway_schema_history SET version='3' WHERE version='90'",
        ),
        (
            "REVOKE INSERT(command_key) ON commands FROM demeter_app",
            "GRANT INSERT(command_key) ON commands TO demeter_app",
        ),
        (
            "REVOKE INSERT(source_key) ON payments FROM demeter_app",
            "GRANT INSERT(source_key) ON payments TO demeter_app",
        ),
    ] {
        sqlx::query(break_it).execute(&app.db).await.unwrap();
        let down = app.client.get(&ready).send().await.unwrap();
        sqlx::query(repair).execute(&app.db).await.unwrap();
        assert_eq!(down.status(), 503, "{break_it}");
        assert_eq!(app.client.get(&ready).send().await.unwrap().status(), 200);
        assert_eq!(
            app.client
                .get(format!("{}/health", app.management))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }
    let auth = app.token("limits").await;
    let path = "/bills";
    send(app.get(&auth, "/bills?status=paid"), 200).await;
    send(app.get(&auth, "/bills?page=10001"), 400).await;
    send(app.get(&auth, "/bills?size=0"), 400).await;
    send(app.get(&auth, "/bills?sort=amount,drop"), 400).await;
    send(app.get(&auth, "/bills/xx"), 400).await;
    send(app.get(&auth, "/missing"), 404).await;
    send(
        app.get(&auth, "/users/me").header("accept", "text/plain"),
        406,
    )
    .await;
    send(app.post(&auth, "/users/me", "method", &json!({})), 405).await;
    for _ in 0..10 {
        let oversized = app
            .post(&auth, path, "size", &json!({"blob":"a".repeat(65536)}))
            .send()
            .await
            .unwrap();
        assert_eq!(oversized.headers()["connection"], "close");
        read(oversized, 413).await;
        send(app.get(&auth, path), 200).await;
    }
    let trace = app
        .get(&auth, path)
        .header("X-Request-Id", "bad id")
        .send()
        .await
        .unwrap();
    assert_ne!(trace.headers()["x-request-id"], "bad id");
    for _ in 0..9 {
        send(app.login("rejected"), 401).await;
    }
    let limited = app.login("rejected").send().await.unwrap();
    let retry = limited.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert!((1..=6).contains(&retry));
    assert_eq!(read(limited, 429).await["code"], "RATE_LIMIT_EXCEEDED");
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn binding_session_rotation_and_revocation() {
    let app = Server::new().await;
    // An existing ledger belongs to a different AppID even if OpenID matches.
    sqlx::raw_sql(
        "INSERT INTO tenants(tenant_id) VALUES ('prior-tenant'),('public-import');
      INSERT INTO accounts(id,tenant_id,app_id,open_id,display_name) VALUES
        (900001,'prior-tenant','another-app','fake-first','甲'),
        (900002,'public-import','local-fixture','fake-imported','乙');
      INSERT INTO bill_sequences(tenant_id) VALUES ('prior-tenant'),('public-import');",
    )
    .execute(&app.db)
    .await
    .unwrap();
    let (one, two) = tokio::join!(send(app.login("first"), 200), send(app.login("first"), 200));
    assert!(one["user"] == two["user"] && one["accessToken"] != two["accessToken"]);
    assert_ne!(one["user"]["tenantId"], "prior-tenant");
    let login = send(app.login("imported"), 200).await;
    let user = &login["user"];
    assert_eq!(
        user,
        &json!({"id":900002,"tenantId":"public-import","displayName":"乙"})
    );
    let old = login["accessToken"].as_str().unwrap();
    let digest: Vec<u8> =
        sqlx::query_scalar("SELECT token_digest FROM sessions WHERE tenant_id='public-import'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert!(digest.len() == 32 && digest != old.as_bytes());
    sqlx::query(
        "UPDATE sessions SET expires_at=now()-interval '1 second' WHERE tenant_id='public-import'",
    )
    .execute(&app.db)
    .await
    .unwrap();
    send(app.post(old, "/bills", "renew", &bill()), 401).await;
    send(app.post("legacy", "/bills", "renew", &bill()), 401).await;
    let token = app.token("imported").await;
    assert_eq!(send(app.get(&token, "/users/me"), 200).await, *user);
    assert_eq!(
        send(app.get(&token, "/bills"), 200).await["totalElements"],
        0
    );
    app.create(&token, "renew").await;
    for table in ["tenants", "accounts"] {
        let toggle =
            format!("UPDATE {table} SET active=NOT active WHERE tenant_id='public-import'");
        sqlx::query(&toggle).execute(&app.db).await.unwrap();
        send(app.get(&token, "/users/me"), 401).await;
        send(app.login("imported"), 401).await;
        sqlx::query(&toggle).execute(&app.db).await.unwrap();
    }
    for _ in 0..2 {
        send(app.post(&token, "/auth/logout", "out", &json!({})), 200).await;
    }
    send(app.get(&token, "/bills"), 401).await;
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE tenant_id='public-import' AND action='AUTH_LOGOUT'")
        .fetch_one(&app.db).await.unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn session_cap_survives_restart() {
    let app = Server::new().await;
    let first = app.token("cap").await;
    for _ in 0..9 {
        app.token("cap").await;
    }
    drop(app);
    let app = Server::new().await;
    let latest = app.token("cap").await;
    send(app.get(&first, "/users/me"), 401).await;
    send(app.get(&latest, "/users/me"), 200).await;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sessions s JOIN accounts a ON a.id=s.user_id
        WHERE a.open_id='fake-cap' AND revoked_at IS NULL",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(count, 10);
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn isolation_versioning_and_lost_response() {
    let app = Server::new().await;
    let a = app.token("ledger-a").await;
    let b = app.token("ledger-b").await;
    let id = app.create(&a, "shared").await;
    let other = app.create(&b, "shared").await;
    assert_ne!(id, other);
    let item = format!("/bills/{id}");
    let ledger = format!("{item}/payments");
    send(app.get(&b, &item), 404).await;
    send(app.get(&b, &ledger), 404).await;
    send(app.edit(&b, id, "edit", 0, &bill()), 404).await;
    send(app.payment(&b, id, "cross", "1"), 404).await;
    let mut changed = bill();
    changed["vehicleCargo"] = json!("测试");
    let edited = send(app.edit(&a, id, "edit", 0, &changed), 200).await;
    assert_eq!(edited["version"], 1);
    assert_eq!(
        send(app.edit(&a, id, "stale", 0, &changed), 409).await["code"],
        "RESOURCE_CONFLICT"
    );
    // Discard the successful HTTP response, then restart the entire business process.
    let lost = app.payment(&a, id, "lost", "30").send().await.unwrap();
    assert_eq!(lost.status(), 201);
    drop(lost);
    drop(app);
    let app = Server::new().await;
    let pay = send(app.payment(&a, id, "lost", "30.00"), 201).await;
    assert_eq!(pay["billPaidAmount"].to_string(), "30.00");
    let payment = pay["id"].as_i64().unwrap();
    assert_eq!(
        send(app.payment(&a, id, "over", "70.01"), 400).await["detail"],
        "收款金额不能超过账单待收金额"
    );
    let mut low = bill();
    low["amount"] = json!(29);
    low["status"] = json!("partially_paid");
    assert_eq!(
        send(app.edit(&a, id, "low", 2, &low), 400).await["detail"],
        "账单金额不能小于已收金额"
    );
    send(app.edit(&a, id, "direct", 2, &bill()), 400).await;
    let reverse = format!("{ledger}/{payment}/reversal");
    let reason = json!({"reason":"测试冲正"});
    send(app.post(&b, &reverse, "r", &reason), 404).await;
    send(
        app.post(
            &b,
            &format!("/bills/{other}/payments/{payment}/reversal"),
            "r",
            &reason,
        ),
        404,
    )
    .await;
    let reversed = send(app.post(&a, &reverse, "r", &reason), 200).await;
    assert_eq!(reversed["status"], "reversed");
    assert_eq!(
        send(app.post(&a, &reverse, "r", &reason), 200).await,
        reversed
    );
    send(app.post(&a, &reverse, "different", &reason), 409).await;
    assert_eq!(
        send(app.edit(&a, id, "edit", 0, &changed), 200).await,
        edited
    );
    assert_eq!(send(app.payment(&a, id, "lost", "30"), 201).await, reversed);
    let current = send(app.post(&a, "/bills", "shared", &bill()), 201).await;
    assert_eq!(current["version"], 3);
    assert_eq!(current["status"], "unpaid");
    assert_eq!(send(app.get(&a, &item), 200).await, current);
    let after = app.create(&a, "later").await;
    let page1 = send(app.get(&a, "/bills?page=0&size=1&sort=date,desc"), 200).await;
    assert_eq!(page1["totalElements"], 2);
    assert_eq!(page1["content"][0]["id"], after);
    let page2 = send(app.get(&a, "/bills?page=1&size=1"), 200).await;
    assert_eq!(page2["content"][0]["id"], id);
    assert_eq!(page2["last"], true);
    let totals: (i64, i64, i64) = sqlx::query_as(
        "SELECT
        (SELECT count(*) FROM reversals WHERE bill_id=$1),
        (SELECT count(*) FROM commands WHERE bill_id=$1),
        (SELECT count(*) FROM audit_events WHERE (details->>'billId')::bigint=$1)",
    )
    .bind(id)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(totals, (1, 4, 2));
}

// A third backend holds a lock until both independent API transactions are
// visible in pg_locks. No sleeps are used to assume that a write has started.
async fn wait_for_blocked(db: &PgPool, expected: i64) {
    timeout(Duration::from_millis(1400),async{
        loop {
            let waiting:i64=sqlx::query_scalar("SELECT count(DISTINCT l.pid)
                FROM pg_locks l JOIN pg_stat_activity a USING (pid)
                WHERE NOT l.granted AND a.datname=current_database() AND a.usename='sandbox_runner'")
                .fetch_one(db).await.unwrap();
            if waiting>=expected {break;}
            sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("independent PostgreSQL waiters not observed");
}

async fn compete(
    app: &Server,
    lock: &str,
    first: RequestBuilder,
    second: RequestBuilder,
) -> (Response, Response) {
    let mut blocker = app.db.begin().await.unwrap();
    sqlx::query(lock).execute(&mut *blocker).await.unwrap();
    let first = tokio::spawn(first.send());
    wait_for_blocked(&app.db, 1).await;
    let second = tokio::spawn(second.send());
    wait_for_blocked(&app.db, 2).await;
    blocker.commit().await.unwrap();
    (
        first.await.unwrap().unwrap(),
        second.await.unwrap().unwrap(),
    )
}

async fn totals(app: &Server, token: &str, id: i64, cents: i64) {
    let state:(i64,i64,i64,i64,i64)=sqlx::query_as("SELECT version,
        (SELECT count(*) FROM payments WHERE bill_id=$1),
        (SELECT coalesce(sum(amount_cents),0)::bigint FROM payments WHERE bill_id=$1),
        (SELECT count(*) FROM commands WHERE bill_id=$1 AND operation='PAYMENT_RECORDED'),
        (SELECT count(*) FROM audit_events WHERE (details->>'billId')::bigint=$1 AND action='PAYMENT_RECORDED')
        FROM bills WHERE id=$1").bind(id).fetch_one(&app.db).await.unwrap();
    let n = i64::from(cents > 0);
    assert_eq!(state, (n, n, cents, n, n));
    let obj = send(app.get(token, &format!("/bills/{id}")), 200).await;
    assert_eq!(obj["version"], n);
    assert_eq!(
        obj["paidAmount"].to_string(),
        format!("{}.{:02}", cents / 100, cents % 100)
    );
    assert_eq!(
        obj["outstandingAmount"].to_string(),
        format!("{}.{:02}", (10000 - cents) / 100, (10000 - cents) % 100)
    );
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn concurrent_payments_use_latest_balance_and_deduplicate() {
    let app = Server::new().await;
    let token = app.token("contested").await;
    for (name, a, b, amount, other, status, cents) in [
        ("overspend", "p1", "p2", "70", "70", 400, 7000),
        ("retry", "p3", "p3", "30", "30.00", 201, 3000),
        ("mismatch", "p4", "p4", "30", "30.01", 409, 3000),
    ] {
        let id = app.create(&token, name).await;
        let (winner, loser) = compete(
            &app,
            &format!("SELECT FROM bills WHERE id={id} FOR UPDATE"),
            app.payment(&token, id, a, amount),
            app.payment(&token, id, b, other),
        )
        .await;
        let first = read(winner, 201).await;
        let second = read(loser, status).await;
        match status {
            201 => assert_eq!(first, second),
            400 => assert_eq!(second["detail"], "收款金额不能超过账单待收金额"),
            409 => assert_eq!(second["code"], "RESOURCE_CONFLICT"),
            _ => unreachable!(),
        }
        totals(&app, &token, id, cents).await;
    }
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn sequence_recheck_and_cross_bill_unique_conflict() {
    let app = Server::new().await;
    let token = app.token("cross-bill").await;
    let (a, b) = compete(
        &app,
        "SELECT FROM bill_sequences FOR UPDATE",
        app.post(&token, "/bills", "once", &bill()),
        app.post(&token, "/bills", "once", &bill()),
    )
    .await;
    let created = read(a, 201).await;
    assert_eq!(created, read(b, 201).await);
    let one = created["id"].as_i64().unwrap();
    let two = app.create(&token, "another").await;
    let (a, b) = compete(
        &app,
        "LOCK TABLE commands IN SHARE MODE",
        app.payment(&token, one, "global", "30"),
        app.payment(&token, two, "global", "30"),
    )
    .await;
    let (ok, err, winning, other) = if a.status() == 201 {
        (a, b, one, two)
    } else {
        (b, a, two, one)
    };
    read(ok, 201).await;
    assert_eq!(read(err, 409).await["code"], "RESOURCE_CONFLICT");
    totals(&app, &token, winning, 3000).await;
    totals(&app, &token, other, 0).await;
    let sequence: i64 = sqlx::query_scalar(
        "SELECT last_value FROM bill_sequences
        WHERE tenant_id=(SELECT tenant_id FROM bills WHERE id=$1)",
    )
    .bind(one)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(sequence, 102);
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn lock_timeout_and_late_audit_failure_roll_back_everything() {
    let app = Server::new().await;
    let token = app.token("rollback").await;
    let id = app.create(&token, "rollback-create").await;
    let mut blocker = app.db.begin().await.unwrap();
    sqlx::query("SELECT FROM bills WHERE id=$1 FOR UPDATE")
        .bind(id)
        .execute(&mut *blocker)
        .await
        .unwrap();
    let error = send(app.payment(&token, id, "pay", "30"), 409).await;
    assert_eq!(error["code"], "CONCURRENT_OPERATION");
    blocker.rollback().await.unwrap();
    totals(&app, &token, id, 0).await;
    sqlx::query("ALTER TABLE audit_events ADD CONSTRAINT inject_failure CHECK (request_id <> 'fail-audit') NOT VALID")
        .execute(&app.db).await.unwrap();
    let rejected = app
        .payment(&token, id, "pay", "30")
        .header("X-Request-Id", "fail-audit");
    assert_eq!(send(rejected, 409).await["code"], "DATA_CONFLICT");
    totals(&app, &token, id, 0).await;
    send(app.payment(&token, id, "pay", "30"), 201).await;
    totals(&app, &token, id, 3000).await;
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn exact_decimal_http_and_concurrent_reversals() {
    let app = Server::new().await;
    let token = app.token("decimal").await;
    let create = |raw: &str| {
        app.client
            .post(format!("{}/bills", app.base))
            .bearer_auth(&token)
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "decimal-create")
            .body(
                bill()
                    .to_string()
                    .replace("\"amount\":100", &format!("\"amount\":{raw}")),
            )
    };
    for raw in ["0.00", "1.001", "100000000.00", "2.0000000000000001"] {
        assert_eq!(
            send(create(raw), 400).await["detail"],
            "Invalid request content."
        );
    }
    let created = send(create("99999999.99"), 201).await;
    assert_eq!(created["amount"].to_string(), "99999999.99");
    let bill = created["id"].as_i64().unwrap();
    let ledger = format!("/bills/{bill}/payments");
    let exact = app
        .client
        .post(format!("{}{ledger}", app.base))
        .bearer_auth(&token)
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", "cent")
        .body(r#"{"amount":0.01,"paidAt":"2025-01-02T00:00:00Z","method":"cash"}"#);
    let recorded = send(exact, 201).await;
    assert_eq!(recorded["billOutstandingAmount"].to_string(), "99999999.98");
    let same = json!({"amount":"1e-2","paidAt":"2025-01-02T08:00:00+08:00","method":" CASH "});
    assert_eq!(
        send(app.post(&token, &ledger, "cent", &same), 201).await,
        recorded
    );
    for (field, value) in [
        ("paidAt", "2025-01-02T00:00:01Z"),
        ("referenceNo", "ref"),
        ("method", "wechat"),
        ("note", "remark"),
    ] {
        let mut changed = same.clone();
        changed[field] = json!(value);
        send(app.post(&token, &ledger, "cent", &changed), 409).await;
    }
    let payment = recorded["id"].as_i64().unwrap();
    let path = format!("{ledger}/{payment}/reversal");
    let input = json!({"reason":"重复提交"});
    let (a, b) = compete(
        &app,
        &format!("SELECT FROM bills WHERE id={bill} FOR UPDATE"),
        app.post(&token, &path, "reverse", &input),
        app.post(&token, &path, "reverse", &input),
    )
    .await;
    let reversed = read(a, 200).await;
    assert_eq!(reversed, read(b, 200).await);
    assert_eq!(reversed["billPaidAmount"].to_string(), "0.00");
    let current = send(create("99999999.99"), 201).await;
    assert_eq!(current["version"], 2);
    let rows: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM reversals WHERE bill_id=$1),
        (SELECT count(*) FROM audit_events WHERE action='PAYMENT_REVERSED' AND resource_id=$2)",
    )
    .bind(bill)
    .bind(payment)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(rows, (1, 1));
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn logout_while_payment_waits_prevents_commit() {
    let app = Server::new().await;
    let t = app.token("waiting").await;
    let id = app.create(&t, "bill").await;
    let mut blocker = app.db.begin().await.unwrap();
    sqlx::query("SELECT FROM bills WHERE id=$1 FOR UPDATE")
        .bind(id)
        .execute(&mut *blocker)
        .await
        .unwrap();
    let pending = tokio::spawn(app.payment(&t, id, "delayed", "30").send());
    wait_for_blocked(&app.db, 1).await;
    send(app.post(&t, "/auth/logout", "logout", &json!({})), 200).await;
    blocker.commit().await.unwrap();
    read(pending.await.unwrap().unwrap(), 401).await;
    totals(&app, &app.token("waiting").await, id, 0).await;
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn batch_is_atomic_and_replays_after_ordered_lock_wait() {
    let app = Server::new().await;
    let a = app.token("batch-a").await;
    let b = app.token("batch-b").await;
    let x = app.create(&a, "one").await;
    let y = app.create(&a, "two").await;
    let z = app.create(&b, "one").await;
    let lock = format!("SELECT FROM bills WHERE id={x} FOR UPDATE");
    let (first, second) = compete(
        &app,
        &lock,
        app.edit(&a, x, "draft", 0, &bill()),
        app.edit(&a, x, "other", 0, &bill()),
    )
    .await;
    let draft = read(first, 200).await;
    assert_eq!(read(second, 409).await["code"], "RESOURCE_CONFLICT");
    let batch = |ids: Vec<i64>| app.post(&a, "/bills/batch-delete", "del", &json!({"ids":ids}));
    send(batch(vec![x, z, y]), 404).await;
    assert_eq!(send(app.get(&a, &format!("/bills/{x}")), 200).await, draft);
    let (first, second) = compete(&app, &lock, batch(vec![y, x, y]), batch(vec![x, y])).await;
    let deleted = read(first, 200).await;
    assert_eq!(deleted["ids"], json!([x, y]));
    assert_eq!(deleted, read(second, 200).await);
    assert_eq!(send(app.get(&a, "/bills"), 200).await["totalElements"], 0);
    let restored = send(
        app.post(
            &a,
            &format!("/bills/{x}/restore"),
            "undo",
            &json!({"reason":"误删"}),
        ),
        200,
    )
    .await;
    assert_eq!(restored["version"], 3);
    assert_eq!(send(app.edit(&a, x, "draft", 0, &bill()), 200).await, draft);
    assert_eq!(send(batch(vec![x, y]), 200).await, deleted);
    assert_eq!(
        send(app.get(&a, &format!("/bills/{x}")), 200).await,
        restored
    );
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE resource_id=$1 AND action IN ('BILLS_BATCH_DELETED','BILL_RESTORED','BILL_UPDATED')").bind(x).fetch_one(&app.db).await.unwrap();
    assert_eq!(n, 3);
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn local_midnight_does_not_split_transport_date_or_multiply_tags() {
    let app = Server::new().await;
    let token = app.token("midnight").await;
    let mut data = bill();
    data["tags"] = json!(["夜", "夜", "夜班"]);
    let mut ids = vec![];
    for key in ["first", "second", "third"] {
        let saved = send(app.post(&token, "/bills", key, &data), 201).await;
        assert_eq!(saved["tags"].as_array().unwrap().len(), 2);
        ids.push(saved["id"].as_i64().unwrap());
    }
    sqlx::query("UPDATE bills SET created_at='2025-01-02T15:59:59Z'::timestamptz + (id-$1)*interval '2 seconds' WHERE id=ANY($2)").bind(ids[0]).bind(&ids).execute(&app.db).await.unwrap();
    let mut exported = vec![];
    for page in 0..2 {
        let p=send(app.get(&token,&format!("/bills?startDate=2025-01-02&endDate=2025-01-02&keyword=%E5%A4%9C&sort=date,desc&size=2&page={page}")),200).await;
        assert_eq!(p["totalElements"], 3);
        exported.extend(
            p["content"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| b["id"].as_i64().unwrap()),
        );
    }
    ids.reverse();
    assert_eq!(ids, exported);
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn unicode_search_matches_fields_and_routes_without_folding_width() {
    let app = Server::new().await;
    let token = app.token("unicode").await;
    let mut data = bill();
    data["shipper"] = json!("ＡＢＣ运输公司");
    data["from"] = json!("Ａ站");
    data["to"] = json!("Ｂ站");
    data["tags"] = json!(["Ｘ班"]);
    let saved = send(app.post(&token, "/bills", "wide", &data), 201).await;
    app.create(&token, "unrelated").await;
    for (field, term) in [
        ("shipper", "ａｂｃ"),
        ("keyword", "ａｂｃ"),
        ("keyword", "ａ站到ｂ站"),
        ("keyword", "ｘ班"),
    ] {
        let page = send(app.get(&token, "/bills").query(&[(field, term)]), 200).await;
        assert_eq!(page["totalElements"], 1, "{field}={term}");
        assert_eq!(page["content"][0]["id"], saved["id"]);
    }
    for word in ["abc", "%", "_"] {
        let page = send(app.get(&token, "/bills").query(&[("keyword", word)]), 200).await;
        assert_eq!(page["totalElements"], 0);
    }
    for (word, count) in [("ａｂｃ", 2), ("ａ站", 1), ("ｂ站", 1)] {
        let rows = send(
            app.get(&token, "/bills/search-suggestions")
                .query(&[("keyword", word)]),
            200,
        )
        .await;
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), count);
        assert_eq!(rows.last().unwrap()["text"], "Ａ站 → Ｂ站");
    }
    let names = send(
        app.get(&token, "/bills/shipper-suggestions")
            .query(&[("keyword", "ａｂｃ")]),
        200,
    )
    .await;
    assert_eq!(names[0]["value"], saved["shipper"]);
}

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh test"]
async fn empty_status_is_omitted_but_invalid_status_is_rejected() {
    let app = Server::new().await;
    let t = app.token("empty-status").await;
    let id = app.create(&t, "first").await;
    app.create(&t, "second").await;
    send(app.payment(&t, id, "pay", "100"), 201).await;
    let all = send(app.get(&t, "/bills"), 200).await;
    assert_eq!(all["totalElements"], 2);
    for blank in ["", " ", "\t", "  "] {
        let query = app.get(&t, "/bills").query(&[("status", blank)]);
        assert_eq!(send(query, 200).await, all);
    }
    send(app.get(&t, "/bills").query(&[("status", "　")]), 400).await;
    let paid = send(app.get(&t, "/bills?status=PAID"), 200).await;
    assert_eq!(paid["totalElements"], 1);
    assert_eq!(paid["content"][0]["id"], id);
    send(app.get(&t, "/bills?status=unknown"), 400).await;
}

#[path = "postgres/ocr.rs"]
mod ocr;

#[path = "postgres/operations.rs"]
mod operations;
