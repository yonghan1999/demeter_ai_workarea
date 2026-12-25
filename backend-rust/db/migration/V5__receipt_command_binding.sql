-- The authoritative key comes from the receipt, independently of the command import.
-- The existing FK in the other direction already verifies the tenant and parent bill.
ALTER TABLE commands ADD COLUMN recorded_payment_id bigint GENERATED ALWAYS AS
    (CASE WHEN operation='PAYMENT_RECORDED' THEN payment_id END) STORED,
    ADD UNIQUE (tenant_id,recorded_payment_id,command_key);
CREATE UNIQUE INDEX one_command_per_receipt ON commands(tenant_id,payment_id)
    WHERE operation='PAYMENT_RECORDED';

ALTER TABLE payments ADD COLUMN source_key varchar(128);
-- Upgrade a valid V4 ledger. Missing or ambiguous links must stop migration.
UPDATE payments p SET source_key=c.command_key
FROM commands c WHERE (c.tenant_id,c.bill_id,c.recorded_payment_id)=(p.tenant_id,p.bill_id,p.id);
ALTER TABLE payments ALTER COLUMN source_key SET NOT NULL,
    ADD CONSTRAINT receipt_command FOREIGN KEY (tenant_id,id,source_key)
        REFERENCES commands(tenant_id,recorded_payment_id,command_key)
        DEFERRABLE INITIALLY DEFERRED;
ALTER TABLE bills ADD CONSTRAINT valid_due_date CHECK (due_date >= transport_date);

GRANT INSERT(source_key) ON payments TO demeter_app;
REVOKE SELECT ON payments FROM demeter_admin;
GRANT SELECT(id,tenant_id,bill_id,amount_cents,method,paid_at,reference_no,note,created_by,created_at)
    ON payments TO demeter_admin;

-- System reversals use a separate command namespace. Leave pre-V5 references
-- unknown for manual reconciliation rather than guessing from keys or times.
ALTER TABLE admin_commands ADD COLUMN reversed_payment_id bigint
    REFERENCES payments(id) DEFERRABLE INITIALLY DEFERRED,
    ADD CHECK (reversed_payment_id IS NULL OR operation='ADMIN_PAYMENT_REVERSED');
CREATE INDEX admin_reversal_target ON admin_commands(reversed_payment_id)
    WHERE reversed_payment_id IS NOT NULL;
