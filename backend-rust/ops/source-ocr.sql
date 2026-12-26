-- MySQL 8, frozen read-only export. Contains private OCR text. Keep offline.
WITH facts AS (
    SELECT JSON_ARRAY('MANIFEST',1) AS payload
    UNION ALL
    SELECT JSON_ARRAY('TASK',t.public_id,q.public_id,q.id,q.created_by,q.version,LOWER(q.status),
        q.attempt_count,q.max_attempts,LOWER(SHA2(q.idempotency_key,256)),LOWER(q.content_sha256),
        q.size_bytes,LOWER(q.content_type),LOWER(SHA2(TRIM(COALESCE(q.recognition_hint,'')),256)),
        CAST(q.storage_cleanup_started_at IS NOT NULL AS UNSIGNED),
        CAST(q.storage_deleted_at IS NOT NULL AS UNSIGNED),q.last_error_code,q.result_json)
    FROM ocr_tasks q JOIN tenants t ON t.id=q.tenant_id
    UNION ALL
    SELECT JSON_ARRAY('RETRY',t.public_id,q.public_id,LOWER(SHA2(r.idempotency_key,256)))
    FROM ocr_retry_commands r JOIN tenants t ON t.id=r.tenant_id
    LEFT JOIN ocr_tasks q ON q.id=r.task_id AND q.tenant_id=r.tenant_id
    UNION ALL
    SELECT JSON_ARRAY('BILL',t.public_id,b.id,0,LOWER(SHA2(b.creation_idempotency_key,256)))
    FROM bills b JOIN tenants t ON t.id=b.tenant_id
    WHERE BINARY LEFT(b.creation_idempotency_key,10)='ocr-merge-'
    UNION ALL
    SELECT JSON_ARRAY('PAYMENT',t.public_id,p.bill_id,p.id,LOWER(SHA2(p.idempotency_key,256)))
    FROM payments p JOIN tenants t ON t.id=p.tenant_id
    WHERE BINARY LEFT(p.idempotency_key,12)='ocr-payment-'
)
SELECT JSON_ARRAY('source',COUNT(*) OVER(),CAST(payload AS JSON)) FROM facts;
