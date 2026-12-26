-- A table-level grant covers every column. A column grant must cover each
-- listed field. Check each privilege separately (Postgres treats a list as OR).
WITH required(group_name,rel,access,fields) AS (VALUES
    ('demeter_app','tenants','INSERT','tenant_id,name'),
    ('demeter_app','accounts','INSERT','tenant_id,app_id,open_id,display_name'),
    ('demeter_app','accounts','UPDATE','display_name'),
    ('demeter_app','bill_sequences','INSERT','tenant_id'),
    ('demeter_app','bill_sequences','UPDATE','last_value'),
    ('demeter_app','sessions','INSERT','tenant_id,user_id,token_digest,expires_at'),
    ('demeter_app','sessions','UPDATE','revoked_at'),
    ('demeter_app','bills','INSERT','tenant_id,code,shipper,vehicle_cargo,transport_date,origin,destination,amount_cents,due_date,tags,created_by,updated_by'),
    ('demeter_app','bills','UPDATE','shipper,vehicle_cargo,transport_date,origin,destination,amount_cents,due_date,tags,version,updated_at,updated_by,deleted_at,deleted_by,delete_reason'),
    ('demeter_app','payments','INSERT','tenant_id,bill_id,amount_cents,method,paid_at,reference_no,note,created_by,source_key'),
    ('demeter_app','reversals','INSERT','tenant_id,bill_id,payment_id,reason,created_by'),
    ('demeter_app','commands','INSERT','tenant_id,operation,command_key,fingerprint,bill_id,payment_id,edit_response'),
    ('demeter_app','audit_events','INSERT','tenant_id,user_id,action,resource_id,request_id,details'),
    ('demeter_app','ocr_tasks','INSERT','tenant_id,created_by,public_id,upload_key,digest,original_filename,content_type,size_bytes,hint'),
    ('demeter_app','ocr_retries','INSERT','tenant_id,command_key,task_id'),
    ('demeter_app','ocr_tasks','UPDATE','status,attempt_count,version,next_attempt_at,started_at,completed_at,error_code,error_message,updated_at'),

    ('demeter_admin','accounts','UPDATE','active'),
    ('demeter_admin','tenants','UPDATE','active'),
    ('demeter_admin','admin_sessions','UPDATE','revoked_at'),
    ('demeter_admin','sessions','SELECT','tenant_id,user_id,revoked_at,expires_at'),
    ('demeter_admin','sessions','UPDATE','revoked_at'),
    ('demeter_admin','bills','UPDATE','deleted_at,deleted_by,delete_reason,updated_at,updated_by,version'),
    ('demeter_admin','payments','SELECT','id,tenant_id,bill_id,amount_cents,method,paid_at,reference_no,note,created_at'),
    ('demeter_admin','reversals','INSERT','tenant_id,bill_id,payment_id,reason,created_by'),
    ('demeter_admin','audit_events','INSERT','tenant_id,actor_kind,action,resource_id,request_id,details'),
    ('demeter_admin','ocr_tasks','SELECT','id,public_id,tenant_id,status,error_code,created_at,updated_at,attempt_count,max_attempts,cleanup_started_at,version,error_message,next_attempt_at,completed_at'),
    ('demeter_admin','ocr_tasks','UPDATE','status,attempt_count,next_attempt_at,started_at,completed_at,error_code,error_message,updated_at,version'),

    ('demeter_worker','bills','SELECT','tenant_id,shipper,origin,destination,vehicle_cargo,updated_at,id,deleted_at'),
    ('demeter_worker','audit_events','INSERT','tenant_id,user_id,action,resource_id,request_id,details'),
    ('demeter_worker','ocr_tasks','UPDATE','status,attempt_count,version,next_attempt_at,started_at,completed_at,error_code,error_message,updated_at,lease_until,result'),

    ('demeter_maintenance','maintenance_runs','INSERT','job'),
    ('demeter_maintenance','maintenance_runs','UPDATE','status,counts,alert,finished_at'),
    ('demeter_maintenance','sessions','SELECT','id,expires_at,revoked_at'),
    ('demeter_maintenance','admin_sessions','SELECT','id,expires_at,revoked_at'),
    ('demeter_maintenance','bills','SELECT','tenant_id,id,amount_cents'),
    ('demeter_maintenance','payments','SELECT','tenant_id,id,bill_id,amount_cents'),
    ('demeter_maintenance','reversals','SELECT','tenant_id,bill_id,payment_id'),
    ('demeter_maintenance','ocr_tasks','SELECT','id,tenant_id,public_id,completed_at,storage_deleted_at,cleanup_started_at,status,created_at,next_attempt_at,lease_until'),
    ('demeter_maintenance','ocr_tasks','UPDATE','cleanup_started_at,storage_deleted_at,updated_at')
), tables(group_name,access,relations) AS (VALUES
    ('demeter_app','SELECT','tenants,accounts,bill_sequences,sessions,bills,payments,reversals,commands,ocr_tasks,ocr_retries'),
    ('demeter_admin','SELECT','admin_sessions,admin_commands,admin_directory,tenants,bills,reversals,bill_balances,maintenance_runs,audit_events'),
    ('demeter_admin','INSERT','admin_sessions,admin_commands'),
    ('demeter_worker','SELECT','ocr_tasks'),
    ('demeter_maintenance','SELECT','maintenance_runs'),
    ('demeter_maintenance','DELETE','sessions,admin_sessions,maintenance_runs')
)
SELECT failures=0 AND versions[1:$2]=ARRAY(SELECT n::text FROM generate_series(1,$2) n)
   AND NOT EXISTS (
       SELECT FROM required CROSS JOIN LATERAL unnest(string_to_array(fields,',')) col
       WHERE group_name=$1 AND has_column_privilege(rel,col,access) IS NOT TRUE)
   AND NOT EXISTS (
       SELECT FROM tables CROSS JOIN LATERAL unnest(string_to_array(relations,',')) tab
       WHERE group_name=$1 AND has_table_privilege(tab,access) IS NOT TRUE)
FROM runtime_schema_status
