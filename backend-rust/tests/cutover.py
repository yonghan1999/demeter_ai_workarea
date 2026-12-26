"""Exercise the offline comparison with the restored PostgreSQL snapshot, never a live export."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def digest(label):
    return hashlib.sha256(label.encode()).hexdigest()


rows = [
    ["source", 4, "BILL", "demo", 42, 0, 10000, digest("ocr-merge-02d404ee-7f3c-4d12-b3e1-c397cb123456-1"), 3, 3001, "PARTIALLY_PAID", 0,
     "TR-20250101-153", "2025-01-01", None],
    ["source", 4, "PAYMENT", "demo", 42, 31, 3001, digest("ocr-payment-02d404ee-7f3c-4d12-b3e1-c397cb123456-1"), None, None, "cash", None, None, None, None],
    ["source", 4, "PAYMENT", "demo", 42, 32, 4000, digest("p2"), None, None, "other", None, None, None, None],
    ["source", 4, "REVERSAL", "demo", 42, 32, 4000, digest("r2"), None, None, None, None, None, None, None],
]
with tempfile.TemporaryDirectory(dir="target") as folder:
    source = Path(folder, "source.jsonl")
    if os.getenv("DEMETER_TEST_MYSQL") == "1" and os.getenv("DEMETER_DRILL") == "seed":
        with source.open("wb") as out:
            subprocess.run(["bash", "tests/mysql-source.sh"], stdout=out, check=True)
        assert sorted(map(json.loads, source.read_text().splitlines())) == sorted(rows)
        print("MySQL source ledger matched the four synthetic records", flush=True)
    else:
        source.write_text("".join(json.dumps(r) + "\n" for r in rows))
    target = Path(folder, "target.jsonl")
    actual = [json.loads(line) for line in sys.stdin]

    def check(data, success=False):
        target.write_text("".join(json.dumps(r) + "\n" for r in data))
        run = subprocess.run([sys.executable, "ops/verify-cutover.py", source, target], capture_output=True)
        assert run.returncode == (0 if success else 1), run.stderr
        if not success:
            assert run.stderr.startswith(b"BLOCK") and digest("ocr-payment-02d404ee-7f3c-4d12-b3e1-c397cb123456-1").encode() not in run.stderr

    check(actual, True)
    check(actual[:-1])
    check(actual + actual[:1])
    check([])
    for kind, field, value in [
        ("BILL", 8, 4), ("BILL", 14, "2024-12-01"), ("PAYMENT", 7, digest("wrong")),
        ("PAYMENT", 4, 43), ("PAYMENT", 6, 3002), ("PAYMENT", 3, "other"),
        ("REVERSAL", 2, "ADMIN_REVERSAL"), ("REVERSAL", 7, None),
    ]:
        changed = [row.copy() for row in actual]
        next(r for r in changed if r[2] == kind)[field] = value
        check(changed)
