#!/usr/bin/env python3
"""Ad blocking off for one site (the menu of the shield) in the desktop app.

  python3 scripts/adblock_site_test.py <ferrow binary>

A local page asks for a real ad script, so this needs the internet; data in a temp FERROW_DATA folder.
Exit 0 = all passed.
"""
import http.server, json, os, subprocess, sys, tempfile, threading, time
from pathlib import Path

EXE = str(Path(sys.argv[1]).resolve())
data = Path(tempfile.mkdtemp(prefix="ferrow-adoff-")) / "data"
data.mkdir()
failed = []
PAGE = b"""<!doctype html><title>page</title><script>window.ad='waiting'</script>
<script src="https://securepubads.g.doubleclick.net/tag/js/gpt.js" onload="ad='loaded'" onerror="ad='blocked'"></script>"""


class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)

    def log_message(self, *a):
        pass


srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
PORT = srv.server_address[1]
A, B = f"http://127.0.0.1:{PORT}/", f"http://localhost:{PORT}/"


def check(ok, what, got=""):
    print(("ok    " if ok else "FAIL  ") + what + ("" if ok else f": {got}"), flush=True)
    if not ok:
        failed.append(what)


def wait(f, secs=15):
    end = time.time() + secs
    while time.time() < end:
        if r := f():
            return r
        time.sleep(0.3)
    return f()


class Ferrow:
    def __init__(self, *args):
        env = {**os.environ, "FERROW_DATA": str(data), "FERROW_UI_TEST": "1", "CI": "1"}
        self.p = subprocess.Popen([EXE, *args], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(4)
        self.ui("hold")

    def ui(self, *lines):
        f = data / "ui-test"
        wait(lambda: not f.exists())
        f.with_suffix(".tmp").write_text("\n".join(lines))
        f.with_suffix(".tmp").rename(f)
        wait(lambda: not f.exists())

    def get(self, where, js):
        out = data / "ui-out"
        out.unlink(missing_ok=True)
        self.ui(f"get {where} {js}")
        wait(out.exists, 5)
        time.sleep(0.1)
        try:
            return json.loads(out.read_text())
        except (OSError, ValueError):
            return None

    def go(self, url):
        self.ui("ui " + json.dumps({"t": "nav", "url": url}))
        time.sleep(1.5)

    def ad(self, want):
        got = wait(lambda: self.get("page", "window.ad") == want)
        return got or self.get("page", "window.ad")

    def shield(self):
        return self.get("bar", "document.getElementById('count').textContent")

    def pick(self, row):
        """Opens the shield's menu and clicks a row."""
        self.ui("ui " + json.dumps({"t": "shieldMenu", "data": "600,10,40,30"}))
        time.sleep(1)
        self.ui(f"menu pick(S, rowsOf(S)[{row}])")
        time.sleep(2)

    def kill(self):
        self.p.kill()
        self.p.wait()


f = Ferrow(A)
try:
    # The lists may still be on their way: reload until the script is refused.
    def blocked():
        f.go(A)
        return f.get("page", "window.ad") == "blocked"
    check(wait(blocked, 120), "the ad script is blocked", f.get("page", "window.ad"))
    f.pick(0)
    check(f.ad("loaded") is True, "blocking off on this site loads it", f.ad("loaded"))
    check(f.shield() == "off", "the shield says off", f.shield())
    f.go(B)
    check(f.ad("blocked") is True, "another site stays blocked", f.ad("blocked"))
    check(f.shield() != "off", "and its shield counts", f.shield())
    f.go(A)
    check(f.ad("loaded") is True, "back on the first site it loads again", f.ad("loaded"))
    check(json.loads((data / "adblock-off.json").read_text()) == ["127.0.0.1"], "the site is saved")
    f.ui("ui " + json.dumps({"t": "incognito"}))
    time.sleep(2)
    f.go(B)
    check(f.ad("blocked") is True, "incognito: blocked", f.ad("blocked"))
    f.pick(0)
    check(f.ad("loaded") is True, "incognito: off for this site", f.ad("loaded"))
    check("localhost" not in (data / "adblock-off.json").read_text(), "incognito: nothing is saved")
finally:
    f.kill()

f = Ferrow("--new-instance", A)
try:
    time.sleep(3)
    f.go(A)
    check(f.ad("loaded") is True, "after a restart the site is still off", f.ad("loaded"))
    f.pick(0)
    check(f.ad("blocked") is True, "on again", f.ad("blocked"))
finally:
    f.kill()
print("FAILED: " + "; ".join(failed) if failed else "all passed")
sys.exit(bool(failed))
