ALTER TABLE bills
    ADD COLUMN deleted_at timestamptz,
    ADD COLUMN deleted_by bigint,
    ADD COLUMN delete_reason varchar(240),
    ADD FOREIGN KEY (tenant_id, deleted_by) REFERENCES accounts(tenant_id, id),
    ADD CONSTRAINT deletion_metadata CHECK (
        (deleted_at IS NULL AND deleted_by IS NULL AND delete_reason IS NULL) OR
        (deleted_at IS NOT NULL AND deleted_by IS NOT NULL AND delete_reason IS NOT NULL
            AND btrim(delete_reason) <> ''));
CREATE INDEX active_shipper ON bills(tenant_id,shipper,updated_at DESC,id DESC) WHERE deleted_at IS NULL;
CREATE INDEX active_routes ON bills(tenant_id,origin,destination) WHERE deleted_at IS NULL;

-- Existing edit snapshots retain their original shape. Restore replays use the same shape.
ALTER TABLE commands
    DROP CONSTRAINT commands_operation_check,
    DROP CONSTRAINT commands_check,
    ADD CONSTRAINT supported_operation CHECK (operation IN
        ('BILL_CREATED','BILL_UPDATED','PAYMENT_RECORDED','PAYMENT_REVERSED',
         'BILL_DELETED','BILLS_BATCH_DELETED','BILL_RESTORED')),
    ADD CONSTRAINT has_bill_snapshot CHECK (
        (operation IN ('BILL_UPDATED','BILL_RESTORED')) = (edit_response IS NOT NULL));
GRANT UPDATE (display_name) ON accounts TO demeter_app;
GRANT UPDATE (deleted_at,deleted_by,delete_reason) ON bills TO demeter_app;
