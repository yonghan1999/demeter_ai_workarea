#!/usr/bin/env bash
# Optional fixture for tests/cutover.py, run from backend-rust. No host mounts or TCP.
set -euo pipefail
image='mysql:8.4@sha256:b3b90af2a6552ae30c266fdb7d5dd55f3afb72404bb78d37fe8a23eb857fd3fb'
{
    echo 'CREATE DATABASE synthetic; USE synthetic;'
    # Reuse the legacy SQL schema. This is a SELECT test, not a Java migration test.
    printf '%s\n' ../backend/src/main/resources/db/migration/V*.sql | sort -V |
        while read -r migration; do
            cat "$migration"
            echo
        done
    cat <<'SQL'
INSERT INTO tenants (id,public_id,name,status,created_at,updated_at)
VALUES (1,'demo','Test','ACTIVE',NOW(),NOW());
INSERT INTO users (id,tenant_id,open_id,display_name,status,created_at,updated_at)
VALUES (21,1,'synthetic','Test','ACTIVE',NOW(),NOW());
INSERT INTO bills (id,tenant_id,code,shipper,shipper_normalized,transport_date,origin,destination,
    amount,paid_amount,status,version,created_by,updated_by,created_at,updated_at,
    creation_idempotency_key,creation_request_hash)
VALUES (42,1,'TR-20250101-153','Test','test','2025-01-01','A','B',100,30.01,'PARTIALLY_PAID',
    3,21,21,NOW(),NOW(),'ocr-merge-02d404ee-7f3c-4d12-b3e1-c397cb123456-1',SHA2('synthetic',256));
INSERT INTO payments (id,tenant_id,bill_id,amount,method,paid_at,idempotency_key,request_hash,
    status,reversed_at,reversed_by,reversal_reason,reversal_idempotency_key,reversal_request_hash,
    created_by,created_at)
VALUES (31,1,42,30.01,'CASH',NOW(),'ocr-payment-02d404ee-7f3c-4d12-b3e1-c397cb123456-1',SHA2('synthetic',256),'ACTIVE',
        NULL,NULL,NULL,NULL,NULL,21,NOW()),
       (32,1,42,40,'OTHER',NOW(),'p2',SHA2('synthetic',256),'REVERSED',
        NOW(),21,'Test','r2',SHA2('synthetic',256),21,NOW());
SQL
    if [ "${1:-ledger}" = ocr ]; then
        python3 - <<'PY'
from pathlib import Path
print("SET @fixture = CONVERT(UNHEX('" + Path("tests/candidates.json").read_bytes().hex() + "') USING utf8mb4);")
PY
        cat <<'SQL'
SET @id='02d404ee-7f3c-4d12-b3e1-c397cb123456';
SET @image=FROM_BASE64('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=');
INSERT INTO ocr_tasks (id,public_id,tenant_id,created_by,status,storage_key,original_filename,content_type,size_bytes,
    content_sha256,idempotency_key,request_hash,provider,result_json,max_attempts,next_attempt_at,
    completed_at,created_at,updated_at)
VALUES (1,@id,1,21,'SUCCEEDED','fixture','demo.png','image/png',OCTET_LENGTH(@image),SHA2(@image,256),
    'synthetic',SHA2('synthetic',256),'test',@fixture,3,NOW(),NOW(),NOW(),NOW());
INSERT INTO ocr_retry_commands (tenant_id,task_id,idempotency_key,request_hash,task_version,created_by,created_at)
VALUES (1,1,'retry-legacy',SHA2('synthetic',256),0,21,NOW());
START TRANSACTION READ ONLY;
SQL
        cat ops/source-ocr.sql
    else
        echo 'START TRANSACTION READ ONLY;'
        cat ops/source-ledger.sql
    fi
    echo 'COMMIT;'
} | docker run -i --rm --pull never --network none --user mysql \
    --tmpfs /var/lib/mysql:rw,mode=1777 --entrypoint sh "$image" -ec '
    mysqld --no-defaults --datadir=/var/lib/mysql --initialize-insecure --skip-log-bin --log-error=/tmp/init.log
    mysqld --no-defaults --datadir=/var/lib/mysql --skip-networking --mysqlx=OFF --socket=/tmp/s \
        --pid-file=/tmp/pid --skip-log-bin --log-error=/tmp/server.log --daemonize
    mysql --no-defaults --socket=/tmp/s --default-character-set=utf8mb4 --batch --raw --skip-column-names -uroot
    mysqladmin --no-defaults --socket=/tmp/s -uroot shutdown
'
