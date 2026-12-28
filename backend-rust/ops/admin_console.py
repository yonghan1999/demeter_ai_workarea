"""Prepare and test the read-only admin console on the release host only."""
from http.client import HTTPResponse
import os
import re
import secrets
import subprocess
import sys
from urllib.parse import urlencode

import release as host
from release import STATE, check, step


def prepare():
    for directory in (host.ROOT, STATE):
        info = directory.stat()
        check(directory.resolve() == directory and info.st_uid == os.geteuid()
              and info.st_mode & 0o077 == 0)
    check(not host.admin_enabled())
    check(host.sql("SELECT EXISTS(SELECT FROM pg_roles WHERE rolname='rust_admin')").strip() == b"t")
    password = host.password("admin")
    check(re.fullmatch("[0-9a-f]{64}", password))
    url = f"postgresql://rust_admin:{password}@localhost/demeter?host=/var/run/postgresql"
    host.create(STATE / "admin-db.env", f"DEMETER_ADMIN_DATABASE_URL={url}\n")
    host.create(STATE / "admin-login.env", f"DEMETER_ADMIN_ACCESS_TOKEN={secrets.token_urlsafe(32)}\n")
    step("private admin configuration created")


class LocalResponse:
    # BusyBox nc transports a single request inside the app network namespace.
    # The credential and response never appear in command arguments or logs.
    def __init__(self, data):
        self.data = data

    def makefile(self, mode):
        return self.data


def request(proxy, path, status, cookie="", fields=None):
    body = urlencode(fields).encode() if fields is not None else b""
    method = "POST" if fields is not None else "GET"
    headers = (f"{method} /admin{path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n"
               f"Cookie: {cookie}\r\nContent-Type: application/x-www-form-urlencoded\r\n"
               f"Content-Length: {len(body)}\r\n\r\n")
    # Keep stdin open until the server closes the connection. On early EOF
    # BusyBox nc half-closes the stream while the login transaction is running.
    cmd = ["docker", "exec", "-i", proxy, "timeout", "12", "nc", "-w", "10", "127.0.0.1", "3103"]
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL) as proc:
        proc.stdin.write(headers.encode() + body)
        proc.stdin.flush()
        res = HTTPResponse(LocalResponse(proc.stdout))
        res.begin()
        payload = res.read()
        proc.stdin.close()
        check(proc.wait(timeout=15) == 0)
    check(res.status == status and res.getheader("Cache-Control") == "no-store")
    return res.headers, payload


def session_cookie(headers, name):
    value, = [v for v in headers.get_all("Set-Cookie", []) if v.startswith(name + "=")]
    check(all(flag in value for flag in ("; Secure", "; HttpOnly", "; SameSite=Lax", "; Path=/admin")))
    return value.split(";", 1)[0]


def csrf(body):
    match = re.search(rb'name="_csrf" value="([a-zA-Z0-9_-]{43})"', body)
    check(match)
    return match[1].decode()


def verify(proxy):
    check(re.fullmatch("[a-f0-9]{12,64}", proxy))
    step("checking internal login and CSRF")
    headers, form = request(proxy, "/login", 200)
    challenge = session_cookie(headers, "DEMETER_ADMIN_LOGIN")
    request(proxy, "/login", 403, challenge, {})
    name, _, token = host.password("admin-login.env").partition("=")
    check(name == "DEMETER_ADMIN_ACCESS_TOKEN" and len(token) >= 32)
    headers, _ = request(proxy, "/login", 303, challenge, {"_csrf": csrf(form), "accessToken": token})
    check(headers["Location"] == "/admin")
    session = session_cookie(headers, "DEMETER_ADMIN_SESSION")
    _, page = request(proxy, "", 200, session)
    logout = {"_csrf": csrf(page)}
    try:
        check("只读".encode() in page and "可操作".encode() not in page)
        step("checking read-only ledger, audit and global maintenance access")
        for path in ("/bills", "/payments", "/ocr", "/audit", "/maintenance"):
            request(proxy, path, 200, session)
    finally:
        request(proxy, "/logout", 303, session, logout)
    headers, _ = request(proxy, "", 303, session)
    check(headers["Location"] == "/admin/login")
    step("READ_ONLY_ADMIN_AND_LOGOUT_VERIFIED")


if __name__ == "__main__":
    os.umask(0o077)
    try:
        if sys.argv[1:] == ["prepare"]:
            prepare()
        elif sys.argv[1:] == ["verify"]:
            verify(host.compose("ps", "-q", "admin-proxy", live=True).decode().strip())
        else:
            sys.exit("usage: admin_console.py prepare|verify")
    except Exception as exc:
        # The process boundary must not print response content, secrets or argv.
        sys.exit("admin check failed: " + type(exc).__name__)
