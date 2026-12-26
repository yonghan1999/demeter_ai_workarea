"""Exercise the OCR migration guard only with an isolated synthetic snapshot."""
from base64 import b64decode
import copy
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def digest(value):
    return sha256(value.encode()).hexdigest()


public = "02d404ee-7f3c-4d12-b3e1-c397cb123456"
image = b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
result = json.loads(Path("tests/candidates.json").read_text())
rows = [
    ["MANIFEST", 1],
    ["TASK", "demo", public, 1, 21, 0, "succeeded", 0, 3, digest("synthetic"),
     sha256(image).hexdigest(), len(image), "image/png", digest(""), 0, 0, None, json.dumps(result)],
    ["RETRY", "demo", public, digest("retry-legacy")],
    ["BILL", "demo", 42, 0, digest(f"ocr-merge-{public}-1")],
    ["PAYMENT", "demo", 42, 31, digest(f"ocr-payment-{public}-1")],
]
root = Path(os.environ["DEMETER_OCR_ROOT"]).resolve()
assert root.is_relative_to(Path("target").resolve())


def snapshot(origin, data):
    return "".join(json.dumps([origin, len(data), r]) + "\n" for r in data)


with tempfile.TemporaryDirectory(dir="target") as folder:
    source = Path(folder, "mysql")
    target = Path(folder, "pg")
    if os.getenv("DEMETER_TEST_MYSQL") == "1" and os.getenv("DEMETER_DRILL") == "seed":
        with source.open("wb") as out:
            subprocess.run(["bash", "tests/mysql-source.sh", "ocr"], stdout=out, check=True)
    else:
        source.write_text(snapshot("source", rows))
    exported = [json.loads(line) for line in sys.stdin]
    assert all(len(exported) == entry[1] for entry in exported)
    actual = [v[2] for v in exported]
    task = next(i for i, r in enumerate(actual) if r[0] == "TASK")

    def check(data, success=False, volume=root):
        target.write_text(snapshot("target", data))
        proc = subprocess.run([sys.executable, "ops/verify-ocr.py", source, target, "--volume", volume],
                              capture_output=True, check=False)
        assert proc.returncode == (0 if success else 1), proc.stderr
        if not success:
            assert proc.stderr.startswith(b"BLOCK") and public.encode() not in proc.stderr

    check(actual, True)
    check(actual[:-1])
    check(actual + [actual[task]])
    check([])
    candidates = result["bills"]
    for altered in [candidates[::-1], candidates[:-1], [candidates[0]] * 2, candidates + candidates[:1],
                    [dict(candidates[0], amount=30.011), candidates[1]],
                    [dict(candidates[0], amount=30.02), candidates[1]],
                    [dict(candidates[0], date=None), candidates[1]]]:
        bad = copy.deepcopy(actual)
        bad[task][-1] = json.dumps({"bills": altered})
        check(bad)
    for kind, i, value in [
        ("TASK", 1, "another"), ("TASK", 9, digest("other")), ("TASK", 8, 20),
        ("RETRY", 3, digest("other")), ("PAYMENT", 2, 43), ("BILL", 4, digest(f"ocr-merge-{public}-2")),
    ]:
        bad = copy.deepcopy(actual)
        next(r for r in bad if r[0] == kind)[i] = value
        check(bad)
    # Even matching source and target must reject orphaned original keys.
    orphan = copy.deepcopy(actual)
    next(r for r in orphan if r[0] == "PAYMENT")[2] = 43
    source.write_text(snapshot("source", orphan))
    check(orphan)
    source.write_text(snapshot("source", rows))
    other = Path(folder, "wrong").resolve()
    other.mkdir(mode=0o700)
    check(actual, volume=other)
    file = other / f"{digest('demo')}-{public}.image"
    file.write_bytes(b"x" * len(image))
    check(actual, volume=other)
    file.write_bytes(image)
    (other / "stray.image").write_bytes(image)
    check(actual, volume=other)
    print("OCR migration: exact positions, original keys, retry, image inventory and negative cases passed", flush=True)
