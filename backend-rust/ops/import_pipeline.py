"""Build a private psql input file for one offline import into an empty V8 schema."""
import argparse
import json
import os
from pathlib import Path
import re
import stat
import sys
from tempfile import NamedTemporaryFile

import import_ocr
import ledger_import
from ledger_import import require


TABLES = ("tenants", "accounts", "bill_sequences", "bills", "payments", "reversals",
          "commands", "admin_commands", "audit_events", "ocr_tasks", "ocr_retries")
EMPTY = TABLES + ("sessions", "admin_sessions", "maintenance_runs")
NAME = re.compile("[a-z][a-z_0-9]{0,62}")
ESCAPES = str.maketrans({"\\": "\\\\", "\t": "\\t", "\r": "\\r", "\n": "\\n",
                         "\b": "\\b", "\f": "\\f", "\v": "\\v"})


def check_private(root):
    require(root == root.resolve(strict=True) and root.is_dir() and not root.stat().st_mode & 0o077,
            "expected canonical private directory")


def rows(root, name):
    require(NAME.fullmatch(name), "invalid table name")
    fd = os.open(root / f"{name}.jsonl", os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, encoding="utf-8") as stream:
        info = os.fstat(fd)
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and not info.st_mode & 0o077,
                "expected private export file")
        for line in stream:
            require(line.endswith("\n"), "incomplete export")
            record = ledger_import.json_object(line)
            require(record and all(v is None or isinstance(v, str) for v in record.values()),
                    "expected text or null column values")
            yield record


def field(table, column, value):
    if value is None:
        return r"\N"
    if (table, column) == ("bills", "tags"):
        require(isinstance(value, list) and all(isinstance(v, str) for v in value), "invalid tags")
        quoted = ['"' + v.replace("\\", "\\\\").replace('"', '\\"') + '"' for v in value]
        value = "{" + ",".join(quoted) + "}"
    elif isinstance(value, bytes):
        value = r"\x" + value.hex()
    elif isinstance(value, (dict, list, bool, int)):
        value = json.dumps(value, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
    require(isinstance(value, str) and "\0" not in value, "unsupported COPY value")
    # Escape COPY text after the array / jsonb / bytea encoding. Only the writer
    # itself may introduce a tab, line break or a standalone end-of-data marker.
    return value.translate(ESCAPES)


def begin(out):
    tables = ", ".join("demeter." + name for name in EMPTY)
    occupied = "\n        OR ".join(f"EXISTS (SELECT FROM demeter.{name})" for name in EMPTY)
    out.write(r"""\set ON_ERROR_STOP on
\set ECHO none
\set SHOW_CONTEXT never
\set VERBOSITY terse
BEGIN;
SET LOCAL client_encoding = 'UTF8';
SET LOCAL search_path = pg_catalog;
SET LOCAL TIME ZONE 'UTC';
""")
    out.write(f"""LOCK TABLE {tables} IN SHARE ROW EXCLUSIVE MODE NOWAIT;
DO $$ BEGIN
    IF NOT EXISTS (SELECT FROM demeter.runtime_schema_status
        WHERE failures = 0 AND versions = ARRAY['1','2','3','4','5','6','7','8'])
        OR (SELECT count(*) FROM demeter.ocr_volume) <> 1
        OR {occupied}
    THEN
        RAISE EXCEPTION 'Expected empty, validated Demeter V8 target';
    END IF;
END $$;
""")


class Writer:
    def __init__(self, out):
        self.out = out
        self.current = None
        self.populated = set()

    def end_copy(self):
        if self.current:
            self.out.write("\\.\n")
            self.current = None

    def emit(self, table, row):
        columns = tuple(row)
        if self.current != (table, columns):
            require(table in TABLES and columns and all(NAME.fullmatch(c) for c in columns),
                    "invalid COPY destination")
            self.end_copy()
            names = ", ".join(f'"{c}"' for c in columns)
            self.out.write(f"COPY demeter.{table} ({names}) FROM STDIN;\n")
            self.current = (table, columns)
            self.populated.add(table)
        self.out.write("\t".join(field(table, c, row[c]) for c in columns) + "\n")

    def finish(self):
        require({"accounts", "tenants"} <= self.populated, "missing customer identities")
        self.end_copy()
        # Validate deferred receipt bindings before advancing non-transactional sequences.
        self.out.write("SET CONSTRAINTS ALL IMMEDIATE;\n")
        self.out.write(ledger_import.sequence_sql() + "\nCOMMIT;\n")


def generate(source, output, source_ocr, target_ocr, *, app_id, confirmed_settled=False,
             source_offset="+00:00"):
    check_private(source)
    check_private(output.parent)
    require(not os.path.lexists(output), "refusing to replace an export")
    require(not output.is_relative_to(source_ocr) and not output.is_relative_to(target_ocr),
            "keep scripts outside OCR volumes")

    def read(table):
        return rows(source, table)

    # Publish only a complete file and never replace an existing destination.
    with NamedTemporaryFile("w", encoding="utf-8", newline="\n", dir=output.parent) as out:
        begin(out)
        writer = Writer(out)
        tenants = ledger_import.convert(read, writer.emit, app_id=app_id,
                                        confirmed_settled=confirmed_settled, source_offset=source_offset)
        import_ocr.convert(read, writer.emit, tenants, source_ocr, target_ocr, source_offset=source_offset)
        writer.finish()
        out.flush()
        os.fsync(out.fileno())
        os.link(out.name, output)
        with import_ocr.directory(output.parent) as parent:
            os.fsync(parent)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("source", "output", "source-ocr", "target-ocr"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--source-offset", default="+00:00")
    parser.add_argument("--confirmed-settled", action="store_true")
    args = parser.parse_args()
    try:
        generate(**vars(args), app_id=os.environ["WECHAT_APP_ID"])
    except (OSError, ValueError, ArithmeticError, LookupError, AttributeError, TypeError, RuntimeError):
        sys.exit("BLOCK offline conversion failed; discard the staged volume and recheck the frozen inputs")
    print("Private COPY script staged. Before binding the volume, import and compare both manifests.")


if __name__ == "__main__":
    main()
