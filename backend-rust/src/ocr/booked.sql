-- Read the original, one-based suffix without reassigning an identity to
-- manual rows. A payment key is evidence only when linked to the same bill.
WITH linked AS (
    SELECT t.public_id, t.n, c.tenant_id, c.bill_id, substr(c.command_key,48) AS suffix
    FROM unnest($2::text[],$3::int[]) t(public_id,n)
    JOIN commands c ON c.tenant_id=$1 AND c.operation='BILL_CREATED'
        AND left(c.command_key,10)='ocr-merge-' AND substr(c.command_key,11,36)=t.public_id
        AND substr(c.command_key,47,1)='-'
), located AS (
    SELECT *, CASE WHEN suffix ~ '^[1-9][0-9]{0,2}$' THEN suffix::int END AS pos
    FROM linked
)
SELECT c.public_id, jsonb_strip_nulls(jsonb_build_object(
    'index',c.pos-1, 'manualId',CASE WHEN c.pos IS NULL THEN c.suffix END,
    'billId',c.bill_id, 'deleted',b.deleted_at IS NOT NULL,
    'payment',CASE WHEN r.payment_id IS NOT NULL THEN 'reversed'
                   WHEN p.payment_id IS NOT NULL THEN 'active' END))
FROM located c
JOIN bills b ON b.tenant_id=c.tenant_id AND b.id=c.bill_id
LEFT JOIN commands p ON p.tenant_id=c.tenant_id AND p.bill_id=c.bill_id
    AND p.operation='PAYMENT_RECORDED' AND p.command_key='ocr-payment-'||c.public_id||'-'||c.suffix
LEFT JOIN reversals r ON (r.tenant_id,r.bill_id,r.payment_id)=(p.tenant_id,p.bill_id,p.payment_id)
WHERE c.pos BETWEEN 1 AND least(c.n,100) OR c.suffix ~ '^extra-[A-Za-z0-9_-]+$'
ORDER BY c.pos, c.suffix
