#!/usr/bin/env python3
"""Navigation test of the desktop app: pages that do not load, http fallback, addresses that change without a
load, links opened behind, shortcuts, session after a kill.

  python3 scripts/nav_test.py <ferrow binary>

Everything is local and in a temp FERROW_DATA folder. Exit 0 = all passed.
"""
import http.server, json, os, socket, subprocess, sys, tempfile, threading, time
from pathlib import Path

EXE = str(Path(sys.argv[1]).resolve())
data = Path(tempfile.mkdtemp(prefix="ferrow-nav-")) / "data"
data.mkdir()
failed = []
MAC = sys.platform == "darwin"


class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/auth"):
            if self.headers.get("Authorization") is None:
                self.send_response(401)
                self.send_header("WWW-Authenticate", 'Basic realm="test"')
                self.send_header("Content-Length", "0")
                return self.end_headers()
        name = self.path.strip("/") or "start"
        body = f"""<!doctype html><title>{name}</title><h1>{name}</h1>
<a id=l href=/linked>link</a> <textarea id=t></textarea>""".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
PORT = srv.server_address[1]
BASE = f"http://127.0.0.1:{PORT}"
s = socket.socket()
s.bind(("127.0.0.1", 0))
DEAD = s.getsockname()[1]
s.close()


def check(ok, what, got=""):
    print(("ok    " if ok else "FAIL  ") + what + ("" if ok else f": {got}"), flush=True)
    if not ok:
        failed.append(what)


def wait(f, secs=12):
    end = time.time() + secs
    while time.time() < end:
        if r := f():
            return r
        time.sleep(0.2)
    return f()


class Ferrow:
    def __init__(self, *args):
        self.env = {**os.environ, "FERROW_DATA": str(data), "FERROW_UI_TEST": "1", "CI": "1"}
        self.p = subprocess.Popen([EXE, *args], env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        bridge = data / "bridge.json"
        wait(lambda: bridge.exists() and str(self.p.pid) in bridge.read_text(), 30)
        self.mcp = subprocess.Popen([EXE, "--mcp"], env=self.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8")
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})

    def rpc(self, method, params):
        self.mcp.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}) + "\n")
        self.mcp.stdin.flush()
        return json.loads(self.mcp.stdout.readline())["result"]

    def tool(self, name, **args):
        r = self.rpc("tools/call", {"name": name, "arguments": args})
        for c in r["content"]:
            if c["type"] == "image":
                return c["data"]
        return ("error: " if r.get("isError") else "") + " ".join(c.get("text", "") for c in r["content"])

    def tabs(self):
        return self.tool("list_tabs")

    def front(self):
        return next((l for l in self.tabs().splitlines() if l.startswith("*")), "")

    def ui(self, *lines):
        f = data / "ui-test"
        wait(lambda: not f.exists())
        f.with_suffix(".tmp").write_text("\n".join(lines))
        f.with_suffix(".tmp").rename(f)
        wait(lambda: not f.exists())

    def go(self, text):
        self.ui("ui " + json.dumps({"t": "nav", "url": text}))

    def kill(self):
        self.p.kill()
        self.p.wait()
        self.mcp.kill()


f = Ferrow(BASE + "/start")
try:
    check(wait(lambda: "/start" in f.front()), "page opens", f.tabs())

    f.go(f"https://127.0.0.1:{DEAD}/x")
    got = wait(lambda: "127.0.0.1" in f.front() and "Problem" in f.front() and f.front())
    check(got and f":{DEAD}/x" in got, "a refused address shows the error page under its own address", f.tabs())
    r = f.tool("evaluate", script="return document.title")
    check("did not load" in r, "agents hear that the page did not load", r)
    f.ui("key r")
    time.sleep(1.5)
    check(f":{DEAD}/x" in f.front(), "reload keeps the address", f.front())

    f.go(f"127.0.0.1:{PORT}/typed")
    check(wait(lambda: f"{BASE}/typed" in f.front() and "typed" in f.front()), "an address typed without a scheme falls back to http", f.front())

    f.tool("evaluate", script="history.pushState({}, '', '/pushed'); return 1")
    check(wait(lambda: "/pushed" in f.front()), "pushState changes the address", f.front())

    n = len(f.tabs().splitlines())
    f.tool("click", selector="#l", modifiers=["Meta" if MAC else "Control"])
    check(wait(lambda: "/linked" in f.tabs()) and "/pushed" in f.front() and len(f.tabs().splitlines()) == n + 1, "Cmd/Ctrl click opens the link behind", f.tabs())

    f.ui("key tab")
    check(wait(lambda: "/linked" in f.front()), "next tab", f.tabs())
    f.ui("key w")
    check(wait(lambda: "/linked" not in f.tabs()), "close tab", f.tabs())
    f.ui("key reopen")
    check(wait(lambda: "/linked" in f.front()), "closed tab comes back", f.tabs())
    f.ui("key bookmark")
    check(wait(lambda: any("/linked" in p.read_text() for p in data.glob("*ookmark*"))), "bookmark shortcut", [p.name for p in data.iterdir()])
    f.ui("key t")
    check(wait(lambda: "New tab" in f.front()), "new tab", f.tabs())
    time.sleep(2)
finally:
    f.kill()

f = Ferrow()
try:
    check(wait(lambda: "/linked" in f.tabs() and "/pushed" in f.tabs()), "tabs are back after a kill", f.tabs())
finally:
    f.kill()
print("FAILED: " + "; ".join(failed) if failed else "all passed")
sys.exit(bool(failed))
