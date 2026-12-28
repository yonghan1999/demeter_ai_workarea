"""Synthetic Linux fixtures for the offline OCR importer."""
from hashlib import sha256
import os
from pathlib import Path
import tempfile
import unittest

from import_ocr import convert


TENANT = "账本-test"
PUBLIC = "7da582ac-4081-48d0-86e3-3f590b4a8bad"
OBJECT = "7/0aa9c03e-467b-4a73-bfc9-8d05f3780844.jpg"
CREATED = "2026-01-01 00:00:00.123456"
FINISHED = "2026-01-01 00:00:42.987654"
RESULT = ('{"provider":"test","providerRequestId":"test-request",'
          '"bills":[{"amount":12345678.90,"confidence":0.91234567890123456789},'
          '{"amount":1.23,"code":null},{"amount":1.23,"code":null}]}')


@unittest.skipUnless(os.name == "posix", "Linux volume permissions required")
class ImportOcr(unittest.TestCase):
    def setUp(self):
        workspace = tempfile.TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        base = Path(workspace.name).resolve()
        self.source, self.target = base / "java", base / "rust"
        self.target.mkdir(mode=0o700)
        self.file = self.source / OBJECT
        self.file.parent.mkdir(parents=True)
        self.blob = b"synthetic OCR data" * 8192
        self.file.write_bytes(self.blob)
        self.task = {
            "tenant_id": "7", "created_by": "12", "id": "17", "public_id": PUBLIC,
            "storage_key": OBJECT, "original_filename": "same-name.jpg",
            "content_sha256": sha256(self.blob).hexdigest().upper(), "size_bytes": str(len(self.blob)),
            "content_type": "image/JPEG", "idempotency_key": "upload", "recognition_hint": "  sample  ",
            "status": "SUCCEEDED", "attempt_count": "3", "max_attempts": "20", "version": "9",
            "next_attempt_at": CREATED, "lease_until": None, "started_at": CREATED, "completed_at": FINISHED,
            "storage_cleanup_started_at": None, "storage_deleted_at": None,
            "last_error_code": None, "last_error_message": None,
            "provider": "test", "provider_request_id": "test-request", "result_json": RESULT,
            "created_at": CREATED, "updated_at": FINISHED,
        }
        self.retry = {"tenant_id": "7", "task_id": "17", "idempotency_key": "retry", "created_at": CREATED}
        self.output = []

    def migrate(self):
        tables = {"ocr_tasks": [self.task], "ocr_retry_commands": [self.retry]}
        convert(tables.__getitem__, lambda table, row: self.output.append((table, row)),
                {7: TENANT}, self.source, self.target)

    def test_lossless_result_and_private_volume(self):
        self.migrate()
        path = self.target / f"{sha256(TENANT.encode()).hexdigest()}-{PUBLIC}.image"
        self.assertEqual(list(self.target.iterdir()), [path])
        self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        self.assertEqual(path.read_bytes(), self.file.read_bytes())
        (name, task), (retry, command) = self.output
        self.assertEqual(name, "ocr_tasks")
        self.assertEqual((task["tenant_id"], task["id"], task["created_by"]), (TENANT, 17, 12))
        self.assertEqual((task["max_attempts"], task["version"], task["status"]), (20, 9, "succeeded"))
        self.assertEqual((task["hint"], task["upload_key"]), ("sample", "upload"))
        self.assertEqual(task["digest"], sha256(self.blob).digest())
        self.assertEqual(task["result"], RESULT)
        self.assertEqual(task["completed_at"], "2026-01-01T00:00:42.987654+00:00")
        self.assertEqual(retry, "ocr_retries")
        self.assertEqual(command, {"tenant_id": TENANT, "task_id": 17, "command_key": "retry",
                                   "created_at": task["created_at"]})
        with self.assertRaises(ValueError):
            self.migrate()

    def test_deleted_file_stays_deleted(self):
        self.file.unlink()
        self.task.update(storage_cleanup_started_at=FINISHED, storage_deleted_at=FINISHED,
                         status="FAILED", last_error_code="RECOVERY_BLOCKED", result_json=None)
        self.migrate()
        self.assertFalse(any(self.target.iterdir()))
        self.assertEqual(self.output[0][1]["error_code"], "RECOVERY_BLOCKED")
        self.assertIsNotNone(self.output[0][1]["storage_deleted_at"])

    def test_invalid_source_blocks_before_publish(self):
        for invalid in [
            {"status": "PROCESSING"}, {"lease_until": CREATED}, {"storage_cleanup_started_at": CREATED},
            {"storage_deleted_at": CREATED}, {"provider": "wrong"}, {"result_json": '{"bills":[],"bills":[]}'},
            {"public_id": "../invalid"}, {"storage_key": OBJECT.replace("7/", "8/")},
            {"storage_key": "7/../" + OBJECT}, {"storage_key": "7/.upload-a.tmp"},
            {"size_bytes": "1"}, {"content_sha256": "0" * 64},
        ]:
            original = self.task
            self.task = {**original, **invalid}
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                self.migrate()
            self.task = original
            self.assertFalse(self.output)
            self.assertFalse(any(self.target.iterdir()))

    def test_missing_file_and_links_are_not_followed(self):
        real = self.file.rename(self.source / "outside")
        with self.assertRaises(FileNotFoundError):
            self.migrate()
        self.file.symlink_to(real)
        with self.assertRaises(OSError):
            self.migrate()
        self.file.unlink()
        self.file.hardlink_to(real)
        with self.assertRaises(ValueError):
            self.migrate()
        actual = self.file.parent.rename(self.source / "other")
        self.file.parent.symlink_to(actual, target_is_directory=True)
        with self.assertRaises(OSError):
            self.migrate()
        self.assertFalse(any(self.target.iterdir()))

    def test_refuse_unprotected_or_bound_volume(self):
        self.target.chmod(0o755)
        with self.assertRaises(ValueError):
            self.migrate()
        self.target.chmod(0o700)
        (self.target / ".demeter-volume").touch()
        with self.assertRaises(ValueError):
            self.migrate()


if __name__ == "__main__":
    unittest.main()
