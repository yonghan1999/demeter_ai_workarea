-- Preserve imported names. Only infer a missing name for a single-account book.
UPDATE tenants t SET name=left(a.display_name,117)||'的账本'
FROM (
    SELECT tenant_id,min(display_name) AS display_name FROM accounts
    GROUP BY tenant_id HAVING count(*)=1
) a WHERE a.tenant_id=t.tenant_id AND t.name IS NULL;
GRANT INSERT(name) ON tenants TO demeter_app;
