"""Offline synthetic tests. No application environment, credentials or DB required."""
from hashlib import sha256
from io import StringIO
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from import_pipeline import Writer, field, generate
from ledger_import_test import APP, WHEN, fixture


def synthetic(source, originals):
    tables = fixture()
    public = "1b8deb86-8fb3-4f36-a520-cebbb7ce60eb"
    key = "2/0aa9c03e-467b-4a73-bfc9-8d05f3780844.jpg"
    blob = b"test"
    (originals / "2").mkdir()
    (originals / key).write_bytes(blob)
    tables["ocr_tasks"][0].update(
        public_id=public, created_by="6", storage_key=key, original_filename="test.jpg",
        content_sha256=sha256(blob).hexdigest(), size_bytes=str(len(blob)), content_type="image/jpeg",
        idempotency_key="up", status="SUCCEEDED", attempt_count="1", max_attempts="3", version="1",
        next_attempt_at=WHEN, created_at=WHEN, updated_at=WHEN, started_at=WHEN, completed_at=WHEN,
        storage_deleted_at=None, storage_cleanup_started_at=None, last_error_code=None, last_error_message=None,
        lease_until=None, recognition_hint=None, provider="fixture", provider_request_id=None,
        result_json='{"provider":"fixture","bills":[{"amount":42.05}]}')
    tables["ocr_retry_commands"] = [
        {"tenant_id": "2", "task_id": "700", "created_at": WHEN, "idempotency_key": "retry"}]
    for event in tables["audit_events"]:
        if event["aggregate_type"] == "OCR_TASK":
            event["aggregate_id"] = public
    tables["bills"][0]["shipper"] = "货主\t\r\n\\.\n\\q"
    for name, records in tables.items():
        path = source / (name + ".jsonl")
        path.touch(mode=0o600)
        path.write_text("".join(json.dumps(r) + "\n" for r in records), encoding="utf-8")


class CopyText(unittest.TestCase):
    def test_escaping(self):
        def encode(value):
            return field("ocr_tasks", "hint", value)
        self.assertEqual(encode(None), r"\N")
        self.assertEqual(encode(r"\N"), r"\\N")
        self.assertEqual(encode("\\.\n\\q"), r"\\.\n\\q")
        self.assertEqual(encode(b"\x00\xef"), r"\\x00ef")
        self.assertEqual(encode({"k": "账\n单"}), r'{"k":"账\\n单"}')
        self.assertEqual(field("bills", "tags", ['x,"', "NULL", "c\\d", "\t"]),
                         r'{"x,\\"","NULL","c\\\\d","\t"}')
        with self.assertRaises(ValueError):
            encode("\0")

    def test_copy_groups_only_matching_table_and_columns(self):
        out = StringIO()
        writer = Writer(out)
        writer.emit("bills", {"id": 1})
        writer.emit("bills", {"id": 2})
        writer.emit("bills", {"id": 3, "tags": []})
        writer.emit("accounts", {"id": 2})
        writer.end_copy()
        self.assertEqual(out.getvalue().count("COPY "), 3)
        self.assertEqual(out.getvalue().count("\\.\n"), 3)
        for table, name in [("bills;", "id"), ("sessions", "id"), ("bills", 'code");')]:
            with self.assertRaises(ValueError):
                writer.emit(table, {name: 42})


@unittest.skipUnless(os.name == "posix", "Private Linux volumes required")
class Pipeline(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        base = Path(folder.name).resolve()
        self.output = base / "import.sql"
        self.source, self.old, self.new = base / "rows", base / "java", base / "rust"
        for path in (self.source, self.old, self.new):
            path.mkdir(mode=0o700)
        synthetic(self.source, self.old)

    def stage(self, settled=True):
        generate(self.source, self.output, self.old, self.new, app_id=APP, confirmed_settled=settled,
                 source_offset="+08:00")

    def test_real_converters_and_atomic_script(self):
        self.stage()
        script = self.output.read_text(encoding="utf-8")
        self.assertEqual(self.output.stat().st_mode & 0o777, 0o600)
        self.assertIn("BEGIN;\n", script)
        self.assertIn("IN SHARE ROW EXCLUSIVE MODE NOWAIT", script)
        self.assertIn("EXISTS (SELECT FROM demeter.sessions)", script)
        self.assertLess(script.index("COPY demeter.payments"), script.index("COPY demeter.commands"))
        self.assertIn("COPY demeter.ocr_retries", script)
        self.assertIn("2026-02-12T15:46:11.020001+00:00", script.split("COPY demeter.ocr_tasks")[1])
        self.assertIn(r"货主\t\r\n\\.\n\\q", script)
        self.assertLess(script.index("SET CONSTRAINTS ALL IMMEDIATE;"), script.index("setval("))
        self.assertTrue(script.endswith("COMMIT;\n"))
        self.assertEqual(len(list(self.new.glob("*.image"))), 1)
        with self.assertRaises(ValueError):
            self.stage()
        self.assertEqual(script, self.output.read_text(encoding="utf-8"))

    def test_incomplete_or_unsafe_export_never_publishes(self):
        with self.assertRaises(ValueError):
            self.stage(False)
        path = self.source / "users.jsonl"
        path.chmod(0o644)
        with self.assertRaises(ValueError):
            self.stage()
        path.chmod(0o600)
        for malformed in ['{"first":"1","first":"2"}\n', '{"first":1}\n', '{"field":"text"}']:
            path.write_text(malformed)
            with self.assertRaises(ValueError):
                self.stage()
        self.assertFalse(self.output.exists())
        self.assertFalse(any(self.new.iterdir()))

    def test_no_traceback_privacy_leak_after_image_copy(self):
        (self.source / "ocr_retry_commands.jsonl").write_text('{"tenant_id":"private-canary"}\n')
        proc = subprocess.run([
            sys.executable, "-B", Path(__file__).with_name("import_pipeline.py"),
            "--source", self.source, "--output", self.output, "--source-ocr", self.old, "--target-ocr",
            self.new, "--confirmed-settled",
        ], capture_output=True, env={"WECHAT_APP_ID": APP})
        self.assertNotEqual(proc.returncode, 0)
        self.assertTrue(proc.stderr.startswith(b"BLOCK "), proc.stderr)
        self.assertFalse(proc.stdout)
        self.assertNotIn(b"private-canary", proc.stderr)
        self.assertNotIn(os.fsencode(self.source), proc.stderr)
        self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()
