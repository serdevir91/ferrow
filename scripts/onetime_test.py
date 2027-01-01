#!/usr/bin/env python3
"""One-time download links in the desktop app: the file is sent once per visit of its page (PHP session), a second
request gets a web page. The webview's own request uses the link up, so the engine has to open the page again.

  python3 scripts/onetime_test.py <ferrow binary>

Local server, made-up torrent, temp FERROW_DATA folder. Exit 0 = all passed.
"""
import hashlib, json, os, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

EXE = str(Path(sys.argv[1]).resolve())
tmp = Path(tempfile.mkdtemp(prefix="ferrow-onetime-"))
data, got = tmp / "data", tmp / "got"
data.mkdir(), got.mkdir()
(data / "downloads.json").write_text(json.dumps({"dir": str(got), "connections": 4}))
TORRENT = b"d8:announce23:http://127.0.0.1:9/none4:infod6:lengthi16384e4:name8:made.bin12:piece lengthi16384e6:pieces20:" + hashlib.sha1(bytes(16384)).digest() + b"ee"
allowed, log, failed = set(), [], []


class Site(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def send(self, code, kind, body, *head):
        self.send_response(code)
        for k, v in (("Content-Type", kind), ("Content-Length", str(len(body))), ("Cache-Control", "no-store"), *head):
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        sid = (self.headers.get("Cookie") or "").partition("PHPSESSID=")[2].split(";")[0]
        kind = self.path.strip("/").split("/")[0]  # "soft": the landing page allows the file again, "hard": only the page of the file, "never": once in all
        if self.path.endswith("/view"):
            sid = sid or os.urandom(8).hex()
            if kind != "never" or "never" not in log:
                allowed.add((kind, sid))
            log.append(kind)
            return self.send(200, "text/html", f"<!DOCTYPE html><title>{kind}</title><a id=dl href='/{kind}/files/0a1b2c.torrent'>Download</a>".encode(), ("Set-Cookie", f"PHPSESSID={sid}; Path=/"))
        if self.path.endswith("/again.html"):
            if kind == "soft":
                allowed.add((kind, sid))
            return self.send(200, "text/html; charset=utf-8", b"<!DOCTYPE html>\n<html lang=en><title>Click again</title></html>")
        if self.path.endswith(".torrent"):
            if (kind, sid) not in allowed:
                return self.send(302, "text/html", b"", ("Location", "../again.html"))
            allowed.discard((kind, sid))
            return self.send(200, "application/force-download", TORRENT, ("Content-Disposition", f'attachment; filename="{kind} file.torrent"'))
        self.send(404, "text/plain", b"")


srv = ThreadingHTTPServer(("127.0.0.1", 0), Site)
threading.Thread(target=srv.serve_forever, daemon=True).start()
BASE = f"http://127.0.0.1:{srv.server_port}"


def check(ok, what, info=""):
    print(("ok    " if ok else "FAIL  ") + what + ("" if ok else f": {info}"), flush=True)
    if not ok:
        failed.append(what)


def wait(f, secs=15):
    end = time.time() + secs
    while time.time() < end:
        if r := f():
            return r
        time.sleep(0.2)
    return f()


env = {**os.environ, "FERROW_DATA": str(data), "FERROW_UI_TEST": "1", "CI": "1", "NO_PROXY": "*"}
app = subprocess.Popen([EXE], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
bridge = data / "bridge.json"
wait(lambda: bridge.exists() and str(app.pid) in bridge.read_text(), 30)
mcp = subprocess.Popen([EXE, "--mcp"], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8")


def rpc(method, params):
    mcp.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}) + "\n")
    mcp.stdin.flush()
    return json.loads(mcp.stdout.readline())["result"]


def tool(name, **args):
    return " ".join(c.get("text", "") for c in rpc("tools/call", {"name": name, "arguments": args})["content"])


try:
    rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})
    for kind, ok in (("soft", True), ("hard", True), ("never", False)):
        tool("open_tab", url=f"{BASE}/{kind}/view")
        tool("click", selector="#dl")
        end = lambda: next((l for l in tool("list_downloads").splitlines() if (f"{kind} file" in l or "0a1b2c" in l) and ("[done]" in l or "[failed" in l.lower())), "")
        line = wait(end)
        files = list(got.iterdir())
        if ok:
            f = got / f"{kind} file.torrent"
            check(f.exists() and f.read_bytes() == TORRENT, f"{kind}: the real file, with its name", [line, [(p.name, p.read_bytes()[:20]) for p in files]])
        else:
            check("failed" in line.lower() and not files, f"{kind}: fails, and no web page is saved as the file", [line, [(p.name, p.read_bytes()[:20]) for p in files]])
        for p in files:
            p.unlink()
finally:
    app.terminate()
    mcp.kill()
print("FAILED: " + ", ".join(failed) if failed else "all passed")
sys.exit(bool(failed))
