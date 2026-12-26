//! Offline restore drill only. Never accept an arbitrary database or document directory.
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::{env, fs, path::PathBuf};

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh restore"]
async fn cold_copy_with_volume() {
    let url = env::var("DEMETER_TEST_OWNER")
        .unwrap()
        .parse::<PgConnectOptions>()
        .unwrap();
    assert_eq!(url.get_host(), "127.0.0.1");
    assert_eq!(url.get_database(), Some("phase1_sandbox"));
    assert_eq!(url.get_username(), "sandbox_migrator");
    let db = PgPool::connect_with(url.options([("search_path", "demeter")]))
        .await
        .unwrap();
    let root = PathBuf::from(env::var("DEMETER_OCR_ROOT").unwrap())
        .canonicalize()
        .unwrap();
    assert!(root.starts_with(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target")));
    let expected: String = sqlx::query_scalar("SELECT volume_id::text FROM ocr_volume")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(root.join(".demeter-volume"))
            .unwrap()
            .trim(),
        expected
    );
    let public = "02d404ee-7f3c-4d12-b3e1-c397cb123456";
    let path = root.join(format!("{:x}-{public}.image", Sha256::digest("demo")));
    use base64::{Engine, engine::general_purpose::STANDARD};
    let image=STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=").unwrap();
    let bytes = image.as_slice();
    if env::var("DEMETER_DRILL").unwrap() == "seed" {
        let mut tx = db.begin().await.unwrap();
        sqlx::raw_sql("INSERT INTO tenants(tenant_id) VALUES('demo');
            INSERT INTO accounts(id,tenant_id,app_id,open_id,display_name) VALUES(21,'demo','app','synthetic','演练');
            INSERT INTO sessions(tenant_id,user_id,token_digest,expires_at,revoked_at) VALUES('demo',21,sha256('synthetic'::bytea),now()+interval '1 day',now());
            INSERT INTO bill_sequences VALUES('demo',153);
            INSERT INTO bills(id,tenant_id,code,shipper,transport_date,origin,destination,amount_cents,created_by,updated_by,version)
                VALUES(42,'demo','TR-20250101-153','合成','2025-01-01','甲','乙',10000,21,21,3);
            INSERT INTO payments(id,tenant_id,bill_id,amount_cents,method,paid_at,created_by,source_key)
                VALUES(31,'demo',42,3001,'cash',now(),21,'ocr-payment-02d404ee-7f3c-4d12-b3e1-c397cb123456-1'),(32,'demo',42,4000,'other',now(),21,'p2');
            INSERT INTO reversals VALUES('demo',42,32,'冲正',21,now());
            INSERT INTO audit_events(tenant_id,user_id,action,resource_id,request_id,details) VALUES('demo',21,'PAYMENT_REVERSED',32,'synthetic','{}');
            INSERT INTO commands(tenant_id,operation,command_key,fingerprint,bill_id,payment_id)
                VALUES('demo','BILL_CREATED','ocr-merge-02d404ee-7f3c-4d12-b3e1-c397cb123456-1',sha256('create'::bytea),42,NULL),
                      ('demo','PAYMENT_RECORDED','ocr-payment-02d404ee-7f3c-4d12-b3e1-c397cb123456-1',sha256('first'::bytea),42,31),
                      ('demo','PAYMENT_RECORDED','p2',sha256('second'::bytea),42,32),
                      ('demo','PAYMENT_REVERSED','r2',sha256('reverse'::bytea),42,32);
            SELECT setval(pg_get_serial_sequence('accounts','id'),21,true);
            SELECT setval(pg_get_serial_sequence('payments','id'),32,true);
            SELECT setval(pg_get_serial_sequence('bills','id'),42,true);").execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO ocr_tasks(tenant_id,created_by,public_id,upload_key,digest,original_filename,content_type,size_bytes,hint,status,completed_at,result)
            VALUES('demo',21,$1,'synthetic',$2,'demo.png','image/png',$3,'','succeeded',now(),$4)")
            .bind(public).bind(Sha256::digest(bytes).as_slice()).bind(bytes.len() as i64)
            .bind(serde_json::from_slice::<serde_json::Value>(include_bytes!("candidates.json")).unwrap()).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO ocr_retries(tenant_id,task_id,command_key) VALUES('demo',1,'retry-legacy')")
            .execute(&mut *tx).await.unwrap();
        fs::write(&path, bytes).unwrap();
        tx.commit().await.unwrap();
    } else {
        assert_eq!(env::var("DEMETER_DRILL").unwrap(), "verify")
    }
    sqlx::raw_sql(include_str!("../ops/reconcile.sql"))
        .execute(&db)
        .await
        .unwrap();
    let ledger:(i64,i64,i64,i64,i64,i64,i64,i64)=sqlx::query_as("SELECT amount_cents,paid_cents,outstanding_cents,version,
        (SELECT count(*) FROM payments),(SELECT count(*) FROM reversals),(SELECT count(*) FROM commands),
        (SELECT count(*) FROM audit_events) FROM bill_balances WHERE tenant_id='demo' AND id=42").fetch_one(&db).await.unwrap();
    assert_eq!(ledger, (10000, 3001, 6999, 3, 2, 1, 4, 1));
    let identity: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM accounts JOIN sessions ON user_id=accounts.id
        WHERE user_id=21 AND accounts.tenant_id='demo' AND revoked_at IS NOT NULL)
        AND (SELECT last_value FROM bill_sequences WHERE tenant_id='demo')=153
        AND (SELECT last_value FROM bills_id_seq)=42",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(identity);
    let (digest,a,b):(Vec<u8>,String,String)=sqlx::query_as("SELECT digest,result#>>'{bills,0,externalId}',result#>>'{bills,1,externalId}' FROM ocr_tasks WHERE public_id=$1").bind(public).fetch_one(&db).await.unwrap();
    assert_eq!((a.as_str(), b.as_str()), ("first", "second"));
    assert_eq!(digest, Sha256::digest(fs::read(path).unwrap()).as_slice());
    println!(
        "verified cents total=10000 received=3001 due=6999, reversed=4000, audit, replay, session, OCR order and volume"
    );
    compare(
        &db,
        "tests/cutover.py",
        include_str!("../ops/target-ledger.sql"),
    )
    .await;
    compare(
        &db,
        "tests/ocr-cutover.py",
        include_str!("../ops/target-ocr.sql"),
    )
    .await;
    db.close().await;
}

async fn compare(db: &PgPool, script: &str, query: &str) {
    let lines: Vec<String> = sqlx::query_scalar(query).fetch_all(db).await.unwrap();
    let mut compare = std::process::Command::new("python3")
        .arg(script)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    compare
        .stdin
        .take()
        .unwrap()
        .write_all(lines.join("\n").as_bytes())
        .unwrap();
    assert!(compare.wait().unwrap().success());
}
