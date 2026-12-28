"""Convert a frozen, settled Java ledger. Run inside one transaction on a new database."""
import hashlib
import json
import re
from datetime import date, datetime, timezone
from decimal import Decimal


IDENTITY_TABLES = ("accounts", "bills", "payments", "ocr_tasks", "audit_events")
BUSINESS_OPS = {
    "bill.update": "BILL_UPDATED", "bill.restore": "BILL_RESTORED",
    "bill.delete": "BILL_DELETED", "bill.batch-delete": "BILLS_BATCH_DELETED",
}
ADMIN_OPS = {
    "admin.bill.delete": "ADMIN_BILL_DELETED",
    "admin.bill.batch-delete": "ADMIN_BILLS_BATCH_DELETED",
    "admin.bill.restore": "ADMIN_BILL_RESTORED",
    "admin.payment.reverse": "ADMIN_PAYMENT_REVERSED",
    "admin.ocr.retry": "ADMIN_OCR_TASK_RETRIED",
    "admin.user.disable": "ADMIN_USER_DISABLED",
    "admin.user.enable": "ADMIN_USER_ENABLED",
    "admin.user.revoke-sessions": "ADMIN_USER_SESSIONS_REVOKED",
    "admin.tenant.suspend": "ADMIN_TENANT_SUSPENDED",
    "admin.tenant.activate": "ADMIN_TENANT_ACTIVATED",
    "admin.tenant.revoke-sessions": "ADMIN_TENANT_SESSIONS_REVOKED",
}


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def timestamp(value, source_offset="+00:00"):
    if value is None:
        return None
    require(re.fullmatch(r"[+-]\d\d:\d\d", source_offset), "invalid source offset")
    require(re.fullmatch(r"\d{4}-\d\d-\d\d[ T]\d\d:\d\d:\d\d(\.\d{1,6})?", value),
            "invalid MySQL timestamp")
    if "." in value:
        value = value.ljust(26, "0")
    return datetime.fromisoformat(value + source_offset).astimezone(timezone.utc).isoformat()


def cents(value, *, allow_zero=False):
    require(type(value) in (str, int, Decimal) and re.fullmatch(r"[0-9]{1,10}(\.[0-9]{1,10})?", str(value)),
            "invalid decimal amount")
    scaled = Decimal(value) * 100
    require((0 if allow_zero else 1) <= scaled <= 9_999_999_999 and scaled == int(scaled),
            "out of range or fractional cents")
    return int(scaled)


def number(value):
    require(type(value) in (int, str) and re.fullmatch("[0-9]+", str(value))
            and 1 <= int(value) <= 9_007_199_254_740_991, "invalid public id")
    return int(value)


def validate_balance(amount, paid, status):
    expected = "UNPAID" if paid == 0 else "PAID" if paid == amount else "PARTIALLY_PAID"
    require(paid <= amount and status.upper() == expected, "source balance mismatch")


def sequence_sql():
    # Skip empty tables and never rewind a sequence already used by another import.
    commands = [
        f"""PERFORM setval('demeter.{table}_id_seq', maximum, true)
         FROM demeter.{table}_id_seq, (SELECT max(id) AS maximum FROM demeter.{table}) ids
         WHERE maximum > last_value OR (maximum = last_value AND NOT is_called);"""
        for table in IDENTITY_TABLES
    ]
    return "DO $$ BEGIN\n" + "\n".join(commands) + "\nEND $$;"


def identities(rows, emit, app_id, utc):
    require(re.fullmatch("wx[a-zA-Z0-9]{16}", app_id), "invalid original WeChat application id")
    tenants = {}
    users = {}
    for row in rows("tenants"):
        tenant = row["public_id"]
        identity = number(row["id"])
        require(identity not in tenants and tenant.strip() and row["status"] in ("ACTIVE", "SUSPENDED"),
                "invalid tenant")
        tenants[identity] = tenant
        emit("tenants", {"tenant_id": tenant, "name": row["name"], "active": row["status"] == "ACTIVE",
                         "created_at": utc(row["created_at"])})
    require(len(set(tenants.values())) == len(tenants), "duplicate tenant mapping")
    for row in rows("users"):
        tenant = tenants[number(row["tenant_id"])]
        user = number(row["id"])
        require(user not in users and row["open_id"].strip() and row["status"] in ("ACTIVE", "DISABLED"),
                "invalid account")
        users[user] = tenant
        emit("accounts", {"id": user, "tenant_id": tenant, "app_id": app_id,
                          "open_id": row["open_id"], "display_name": row["display_name"],
                          "active": row["status"] == "ACTIVE", "created_at": utc(row["created_at"])})
    return tenants, users


def system_updates(rows):
    # Java's system restore/reversal does not clear updated_by. Its audit insert
    # happens under the bill lock, so compare event IDs within the same bill.
    latest = {}
    for event in rows("audit_events"):
        kind = event["aggregate_type"]
        if kind == "BILL":
            ids = [event["aggregate_id"]]
        elif kind in ("BILL_BATCH", "PAYMENT"):
            detail = json_object(event["details"])
            require(("ids" if kind == "BILL_BATCH" else "billId") in detail, "missing bill audit association")
            ids = detail["ids"] if kind == "BILL_BATCH" else [detail["billId"]]
        else:
            continue
        for bill in ids:
            key = number(event["tenant_id"]), number(bill)
            event_id = number(event["id"])
            if key not in latest or event_id > latest[key][0]:
                latest[key] = event_id, event["actor_user_id"] is None
    return {key for key, (_, system) in latest.items() if system}


def bills(rows, emit, tenants, utc):
    modified_by_system = system_updates(rows)
    sequences = {}
    for row in rows("bill_code_sequences"):
        tenant = tenants[number(row["tenant_id"])]
        require(row["sequence_name"] == "bill" and tenant not in sequences, "unsupported bill sequence")
        sequences[tenant] = number(row["next_value"])
    tags = {}
    for row in rows("bill_tags"):
        tags.setdefault(number(row["bill_id"]), set()).add(row["tag"])

    balances = {}
    for row in rows("bills"):
        tenant = tenants[number(row["tenant_id"])]
        bill = number(row["id"])
        code = re.fullmatch(r"TR-[0-9]{8}-([0-9]+)", row["code"])
        require(code and bill not in balances, "invalid or duplicate bill")
        sequences[tenant] = max(sequences.get(tenant, 100), int(code[1]))
        amount = cents(row["amount"])
        paid = cents(row["paid_amount"], allow_zero=True)
        validate_balance(amount, paid, row["status"])
        balances[bill] = (tenant, paid)
        deleted = utc(row["deleted_at"])
        deleted_by = number(row["deleted_by"]) if row["deleted_by"] is not None else None
        system = (deleted and deleted_by is None) or (number(row["tenant_id"]), bill) in modified_by_system
        updated_by = None if system else number(row["updated_by"])
        emit("bills", {
            "id": bill, "tenant_id": tenant, "code": row["code"], "shipper": row["shipper"],
            "vehicle_cargo": row["vehicle_cargo"], "transport_date": row["transport_date"],
            "origin": row["origin"], "destination": row["destination"], "amount_cents": amount,
            "due_date": row["due_date"], "tags": sorted(tags.pop(bill, ())), "version": int(row["version"]),
            "created_by": number(row["created_by"]), "updated_by": updated_by,
            "created_at": utc(row["created_at"]), "updated_at": utc(row["updated_at"]),
            "deleted_by": deleted_by, "deleted_at": deleted, "delete_reason": row["delete_reason"],
        })
    require(not tags, "orphaned bill tags")
    for tenant in tenants.values():
        emit("bill_sequences", {"tenant_id": tenant, "last_value": sequences.get(tenant, 100)})
    return balances


def receipts(rows, emit, tenants, balances, utc):
    parents = {}
    for row in rows("payments"):
        tenant = tenants[number(row["tenant_id"])]
        bill, payment = number(row["bill_id"]), number(row["id"])
        owner, remaining = balances[bill]
        require(owner == tenant and payment not in parents, "invalid receipt ownership")
        require(row["method"] in ("CASH", "BANK_TRANSFER", "WECHAT", "ALIPAY", "OTHER"),
                "unknown payment method")
        parents[payment] = bill
        amount = cents(row["amount"])
        if row["status"] == "ACTIVE":
            require(all(row[field] is None for field in ("reversed_at", "reversed_by", "reversal_reason",
                                                         "reversal_idempotency_key", "reversal_request_hash")),
                    "active receipt has reversal metadata")
            balances[bill] = (owner, remaining - amount)
        else:
            require(row["status"] == "REVERSED" and row["reversed_at"] and row["reversal_reason"],
                    "invalid receipt status")
        emit("payments", {
            "tenant_id": tenant, "bill_id": bill, "id": payment, "amount_cents": amount,
            "source_key": row["idempotency_key"], "method": row["method"].lower(),
            "paid_at": utc(row["paid_at"]), "reference_no": row["reference_no"], "note": row["note"],
            "created_by": number(row["created_by"]), "created_at": utc(row["created_at"]),
        })
    require(all(delta == 0 for _, delta in balances.values()), "source receipts do not match balances")
    for row in rows("payments"):
        if row["status"] == "REVERSED":
            emit("reversals", {
                "tenant_id": tenants[number(row["tenant_id"])], "bill_id": number(row["bill_id"]),
                "payment_id": number(row["id"]), "reason": row["reversal_reason"],
                "created_by": number(row["reversed_by"]) if row["reversed_by"] is not None else None,
                "reversed_at": utc(row["reversed_at"]),
            })
    return parents


def json_object(raw):
    def unique(pairs):
        obj = dict(pairs)
        require(len(obj) == len(pairs), "duplicate JSON fields")
        return obj

    data = json.loads(raw, parse_float=Decimal, object_pairs_hook=unique)
    require(isinstance(data, dict), "expected JSON object")
    return data


def snapshot_instant(raw):
    # Jackson writes Instants as UTC with up to nine fractional digits. Preserve all.
    require(re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d{1,9})?Z", raw),
            "invalid bill snapshot time")
    datetime.fromisoformat(raw[:19])
    return raw


def snapshot(data):
    amount, paid = cents(data["amount"]), cents(data["paidAmount"], allow_zero=True)
    validate_balance(amount, paid, data["status"])
    require(data["currency"] == "CNY" and cents(data["outstandingAmount"], allow_zero=True) == amount - paid,
            "inconsistent bill snapshot")
    trip = date.fromisoformat(data["date"])
    due = data.get("dueDate")
    require(due is None or date.fromisoformat(due) >= trip, "invalid snapshot dates")
    tags = data["tags"]
    require(isinstance(tags, list) and all(isinstance(tag, str) for tag in tags), "invalid snapshot tags")
    require(type(data["version"]) is int and data["version"] >= 0, "invalid snapshot version")
    return {
        "id": number(data["id"]), "code": data["code"], "shipper": data["shipper"],
        "vehicle_cargo": data.get("vehicleCargo"), "transport_date": data["date"],
        "origin": data["from"], "destination": data["to"], "amount_cents": amount, "paid": paid,
        "due_date": due, "tags": sorted(set(tags)), "version": data["version"],
        "created_at": snapshot_instant(data["createdAt"]), "updated_at": snapshot_instant(data["updatedAt"]),
    }


def batch_ids(items, tenant, balances):
    require(isinstance(items, list) and items, "missing batch ids")
    ids = sorted({number(i) for i in items})
    require(len(ids) == len(items) and all(balances[i][0] == tenant for i in ids),
            "duplicate or cross-tenant batch")
    return ids


def settled_command(tenant, op, key, java_digest, created):
    require(key and re.fullmatch("[A-Za-z0-9._~:-]{1,128}", key), "invalid original key")
    require(java_digest and re.fullmatch("[a-fA-F0-9]{64}", java_digest), "missing Java request hash")
    # The original Java digest is evidence of a *settled* command, not of its Rust
    # request. Domain separation makes an accidental retry conflict, never replay.
    data = json.dumps([tenant, op, key, java_digest], separators=(",", ":")).encode()
    return {"operation": op, "command_key": key, "created_at": created,
            "fingerprint": hashlib.sha256(b"demeter/java-settled/v1\0" + data).digest()}


def commands(rows, emit, tenants, users, balances, utc):
    def business(tenant, op, key, digest, created, bill, payment=None, response=None):
        record = settled_command(tenant, op, key, digest, utc(created))
        emit("commands", dict(record, tenant_id=tenant, bill_id=bill, payment_id=payment, edit_response=response))

    for row in rows("bills"):
        key, digest = row["creation_idempotency_key"], row["creation_request_hash"]
        if key is not None or digest is not None:
            business(tenants[number(row["tenant_id"])], "BILL_CREATED", key, digest,
                     row["created_at"], number(row["id"]))

    system_reversals = {}
    for row in rows("payments"):
        tenant = tenants[number(row["tenant_id"])]
        bill, payment = number(row["bill_id"]), number(row["id"])
        business(tenant, "PAYMENT_RECORDED", row["idempotency_key"], row["request_hash"],
                 row["created_at"], bill, payment)
        if row["status"] == "REVERSED":
            key, digest = row["reversal_idempotency_key"], row["reversal_request_hash"]
            if row["reversed_by"] is not None:
                business(tenant, "PAYMENT_REVERSED", key, digest, row["reversed_at"], bill, payment)
            else:
                require(key not in system_reversals, "ambiguous administrator reversal")
                system_reversals[key] = (payment, digest, row["reversed_at"])
    for row in rows("business_command_replays"):
        tenant = tenants[number(row["tenant_id"])]
        require(users[number(row["created_by"])] == tenant, "cross-tenant replay")
        op = BUSINESS_OPS[row["operation_name"]]
        data = json_object(row["response_json"])
        if op in ("BILL_UPDATED", "BILL_RESTORED"):
            response = snapshot(data)
            bill = response["id"]
            require(balances[bill][0] == tenant, "cross-tenant snapshot")
        else:
            ids = batch_ids(data["ids"], tenant, balances)
            require(data["ok"] is True and data["count"] == len(ids)
                    and (op != "BILL_DELETED" or len(ids) == 1), "invalid delete response")
            bill, response = ids[0], None
        business(tenant, op, row["idempotency_key"], row["request_hash"], row["created_at"],
                 bill, response=response)

    def admin(op, key, digest, created, payment=None):
        record = settled_command(None, op, key, digest, utc(created))
        emit("admin_commands", dict(record, reversed_payment_id=payment))

    for row in rows("admin_command_replays"):
        op, key = ADMIN_OPS[row["operation_name"]], row["idempotency_key"]
        payment = None
        if op == "ADMIN_PAYMENT_REVERSED":
            require(key in system_reversals, "unlinked administrator reversal")
            payment, digest, _ = system_reversals.pop(key)
            require(row["request_hash"] == digest, "administrator reversal hash mismatch")
        admin(op, key, row["request_hash"], row["created_at"], payment)
    # Java expires its replay rows. The payment itself retains the exact key and digest.
    for key, (payment, digest, created) in system_reversals.items():
        admin("ADMIN_PAYMENT_REVERSED", key, digest, created, payment)


def audit(rows, emit, tenants, users, balances, parents, utc):
    tasks = {(tenants[number(r["tenant_id"])], r["public_id"]): number(r["id"]) for r in rows("ocr_tasks")}
    allowed = {"attempt", "billCount", "billId", "code", "contentType", "errorCode", "ids",
               "method", "newUser", "reason", "revokedCount", "sizeBytes", "userCount", "version"}
    for row in rows("audit_events"):
        event = number(row["id"])
        tenant = tenants[number(row["tenant_id"])]
        actor = number(row["actor_user_id"]) if row["actor_user_id"] is not None else None
        if actor is not None:
            require(users[actor] == tenant, "cross-tenant audit actor")
        action, kind, raw = row["action"], row["aggregate_type"], row["aggregate_id"]
        require(action.startswith("ADMIN_") == (actor is None), "unknown audit actor")
        original = json_object(row["details"]) if row["details"] is not None else {}
        require(original.keys() <= allowed | {"amount", "operator"}, "unmapped Java audit details")
        details = {k: v for k, v in original.items() if k in allowed}
        if "amount" in original:
            details["amountCents"] = cents(original["amount"])
        if "operator" in original:
            details["operatorDigest"] = hashlib.sha256(original["operator"].encode()).hexdigest()
        if kind == "OCR_TASK":
            resource = tasks[tenant, raw]
            details["task"] = raw
            if action in ("OCR_TASK_SUCCEEDED", "OCR_TASK_FAILED", "OCR_TASK_RETRY_SCHEDULED"):
                details["actor"] = "worker"
        elif kind == "BILL_BATCH":
            resource = batch_ids(details["ids"], tenant, balances)[0]
            details.update(aggregateId=raw, aggregateType=kind)
        elif kind == "TENANT":
            require(tenants[number(raw)] == tenant, "cross-tenant audit tenant")
            resource = 0
            details["tenantId"] = tenant
        else:
            resource = number(raw)
            if kind == "USER":
                owner = users[resource]
            elif kind == "BILL":
                owner = balances[resource][0]
            elif kind == "PAYMENT":
                bill = parents[resource]
                require(details.get("billId", bill) == bill, "audit payment parent mismatch")
                owner = balances[bill][0]
            else:
                raise ValueError("unmapped Java audit aggregate")
            require(owner == tenant, "cross-tenant audit resource")
        details["source"] = "java"
        if not row["request_id"]:
            details["missingRequestId"] = True
        emit("audit_events", {
            "id": event, "tenant_id": tenant, "user_id": actor, "actor_kind": "user" if actor else "admin",
            "action": action, "resource_id": resource, "request_id": row["request_id"] or f"legacy-event-{event}",
            "details": details, "created_at": utc(row["created_at"]),
        })


def convert(rows, emit, *, app_id, confirmed_settled=False, source_offset="+00:00"):
    """Read repeatable source iterators. Roll back ALL emitted rows on any error.

    Use only when old clients have resolved every outstanding command. Historical
    identifiers remain reserved. A conflicting retry requires manual reconciliation.
    """
    require(confirmed_settled is True, "unresolved legacy commands")

    def utc(value):
        return timestamp(value, source_offset)

    tenants, users = identities(rows, emit, app_id, utc)
    balances = bills(rows, emit, tenants, utc)
    parents = receipts(rows, emit, tenants, balances, utc)
    commands(rows, emit, tenants, users, balances, utc)
    audit(rows, emit, tenants, users, balances, parents, utc)
    return tenants
