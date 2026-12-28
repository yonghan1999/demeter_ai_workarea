"""Take one private MySQL 8.4 dump. Export only from its verified, isolated restore."""
from contextlib import contextmanager
import hashlib
import os
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
import time
from urllib.parse import parse_qsl, urlsplit


IMAGE = "mysql:8.4.3"
OPS = Path(__file__).resolve().parent
EXPORTS = (
    "tenants", "users", "bill_code_sequences", "bill_tags", "bills", "payments",
    "business_command_replays", "admin_command_replays", "audit_events", "ocr_tasks", "ocr_retry_commands",
)
TABLES = EXPORTS + ("auth_sessions", "admin_sessions", "maintenance_runs", "shedlock", "flyway_schema_history")
TRIGGERS = {
    "payments_immutable_update", "payments_no_delete", "bills_immutable_update",
    "bills_ledger_consistency_insert", "bills_ledger_consistency_update", "audit_no_update",
    "audit_no_delete", "ocr_source_immutable_update", "sessions_immutable_update",
}
CATALOG = """
SELECT CONCAT('table:', TABLE_NAME, ':', COALESCE(ENGINE,'-')) FROM information_schema.TABLES
    WHERE TABLE_SCHEMA = DATABASE();
SELECT CONCAT('trigger:', TRIGGER_NAME) FROM information_schema.TRIGGERS
    WHERE TRIGGER_SCHEMA = DATABASE();
SELECT CONCAT('version:', COALESCE(version,'-'), ':', success) FROM flyway_schema_history;
"""
DATABASE = "demeter_restore"


class SnapshotError(RuntimeError):
    pass


def check(ok, message):
    if not ok:
        raise SnapshotError(message)


def source_args(url):
    check(url.startswith("jdbc:mysql://") and not any(c.isspace() for c in url), "invalid JDBC URL")
    parsed = urlsplit(url[5:])
    host, name = parsed.hostname, parsed.path[1:]
    check(host and parsed.username is None and not parsed.fragment and parsed.port != 0
          and re.fullmatch("[A-Za-z0-9_.:-]+", host)
          and re.fullmatch("[A-Za-z0-9_][A-Za-z0-9_-]{0,63}", name), "invalid JDBC destination")
    options = {}
    for key, value in parse_qsl(parsed.query, keep_blank_values=True):
        key = key.lower()
        check(key not in options and key not in ("user", "password"), "invalid JDBC options")
        options[key] = value.upper()
    mode = options.get("sslmode")
    if mode is None:
        if options.get("usessl") == "FALSE":
            mode = "DISABLED"
        elif options.get("verifyservercertificate") == "TRUE":
            mode = "VERIFY_CA"
        elif options.get("requiressl") == "TRUE":
            mode = "REQUIRED"
        else:
            mode = "PREFERRED"
    check(mode in {"PREFERRED", "DISABLED", "REQUIRED", "VERIFY_CA", "VERIFY_IDENTITY"}, "invalid SSL mode")
    flags = ["--protocol=TCP", f"--host={host}", f"--port={parsed.port or 3306}", f"--ssl-mode={mode}"]
    if options.get("allowpublickeyretrieval") == "TRUE":
        flags.append("--get-server-public-key")
    return name, flags


def run(args, *, env=None, data=None, stdin=None, output=subprocess.PIPE, timeout=600):
    # Only selected variables are inherited. Credentials never enter argv, output or logs.
    proc = subprocess.run(["docker", *args], input=data, stdin=stdin, stdout=output,
                          stderr=subprocess.DEVNULL, timeout=timeout, check=True,
                          env={"PATH": os.defpath, **(env or {})})
    return proc.stdout


class Client:
    def __init__(self, prefix, options, database, password):
        self.prefix = prefix
        self.options = ["--no-defaults", "--default-character-set=utf8mb4", "--max-allowed-packet=128M", *options]
        self.database = database
        self.password = password

    def invoke(self, command, options, **io):
        return run([*self.prefix, command, *self.options, *options, self.database],
                   env={"MYSQL_PWD": self.password}, **io)

    def query(self, sql, output=subprocess.PIPE):
        args = ["--batch", "--skip-column-names", "--raw", "--quick", "--local-infile=0"]
        return self.invoke("mysql", args, data=("SET time_zone='+00:00';\n" + sql + "\n").encode(), output=output)

    def verify_catalog(self):
        found = self.query(CATALOG).decode().splitlines()
        expected = ({f"table:{name}:InnoDB" for name in TABLES}
                    | {f"trigger:trg_demeter_{name}" for name in TRIGGERS}
                    | {f"version:{n}:1" for n in range(1, 25)})
        check(len(found) == len(expected) and set(found) == expected,
              "incomplete Java V24 tables, triggers, migration history or backup privileges")

    def dump(self, output, *, data_only=False):
        options = ["--single-transaction", "--quick", "--skip-lock-tables", "--no-tablespaces",
                   "--set-gtid-purged=OFF", "--no-create-db", "--skip-add-drop-table", "--skip-comments",
                   "--skip-extended-insert", "--order-by-primary", "--hex-blob", "--tz-utc"]
        options.extend(["--no-create-info", "--skip-triggers"] if data_only else ["--triggers"])
        self.invoke("mysqldump", options, output=output)


@contextmanager
def isolated():
    password = secrets.token_hex(32)
    args = ["run", "--detach", "--rm", "--pull=never", "--network", "none", "--memory=640m",
            "--memory-swap=640m", "--cpus=1", "-e", "MYSQL_ROOT_PASSWORD", "-e", "MYSQL_DATABASE",
            IMAGE, "--skip-networking", "--skip-log-bin", "--mysqlx=OFF", "--performance-schema=OFF",
            "--innodb-buffer-pool-size=64M", "--max-connections=10", "--max-allowed-packet=128M"]
    cid = run(args, env={"MYSQL_DATABASE": DATABASE, "MYSQL_ROOT_PASSWORD": password}).decode().strip()
    check(re.fullmatch("[a-f0-9]{64}", cid), "missing temporary restore container id")
    try:
        client = Client(["exec", "-i", "-e", "MYSQL_PWD", cid], ["--protocol=SOCKET", "--user=root"],
                        DATABASE, password)
        # The entrypoint starts a transient setup server first. Wait for PID 1 to become mysqld.
        for _ in range(120):
            try:
                if (run(["exec", cid, "cat", "/proc/1/comm"], timeout=10).strip() == b"mysqld"
                        and client.query("SELECT 1;").strip() == b"1"):
                    break
            except subprocess.CalledProcessError:
                pass
            time.sleep(1)
        else:
            raise SnapshotError("offline restore startup timed out")
        yield client
    finally:
        # --rm also removes the anonymous MySQL volume, never a user-provided mount.
        run(["stop", "--time=15", cid], output=subprocess.DEVNULL, timeout=40)


def private_file(path):
    descriptor = os.open(path, os.O_EXCL | os.O_CREAT | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
    return os.fdopen(descriptor, "wb")


def row_digest(stream):
    # One statement per row, ordered by PK. Exclude the dump's schema and session prologue.
    digest = hashlib.sha256()
    rows = 0
    for line in stream:
        if line.startswith(b"INSERT INTO "):
            check(line.endswith(b";\n"), "incomplete SQL record")
            digest.update(line)
            rows += 1
    check(rows > 0, "empty data dump")
    return digest.digest()


def export(client, out):
    columns = {name: [] for name in EXPORTS}
    result = client.query("""SELECT TABLE_NAME, COLUMN_NAME FROM information_schema.COLUMNS
        WHERE TABLE_SCHEMA=DATABASE() ORDER BY TABLE_NAME, ORDINAL_POSITION;""")
    for line in result.decode().splitlines():
        table, column = line.split("\t")
        if table in columns:
            check(re.fullmatch("[a-z][a-z_0-9]{0,63}", column), "unexpected column name")
            columns[table].append(column)
    for table, names in columns.items():
        check(names, "missing source columns")
        pairs = ",".join(f"'{col}', CAST(`{col}` AS CHAR CHARACTER SET utf8mb4)" for col in names)
        sql = f"SELECT JSON_OBJECT({pairs}) FROM `{table}`;"
        path = out / f"{table}.jsonl"
        with private_file(path) as output:
            client.query(sql, output)
            os.fsync(output.fileno())
        expected = int(client.query(f"SELECT COUNT(*) FROM `{table}`;"))
        with path.open("rb") as data:
            check(sum(1 for _ in data) == expected, "incomplete table export")
    for name in ("source-ledger", "source-ocr"):
        with private_file(out / f"{name}.jsonl") as output:
            client.query((OPS / f"{name}.sql").read_text(encoding="utf-8"), output)
            os.fsync(output.fileno())


def snapshot(out: Path, db: dict, network: str):
    """No external ports, services or permanent containers. No status includes source values."""
    stage = "preflight"
    try:
        check(out == out.resolve(strict=True) and out.is_dir() and out.stat().st_uid == os.geteuid()
              and out.stat().st_mode & 0o777 == 0o700, "require owned 0700 snapshot directory")
        check(re.fullmatch(r"(?:container:)?[A-Za-z0-9][A-Za-z0-9_.-]*", network), "invalid source network")
        name, options = source_args(db["DB_URL"])
        check(db["DB_USERNAME"] and db["DB_PASSWORD"], "missing backup account")
        prefix = ["run", "--rm", "-i", "--pull=never", "--network", network, "-e", "MYSQL_PWD", IMAGE]
        source = Client(prefix, [*options, "--user=" + db["DB_USERNAME"]], name, db["DB_PASSWORD"])
        stage = "backup privileges and schema"
        source.verify_catalog()
        stage = "single database dump"
        path = out / "mysql.sql"
        with private_file(path) as output:
            source.dump(output)
            os.fsync(output.fileno())
        with path.open("rb") as data:
            checksum = hashlib.file_digest(data, "sha256").hexdigest()
        stage = "isolated database restore"
        with isolated() as local:
            with path.open("rb") as data:
                local.invoke("mysql", ["--binary-mode", "--local-infile=0"], stdin=data, output=subprocess.DEVNULL)
            stage = "restored schema and data verification"
            local.verify_catalog()
            with tempfile.TemporaryFile(dir=out) as check_dump, path.open("rb") as original:
                local.dump(check_dump, data_only=True)
                check_dump.seek(0)
                check(row_digest(original) == row_digest(check_dump), "restored rows differ")
            stage = "isolated JSONL export"
            export(local, out)
            stage = "temporary container cleanup"
        stage = "verified snapshot digest"
        with private_file(out / "mysql.sql.sha256") as marker:
            marker.write(f"{checksum}  mysql.sql\n".encode())
            marker.flush()
            os.fsync(marker.fileno())
        directory = os.open(out, os.O_DIRECTORY | os.O_RDONLY)
        try:
            os.fsync(directory)
        finally:
            os.close(directory)
    except (OSError, LookupError, TypeError, ValueError, subprocess.SubprocessError):
        raise SnapshotError(f"MySQL snapshot failed at {stage}") from None
