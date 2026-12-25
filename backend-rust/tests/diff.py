"""Compare two ephemeral loopback APIs using only generated fixtures."""
import contextlib
import uuid
import threading
import http.server
import base64
import datetime
import decimal
import http.client
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import tempfile
import time
import zipfile
from urllib.parse import urlencode

ROOT = Path(__file__).resolve().parents[1]
BACKEND = Path(os.environ.get("JAVA_REFERENCE_DIR", ROOT.parent / "backend"))


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def reference(work, listen):
    # Use the built Spring Boot dependencies, and H2 from Maven's test scope.
    jar, = (BACKEND / "target").glob("demeter-backend-*.jar")
    h2 = Path(os.environ.get("H2_JAR", Path.home() / ".m2/repository/com/h2database/h2/2.3.232/h2-2.3.232.jar"))
    if not h2.is_file():
        raise RuntimeError("set H2_JAR to the H2 test dependency")
    with zipfile.ZipFile(jar) as archive:
        for name in archive.namelist():
            if name.startswith("BOOT-INF/lib/") and name.endswith(".jar"):
                archive.extract(name, work)
    cp = os.pathsep.join(map(str, [work, BACKEND / "src/test/resources", BACKEND / "target/classes",
                                   work / "BOOT-INF/lib/*", h2]))
    subprocess.run(["javac", "-proc:none", "-cp", cp, "-d", work, ROOT / "tests/Reference.java"], check=True)
    return ["java", "-Xmx384m", "-XX:ActiveProcessorCount=2", f"-Djava.io.tmpdir={work}",
            "-cp", cp, "Reference", str(listen)]


@contextlib.contextmanager
def launch(cmd, work, listen, extra):
    env = {"PATH": os.environ["PATH"], "LANG": "C.UTF-8", **extra}
    with subprocess.Popen(cmd, cwd=work, env=env, stdout=subprocess.DEVNULL) as proc:
        try:
            for _ in range(300):
                if proc.poll() is not None:
                    raise RuntimeError(f"{cmd[0]} exited during startup")
                try:
                    with socket.create_connection(("127.0.0.1", listen), timeout=1):
                        break
                except OSError:
                    time.sleep(0.1)
            else:
                raise RuntimeError("startup timeout")
            yield
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                proc.kill()


@contextlib.contextmanager
def local_worker(work, status):
    class Qwen(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            assert self.path == "/compatible-mode/v1/chat/completions"
            payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert payload["model"] == "qwen3-vl-plus"
            assert payload["messages"][1]["content"][1]["text"].endswith("字段说明")
            self.send_response(429 if status == "failed" else 200)
            self.end_headers()
            with open(ROOT / "tests/candidates.json") as f:
                body = dict(id="local", choices=[dict(message=dict(content=f.read()))])
            self.wfile.write(json.dumps(body).encode())

    with http.server.HTTPServer(("127.0.0.1", 0), Qwen) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        ops = port()
        env = dict(DEMETER_ENV="development", DEMETER_ROLE="worker", DEMETER_OCR_PROVIDER="local",
                   DEMETER_TEST_PORT=str(server.server_port), DEMETER_MANAGEMENT=f"127.0.0.1:{ops}",
                   DEMETER_DATABASE_URL=os.environ["DEMETER_TEST_WORKER"],
                   DEMETER_OCR_ROOT=os.environ["DEMETER_OCR_ROOT"])
        try:
            with launch([ROOT / "target/debug/demeter"], work, ops, env):
                yield
        finally:
            server.shutdown()
            thread.join()


def main():
    subprocess.run(["cargo", "build", "--locked"], check=True)
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as directory:
        work = Path(directory)
        (work / "candidates.json").write_bytes((ROOT / "tests/candidates.json").read_bytes())
        java, rust, management = port(), port(), port()
        cfg = {"DEMETER_BIND": f"127.0.0.1:{rust}", "DEMETER_MANAGEMENT": f"127.0.0.1:{management}",
               "DEMETER_ENV": "development", "DEMETER_WECHAT": "fake",
               "DEMETER_OCR_ROOT": os.environ["DEMETER_OCR_ROOT"],
               "DEMETER_DATABASE_URL": os.environ["DEMETER_DATABASE_URL"]}
        with launch(reference(work, java), work, java, {}), launch([ROOT / "target/debug/demeter"], work, rust, cfg):
            compare(java, rust, work)
            subprocess.run(["node", ROOT / "tests/client.cjs", str(rust)], check=True)


class Client:
    def __init__(self, listen):
        self.listen = listen
        self.ids = {}
        self.tokens = {}
        self.timestamps = {}
        self.retried = set()
        self.codes = {}

    def label(self, kind, value, save=None):
        if kind == "ocr":
            assert str(uuid.UUID(value)) == value
        elif kind != "tenant":
            assert type(value) is int and value > 0
        else:
            assert isinstance(value, str) and value
        if save:
            assert (kind, value) not in self.ids
            self.ids[kind, value] = save
        return self.ids[kind, value]

    def stamp(self, obj, field, owner):
        if field not in obj:
            return
        dt = datetime.datetime.fromisoformat(obj[field].replace("Z", "+00:00"))
        assert dt.utcoffset() == datetime.timedelta(0)
        previous = self.timestamps.setdefault((owner, field), dt)
        # MySQL-mode H2 persists microseconds and the initial response can include ns.
        assert abs(dt - previous) <= datetime.timedelta(microseconds=1), (owner, field)
        obj[field] = f"{owner}.{field}"

    def normalize(self, obj, save, step):
        if isinstance(obj, list):
            return obj
        if "ids" in obj:
            obj["ids"] = [self.label("bill", value) for value in obj["ids"]]
        if "accessToken" in obj:
            token = obj.pop("accessToken")
            assert isinstance(token, str) and len(token) >= 40 and token not in self.tokens.values()
            self.tokens[step] = token
            self.stamp(obj, "expiresAt", step)
            self.normalize(obj["user"], save, step)
        elif "attemptCount" in obj:
            obj["id"] = self.label("ocr", obj["id"], save)
            self.stamp(obj, "createdAt", obj["id"])
            # Polling can observe processing both before and after the retry.
            # Each run has its own timestamps, including during the transition.
            if step == "ocr-retry":
                self.retried.add(obj["id"])
            phase = (obj["id"], obj["id"] in self.retried, obj["status"])
            for field in ("updatedAt", "startedAt", "completedAt"):
                self.stamp(obj, field, phase)
        elif "tenantId" in obj:
            for key, kind in (("id", "user"), ("tenantId", "tenant")):
                obj[key] = self.label(kind, obj[key], save)
        elif "billId" in obj:
            obj["id"] = self.label("payment", obj["id"], save)
            obj["billId"] = self.label("bill", obj["billId"])
            for field in ("paidAt", "createdAt", "reversedAt"):
                self.stamp(obj, field, obj["id"])
        elif "version" in obj:
            obj["id"] = self.label("bill", obj["id"], save)
            assert type(obj["version"]) is int and obj["version"] >= 0
            self.stamp(obj, "createdAt", obj["id"])
            self.stamp(obj, "updatedAt", (obj["id"], obj["version"]))
            assert re.fullmatch(r"TR-\d{8}-\d{3,}", obj["code"])
            assert self.codes.setdefault(obj["id"], obj["code"]) == obj["code"]
            obj["tags"].sort()
        elif "content" in obj:
            for item in obj["content"]:
                self.normalize(item, None, step)
        if "errors" in obj:
            obj["errors"].sort(key=lambda e: (e["field"], e["message"]))
        for field in ("amount", "paidAmount", "outstandingAmount", "billPaidAmount", "billOutstandingAmount"):
            if field in obj:
                assert type(obj[field]) in (int, decimal.Decimal)
        return obj

    def request(self, step, method, template, status, data, actor, key, etag, save):
        lookup = {name: value for (_, value), name in self.ids.items()}
        path = "/api/v1" + template.format(**lookup)
        headers = {"X-Request-Id": step, "Content-Type": "application/json"}
        if step == "unsupported-type":
            headers["Content-Type"] = "text/plain"
        accept = {"unacceptable": "text/plain", "accept-case": "Application/JSON",
                  "accept-suffix": "application/*+json"}
        if step in accept:
            headers["Accept"] = accept[step]
        if actor:
            headers["Authorization"] = "Bearer " + self.tokens.get(actor, "obsolete")
        if key is not None:
            headers["Idempotency-Key"] = key
        if etag:
            headers["If-Match"] = etag
        conn = http.client.HTTPConnection("127.0.0.1", self.listen, timeout=12)
        if isinstance(data, dict) and "ids" in data:
            data = dict(data, ids=[lookup[x] for x in data["ids"]])
        if isinstance(data, bytes):
            headers["Content-Type"] = "multipart/form-data; boundary=demo"
        raw = data if isinstance(data, (str, bytes)) else json.dumps(data) if data is not None else None
        conn.request(method, path, raw, headers)
        res = conn.getresponse()
        payload = res.read()
        conn.close()
        assert res.status == status, (step, self.listen, res.status, status)
        obj = json.loads(payload, parse_float=decimal.Decimal)
        assert res.getheader("X-Request-Id") == step
        assert res.getheader("Cache-Control") == "no-store" and res.getheader("Pragma") == "no-cache"
        assert res.getheader("Content-Type").split(";")[0] == (
            "application/problem+json" if status >= 400 else "application/json")
        if status >= 400:
            if obj["type"] != "about:blank":
                assert obj["requestId"] == step
            assert obj["instance"] == path.split("?")[0]
            obj["instance"] = template.split("?")[0]
            # Resource IDs can also occur in the not-found detail.
            for (kind, value), name in self.ids.items():
                if kind in ("bill", "payment"):
                    obj["detail"] = re.sub(rf"(?i)({kind} ){value}\b", rf"\g<1>{name}", obj["detail"])
                    if kind == "bill" and "Bills do not exist" in obj["detail"]:
                        obj["detail"] = re.sub(rf"\b{value}\b", name, obj["detail"])
        if status in (201, 202):
            assert res.getheader("Location") == f"{path}/{obj['id']}"
        else:
            assert res.getheader("Location") is None
        assert res.getheader("ETag") == (f'"{obj["version"]}"' if "version" in obj else None)
        return self.normalize(obj, save, step)


def compare(java, rust, work):
    clients = [Client(java), Client(rust)]
    seen = set()
    differences = []

    def check(step, method, path, status, data=None, actor="alice", key=None, etag=None, save=None):
        if step.startswith("ocr-") and actor == "alice":
            actor = "uploader"
        assert step not in seen
        seen.add(step)
        left, right = [c.request(step, method, path, status, data, actor, key, etag, save) for c in clients]
        if left != right:
            differences.append(step)
            # Only synthetic bodies after removing credentials.
            if isinstance(left, list):
                print(step, left, right)
                return right
            print(step, {k: (left.get(k), right.get(k)) for k in left.keys() | right.keys()
                         if left.get(k) != right.get(k) or (k in left) != (k in right)})
        return right

    login = "/auth/wechat/login"
    bills = "/bills"
    one = bills + "/{b1}"
    ledger = one + "/payments"
    reverse = ledger + "/{p1}/reversal"
    create = dict(shipper="  合成货运  ", vehicleCargo=None, date="2025-04-05", amount=100,
                  status="unpaid", tags=["午班", "甲"], dueDate=None, **{"from": "成都", "to": "重庆"})
    edit = dict(create, vehicleCargo="厢车", dueDate="2025-05-20", tags=[])
    pay = dict(amount=30, method="bank_transfer", referenceNo=" 测试编号 ", note=" 测试 ")
    reason = {"reason": " 合成退款 "}
    check("unauth", "GET", bills, 401, actor=None)
    check("bad-code", "POST", login, 401, {"code": "rejected"}, actor=None)
    check("blank-code", "POST", login, 400, {"code": " "}, actor=None)
    check("alice", "POST", login, 200, {"code": "alice", "displayName": " 甲 "}, None, save="u1")
    check("profile", "GET", "/users/me", 200)
    check("bob", "POST", login, 200, {"code": "bob"}, None, save="u2")
    check("empty", "GET", bills, 200)
    check("old-token", "POST", bills, 401, create, "expired", "new")
    check("no-key", "POST", bills, 400, create)
    check("bad-key", "POST", bills, 400, create, key="bad key")
    check("bad-json", "POST", bills, 400, "{", key="malformed")
    check("paid-create", "POST", bills, 400, dict(create, status="paid"), key="paid")
    check("same-route", "POST", bills, 400, dict(create, to="成都"), key="route")
    check("early-due", "POST", bills, 400, dict(create, dueDate="2025-01-01"), key="due")
    check("precision", "POST", bills, 400, dict(create, amount="1.001"), key="too-small")
    check("create", "POST", bills, 201, create, key="new", save="b1")
    check("create-retry", "POST", bills, 201, dict(create, tags=["甲", "午班"]), key="new")
    check("create-conflict", "POST", bills, 409, edit, key="new")
    check("detail", "GET", one, 200)
    check("list", "GET", bills + "?page=0&size=100&sort=date,desc", 200)
    check("other-missing", "GET", one, 404, actor="bob")
    check("other-ledger", "GET", ledger, 404, actor="bob")
    check("other-pay", "POST", ledger, 404, pay, "bob", "payment")
    check("missing-version", "PUT", one, 428, edit, key="edit")
    check("bad-version", "PUT", one, 400, edit, key="edit", etag="*")
    check("edit", "PUT", one, 200, edit, key="edit", etag='W/"0"')
    check("stale", "PUT", one, 409, edit, key="stale", etag='"0"')
    check("wrong-status", "PUT", one, 400, dict(edit, status="paid"), key="wrong", etag='"1"')
    check("payment", "POST", ledger, 201, pay, key="payment", save="p1")
    check("same-payment", "POST", ledger, 201, dict(pay, amount="30.00"), key="payment")
    check("payment-conflict", "POST", ledger, 409, dict(pay, note="不同"), key="payment")
    check("underpaid", "PUT", one, 400, dict(edit, status="partially_paid", amount=29), key="under", etag="2")
    check("overpay", "POST", ledger, 400, dict(pay, amount=71), key="over")
    check("future", "POST", ledger, 400, dict(pay, paidAt="2099-01-01T00:00:00Z"), key="future")
    check("partial-detail", "GET", one, 200)
    check("settle", "POST", ledger, 201, dict(amount=70, method="other", note="小程序标记收款"), key="finish", save="p2")
    check("paid-detail", "GET", one, 200)
    check("paid-edit", "PUT", one, 200, dict(edit, status="paid"), key="paid-edit", etag='"3"')
    check("edit-snapshot", "PUT", one, 200, edit, key="edit", etag='"0"')
    check("create-current", "POST", bills, 201, create, key="new")
    check("payment-current", "POST", ledger, 201, pay, key="payment")
    check("ledger", "GET", ledger, 200)
    check("reversal", "POST", reverse, 200, reason, key="reverse")
    check("retry-reverse", "POST", reverse, 200, reason, key="reverse")
    check("reverse-twice", "POST", reverse, 409, reason, key="second-reverse")
    check("original-after-reverse", "POST", ledger, 201, pay, key="payment")
    check("reversed-page", "GET", ledger + "?page=1&size=1", 200)
    check("bill-page", "GET", bills + "?page=1&size=1", 200)
    check("not-number", "GET", bills + "/xyz", 400)
    check("page-not-number", "GET", bills + "?page=abc", 400)
    check("negative-id", "GET", bills + "/0", 400)
    check("unsupported-method", "POST", "/users/me", 405, {})
    check("missing-auth", "POST", "/auth/logout", 400, actor=None)
    check("invalid-method", "POST", ledger, 400, dict(pay, method="zzz"), key="bad-method")
    check("badsort", "GET", bills + "?sort=date,invalid", 400)
    check("unsupported-type", "POST", bills, 415, "abc", key="type")
    check("unacceptable", "GET", bills, 406)
    check("bad-page", "GET", bills + "?page=-1", 400)
    check("bad-size", "GET", ledger + "?size=101", 400)
    nickname = "/users/me/nickname"
    check("empty-name", "PUT", nickname, 400, dict(displayName="  "))
    check("nickname", "PUT", nickname, 200, dict(displayName="  新昵称  "))
    check("same-name", "PUT", nickname, 200, dict(displayName="新昵称"))
    check("other-profile", "GET", "/users/me", 200, actor="bob")
    for i, name in enumerate(["ＡＢ-C（成都）有限公司", "成都%_物流🚛", "合成货运"], 2):
        check(f"same-day-{i}", "POST", bills, 201,
              dict(create, shipper=name, tags=["甲", "甲", "甲乙"], amount=10+i), key=f"k{i}", save=f"b{i}")
    for i, filters in enumerate([
            {"keyword": w} for w in ["%", "_", "成都 → 重庆", "成都到重庆", "厢车", "甲", "abc"]
    ] + [{"status": s} for s in ["paid", "partially_paid", "unpaid"]] + [
            dict(shipper="合成", tag="甲", code="tr-", startDate=create["date"], endDate=create["date"]),
            dict(startDate="2025-04-06"), dict(tag="乙"), dict(endDate="2025-04-04")
    ] + [dict(sort=s+",asc", page=0, size=100) for s in
         ("date", "amount", "shipper", "code", "createdAt", "updatedAt")]):
        check(f"query-{i}", "GET", bills+"?"+urlencode(filters), 200)
    for i in range(3):
        page = check(f"export-{i}", "GET", bills+f"?page={i}&size=2&sort=date,desc", 200)
        assert page["totalElements"] == 4
    check("reverse-dates", "GET", bills+"?startDate=2025-02-01&endDate=2025-01-01", 400)
    check("status-bad", "GET", bills+"?status=fake", 400)
    check("shippers", "GET", bills+"/shipper-suggestions", 200)
    check("other-shippers", "GET", bills+"/shipper-suggestions", 200, actor="bob")
    check("resolve", "POST", bills+"/resolve-shipper", 200, {"name":" abc.成都公司 "})
    check("unresolved", "POST", bills+"/resolve-shipper", 200, {"name":" abc.成都公司 "}, actor="bob")
    search = bills+"/search-suggestions"
    check("search", "GET", search+"?"+urlencode(dict(keyword="成都")), 200)
    check("search-limit", "GET", search+"?keyword=a&limit=21", 400)
    check("search-empty", "GET", search+"?keyword=%20", 400)
    check("search-missing", "GET", search, 400)
    check("delete-other", "DELETE", one, 404, actor="bob", key="delete")
    check("delete", "DELETE", one, 200, key="delete")
    check("delete-repeat", "DELETE", one, 200, key="delete")
    check("delete-again", "DELETE", one, 404, key="delete2")
    check("gone", "GET", one, 404)
    check("deleted-create", "POST", bills, 409, create, key="new")
    check("edit-deleted", "PUT", one, 200, edit, key="edit", etag='"0"')
    batch = bills+"/batch-delete"
    check("partial", "POST", batch, 404, dict(ids=["b2","b1"]), key="batch")
    check("batch", "POST", batch, 200, dict(ids=["b4","b2","b2"]), key="batch")
    check("batch-retry", "POST", batch, 200, dict(ids=["b2","b4"]), key="batch")
    check("batch-conflict", "POST", batch, 409, dict(ids=["b3"]), key="batch")
    check("restore-other", "POST", one+"/restore", 404, reason, "bob", "restore")
    check("restore", "POST", one+"/restore", 200, reason, key="restore")
    check("restore-retry", "POST", one+"/restore", 200, reason, key="restore")
    check("restore-active", "POST", one+"/restore", 409, reason, key="restore2")
    check("after-restore", "GET", bills, 200)
    # Bob has his own request quota and no other bills. Keep the rate limits enabled.
    check("wide-create", "POST", bills, 201, dict(create, shipper="ＡＢＣ运输公司"),
          actor="bob", key="wide", save="wide")
    everything = check("status-empty", "GET", bills+"?status=", 200, actor="bob")
    unpaid = check("status-upper", "GET", bills+"?status=UNPAID", 200, actor="bob")
    assert everything == unpaid and everything["totalElements"] == 1
    for label, blank in [("space", " "), ("tab", "\t"), ("spaces", "  ")]:
        filtered = check("status-"+label, "GET", bills+"?"+urlencode({"status": blank}), 200, actor="bob")
        assert filtered == everything
    check("status-ideographic", "GET", bills+"?"+urlencode({"status": "　"}), 400, actor="bob")
    for field in ("keyword", "shipper"):
        matches = check("wide-"+field, "GET", bills+"?"+urlencode({field: "ａｂｃ"}), 200, actor="bob")
        assert matches == everything
    wide = "?" + urlencode(dict(keyword="ａｂｃ"))
    check("wide-shippers", "GET", bills+"/shipper-suggestions"+wide, 200, actor="bob")
    check("wide-search", "GET", search+wide, 200, actor="bob")
    check("wide-wildcard", "GET", search+"?keyword=%25", 200, actor="bob")
    for case in ("accept-case", "accept-suffix"):
        check(case, "GET", bills+"/{wide}", 200, actor="bob")
    for case, fields in [
        ("date-narrow", dict(date="2025-1-2")), ("due-narrow", dict(dueDate="2025-5-1")),
        ("empty-amount", dict(amount="")), ("null-tag", dict(tags=[None])),
        ("tag-count", dict(tags=[f"tag{i}" for i in range(10)]+[" tag0 "])),
    ]:
        check(case, "POST", bills, 400, dict(create, **fields), actor="bob", key=case)
    for case, raw in [("short", "2025-1-1"), ("space", "%202025-01-01")]:
        check("query-date-"+case, "GET", bills+"?startDate="+raw, 400, actor="bob")
    check("second-booking", "POST", bills, 201, dict(create, shipper="a,b", tags=["A,B"]*11),
          actor="bob", key="another", save="another")
    for case, qs, expected in [
        ("status", "status=paid&status=unpaid", 0),
        ("date", "startDate=2026-01-01&startDate=2025-01-01", 0),
        ("keyword", "keyword=a&keyword=b", 1),
        ("mismatch", "keyword=zzz&keyword=b", 0),
        ("tag", "tag=A&tag=B", 1),
    ]:
        found = check("repeated-"+case, "GET", bills+"?"+qs, 200, actor="bob")
        assert found["totalElements"] == expected
    exported = []
    for page in range(2):
        part = check(f"repeated-page-{page}", "GET", bills+
                     f"?size=1&size=2&page=%20{page}&page=3&status=unpaid&status=paid", 200, actor="bob")
        assert (part["page"], part["size"], part["totalElements"]) == (page, 1, 2)
        exported.extend(b["id"] for b in part["content"])
    assert sorted(exported) == ["another", "wide"]

    first, second = bills+"/{wide}/payments", bills+"/{another}/payments"
    check("receipt-first", "POST", first, 201, pay, "bob", "first", save="bob1")
    check("receipt-second", "POST", second, 201, dict(pay, amount=40), "bob", "second", save="bob2")
    undo = "/{bob1}/reversal"
    check("undo-first", "POST", first+undo, 200, reason, "bob", "undo")
    check("wrong-parent-replay", "POST", second+undo, 404, reason, "bob", "undo")
    check("foreign-replay", "POST", second+"/{p1}/reversal", 404, reason, "bob", "undo")
    check("another-receipt", "POST", second+"/{bob2}/reversal", 409, reason, "bob", "undo")
    check("undo-changed", "POST", first+undo, 409, {"reason":"改动"}, "bob", "undo")
    check("undo-repeat", "POST", first+undo, 200, reason, "bob", "undo")
    unchanged = check("after-undo-conflict", "GET", bills+"/{another}", 200, actor="bob")
    assert (unchanged["version"], unchanged["paidAmount"], unchanged["outstandingAmount"]) == (1, 40, 60)
    check("uploader", "POST", login, 200, {"code":"uploader"}, None, save="u3")
    tasks = "/ocr/tasks"
    task = tasks+"/{t1}"
    retry = task+"/retry"
    png = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")

    def upload(hint=" 字段说明 ", content=png):
        return (b'--demo\r\nContent-Disposition: form-data; name="image"; filename="ledger.png"\r\n'
                b'Content-Type: image/png\r\n\r\n' + content +
                b'\r\n--demo\r\nContent-Disposition: form-data; name="recognitionHint"\r\n\r\n'
                + hint.encode() + b'\r\n--demo--\r\n')

    check("ocr-invalid", "POST", tasks, 400, upload(content=b"bad"), key="upload")
    check("ocr-hint-max", "POST", tasks, 400, upload("x"*501), key="upload")
    check("ocr-create", "POST", tasks, 202, upload(), key="upload", save="t1")
    check("ocr-duplicate", "POST", tasks, 202, upload("字段说明"), key="upload")
    check("ocr-conflict", "POST", tasks, 409, upload("另一说明"), key="upload")
    check("ocr-pending", "GET", task, 200)
    check("ocr-other", "GET", task, 404, actor="bob")
    check("ocr-other-list", "GET", tasks, 200, actor="bob")
    check("ocr-list", "GET", tasks+"?page=0&size=100", 200)
    check("ocr-early", "POST", retry, 400, key="retry")
    check("ocr-foreign", "POST", retry, 404, actor="bob", key="retry")
    check("ocr-id", "GET", tasks+"/bad", 400)

    def process(status):
        # The reference has its worker disabled. Drive the domain state transitions
        # in the isolated H2 process and exercise the real Rust worker against loopback.
        (work / status).touch()
        with local_worker(work, status):
            for _ in range(140):
                if (work / (status+".done")).exists() and clients[1].request(
                        "poll-"+status, "GET", task, 200, None, "uploader", None, None, None)["status"] == status:
                    return
                time.sleep(0.1)
            raise AssertionError("worker transition timed out")

    process("failed")
    check("ocr-failed", "GET", task, 200)
    check("ocr-filter-lowercase", "GET", tasks+"?status=failed", 400)
    check("ocr-filter", "GET", tasks+"?status=FAILED", 200)
    check("ocr-retry", "POST", retry, 200, key="retry")
    check("ocr-same-key", "POST", retry, 200, key="retry")
    process("succeeded")
    check("ocr-detail", "GET", task, 200)
    check("ocr-summary", "GET", tasks, 200)
    check("ocr-replayed", "POST", retry, 200, key="retry")
    check("renew", "POST", login, 200, {"code": "alice"}, None)
    check("same-user", "GET", "/users/me", 200, actor="renew")
    check("logout", "POST", "/auth/logout", 200)
    check("logout-again", "POST", "/auth/logout", 200)
    check("revoked", "GET", one, 401)
    check("renew-retry", "POST", bills, 201, create, "renew", "new")
    assert not differences, differences
    print(f"{len(seen)} synthetic Java/Rust HTTP comparisons passed")


if __name__ == "__main__":
    main()
