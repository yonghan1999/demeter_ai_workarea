-- Expose only version numbers and failure count, never history rows or scripts.
CREATE VIEW runtime_schema_status AS
SELECT coalesce(array_agg(version::text ORDER BY installed_rank)
           FILTER (WHERE success AND version IS NOT NULL AND type='SQL'), ARRAY[]::text[]) AS versions,
       count(*) FILTER (WHERE NOT success) AS failures
FROM demeter.flyway_schema_history;
GRANT SELECT ON runtime_schema_status TO demeter_app,demeter_admin,demeter_worker,demeter_maintenance;
