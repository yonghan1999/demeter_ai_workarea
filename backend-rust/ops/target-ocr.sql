-- PostgreSQL, frozen read-only export. Contains private OCR text. Keep offline.
WITH facts AS (
    SELECT jsonb_build_array('MANIFEST',1) AS payload
    UNION ALL
    SELECT jsonb_build_array('TASK',tenant_id,public_id,id,created_by,version,status,
        attempt_count,max_attempts,encode(sha256(convert_to(upload_key,'UTF8')),'hex'),encode(digest,'hex'),
        size_bytes,content_type,encode(sha256(convert_to(hint,'UTF8')),'hex'),
        (cleanup_started_at IS NOT NULL)::int,(storage_deleted_at IS NOT NULL)::int,error_code,result::text)
    FROM demeter.ocr_tasks
    UNION ALL
    SELECT jsonb_build_array('RETRY',r.tenant_id,q.public_id,encode(sha256(convert_to(r.command_key,'UTF8')),'hex'))
    FROM demeter.ocr_retries r LEFT JOIN demeter.ocr_tasks q ON q.id=r.task_id AND q.tenant_id=r.tenant_id
    UNION ALL
    SELECT jsonb_build_array('BILL',tenant_id,bill_id,0,encode(sha256(convert_to(command_key,'UTF8')),'hex'))
    FROM demeter.commands WHERE operation='BILL_CREATED' AND left(command_key,10)='ocr-merge-'
    UNION ALL
    SELECT jsonb_build_array('PAYMENT',tenant_id,bill_id,payment_id,encode(sha256(convert_to(command_key,'UTF8')),'hex'))
    FROM demeter.commands WHERE operation='PAYMENT_RECORDED' AND left(command_key,12)='ocr-payment-'
)
SELECT jsonb_build_array('target',count(*) OVER(),payload)::text FROM facts;
