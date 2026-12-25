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
    3,21,21,NOW(),NOW(),'create',SHA2('synthetic',256));
INSERT INTO payments (id,tenant_id,bill_id,amount,method,paid_at,idempotency_key,request_hash,
    status,reversed_at,reversed_by,reversal_reason,reversal_idempotency_key,reversal_request_hash,
    created_by,created_at)
VALUES (31,1,42,30.01,'CASH',NOW(),'p1',SHA2('synthetic',256),'ACTIVE',
        NULL,NULL,NULL,NULL,NULL,21,NOW()),
       (32,1,42,40,'OTHER',NOW(),'p2',SHA2('synthetic',256),'REVERSED',
        NOW(),21,'Test','r2',SHA2('synthetic',256),21,NOW());
START TRANSACTION READ ONLY;
SQL
    cat ops/source-ledger.sql
    echo 'COMMIT;'
} | docker run -i --rm --pull never --network none --user mysql \
    --tmpfs /var/lib/mysql:rw,mode=1777 --entrypoint sh "$image" -ec '
    mysqld --no-defaults --datadir=/var/lib/mysql --initialize-insecure --skip-log-bin --log-error=/tmp/init.log
    mysqld --no-defaults --datadir=/var/lib/mysql --skip-networking --mysqlx=OFF --socket=/tmp/s \
        --pid-file=/tmp/pid --skip-log-bin --log-error=/tmp/server.log --daemonize
    mysql --no-defaults --socket=/tmp/s --batch --raw --skip-column-names -uroot
    mysqladmin --no-defaults --socket=/tmp/s -uroot shutdown
'
