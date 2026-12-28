"""Only synthetic records. No application environment or database is required."""
from collections import defaultdict
from decimal import Decimal
import json
import unittest

from ledger_import import cents, convert, sequence_sql, timestamp


APP = "wx" + "a" * 16
WHEN = "2026-02-12 23:46:11.020001"
TENANT = "tenant-A"
REQUEST_HASH = "3a" * 32


def fixture():
    bill = dict(id="31", tenant_id="2", code="TR-20260212-130", shipper="样例", vehicle_cargo=None,
                transport_date="2026-02-11", origin="甲", destination="乙", due_date=None, amount="100.14",
                status="PARTIALLY_PAID", paid_amount="10.01", created_by="6", updated_by="6", version="8",
                deleted_at=None, deleted_by=None, delete_reason=None, created_at=WHEN, updated_at=WHEN,
                creation_idempotency_key="create:31", creation_request_hash=REQUEST_HASH)
    payment = dict(id="71", tenant_id="2", bill_id="31", amount="10.01", status="ACTIVE", created_by="6",
                   paid_at=WHEN, created_at=WHEN, method="BANK_TRANSFER", note="样例", reference_no=None,
                   reversed_at=None, reversed_by=None, reversal_reason=None, reversal_idempotency_key=None,
                   reversal_request_hash=None, idempotency_key="receipt:71", request_hash=REQUEST_HASH)
    reversed_payment = dict(payment, id="72", status="REVERSED", amount="1.23", reversed_at=WHEN,
                            reversal_reason="误录", reversal_idempotency_key="reverse:72",
                            idempotency_key="receipt:72", reversal_request_hash=REQUEST_HASH)
    replay = dict(operation_name="bill.update", idempotency_key="edit:31", tenant_id="2", created_by="6",
                  request_hash=REQUEST_HASH, created_at=WHEN, response_json=json.dumps(dict(
                      id=31, code=bill["code"], currency="CNY", date="2026-02-11", version=3,
                      shipper="之前", tags=["乙", "丙"], amount=50, paidAmount=0, outstandingAmount=50,
                      status="unpaid", createdAt="2026-01-01T01:02:03.123456789Z",
                      updatedAt="2026-01-02T01:02:03Z", **{"from": "甲", "to": "乙"})))
    event = dict(id="50", tenant_id="2", actor_user_id="6", action="PAYMENT_RECORDED",
                 aggregate_type="PAYMENT", aggregate_id="71", request_id="req", created_at=WHEN,
                 details='{"billId":31,"amount":10.01,"method":"bank_transfer"}')
    return {
        "tenants": [dict(id="2", public_id=TENANT, name="账本", status="ACTIVE", created_at=WHEN)],
        "users": [dict(id="6", tenant_id="2", display_name="甲", status="ACTIVE", open_id="open", created_at=WHEN)],
        "bill_code_sequences": [dict(tenant_id="2", sequence_name="bill", next_value="129")],
        "bill_tags": [dict(bill_id="31", tag=tag) for tag in ("z", "a", "a")],
        "bills": [bill, dict(bill, id="32", code="TR-20260212-141", deleted_at=WHEN, delete_reason="已取消",
                             paid_amount="0.00", status="UNPAID", creation_idempotency_key="create:32")],
        "payments": [payment, reversed_payment],
        "business_command_replays": [replay, dict(replay, operation_name="bill.batch-delete",
            response_json='{"ok":true,"count":2,"ids":[32,31]}', idempotency_key="remove")],
        "admin_command_replays": [dict(operation_name="admin.payment.reverse", idempotency_key="reverse:72",
                                         request_hash=REQUEST_HASH, created_at=WHEN)],
        "ocr_tasks": [dict(tenant_id="2", id="700", public_id="task")],
        "audit_events": [
            event, dict(event, id="51", actor_user_id=None, action="ADMIN_TENANT_ACTIVATED",
                        aggregate_type="TENANT", aggregate_id="2", details='{"operator":"test"}'),
            dict(event, id="52", action="OCR_TASK_SUCCEEDED", aggregate_type="OCR_TASK",
                 aggregate_id="task", request_id=None, details='{"billCount":1}'),
        ],
    }


class LedgerImport(unittest.TestCase):
    def setUp(self):
        self.source = fixture()
        self.target = defaultdict(list)

    def migrate(self, confirmed=True):
        return convert(lambda table: iter(self.source[table]), lambda table, row: self.target[table].append(row),
                       app_id=APP, confirmed_settled=confirmed)

    def test_mapping_preserves_identity_tags_and_system_actor(self):
        self.assertEqual(self.migrate(), {2: TENANT})
        user, = self.target["accounts"]
        self.assertEqual((user["id"], user["open_id"], user["tenant_id"], user["app_id"]), (6, "open", TENANT, APP))
        first, deleted = self.target["bills"]
        self.assertEqual((first["amount_cents"], first["tags"]), (10014, ["a", "z"]))
        self.assertIsNone(deleted["updated_by"])
        self.assertEqual(self.target["bill_sequences"], [{"tenant_id": TENANT, "last_value": 141}])
        self.assertEqual(self.target["payments"][0]["source_key"], "receipt:71")
        self.assertEqual(self.target["payments"][0]["method"], "bank_transfer")
        self.assertEqual(self.target["reversals"][0]["payment_id"], 72)
        self.assertIsNone(self.target["reversals"][0]["created_by"])
        self.assertEqual(self.target["admin_commands"][0]["reversed_payment_id"], 72)
        self.assertEqual(self.target["audit_events"][0]["details"]["amountCents"], 1001)
        self.assertNotIn("operator", self.target["audit_events"][1]["details"])
        self.assertEqual(self.target["audit_events"][1]["resource_id"], 0)
        self.assertEqual(self.target["audit_events"][2]["resource_id"], 700)
        self.assertEqual(self.target["audit_events"][2]["details"]["actor"], "worker")

    def test_snapshots_and_keys_are_not_inferred_from_current_ledger(self):
        self.migrate()
        commands = {row["command_key"]: row for row in self.target["commands"]}
        self.assertEqual(commands["create:32"]["bill_id"], 32)
        self.assertEqual(commands["remove"]["bill_id"], 31)
        self.assertEqual(commands["receipt:72"]["payment_id"], 72)
        old = commands["edit:31"]["edit_response"]
        self.assertEqual((old["shipper"], old["version"], old["amount_cents"]), ("之前", 3, 5000))
        self.assertEqual(old["created_at"], "2026-01-01T01:02:03.123456789Z")
        self.assertNotIn(bytes.fromhex(REQUEST_HASH), {c["fingerprint"] for c in commands.values()})
        self.assertEqual(len({c["fingerprint"] for c in commands.values()}), len(commands))

    def test_expired_admin_replay_uses_receipt_key(self):
        self.source["admin_command_replays"].clear()
        self.migrate()
        self.assertEqual(self.target["admin_commands"][0]["command_key"], "reverse:72")

    def test_system_reversal_does_not_retain_previous_user_as_last_editor(self):
        events = self.source["audit_events"]
        events.insert(0, dict(events[0], id="53", actor_user_id=None, action="ADMIN_PAYMENT_REVERSED",
                              aggregate_id="72", details='{"billId":31,"reason":"误录"}'))
        self.migrate()
        self.assertIsNone(self.target["bills"][0]["updated_by"])

    def test_restore_snapshot_and_delete_command(self):
        replays = self.source["business_command_replays"]
        replays[0]["operation_name"] = "bill.restore"
        replays[1].update(operation_name="bill.delete", response_json='{"ok":true,"count":1,"ids":[32]}')
        self.migrate()
        commands = {row["operation"]: row for row in self.target["commands"]}
        self.assertEqual(commands["BILL_RESTORED"]["edit_response"]["version"], 3)
        self.assertEqual(commands["BILL_DELETED"]["bill_id"], 32)

    def test_distinct_user_reversal_namespace(self):
        self.source["admin_command_replays"].clear()
        self.source["payments"][1]["reversed_by"] = "6"
        self.migrate()
        self.assertEqual(self.target["admin_commands"], [])
        reversal, = [c for c in self.target["commands"] if c["operation"] == "PAYMENT_REVERSED"]
        self.assertEqual((reversal["payment_id"], reversal["command_key"]), (72, "reverse:72"))

    def test_unconfirmed_stops_before_emit(self):
        with self.assertRaises(ValueError):
            self.migrate(False)
        self.assertFalse(self.target)

    def test_inconsistent_sources_fail(self):
        for table, column, value in [
                ("payments", "amount", "10.02"), ("payments", "method", "UNKNOWN"),
                ("payments", "request_hash", None), ("bills", "status", "PAID"),
                ("admin_command_replays", "request_hash", "0" * 64),
                ("admin_command_replays", "idempotency_key", "wrong"),
                ("business_command_replays", "response_json", '{"id":2,"id":3}'),
                ("audit_events", "details", '{"unmapped":true}')]:
            with self.subTest(table=table, column=column):
                self.source = fixture()
                self.source[table][0][column] = value
                with self.assertRaises(ValueError):
                    self.migrate()

    def test_cross_tenant_rejected(self):
        self.source["tenants"].append(dict(self.source["tenants"][0], id="3", public_id="tenant-B"))
        self.source["payments"][0]["tenant_id"] = "3"
        with self.assertRaises(ValueError):
            self.migrate()

    def test_time_and_decimal_conversion(self):
        self.assertEqual(timestamp("2026-01-01 03:00:00.9", "+08:00"), "2025-12-31T19:00:00.900000+00:00")
        self.assertEqual(cents(Decimal("99999999.99")), 9_999_999_999)
        for value in (None, 0, -1, "1.001", 0.1, "100000000.00"):
            with self.assertRaises(ValueError):
                cents(value)

    def test_sequence_advancement_is_monotone(self):
        sql = sequence_sql()
        for table in ("accounts", "bills", "payments", "ocr_tasks", "audit_events"):
            self.assertIn(f"FROM demeter.{table}_id_seq", sql)
        self.assertIn("maximum > last_value", sql)
        self.assertIn("NOT is_called", sql)


if __name__ == "__main__":
    unittest.main()
