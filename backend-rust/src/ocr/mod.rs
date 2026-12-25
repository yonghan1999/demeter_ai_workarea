pub mod provider;
pub mod storage;
pub mod worker;
use crate::{
    billing::Page,
    chain::BusinessChainExecutor as Chain,
    db,
    error::{Error, Result},
    identity::Actor,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use storage::Storage;
use uuid::Uuid;

pub struct Upload {
    pub bytes: Vec<u8>,
    pub name: String,
    pub mime: String,
    pub hint: String,
}

fn dimensions(mime: &str, b: &[u8]) -> Result<()> {
    let matches = match mime {
        "image/png" => b.starts_with(b"\x89PNG\r\n\x1a\n") && b.get(12..16) == Some(b"IHDR"),
        "image/jpeg" => b.starts_with(&[255, 216, 255]),
        "image/webp" => b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP"),
        "image/heic" | "image/heif" => {
            b.get(4..8) == Some(b"ftyp")
                && matches!(
                    b.get(8..12),
                    Some(b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1")
                )
        }
        "" => return Err(Error::rule("无法识别图片类型")),
        _ => return Err(Error::rule("仅支持 JPEG、PNG、WebP、HEIC 或 HEIF 图片")),
    };
    if !matches {
        return Err(Error::rule("图片内容与声明的文件类型不一致"));
    }
    let size = imagesize::blob_size(b).map_err(|_| Error::rule("无法解析识别图片"))?;
    if size.width == 0 || size.height == 0 {
        return Err(Error::rule("无法读取图片尺寸"));
    }
    if size.width > 12000 || size.height > 12000 || size.width * size.height > 40_000_000 {
        return Err(Error::rule("识别图片尺寸超过允许范围"));
    }
    Ok(())
}

impl Upload {
    fn validate(mut self) -> Result<Self> {
        if self.bytes.is_empty() {
            return Err(Error::rule("识别图片不能为空"));
        }
        if self.bytes.len() > 10 * 1024 * 1024 {
            return Err(Error::rule("识别图片超过允许的大小"));
        }
        if self.hint.contains('\0') || self.name.contains('\0') {
            return Err(Error::Malformed);
        }
        self.hint = self.hint.trim().into();
        let name = self
            .name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .trim();
        let mut n = 0;
        self.name = if name.is_empty() {
            "ocr-image".into()
        } else {
            name.chars()
                .rev()
                .take_while(|c| {
                    n += c.len_utf16();
                    n <= 255
                })
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect()
        };
        self.mime = self.mime.trim().to_ascii_lowercase();
        dimensions(&self.mime, &self.bytes)?;
        Ok(self)
    }
}

fn missing() -> Error {
    Error::NotFound("OCR task does not exist".into())
}

#[derive(sqlx::FromRow)]
pub struct Task {
    id: i64,
    public_id: String,
    status: String,
    original_filename: String,
    content_type: String,
    size_bytes: i64,
    digest: Vec<u8>,
    hint: String,
    result: Option<Value>,
    attempt_count: i32,
    max_attempts: i32,
    error_code: Option<String>,
    error_message: Option<String>,
    started_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    cleanup_started_at: Option<DateTime<Utc>>,
}

impl Task {
    pub fn response(&self, summary: bool) -> Value {
        let result = self.result.as_ref();
        let mut value = json!({"id":self.public_id,"status":self.status,"originalFilename":self.original_filename,
            "contentType":self.content_type,"sizeBytes":self.size_bytes,"currency":"CNY",
            "result":result.filter(|_|!summary),"provider":result.and_then(|v|v.get("provider")),
            "providerRequestId":result.and_then(|v|v.get("providerRequestId")),
            "attemptCount":self.attempt_count,"maxAttempts":self.max_attempts,"errorCode":self.error_code,
            "errorMessage":self.error_message,"startedAt":self.started_at,"completedAt":self.completed_at,
            "createdAt":self.created_at,"updatedAt":self.updated_at});
        value.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        value
    }
    fn replay(self, upload: &Upload, digest: &[u8]) -> Result<Self> {
        if self.digest != digest || self.hint != upload.hint || self.content_type != upload.mime {
            Err(Error::Conflict(
                "The Idempotency-Key was already used for a different OCR request",
            ))
        } else {
            Ok(self)
        }
    }
}

pub async fn get(pool: &PgPool, actor: &Actor, id: String) -> Result<Task> {
    Chain::start(id)
        .run(async |id| {
            sqlx::query_as("SELECT * FROM ocr_tasks WHERE tenant_id=$1 AND public_id=$2")
                .bind(&actor.user.tenant_id)
                .bind(id)
                .fetch_optional(pool)
                .await?
                .ok_or_else(missing)
        })
        .await?
        .finish(Ok)
}

pub async fn list(
    pool: &PgPool,
    actor: &Actor,
    page: Page,
    status: Option<String>,
) -> Result<(Vec<Task>, i64)> {
    let tenant = &actor.user.tenant_id;
    let mut tx = db::read(pool).await?;
    let data = Chain::start(page)
        .handle(Page::offset)?
        .run(async |offset| {
            let count=sqlx::query_scalar(
                "SELECT count(*) FROM ocr_tasks WHERE tenant_id=$1 AND ($2::text IS NULL OR status=$2)",
            )
            .bind(tenant).bind(&status).fetch_one(&mut *tx).await?;
            // Exclude full candidate arrays, potentially 100 MiB per page.
            let rows=sqlx::query_as(
                "SELECT id,public_id,status,original_filename,content_type,size_bytes,digest,hint,
                  attempt_count,max_attempts,error_code,error_message,started_at,completed_at,
                  created_at,updated_at,cleanup_started_at,result-'bills' AS result
                 FROM ocr_tasks WHERE tenant_id=$1 AND ($2::text IS NULL OR status=$2)
                 ORDER BY created_at DESC,id DESC LIMIT $3 OFFSET $4",
            )
            .bind(tenant).bind(&status).bind(page.size).bind(offset).fetch_all(&mut *tx).await?;
            Ok((rows,count))
        }).await?;
    tx.commit().await?;
    data.finish(Ok)
}

async fn previous(conn: &mut PgConnection, tenant: &str, key: &str) -> Result<Option<Task>> {
    Ok(
        sqlx::query_as("SELECT * FROM ocr_tasks WHERE tenant_id=$1 AND upload_key=$2")
            .bind(tenant)
            .bind(key)
            .fetch_optional(conn)
            .await?,
    )
}

pub async fn enqueue(
    pool: &PgPool,
    storage: &Storage,
    actor: &Actor,
    key: String,
    upload: Upload,
) -> Result<Task> {
    let tenant = &actor.user.tenant_id;
    let (mut upload, digest) = Chain::start(upload)
        .run(async |upload| {
            tokio::task::spawn_blocking(move || upload.validate())
                .await
                .map_err(|_| Error::Internal)?
        })
        .await?
        .finish(|upload| {
            let digest = Sha256::digest(&upload.bytes);
            (upload, digest)
        });
    if let Some(task) = previous(&mut *pool.acquire().await?, tenant, &key).await? {
        return task.replay(&upload, &digest);
    }
    let id = Uuid::new_v4().to_string();
    let size = upload.bytes.len() as i64;
    let pending = storage
        .store(tenant, &id, std::mem::take(&mut upload.bytes))
        .await?;
    let mut tx = db::write(pool).await?;
    let inserted: Option<Task> = Chain::start(())
        .run(async |()| actor.authorize_write(&mut tx).await)
        .await?
        .run(async |()| {
            let task = sqlx::query_as(
                "INSERT INTO ocr_tasks(tenant_id,created_by,public_id,upload_key,digest,
                   original_filename,content_type,size_bytes,hint)
                 VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)
                 ON CONFLICT (tenant_id,upload_key) DO NOTHING RETURNING *",
            )
            .bind(tenant)
            .bind(actor.user.id)
            .bind(&id)
            .bind(&key)
            .bind(digest.as_slice())
            .bind(&upload.name)
            .bind(&upload.mime)
            .bind(size)
            .bind(&upload.hint)
            .fetch_optional(&mut *tx)
            .await?;
            Ok(task)
        })
        .await?
        .into_inner();
    let Some(task) = inserted else {
        return previous(&mut tx, tenant, &key)
            .await?
            .ok_or(Error::Contention)?
            .replay(&upload, &digest);
    };
    db::audit(
        &mut tx,
        actor,
        "OCR_TASK_CREATED",
        task.id,
        json!({"task":id}),
    )
    .await?;
    // Once COMMIT is sent a lost acknowledgement must not delete a durable task's image.
    // Unreferenced objects from this narrow window are reclaimed after a grace period.
    pending.retain();
    tx.commit().await?;
    Ok(task)
}

pub async fn retry(
    pool: &PgPool,
    storage: &Storage,
    actor: &Actor,
    key: String,
    id: String,
) -> Result<Task> {
    let mut tx = db::write(pool).await?;
    let tenant = &actor.user.tenant_id;
    let task: Task = Chain::start(id)
        .run(async |id| {
            sqlx::query_as("SELECT * FROM ocr_tasks WHERE tenant_id=$1 AND public_id=$2 FOR UPDATE")
                .bind(tenant)
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(missing)
        })
        .await?
        .run(async |task| {
            actor.authorize_write(&mut tx).await?;
            Ok(task)
        })
        .await?
        .into_inner();
    let won=sqlx::query("INSERT INTO ocr_retries(tenant_id,command_key,task_id) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
        .bind(tenant).bind(&key).bind(task.id).execute(&mut *tx).await?.rows_affected();
    if won == 0 {
        let old: i64 = sqlx::query_scalar(
            "SELECT task_id FROM ocr_retries WHERE tenant_id=$1 AND command_key=$2",
        )
        .bind(tenant)
        .bind(key)
        .fetch_one(&mut *tx)
        .await?;
        return if old == task.id {
            Ok(task)
        } else {
            Err(Error::Conflict(
                "The Idempotency-Key was already used for a different OCR retry",
            ))
        };
    }
    let result = Chain::start(task)
        .handle(|task| {
            if task.status != "failed" {
                return Err(Error::rule("Only a failed OCR task can be retried"));
            }
            if task.cleanup_started_at.is_some()
                || !storage.path(tenant, &task.public_id)?.is_file()
            {
                return Err(Error::rule(
                    "The OCR source image retention period has expired",
                ));
            }
            Ok(task)
        })?
        .run(async |task| reset(&mut tx, tenant, task.id).await)
        .await?
        .run(async |task| {
            db::audit(
                &mut tx,
                actor,
                "OCR_TASK_RETRIED",
                task.id,
                json!({"task":task.public_id}),
            )
            .await?;
            Ok(task)
        })
        .await?;
    tx.commit().await?;
    result.finish(Ok)
}

async fn reset(conn: &mut PgConnection, tenant: &str, id: i64) -> Result<Task> {
    requeue(conn, tenant, id).await?;
    Ok(
        sqlx::query_as("SELECT * FROM ocr_tasks WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(id)
            .fetch_one(conn)
            .await?,
    )
}

pub(crate) async fn requeue(conn: &mut PgConnection, tenant: &str, id: i64) -> Result<()> {
    let changed=sqlx::query("UPDATE ocr_tasks SET status='pending',attempt_count=0,next_attempt_at=clock_timestamp(),
        started_at=NULL,completed_at=NULL,error_code=NULL,error_message=NULL,updated_at=clock_timestamp(),version=version+1
        WHERE tenant_id=$1 AND id=$2 AND status='failed' AND cleanup_started_at IS NULL")
        .bind(tenant).bind(id).execute(conn).await?;
    if changed.rows_affected() != 1 {
        return Err(Error::Conflict("Task cannot be retried"));
    }
    Ok(())
}
