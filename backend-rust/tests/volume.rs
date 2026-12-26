//! Only the fresh, isolated PostgreSQL sandbox gets automatic provisioning.
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::{env, path::PathBuf, process::Command};

#[tokio::test]
#[ignore = "requires scripts/sandbox.sh"]
async fn bind_sandbox_volume() {
    let options = env::var("DEMETER_DATABASE_URL")
        .unwrap()
        .parse::<PgConnectOptions>()
        .unwrap();
    assert_eq!(options.get_host(), "127.0.0.1");
    assert_eq!(options.get_database(), Some("phase1_sandbox"));
    assert_eq!(options.get_username(), "sandbox_runner");
    let root = PathBuf::from(env::var("DEMETER_OCR_ROOT").unwrap())
        .canonicalize()
        .unwrap();
    assert!(root.starts_with(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target")));
    assert_eq!(root.read_dir().unwrap().count(), 0);
    let mut conn = PgConnection::connect_with(&options).await.unwrap();
    let id: String = sqlx::query_scalar("SELECT volume_id::text FROM demeter.ocr_volume")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let bind = |key: &str| {
        Command::new("python3")
            .arg("scripts/bind-ocr-volume.py")
            .arg(&root)
            .arg(key)
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(bind(&id));
    assert!(bind(&id));
    assert!(!bind(&uuid::Uuid::new_v4().to_string()));
}
