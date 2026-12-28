"""Convert frozen Java OCR rows and their files into a fresh, unbound Rust volume."""
import hashlib
import os
import re
import stat
from contextlib import contextmanager
from functools import partial
from uuid import UUID

from ledger_import import json_object, number, timestamp


# Java FileSystemOcrDocumentStorage generates this UUID independently of the task.
OBJECT = re.compile(r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}(?:\.[A-Za-z0-9]{1,9})?")
MAX_BYTES = 10 * 1024 * 1024


@contextmanager
def directory(name, parent=None):
    fd = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
    try:
        yield fd
    finally:
        os.close(fd)


def copy_verified(image, dest, expected_size, expected_digest):
    digest = hashlib.sha256()
    remaining = expected_size
    while remaining:
        block = image.read(min(remaining, 64 * 1024))
        if not block:
            raise ValueError("short OCR image")
        digest.update(block)
        dest.write(block)
        remaining -= len(block)
    if image.read(1) or digest.digest() != expected_digest:
        raise ValueError("OCR image content mismatch")
    dest.flush()
    os.fsync(dest.fileno())


def copy_image(source, target, tenant, key, task):
    prefix, _, filename = key.partition("/")
    if prefix != str(tenant) or not OBJECT.fullmatch(filename):
        raise ValueError("invalid Java OCR object key")
    tenant_hash = hashlib.sha256(task["tenant_id"].encode()).hexdigest()
    name = f"{tenant_hash}-{task['public_id']}.image"
    with directory(str(tenant), source) as folder:
        fd = os.open(filename, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=folder)
    with os.fdopen(fd, "rb") as image:
        meta = os.fstat(fd)
        if not stat.S_ISREG(meta.st_mode) or meta.st_nlink != 1 or meta.st_size != task["size_bytes"]:
            raise ValueError("unexpected OCR file type, link count or size")
        out = os.open(name, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600, dir_fd=target)
        complete = False
        try:
            with os.fdopen(out, "wb") as dest:
                copy_verified(image, dest, meta.st_size, task["digest"])
            complete = True
        finally:
            if not complete:
                os.unlink(name, dir_fd=target)


def validate_result(row, state):
    result = row["result_json"]
    if (state == "succeeded") != (result is not None):
        raise ValueError("inconsistent OCR result state")
    if result is None:
        return
    data = json_object(result)
    if (not isinstance(data.get("bills"), list)
            or len(data["bills"]) > 100 or not all(isinstance(b, dict) for b in data["bills"])
            or data.get("provider") != row["provider"]
            or data.get("providerRequestId") != row["provider_request_id"]):
        raise ValueError("inconsistent OCR provider or candidates")


def task_record(row, tenant, utc):
    state = row["status"].lower()
    if state not in ("pending", "retrying", "succeeded", "failed") or row["lease_until"] is not None:
        raise ValueError("unsettled OCR task or lease")
    cleanup = utc(row["storage_cleanup_started_at"])
    deleted = utc(row["storage_deleted_at"])
    completed = utc(row["completed_at"])
    if ((cleanup is None) != (deleted is None) or (cleanup and not completed)
            or (state in ("succeeded", "failed")) != (completed is not None)):
        raise ValueError("unsettled OCR completion or cleanup")
    public = row["public_id"]
    size = int(row["size_bytes"])
    if str(UUID(public)) != public or not 0 < size <= MAX_BYTES:
        raise ValueError("invalid OCR UUID or size")
    if not re.fullmatch("[a-fA-F0-9]{64}", row["content_sha256"]):
        raise ValueError("invalid OCR digest")
    validate_result(row, state)
    return {
        "id": number(row["id"]), "tenant_id": tenant, "created_by": number(row["created_by"]),
        "public_id": public, "upload_key": row["idempotency_key"],
        "digest": bytes.fromhex(row["content_sha256"]), "size_bytes": size,
        "original_filename": row["original_filename"] or "ocr-image",
        "content_type": row["content_type"].lower(),
        "hint": (row["recognition_hint"] or "").strip(" "),
        "status": state, "version": int(row["version"]),
        "attempt_count": int(row["attempt_count"]), "max_attempts": int(row["max_attempts"]),
        "next_attempt_at": utc(row["next_attempt_at"]),
        "started_at": utc(row["started_at"]), "completed_at": completed,
        "cleanup_started_at": cleanup, "storage_deleted_at": deleted,
        "error_code": row["last_error_code"], "error_message": row["last_error_message"],
        # Send the original JSON text to jsonb. Do not round-trip numbers through float.
        "result": row["result_json"], "created_at": utc(row["created_at"]),
        "updated_at": utc(row["updated_at"]),
    }


def convert(rows, emit, tenants, source_root, target_root, *, source_offset="+00:00"):
    """Caller owns the transaction and discards failed staging volumes before retry."""
    if (source_root != source_root.resolve(strict=True) or target_root != target_root.resolve(strict=True)
            or source_root.is_relative_to(target_root) or target_root.is_relative_to(source_root)):
        raise ValueError("expected separate canonical OCR volumes")
    utc = partial(timestamp, source_offset=source_offset)
    with directory(source_root) as source, directory(target_root) as target:
        if os.fstat(target).st_mode & 0o077 or os.listdir(target):
            raise ValueError("expected empty private OCR staging volume")
        for row in rows("ocr_tasks"):
            tenant = number(row["tenant_id"])
            task = task_record(row, tenants[tenant], utc)
            if task["storage_deleted_at"] is None:
                copy_image(source, target, tenant, row["storage_key"], task)
            emit("ocr_tasks", task)
        os.fsync(target)
    for row in rows("ocr_retry_commands"):
        emit("ocr_retries", {
            "tenant_id": tenants[number(row["tenant_id"])], "command_key": row["idempotency_key"],
            "task_id": number(row["task_id"]), "created_at": utc(row["created_at"]),
        })
