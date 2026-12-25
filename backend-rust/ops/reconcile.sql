-- PostgreSQL 16+, run on a consistent snapshot with a dedicated read-only verifier.
BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
SET LOCAL search_path TO demeter;
SELECT tenant_id,deleted_at IS NOT NULL AS deleted,status,count(*) AS bills,
       sum(amount_cents) AS total_cents,sum(paid_cents) AS net_cents,
       sum(outstanding_cents) AS outstanding_cents
FROM bill_balances GROUP BY 1,2,3 ORDER BY 1,2,3;
SELECT tenant_id,id,code,version,amount_cents,paid_cents,outstanding_cents,status,deleted_at
FROM bill_balances ORDER BY tenant_id,id;
SELECT p.tenant_id,p.bill_id,count(*) AS receipts,count(r.payment_id) AS reversals,
       sum(p.amount_cents) AS gross_cents,
       coalesce(sum(p.amount_cents) FILTER(WHERE r.payment_id IS NOT NULL),0) AS reversed_cents
FROM payments p LEFT JOIN reversals r ON (p.tenant_id,p.bill_id,p.id)=(r.tenant_id,r.bill_id,r.payment_id)
GROUP BY 1,2 ORDER BY 1,2;
-- These two anomaly queries must return zero rows.
SELECT tenant_id,id FROM bill_balances
WHERE paid_cents<0 OR outstanding_cents<0 OR amount_cents<>paid_cents+outstanding_cents;
SELECT t.tenant_id FROM tenants t LEFT JOIN bill_sequences s USING(tenant_id)
LEFT JOIN bills b USING(tenant_id) GROUP BY 1,s.last_value
HAVING s.last_value IS NULL OR s.last_value<max(substring(b.code FROM '^TR-[0-9]{8}-([0-9]+)$')::numeric);
SELECT a.tenant_id,a.id,a.active,t.active AS tenant_active FROM accounts a JOIN tenants t USING(tenant_id)
ORDER BY 1,2;
SELECT tenant_id,operation,count(*) AS commands FROM commands GROUP BY 1,2 ORDER BY 1,2;
SELECT tenant_id,action,count(*) AS events FROM audit_events GROUP BY 1,2 ORDER BY 1,2;
SELECT tenant_id,public_id,status,version,attempt_count,storage_deleted_at IS NOT NULL AS cleaned,
       jsonb_array_length(result->'bills') AS candidates FROM ocr_tasks ORDER BY 1,2;
-- No image, hint, session digest or recognition text is printed.
SELECT tenant_id,public_id,ordinality,encode(sha256(convert_to(candidate::text,'UTF8')),'hex') AS candidate_comparison
FROM ocr_tasks CROSS JOIN LATERAL jsonb_array_elements(result->'bills') WITH ORDINALITY AS item(candidate,ordinality)
ORDER BY 1,2,3;
SELECT sequencename,last_value FROM pg_sequences WHERE schemaname='demeter' ORDER BY 1;
SELECT (SELECT max(id) FROM accounts) AS max_user,(SELECT max(id) FROM bills) AS max_bill,
       (SELECT max(id) FROM payments) AS max_payment,(SELECT max(id) FROM ocr_tasks) AS max_task,
       (SELECT max(id) FROM audit_events) AS max_audit;
SELECT count(*) AS active_sessions FROM sessions WHERE revoked_at IS NULL AND expires_at>now();
COMMIT;
