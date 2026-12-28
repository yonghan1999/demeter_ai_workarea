"""Finalize only a verified frozen snapshot, with all application writers stopped."""
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile

import import_pipeline
import release as host
from release import check, step, sql


def import_copy(dest):
    check(host.fingerprint(dest / "load.sql") == (dest / "verified").read_text())
    tables = ", ".join("demeter." + n for n in import_pipeline.EMPTY)
    writable = ", ".join("demeter." + n for n in import_pipeline.TABLES)
    seq = ", ".join("demeter." + n + "_id_seq" for n in import_pipeline.ledger_import.IDENTITY_TABLES)
    role = "demeter_import"
    step("importing in an isolated transaction")
    # Use a transient NOLOGIN role. Never grant any importer privileges to the app.
    sql(f"""BEGIN; CREATE ROLE {role} NOLOGIN;
        GRANT USAGE ON SCHEMA demeter TO {role};
        GRANT SELECT ON demeter.runtime_schema_status,demeter.ocr_volume TO {role};
        GRANT SELECT,UPDATE ON {tables} TO {role};
        GRANT INSERT ON {writable} TO {role};
        GRANT SELECT,UPDATE ON SEQUENCE {seq} TO {role}; COMMIT;""")
    try:
        with tempfile.TemporaryFile(dir=dest) as batch, (dest / "load.sql").open("rb") as data:
            batch.write(f"SET ROLE {role};\n".encode())
            shutil.copyfileobj(data, batch)
            batch.seek(0)
            sql("", file=batch, out=subprocess.DEVNULL)
    finally:
        sql(f"""BEGIN; REVOKE ALL ON ALL TABLES IN SCHEMA demeter FROM {role};
            REVOKE ALL ON ALL SEQUENCES IN SCHEMA demeter FROM {role};
            REVOKE USAGE ON SCHEMA demeter FROM {role};
            DROP ROLE {role}; COMMIT;""")
    host.create(dest / "committed", host.fingerprint(dest / "load.sql"))


def compare_identities(out):
    step("checking identities and audit totals")
    tenants = {r["id"]: (r["public_id"], r["name"], r["status"] == "ACTIVE")
               for r in import_pipeline.rows(out, "tenants")}
    app_id = host.legacy(host.API)["WECHAT_APP_ID"]
    expected = {(int(r["id"]), tenants[r["tenant_id"]][0], app_id, r["open_id"], r["display_name"],
                 r["status"] == "ACTIVE") for r in import_pipeline.rows(out, "users")}
    def fetch(query):
        return {tuple(json.loads(line)) for line in sql(query).splitlines()}
    check(fetch("SELECT json_build_array(tenant_id,name,active) FROM demeter.tenants") == set(tenants.values()))
    check(expected and expected == fetch(
        "SELECT json_build_array(id,tenant_id,app_id,open_id,display_name,active) FROM demeter.accounts"))
    check(int(sql("SELECT count(*) FROM demeter.audit_events")) ==
          sum(1 for _ in import_pipeline.rows(out, "audit_events")))
    check(sql("SELECT count(*) FROM demeter.sessions").strip() == b"0")


def compare(out, dest):
    compare_identities(out)
    for label, script in [("ledger", "verify-cutover.py"), ("ocr", "verify-ocr.py")]:
        step("checking " + label + " against restored source")
        with tempfile.TemporaryDirectory(dir=dest) as tmp:
            target = host.Path(tmp) / "target"
            with target.open("xb") as f:
                sql((host.OPS / f"target-{label}.sql").read_text(), out=f)
            source = out / f"source-{label}.jsonl"
            if label == "ledger" and not source.stat().st_size:
                check(not target.stat().st_size and not (out / "bills.jsonl").stat().st_size
                      and not (out / "payments.jsonl").stat().st_size)
                continue
            extra = ["--volume", dest / "images"] if label == "ocr" else []
            host.run(sys.executable, "-B", host.OPS / script, source, target, *extra)
    step("checking ledger anomalies and sequences")
    reconciliation = (host.OPS / "reconcile.sql").read_text()
    sql(reconciliation, out=subprocess.DEVNULL)
    anomaly = reconciliation.split("-- All anomaly queries", 1)[1].split("\n", 1)[1]
    anomaly = anomaly.split("SELECT a.tenant_id,a.id,a.active", 1)[0]
    check(not sql("BEGIN READ ONLY; SET LOCAL search_path TO demeter;\n" + anomaly + "\nCOMMIT;").strip())
    for table in import_pipeline.ledger_import.IDENTITY_TABLES:
        check(sql(f"""SELECT coalesce((SELECT max(id) FROM demeter.{table}),0)
                   <= CASE WHEN is_called THEN last_value ELSE last_value-1 END
                   FROM demeter.{table}_id_seq""").strip() == b"t")
    step("ALL_COMPARISONS_PASSED")


def check_volume(dest):
    expected = {item.name: host.fingerprint(item) for item in (dest / "images").iterdir()}
    data = host.run("docker", "run", "--rm", "--network", "none", "--user", "65532:65532",
                    "-v", host.VOLUME + ":/images:ro", "--entrypoint", "bash", host.PG, "-ec",
                    "cd /images; find . -type f -exec sha256sum {} +")
    actual = {path[2:]: digest for digest, path in (s.split("  ", 1) for s in data.decode().splitlines())}
    check(actual == expected)


def recovery_point(dest):
    step("preserving PostgreSQL recovery point")
    archive = dest / "demeter.pgdump"
    with archive.open("xb") as f:
        host.run("docker", "exec", "-e", "PGPASSWORD", host.container("postgres"),
                 "pg_dump", "-Fc", "-U", "postgres", "demeter",
                 env={"PGPASSWORD": host.password("postgres")}, output=f)
        os.fsync(f.fileno())
    with archive.open("rb") as f:
        subprocess.run(["docker", "exec", "-i", host.container("postgres"), "pg_restore", "--list"],
                       stdin=f, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
    host.create(dest / "demeter.pgdump.sha256", host.fingerprint(archive) + "  demeter.pgdump\n")


def action(command, out, dest):
    if command == "load":
        check(not (dest / "committed").exists())
        check(sql("SELECT count(*) FROM demeter.tenants").strip() == b"0")
        host.compose("stop", "app")
        import_copy(dest)
    else:
        check((dest / "committed").read_text() == host.fingerprint(dest / "load.sql"))
    if command in ("load", "verify"):
        compare(out, dest)
        host.bind(dest / "images", True)
        if not (dest / "copied").exists():
            host.install_volume(dest / "images")
            host.create(dest / "copied", "ok")
        check_volume(dest)
        if not (dest / "demeter.pgdump.sha256").exists():
            recovery_point(dest)
        host.up()
        host.create(dest / "checked", "ok")
        step("READY_FOR_CUTOVER")
    elif command == "live":
        check((dest / "checked").is_file() and not (dest / "released").exists())
        check(host.fingerprint(dest / "demeter.pgdump") ==
              (dest / "demeter.pgdump.sha256").read_text().split()[0])
        check_volume(dest)
        compare(out, dest)
        host.run("docker", "exec", host.container("app"), "/demeter", "probe")
        host.create(dest / "released", "New writes possible, never switch back without reconciliation.")
        host.up(live=True)
        step("LIVE")
    else:
        raise ValueError
