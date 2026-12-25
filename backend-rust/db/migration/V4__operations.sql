-- A system operation must not be attributed to a Mini Program user.
ALTER TABLE audit_events
    ALTER COLUMN user_id DROP NOT NULL,
    ADD COLUMN actor_kind text NOT NULL DEFAULT 'user',
    ADD CONSTRAINT audit_actor CHECK (
        (user_id IS NOT NULL AND actor_kind='user') OR (user_id IS NULL AND actor_kind='admin'));
ALTER TABLE reversals ALTER COLUMN created_by DROP NOT NULL;
ALTER TABLE bills
    ALTER COLUMN updated_by DROP NOT NULL,
    DROP CONSTRAINT deletion_metadata,
    ADD CONSTRAINT deletion_metadata CHECK (
        (deleted_at IS NULL AND deleted_by IS NULL AND delete_reason IS NULL) OR
        (deleted_at IS NOT NULL AND delete_reason IS NOT NULL AND btrim(delete_reason)<>''
            AND (deleted_by IS NOT NULL OR updated_by IS NULL)));
CREATE TABLE admin_sessions (
    id bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
    token_digest bytea PRIMARY KEY CHECK(octet_length(token_digest)=32),
    grant_digest bytea NOT NULL CHECK(octet_length(grant_digest)=32),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz
);
CREATE TABLE admin_commands (
    operation text NOT NULL,
    command_key varchar(128) NOT NULL CHECK(command_key ~ '^[A-Za-z0-9._~:-]+$'),
    fingerprint bytea NOT NULL CHECK(octet_length(fingerprint)=32),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (operation,command_key)
);
CREATE TABLE maintenance_runs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    job text NOT NULL CHECK(job IN ('cleanup','reconcile')),
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at timestamptz,
    status text NOT NULL DEFAULT 'RUNNING' CHECK(status IN ('RUNNING','SUCCEEDED','FAILED','PARTIAL_FAILURE')),
    counts jsonb NOT NULL DEFAULT '{}',
    alert text,
    CHECK ((status='RUNNING')=(finished_at IS NULL))
);
CREATE INDEX latest_run ON maintenance_runs(job,id DESC);
CREATE INDEX expiring_sessions ON sessions(expires_at);
CREATE INDEX retained_images ON ocr_tasks(completed_at) WHERE storage_deleted_at IS NULL;

CREATE VIEW bill_balances WITH (security_invoker=true) AS
SELECT b.*, COALESCE(t.paid,0)::bigint AS paid_cents,
       b.amount_cents-COALESCE(t.paid,0)::bigint AS outstanding_cents,
       CASE WHEN COALESCE(t.paid,0)=0 THEN 'UNPAID'
            WHEN t.paid=b.amount_cents THEN 'PAID' ELSE 'PARTIALLY_PAID' END AS status
FROM bills b LEFT JOIN (
    SELECT p.tenant_id,p.bill_id,sum(p.amount_cents) AS paid
    FROM payments p LEFT JOIN reversals r ON (p.tenant_id,p.bill_id,p.id)=(r.tenant_id,r.bill_id,r.payment_id)
    WHERE r.payment_id IS NULL GROUP BY p.tenant_id,p.bill_id
) t ON (t.tenant_id,t.bill_id)=(b.tenant_id,b.id);

GRANT USAGE ON SCHEMA demeter TO demeter_admin,demeter_maintenance;
GRANT SELECT ON tenants,bills,payments,reversals,bill_balances,maintenance_runs TO demeter_admin;
GRANT SELECT(id,tenant_id,display_name,active,created_at),UPDATE(active) ON accounts TO demeter_admin;
GRANT UPDATE(active) ON tenants TO demeter_admin;
GRANT SELECT(tenant_id,user_id,revoked_at,expires_at),UPDATE(revoked_at) ON sessions TO demeter_admin;
GRANT UPDATE(deleted_at,deleted_by,delete_reason,updated_at,updated_by,version) ON bills TO demeter_admin;
GRANT INSERT(tenant_id,bill_id,payment_id,reason,created_by) ON reversals TO demeter_admin;
GRANT SELECT,INSERT ON admin_sessions,admin_commands TO demeter_admin;
GRANT UPDATE(revoked_at) ON admin_sessions TO demeter_admin;
GRANT SELECT,INSERT(tenant_id,actor_kind,action,resource_id,request_id,details) ON audit_events TO demeter_admin;
GRANT SELECT(id,public_id,tenant_id,status,error_code,created_at,updated_at,attempt_count,max_attempts,cleanup_started_at),
      UPDATE(status,attempt_count,next_attempt_at,started_at,completed_at,error_code,error_message,updated_at,version),
      SELECT(version) ON ocr_tasks TO demeter_admin;

GRANT SELECT,INSERT(job),UPDATE(status,counts,alert,finished_at) ON maintenance_runs TO demeter_maintenance;
GRANT DELETE,SELECT(id,expires_at,revoked_at) ON sessions,admin_sessions TO demeter_maintenance;
GRANT SELECT(id,tenant_id,public_id,completed_at,storage_deleted_at,cleanup_started_at,status,created_at),
      UPDATE(cleanup_started_at,storage_deleted_at,updated_at) ON ocr_tasks TO demeter_maintenance;
GRANT SELECT(tenant_id,id,amount_cents) ON bills TO demeter_maintenance;
GRANT SELECT(tenant_id,id,bill_id,amount_cents) ON payments TO demeter_maintenance;
GRANT SELECT(tenant_id,bill_id,payment_id) ON reversals TO demeter_maintenance;
GRANT DELETE ON maintenance_runs TO demeter_maintenance;

ALTER TABLE tenants ADD COLUMN name varchar(120);
-- Allow masked lookup without granting admin sessions raw OpenID or AppID access.
CREATE VIEW admin_directory WITH (security_barrier=true) AS
    SELECT id,tenant_id,active,display_name,created_at,
           CASE WHEN length(open_id)>8 THEN left(open_id,8)||'…' ELSE '…' END AS masked,
           sha256(convert_to(open_id,'UTF8')) AS lookup
    FROM accounts;
GRANT SELECT ON admin_directory TO demeter_admin;
GRANT SELECT(error_message,next_attempt_at) ON ocr_tasks TO demeter_admin;
