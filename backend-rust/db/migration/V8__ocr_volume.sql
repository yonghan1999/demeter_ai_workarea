-- Provision this identifier onto the corresponding private volume once.
-- Runtime roles may compare the two, never register a different volume.
CREATE TABLE ocr_volume (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    volume_id uuid NOT NULL DEFAULT gen_random_uuid()
);
INSERT INTO ocr_volume DEFAULT VALUES;
GRANT SELECT ON ocr_volume TO demeter_app, demeter_worker, demeter_admin, demeter_maintenance;

GRANT SELECT (completed_at) ON ocr_tasks TO demeter_admin;
GRANT SELECT (next_attempt_at, lease_until) ON ocr_tasks TO demeter_maintenance;
-- Accept imported tasks configured with the former maximum, keeping the default of 3.
ALTER TABLE ocr_tasks DROP CONSTRAINT ocr_tasks_max_attempts_check,
    ADD CONSTRAINT ocr_tasks_max_attempts_check CHECK (max_attempts BETWEEN 1 AND 20);

-- Prefix after "ocr-merge-" is always the public task UUID. Look up both
-- original positions and manually appended entries without scanning the ledger.
CREATE INDEX ocr_command_lookup ON commands (tenant_id, substr(command_key, 11, 36))
    WHERE operation='BILL_CREATED' AND left(command_key, 10)='ocr-merge-';
