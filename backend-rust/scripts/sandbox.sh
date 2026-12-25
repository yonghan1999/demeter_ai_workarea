#!/bin/sh
# New loopback-only cluster per invocation. Never target a caller-supplied database.
set -eu
cd "$(dirname "$0")/.."
case "${1:-}" in test|run|diff|migration) ;; *) echo 'usage: scripts/sandbox.sh test|run|diff|migration' >&2; exit 2 ;; esac
umask 077
mkdir -p target
work=$(mktemp -d "$PWD/target/pg.XXXXXXXX")
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
cleanup() {
    if [ -f "$work/data/postmaster.pid" ]; then pg_ctl -D "$work/data" -m fast -w stop; fi
    python3 -c 'import shutil,sys; shutil.rmtree(sys.argv[1])' "$work"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
initdb -D "$work/data" -U sandbox_owner --auth-local=trust --auth-host=scram-sha-256 \
    --locale=C --encoding=UTF8 --no-sync > "$work/init.log"
runner=$(python3 -c 'import secrets; print(secrets.token_hex(24))')
worker=$(python3 -c 'import secrets; print(secrets.token_hex(24))')
owner=$(python3 -c 'import secrets; print(secrets.token_hex(24))')
# Single-user provisioning before any listener starts. Each line is one statement.
postgres --single -D "$work/data" postgres > "$work/bootstrap.log" 2>&1 <<SQL
CREATE ROLE demeter_app NOLOGIN;
CREATE ROLE demeter_worker NOLOGIN;
CREATE ROLE sandbox_worker LOGIN PASSWORD '$worker' IN ROLE demeter_worker;
CREATE ROLE sandbox_runner LOGIN PASSWORD '$runner' IN ROLE demeter_app;
CREATE ROLE sandbox_migrator LOGIN PASSWORD '$owner';
CREATE DATABASE phase1_sandbox;
REVOKE ALL ON DATABASE phase1_sandbox FROM PUBLIC;
GRANT CONNECT ON DATABASE phase1_sandbox TO sandbox_migrator, demeter_app, demeter_worker;
SQL
postgres --single -D "$work/data" phase1_sandbox >> "$work/bootstrap.log" 2>&1 <<'SQL'
CREATE SCHEMA demeter AUTHORIZATION sandbox_migrator;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
SQL
if grep -Eq 'ERROR|FATAL' "$work/bootstrap.log"; then echo 'sandbox bootstrap failed' >&2; exit 1; fi
pg_ctl -D "$work/data" -l "$work/server.log" -o "-h 127.0.0.1 -p $port -k '' -c shared_buffers=32MB" -w start
(
    export FLYWAY_URL="jdbc:postgresql://127.0.0.1:$port/phase1_sandbox"
    export FLYWAY_USER=sandbox_migrator FLYWAY_PASSWORD="$owner"
    scripts/flyway.sh migrate
    scripts/flyway.sh validate
    if [ "$1" = migration ]; then
        scripts/flyway.sh migrate
        # Exercise a checksum failure without touching the actual migration files.
        cp -R db/migration "$work/drift"
        printf '\n-- simulated drift\n' >> "$work/drift/V1__identity_and_ledger.sql"
        if flyway -locations="filesystem:$work/drift" -schemas=demeter -defaultSchema=demeter \
            -createSchemas=false -cleanDisabled=true validate > "$work/validation.log" 2>&1; then
            echo "validation accepted a changed migration" >&2
            exit 1
        fi
        grep -qi "checksum mismatch" "$work/validation.log"
        echo "Flyway rejected the changed checksum"
    fi
)
export DEMETER_DATABASE_URL="postgresql://sandbox_runner:$runner@127.0.0.1:$port/phase1_sandbox"
mkdir "$work/images"
export DEMETER_OCR_ROOT="$work/images"
export DEMETER_ENV=development DEMETER_WECHAT=fake
if [ "$1" = test ] || [ "$1" = diff ]; then
    export DEMETER_TEST_WORKER="postgresql://sandbox_worker:$worker@127.0.0.1:$port/phase1_sandbox"
fi
case "$1" in
    test)
        export DEMETER_TEST_OWNER="postgresql://sandbox_migrator:$owner@127.0.0.1:$port/phase1_sandbox"
        cargo test --locked --all-features --test postgres -- --ignored --test-threads=1 ;;
    run) cargo run --locked ;;
    diff) python3 tests/diff.py ;;
esac
