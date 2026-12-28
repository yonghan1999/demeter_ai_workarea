"""Isolated one-customer transfer. Keep backup, private exports and checks on the server."""
from pathlib import Path
import os
import re
import json
import shutil
import subprocess
import sys
import tarfile
import tempfile
import traceback
from urllib.parse import urlsplit

import import_pipeline
import mysql_snapshot
import release as host

OLD = (host.API, host.WORKER)
SOURCE_VOLUME = "demeter-prod-ocr-data"


def archive_images(out):
    for name in OLD:
        mounts = json.loads(host.run("docker", "inspect", "-f", "{{json .Mounts}}", name))
        host.check(any(m.get("Name") == SOURCE_VOLUME and m["Destination"] == "/var/lib/demeter/ocr"
                       for m in mounts))
    path = out / "ocr.tar"
    with path.open("xb") as data:
        host.run("docker", "run", "--rm", "--network", "none", "--entrypoint", "tar",
                 "-v", SOURCE_VOLUME + ":/src:ro", host.PG, "-C", "/src", "-cf", "-", ".", output=data)
        os.fsync(data.fileno())
    host.create(out / "ocr.tar.sha256", host.fingerprint(path) + "  ocr.tar\n")
    restore = out / "originals"
    restore.mkdir()
    with tarfile.open(path, "r:") as bundle:
        for item in bundle:
            dest = restore / item.name
            host.check(dest.resolve().is_relative_to(restore))
            if item.isdir():
                dest.mkdir(exist_ok=True)
            else:
                host.check(item.isfile())
                with bundle.extractfile(item) as src, dest.open("xb") as dst:
                    shutil.copyfileobj(src, dst)
                host.check(dest.stat().st_size == item.size)


def staged():
    cid = host.container("app")
    info = json.loads(host.run("docker", "inspect", cid))[0]
    host.check(info["State"]["Health"]["Status"] == "healthy" and not info["HostConfig"]["PortBindings"]
               and "DEMETER_JOBS_ENABLED=false" in info["Config"]["Env"])


def frozen():
    for name in OLD:
        host.check(host.run("docker", "inspect", "-f", "{{.State.Status}}", name).strip() == b"exited")


def snapshot(final):
    staged()
    if final:
        frozen()
    db = host.legacy(host.API)
    uri = urlsplit(db["DB_URL"].removeprefix("jdbc:"))
    host.check(uri.hostname in {"127.0.0.1", "localhost", "192.168.2.212"} and uri.port == 13306)
    out = Path(tempfile.mkdtemp(prefix="frozen-" if final else "preflight-", dir=host.ROOT))
    host.step("Snapshot folder " + out.name)
    host.step("MySQL snapshot and isolated restore")
    mysql_snapshot.snapshot(out, db, "host")
    host.step("MySQL restore verified; copying OCR archive")
    archive_images(out)
    if final:
        frozen()
    host.create(out / "origin", "frozen" if final else "preflight")
    host.step("BACKUP_VERIFIED")


def validate_backup(out):
    for name in ("mysql.sql", "ocr.tar"):
        host.check(host.fingerprint(out / name) == (out / (name + ".sha256")).read_text().split()[0])


def convert(out):
    validate_backup(out)
    host.step("Validating original identities, amounts, keys, audit, images")
    dest = Path(tempfile.mkdtemp(prefix="batch-", dir=out))
    host.step(dest.name)
    (dest / "images").mkdir()
    import_pipeline.generate(out, dest / "load.sql", out / "originals", dest / "images",
                             app_id=host.legacy(host.API)["WECHAT_APP_ID"], confirmed_settled=True)
    host.create(dest / "verified", host.fingerprint(dest / "load.sql"))
    host.step("CONVERTED")


def main():
    os.umask(0o077)
    host.check(host.ROOT.stat().st_mode & 0o077 == 0)
    args = sys.argv[1:]
    if args == ["preflight"] or args == ["frozen"]:
        return snapshot(args == ["frozen"])
    host.check(len(args) >= 2 and re.fullmatch(r"(preflight|frozen)-[a-z0-9_]+", args[1]))
    out = host.ROOT / args[1]
    host.check(out == out.resolve(strict=True))
    if args[0] == "convert" and args[2:] == ["--confirmed-settled"]:
        return convert(out)
    host.check(len(args) == 3 and re.fullmatch(r"batch-[a-z0-9_]+", args[2]))
    dest = out / args[2]
    host.check(dest == dest.resolve(strict=True) and (out / "origin").read_text() == "frozen")
    frozen()
    validate_backup(out)
    import publish
    publish.action(args[0], out, dest)


if __name__ == "__main__":
    try:
        main()
    except mysql_snapshot.SnapshotError as exc:
        sys.exit("BLOCK " + str(exc))
    except (OSError, ValueError, LookupError, ArithmeticError, AttributeError,
            TypeError, RuntimeError, subprocess.SubprocessError, tarfile.TarError) as exc:
        # Never print exception messages, command arguments or customer fields.
        frames = traceback.extract_tb(exc.__traceback__)
        trace = [f"{Path(f.filename).name}/{f.name}/{f.lineno}" for f in frames
                 if Path(f.filename).parent == host.OPS]
        sys.exit("BLOCK " + type(exc).__name__ + " " + " ".join(trace[-5:]))
