"""Four local processes with a fixed fixture, a temporary database and no remote calls."""
import contextlib
import getpass
import http.server
import json
import os
import signal
import threading
from diff import ROOT, launch


class Fixture(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        self.send_response(200)
        self.end_headers()
        content = (ROOT / "tests/candidates.json").read_text()
        self.wfile.write(json.dumps(dict(id="demo", choices=[dict(message=dict(content=content))])).encode())


def main():
    key = getpass.getpass("仅本次沙箱使用的临时管理员口令，请新建至少 32 位可见 ASCII 字符，勿使用真实密钥 ")
    if not (len(key) >= 32 and key.isascii() and key.isprintable() and ' ' not in key):
        raise SystemExit("请输入不含空格的临时口令")
    with http.server.HTTPServer(("127.0.0.1", 0), Fixture) as server, contextlib.ExitStack() as stack:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        stack.callback(server.shutdown)
        for role, bind, probe, extra in [
                ("api", 3100, 3101, dict(DEMETER_WECHAT="fake")),
                ("worker", 3100, 3102, dict(DEMETER_OCR_PROVIDER="local", DEMETER_TEST_PORT=str(server.server_port))),
                ("admin", 3103, 3104, dict(DEMETER_ADMIN_ACCESS_TOKEN=key, DEMETER_ADMIN_ACCESS="operate",
                                          DEMETER_ADMIN_SCOPE="*")),
                ("maintenance", 3100, 3105, {})]:
            name = "DEMETER_DATABASE_URL" if role == "api" else "DEMETER_TEST_" + role.upper()
            config = dict(DEMETER_ENV="development", DEMETER_ROLE=role, DEMETER_BIND=f"127.0.0.1:{bind}",
                          DEMETER_MANAGEMENT=f"127.0.0.1:{probe}", DEMETER_OCR_ROOT=os.environ["DEMETER_OCR_ROOT"],
                          DEMETER_DATABASE_URL=os.environ[name], TOKIO_WORKER_THREADS="2", **extra)
            stack.enter_context(launch([ROOT / "target/debug/demeter"], ROOT, probe, config))
        print("合成沙箱已启动  http://127.0.0.1:3100/api/v1  http://127.0.0.1:3103/admin  Ctrl+C 退出", flush=True)
        signal.pause()


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        pass
