-- PostgreSQL, a single snapshot. The two reversal namespaces must not be mixed.
WITH facts(kind,tenant,bill,receipt,cents,key_hash,revision,net,state,deleted,code,day_of_trip,due) AS (
    SELECT 'BILL',b.tenant_id,b.id,0,b.amount_cents,encode(sha256(convert_to(c.command_key,'UTF8')),'hex'),
           b.version,b.paid_cents,b.status,(b.deleted_at IS NOT NULL)::int,b.code,
           to_char(b.transport_date,'YYYY-MM-DD'),to_char(b.due_date,'YYYY-MM-DD')
    FROM demeter.bill_balances b LEFT JOIN demeter.commands c
      ON (c.tenant_id,c.bill_id)=(b.tenant_id,b.id) AND c.operation='BILL_CREATED'
    UNION ALL
    SELECT 'PAYMENT',p.tenant_id,p.bill_id,p.id,p.amount_cents,
           encode(sha256(convert_to(c.command_key,'UTF8')),'hex'),NULL,NULL,p.method,NULL,NULL,NULL,NULL
    FROM demeter.payments p LEFT JOIN demeter.commands c
      ON (c.tenant_id,c.bill_id,c.recorded_payment_id,c.command_key)=(p.tenant_id,p.bill_id,p.id,p.source_key)
    UNION ALL
    SELECT CASE WHEN r.created_by IS NULL THEN 'ADMIN_REVERSAL' ELSE 'REVERSAL' END,
           r.tenant_id,r.bill_id,r.payment_id,p.amount_cents,
           encode(sha256(convert_to(CASE WHEN r.created_by IS NULL THEN a.command_key ELSE c.command_key END,'UTF8')),'hex'),
           NULL,NULL,NULL,NULL,NULL,NULL,NULL
    FROM demeter.reversals r JOIN demeter.payments p
      ON (p.tenant_id,p.bill_id,p.id)=(r.tenant_id,r.bill_id,r.payment_id)
    LEFT JOIN demeter.commands c ON (c.tenant_id,c.payment_id)=(r.tenant_id,r.payment_id) AND c.operation='PAYMENT_REVERSED'
    LEFT JOIN demeter.admin_commands a ON a.reversed_payment_id=r.payment_id
)
SELECT jsonb_build_array('target',count(*) OVER(),kind,tenant,bill,receipt,cents,key_hash,revision,net,state,
                        deleted,code,day_of_trip,due)::text FROM facts;
