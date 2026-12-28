"""Simulated Docker CLI only. Never connect to a database or Docker daemon."""
from hashlib import sha256
from io import BytesIO
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import mysql_snapshot as backup


DB = {"DB_URL": "jdbc:mysql://dbhost:13306/demo?useSSL=false&serverTimezone=UTC",
      "DB_USERNAME": "fixture", "DB_PASSWORD": "synthetic-value"}
ROW = b"INSERT INTO `users` VALUES (17,'fixture');\n"
CID = "a" * 64
CATALOG = ([f"table:{name}:InnoDB" for name in backup.TABLES]
           + [f"trigger:trg_demeter_{name}" for name in backup.TRIGGERS]
           + [f"version:{n}:1" for n in range(1, 25)])


class Checks(unittest.TestCase):
    def test_destination_and_tls(self):
        name, flags = backup.source_args(DB["DB_URL"])
        self.assertEqual(name, "demo")
        self.assertIn("--port=13306", flags)
        self.assertIn("--ssl-mode=DISABLED", flags)
        self.assertNotIn("--get-server-public-key", flags)
        self.assertIn("--get-server-public-key", backup.source_args(DB["DB_URL"] + "&allowPublicKeyRetrieval=true")[1])
        self.assertIn("--ssl-mode=VERIFY_IDENTITY", backup.source_args("jdbc:mysql://db/a?sslMode=VERIFY_IDENTITY")[1])
        for destination in ("not-jdbc", "jdbc:mysql://db/--all-databases", "jdbc:mysql://db/a/b",
                            "jdbc:mysql://u@db/x", "jdbc:mysql://db/x?password=bad",
                            "jdbc:mysql://db/x?sslMode=unsupported"):
            with self.subTest(destination=destination), self.assertRaises(backup.SnapshotError):
                backup.source_args(destination)

    def test_commands_do_not_interpolate_password(self):
        client = backup.Client(["run", "--rm", "-i", "-e", "MYSQL_PWD", backup.IMAGE],
                               ["--user=fixture"], "sample", DB["DB_PASSWORD"])
        with patch.object(subprocess, "run") as run:
            client.dump(subprocess.DEVNULL)
        args, kwargs = run.call_args
        self.assertNotIn(DB["DB_PASSWORD"], str(args))
        self.assertEqual(kwargs["env"]["MYSQL_PWD"], DB["DB_PASSWORD"])
        self.assertEqual(kwargs["stderr"], subprocess.DEVNULL)
        self.assertIn("--single-transaction", args[0])
        self.assertIn("--no-create-db", args[0])
        self.assertNotIn("--databases", args[0])

    def test_incomplete_catalog_is_rejected(self):
        client = backup.Client([], [], "sample", "synthetic")
        for missing in ("table:shedlock:InnoDB", "version:24:1", "trigger:trg_demeter_audit_no_delete"):
            data = "\n".join(item for item in CATALOG if item != missing).encode()
            with patch.object(client, "query", return_value=data), self.assertRaises(backup.SnapshotError):
                client.verify_catalog()

    def test_digest_requires_complete_inserts(self):
        with self.assertRaises(backup.SnapshotError):
            backup.row_digest(BytesIO(ROW[:-1]))
        with self.assertRaises(backup.SnapshotError):
            backup.row_digest(BytesIO(b"SET NAMES utf8mb4;\n"))
        self.assertEqual(backup.row_digest(BytesIO(b"header\n" + ROW)), sha256(ROW).digest())

    def test_error_cleanup_targets_only_own_container(self):
        with patch.object(backup, "run", side_effect=[CID.encode(), b"mysqld\n", b"1\n", b""]) as run:
            with self.assertRaisesRegex(ValueError, "fixture"):
                with backup.isolated():
                    raise ValueError("fixture")
        start = run.call_args_list[0].args[0]
        self.assertIn("--network", start)
        self.assertEqual(start[start.index("--network") + 1], "none")
        self.assertIn("--rm", start)
        self.assertNotIn("-v", start)
        self.assertNotIn("-p", start)
        self.assertEqual(run.call_args.args[0], ["stop", "--time=15", CID])


@unittest.skipUnless(os.name == "posix", "Linux file permissions required")
class Snapshot(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.out = Path(folder.name).resolve()
        self.restored = ROW
        docker = patch.object(backup, "run", side_effect=self.simulate)
        self.run_docker = docker.start()
        self.addCleanup(docker.stop)

    def simulate(self, args, *, data=None, output=None, stdin=None, **kwargs):
        self.assertNotIn(DB["DB_PASSWORD"], str(args))
        if "--detach" in args:
            return CID.encode()
        if args[0] == "stop":
            self.assertEqual(args[-1], CID)
        elif "cat" in args:
            return b"mysqld\n"
        elif "mysqldump" in args:
            output.write(ROW if args[0] == "run" else self.restored)
        elif stdin is not None:
            self.assertEqual(stdin.read(), ROW)
        elif b"SELECT 1;" in data:
            return b"1\n"
        elif b"flyway_schema_history" in data:
            return "\n".join(CATALOG).encode()
        elif b"information_schema.COLUMNS" in data:
            return "\n".join(f"{name}\tid" for name in backup.EXPORTS).encode()
        elif b"SELECT COUNT(*)" in data:
            return b"1\n"
        else:
            self.assertEqual(args[0], "exec")
            self.assertIn(CID, args)
            self.assertIn(b"SET time_zone='+00:00'", data)
            output.write(b'{"id":"17"}\n')

    def test_verified_files(self):
        backup.snapshot(self.out, DB, "bridge")
        for table in (*backup.EXPORTS, "source-ledger", "source-ocr"):
            self.assertTrue((self.out / f"{table}.jsonl").is_file())
        for path in self.out.iterdir():
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        self.assertEqual((self.out / "mysql.sql.sha256").read_text(), f"{sha256(ROW).hexdigest()}  mysql.sql\n")
        with self.assertRaises(backup.SnapshotError):
            backup.snapshot(self.out, DB, "bridge")
        self.assertEqual((self.out / "mysql.sql").read_bytes(), ROW)

    def test_mismatch_aborts_before_export_and_cleans_up(self):
        self.restored = ROW.replace(b"17", b"18")
        with self.assertRaisesRegex(backup.SnapshotError, "differ"):
            backup.snapshot(self.out, DB, "host")
        self.assertFalse((self.out / "mysql.sql.sha256").exists())
        self.assertFalse(list(self.out.glob("*.jsonl")))
        self.assertEqual(self.run_docker.call_args.args[0][-1], CID)

    def test_no_sensitive_errors(self):
        self.run_docker.side_effect = subprocess.CalledProcessError(1, ["fixture", DB["DB_PASSWORD"]])
        with self.assertRaises(backup.SnapshotError) as issue:
            backup.snapshot(self.out, DB, "bridge")
        self.assertNotIn(DB["DB_PASSWORD"], str(issue.exception))


if __name__ == "__main__":
    unittest.main()
