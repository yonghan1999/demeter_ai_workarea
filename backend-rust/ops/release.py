"""Run on the target host only. Never print container env, customer data or CLI stderr."""
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys

OPS = Path(__file__).resolve().parent
RELEASE = OPS.parent
ROOT = RELEASE.parent
STATE = ROOT / "state"
PG = "postgres:16-bookworm"
API = "demeter-prod-backend"
WORKER = "demeter-prod-ocr-worker"
VOLUME = "demeter-rust-images"
FLYWAY = "flyway-11.8.2"
FLYWAY_SHA = "66cb1221fbb467484b40d137e45d2a92a5a2e2a4f37b73c3aba3afd81b39d909"
GROUPS = {"api": "app", "worker": "worker", "maintenance": "maintenance", "admin": "admin"}


def check(ok):
    if not ok:
        raise RuntimeError("precondition")


def step(label):
    print(label, flush=True)


def run(*cmd, data=None, output=subprocess.PIPE, env=None, timeout=300):
    result = subprocess.run(cmd, input=data, stdout=output, stderr=subprocess.DEVNULL,
                            timeout=timeout, check=True, env={**os.environ, **(env or {})})
    return result.stdout or b""


def fingerprint(path):
    with path.open("rb") as fp:
        return hashlib.file_digest(fp, "sha256").hexdigest()


def legacy(name):
    container, = json.loads(run("docker", "inspect", name))
    return {key: value for key, _, value in (line.partition("=") for line in container["Config"]["Env"])
            if key in {"WECHAT_APP_ID", "WECHAT_APP_SECRET", "DASHSCOPE_API_KEY",
                       "DB_URL", "DB_USERNAME", "DB_PASSWORD"}}


def create(path, value):
    with path.open("x", encoding="utf8") as f:
        f.write(value)
        f.flush()
        os.fsync(f.fileno())


def password(role):
    return (STATE / role).read_text().strip()


def configure():
    STATE.mkdir(mode=0o700, exist_ok=True)
    check(STATE.stat().st_mode & 0o077 == 0)
    for name in ["postgres", "migrator", "probe", *GROUPS]:
        if not (STATE / name).exists():
            create(STATE / name, secrets.token_hex(32))
    if not (STATE / "postgres.env").exists():
        create(STATE / "postgres.env", "POSTGRES_PASSWORD=" + password("postgres") + "\n")
    if (STATE / "app.env").exists():
        return
    step("checking legacy credential bindings")
    api = legacy(API)
    worker = legacy(WORKER)
    fields = {"WECHAT_APP_ID": api["WECHAT_APP_ID"], "WECHAT_APP_SECRET": api["WECHAT_APP_SECRET"],
              "DASHSCOPE_API_KEY": worker["DASHSCOPE_API_KEY"],
              "DEMETER_MANAGEMENT_TOKEN": password("probe")}
    for name, prefix in [("api", ""), ("worker", "WORKER_"), ("maintenance", "MAINTENANCE_")]:
        fields[f"DEMETER_{prefix}DATABASE_URL"] = (
            f"postgresql://rust_{name}:{password(name)}@localhost/demeter?host=/var/run/postgresql")
    check(all(v and v.isascii() and v.isprintable() and not any(c.isspace() for c in v)
              for v in fields.values()))
    create(STATE / "app.env", "".join(f"{k}={v}\n" for k, v in fields.items()))


def compose(*args, live=False):
    files = ["-f", str(OPS / "compose.yaml")]
    if live:
        files += ["-f", str(OPS / "compose.live.yaml")]
        if admin_enabled():
            files += ["-f", str(OPS / "compose.admin.yaml")]
    return run("docker", "compose", *files, *args,
               env={"RELEASE": fingerprint(RELEASE / "image.tgz")[:16]})


def admin_enabled():
    return (STATE / "admin-login.env").is_file()


def container(service):
    cid = compose("ps", "-q", service).decode().strip()
    check(re.fullmatch(r"[0-9a-f]{12,64}", cid))
    return cid


def sql(statement, user="postgres", out=subprocess.PIPE, file=None):
    options = {}
    if file is not None:
        options["stdin"] = file
    else:
        options["input"] = statement.encode()
    return subprocess.run(["docker", "exec", "-i", "-e", "PGPASSWORD", container("postgres"),
                           "psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-U", user, "-d", "demeter"],
                          **options, check=True, timeout=600, stdout=out, stderr=subprocess.DEVNULL,
                          env={**os.environ, "PGPASSWORD": password(user)}).stdout


def bootstrap():
    if sql("SELECT count(*) FROM pg_roles WHERE rolname='rust_migrator'").strip() == b"1":
        return
    ddl = ["BEGIN;", "REVOKE ALL ON DATABASE demeter FROM PUBLIC;",
           "REVOKE CREATE ON SCHEMA public FROM PUBLIC;"]
    for role, group in GROUPS.items():
        ddl += [f"CREATE ROLE demeter_{group} NOLOGIN;",
                f"CREATE ROLE rust_{role} LOGIN PASSWORD '{password(role)}' IN ROLE demeter_{group};",
                f"GRANT CONNECT ON DATABASE demeter TO demeter_{group};"]
    ddl += [f"CREATE ROLE rust_migrator LOGIN PASSWORD '{password('migrator')}';",
            "CREATE SCHEMA demeter AUTHORIZATION rust_migrator;",
            "GRANT CONNECT ON DATABASE demeter TO rust_migrator;", "COMMIT;"]
    sql("\n".join(ddl))


def migrate():
    archive = ROOT / (FLYWAY + ".tgz")
    check(fingerprint(archive) == FLYWAY_SHA)
    if not (ROOT / FLYWAY / "flyway").exists():
        run("tar", "-C", ROOT, "-xzf", archive)
    for action in ("migrate", "validate"):
        step("flyway " + action)
        run("docker", "run", "--rm", "--network", "container:" + container("postgres"),
            "--user", f"{os.getuid()}:{os.getgid()}", "-v", f"{ROOT / FLYWAY}:/flyway:ro",
            "-v", f"{RELEASE / 'scripts'}:/project/scripts:ro",
            "-v", f"{RELEASE / 'db'}:/project/db:ro",
            "-e", "FLYWAY_PASSWORD", "-e", "FLYWAY_USER=rust_migrator",
            "-e", "FLYWAY_URL=jdbc:postgresql://127.0.0.1/demeter",
            "--entrypoint", "sh", PG, "-ec",
            'export PATH="/flyway:$PATH"; exec sh /project/scripts/flyway.sh "$1"', "sh", action,
            env={"FLYWAY_PASSWORD": password("migrator")})


def install_volume(images):
    check((images / ".demeter-volume").is_file())
    run("docker", "volume", "create", VOLUME)
    run("docker", "run", "--rm", "--network", "none", "-v", f"{VOLUME}:/dst",
        "-v", f"{images}:/src:ro", "--entrypoint", "bash", PG, "-ec",
        """test -z "$(ls -A /dst)" || { test "$(ls -A /dst)" = .demeter-volume && test "$(cat /src/.demeter-volume)" = "$(cat /dst/.demeter-volume)"; } || exit 1
        cp -a /src/. /dst/
        chown -R 65532:65532 /dst; chmod 700 /dst; chmod 600 /dst/.demeter-volume""")


def bind(images, existing=False):
    ident = sql("SELECT volume_id FROM demeter.ocr_volume").decode().strip()
    run(sys.executable, "-B", RELEASE / "scripts/bind-ocr-volume.py", images, ident,
        *(["--verified-existing"] if existing else []))


def build():
    step("assembling verified runtime image")
    image = RELEASE / "image.tgz"
    tag = "demeter-rust:" + fingerprint(image)[:16]
    with image.open("rb") as fp:
        subprocess.run(["docker", "build", "--network=none", "--pull=false", "-t", tag, "-"],
                       check=True, stdin=fp, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                       timeout=180)


def up(live=False):
    step("starting live API" if live else "starting isolated API")
    services = ["app"]
    if live and admin_enabled():
        services.append("admin-proxy")
    compose("up", "-d", "--no-deps", "--wait", "--wait-timeout", "95", *services, live=live)
    run("docker", "exec", container("app"), "/demeter", "probe")
    step("ready and OCR probes passed")


def stage():
    configure()
    build()
    step("postgres start")
    compose("up", "-d", "--wait", "--wait-timeout", "95", "postgres")
    bootstrap()
    migrate()
    step("binding new empty image volume")
    check(sql("SELECT COUNT(*) FROM demeter.tenants").strip() == b"0")
    images = STATE / "empty"
    images.mkdir(exist_ok=True)
    bind(images)
    install_volume(images)
    up()
    check(not json.loads(run("docker", "inspect", container("app")))[0]["HostConfig"]["PortBindings"])
    step("STAGED")


def main():
    os.umask(0o077)
    check(ROOT.stat().st_mode & 0o077 == 0)
    check(sys.argv[1:] == ["stage"])
    stage()


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, LookupError, RuntimeError, subprocess.SubprocessError) as exc:
        sys.exit("BLOCK release failed at previous step: " + type(exc).__name__)
