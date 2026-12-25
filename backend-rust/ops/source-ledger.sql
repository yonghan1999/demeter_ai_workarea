-- MySQL 8, read-only snapshot during the write freeze. One JSON array per line.
-- No raw keys or legacy request fingerprints leave the database.
WITH facts AS (
    SELECT 'BILL' AS kind,t.public_id AS tenant,b.id AS bill,0 AS receipt,
           CAST(b.amount*100 AS SIGNED) AS cents,LOWER(SHA2(b.creation_idempotency_key,256)) AS key_hash,
           b.version AS revision,CAST(b.paid_amount*100 AS SIGNED) AS net,b.status AS state,
           CAST(b.deleted_at IS NOT NULL AS UNSIGNED) AS deleted,b.code AS code,CAST(b.transport_date AS CHAR) AS day_of_trip,
           CAST(b.due_date AS CHAR) AS due
    FROM bills b JOIN tenants t ON t.id=b.tenant_id
    UNION ALL
    SELECT 'PAYMENT',t.public_id,p.bill_id,p.id,CAST(p.amount*100 AS SIGNED),
           LOWER(SHA2(p.idempotency_key,256)),NULL,NULL,LOWER(p.method),NULL,NULL,NULL,NULL
    FROM payments p JOIN tenants t ON t.id=p.tenant_id
    UNION ALL
    SELECT IF(p.reversed_by IS NULL,'ADMIN_REVERSAL','REVERSAL'),t.public_id,p.bill_id,p.id,
           CAST(p.amount*100 AS SIGNED),LOWER(SHA2(p.reversal_idempotency_key,256)),
           NULL,NULL,NULL,NULL,NULL,NULL,NULL
    FROM payments p JOIN tenants t ON t.id=p.tenant_id WHERE p.status='REVERSED'
)
SELECT JSON_ARRAY('source',COUNT(*) OVER(),kind,tenant,bill,receipt,cents,key_hash,revision,net,state,
                  deleted,code,day_of_trip,due) FROM facts;
