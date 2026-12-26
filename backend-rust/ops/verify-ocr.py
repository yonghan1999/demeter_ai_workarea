"""Offline migration check. Never write rows, candidate text or file names to logs."""
import argparse
import hashlib
import json
import re
import sys
from decimal import Decimal
from pathlib import Path
from uuid import UUID


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def check(condition):
    if not condition:
        raise ValueError


def unique(pairs):
    obj = dict(pairs)
    check(len(obj) == len(pairs))
    return obj


def result(text):
    if text is None:
        return None
    check(isinstance(text, str))
    data = json.loads(text, parse_float=Decimal, object_pairs_hook=unique,
                      parse_constant=lambda _: check(False))
    check(isinstance(data, dict) and isinstance(data.get("bills"), list))
    check(len(data["bills"]) <= 100)
    # A JSON object has no key order. Lists here are compared in their original
    # order, including identical candidates and empty fields.
    for row in data["bills"]:
        check(isinstance(row, dict))
        value = row.get("amount")
        if value is not None:
            check(type(value) in (Decimal, int) and 0 < value <= Decimal("99999999.99"))
            amount = Decimal(value)
            check(amount == amount.quantize(Decimal("0.01")))
            row["amount"] = int(amount * 100)
        if row.get("status") is not None:
            check(isinstance(row["status"], str))
            row["status"] = row["status"].lower()
        for key in ("externalId", "code", "shipper", "vehicleCargo", "date", "from", "to"):
            check(row.get(key) is None or isinstance(row[key], str))
        scores = row.get("fieldConfidences")
        check(scores is None or isinstance(scores, dict))
        for score in [row.get("confidence"), *(scores or {}).values()]:
            check(score is None or (type(score) in (Decimal, int) and 0 <= score <= 1))
    return data


def load(path, side):
    records = {}
    total = None
    with path.open(encoding="utf-8") as stream:
        for line in stream:
            origin, count, row = json.loads(line)
            check(origin == side and type(count) is int and isinstance(row, list))
            if total is None:
                total = count
            check(total == count)
            if row == ["MANIFEST", 1]:
                key = ("MANIFEST",)
            else:
                kind, tenant, *fields = row
                check(isinstance(tenant, str) and tenant.strip())
                if kind == "TASK":
                    public, internal, creator, version, status, attempts, maximum, upload, sha, size, mime, hint, claim, deleted, _, raw = fields
                    check(str(UUID(public)) == public)
                    check(all(type(n) is int for n in (internal, creator, version, attempts, maximum, size, claim, deleted)))
                    check(internal > 0 and creator > 0 and version >= 0 and 0 <= attempts <= maximum <= 20 and maximum > 0)
                    check(all(re.fullmatch("[a-f0-9]{64}", h) for h in (sha, upload, hint)))
                    check(0 < size <= 10485760 and mime.startswith("image/") and 0 <= deleted <= claim <= 1)
                    check(status in ("pending", "retrying", "failed", "succeeded"))
                    check((status == "succeeded") == (raw is not None))
                    row[-1] = result(raw)
                    key = kind, tenant, public
                elif kind == "RETRY":
                    public, hashed = fields
                    check(str(UUID(public)) == public and re.fullmatch("[a-f0-9]{64}", hashed))
                    key = kind, tenant, hashed
                else:
                    bill, payment, hashed = fields
                    check(type(bill) is int and bill > 0 and type(payment) is int)
                    check((kind == "BILL" and payment == 0) or (kind == "PAYMENT" and payment > 0))
                    check(re.fullmatch("[a-f0-9]{64}", hashed))
                    key = kind, tenant, hashed
            check(key not in records)
            records[key] = row
    check(total == len(records) and ("MANIFEST",) in records)
    return records


def verify_links(records):
    linked = set()
    images = {}
    rows = 0
    for key, task in records.items():
        if key[0] == "RETRY":
            check(("TASK", key[1], task[2]) in records)
        if key[0] != "TASK":
            continue
        _, tenant, public = key
        check(not task[14] or task[15])  # Finish in-flight cleanup before freezing.
        if not task[15]:
            images[f"{digest(tenant)}-{public}.image"] = (task[10], task[11])
        if not task[-1]:
            continue
        for position, _ in enumerate(task[-1]["bills"], 1):
            rows += 1
            suffix = f"{public}-{position}"
            bill = ("BILL", tenant, digest("ocr-merge-" + suffix))
            payment = ("PAYMENT", tenant, digest("ocr-payment-" + suffix))
            if bill in records:
                linked.add(bill)
            if payment in records:
                check(bill in records and records[bill][2] == records[payment][2])
                linked.add(payment)
    check(linked == {k for k in records if k[0] in ("BILL", "PAYMENT")})
    return images, rows


def verify_images(root, images):
    check(root == root.resolve(strict=True) and root.is_dir() and root.stat().st_mode & 0o077 == 0)
    found = set()
    for path in root.iterdir():
        check(not path.is_symlink() and path.is_file())
        if path.name == ".demeter-volume":
            continue
        check(path.name in images)
        sha, size = images[path.name]
        check(path.stat().st_size == size and hashlib.sha256(path.read_bytes()).hexdigest() == sha)
        found.add(path.name)
    check(found == images.keys())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("target", type=Path)
    parser.add_argument("--volume", type=Path, required=True)
    args = parser.parse_args()
    try:
        source, target = load(args.source, "source"), load(args.target, "target")
        check(source == target)
        images, rows = verify_links(target)
        verify_images(args.volume, images)
    except (OSError, ValueError, ArithmeticError, AttributeError, TypeError, RecursionError):
        sys.exit("BLOCK invalid or different OCR records, positions, commands or image inventory")
    print(f"OCR check passed ({len(source)-1} records, {rows} ordered rows, {len(images)} images)")


if __name__ == "__main__":
    main()
