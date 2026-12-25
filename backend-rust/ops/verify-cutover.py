"""Compare frozen source and target ledger exports locally, without logging row contents."""
import datetime
import json
from pathlib import Path
import re
import sys


def load(path, side):
    rows = {}
    seen_keys = set()
    with Path(path).open(encoding="utf-8") as stream:
        for number, line in enumerate(stream, 1):
            row = json.loads(line)
            if not isinstance(row, list) or len(row) != 15:
                raise ValueError
            origin, count, kind, tenant, bill, payment, cents, digest, version, net, status, deleted, code, day, due = row
            if origin != side or not isinstance(tenant, str) or not tenant.strip():
                raise ValueError
            if any(type(x) is not int for x in (count, bill, payment, cents)):
                raise ValueError
            if not 0 < cents <= 9_999_999_999 or bill < 1 or count < number:
                raise ValueError
            if kind == "BILL":
                if payment != 0 or type(version) is not int or version < 0 or type(net) is not int or not 0 <= net <= cents:
                    raise ValueError
                expected = "UNPAID" if net == 0 else "PAID" if net == cents else "PARTIALLY_PAID"
                if status != expected or type(deleted) is not int or deleted not in (0, 1) or not code:
                    raise ValueError
                trip = datetime.date.fromisoformat(day)
                if due is not None and datetime.date.fromisoformat(due) < trip:
                    raise ValueError
            elif kind not in ("PAYMENT", "REVERSAL", "ADMIN_REVERSAL") or payment < 1:
                raise ValueError
            if digest is not None or kind != "BILL":
                if not isinstance(digest, str) or not re.fullmatch("[a-f0-9]{64}", digest):
                    raise ValueError
                unique = (kind, None if kind == "ADMIN_REVERSAL" else tenant, digest)
                if unique in seen_keys:
                    raise ValueError
                seen_keys.add(unique)
            key = kind, tenant, bill, payment
            if key in rows:
                raise ValueError
            rows[key] = row
    if not rows or any(row[1] != len(rows) for row in rows.values()):
        raise ValueError
    return rows


def main(args):
    if len(args) != 2:
        sys.exit("usage: python3 ops/verify-cutover.py source.jsonl target.jsonl")
    snapshots = []
    for side, path in zip(("source", "target"), args):
        try:
            snapshots.append(load(path, side))
        except (OSError, ValueError, TypeError, OverflowError):
            sys.exit(f"BLOCK {side}: invalid, empty, incomplete or duplicate ledger records")
    source, target = snapshots
    missing = source.keys() - target.keys()
    extra = target.keys() - source.keys()
    changed = [k for k in source.keys() & target.keys() if source[k][6:] != target[k][6:]]
    if missing or extra or changed:
        sys.exit(f"BLOCK missing={len(missing)} extra={len(extra)} changed={len(changed)}")
    print(f"Ledger links match ({len(source)} rows). Check pending requests and snapshots separately.")


if __name__ == "__main__":
    main(sys.argv[1:])
