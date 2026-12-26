#!/usr/bin/env python3
"""Two Ferrows with their own data folders sync a password and a card through a fake Google Drive.

  python3 scripts/sync_test.py <path to ferrow binary> [--shots <folder>]

Uses core/tests/drive_server.py, so no Google account, Keychain or user check is touched. Checks:
sign-in, a sync by itself after every start, the passphrase form in Settings > Sync (too short,
different, refused, set), the login and the card arriving on the second Ferrow, and that neither is
readable in the files. Exit 0 = all passed.
"""
import argparse, http.server, os, shutil, sqlite3, subprocess, sys, tempfile, threading, time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ap = argparse.ArgumentParser()
ap.add_argument("exe")
ap.add_argument("--shots")
a = ap.parse_args()
PAGE = """<!doctype html><title>Shop</title><form action="/done"><input name=email type=email><input name=pw type=password><button>Go</button></form>
<form id=c><input id=n autocomplete=cc-number><input id=e autocomplete=cc-exp><button type=button>Pay</button></form>
<script>setTimeout(()=>{const s=(q,v)=>document.querySelector(q).value=v;s('#n','4242424242424242');s('#e','08/31');document.querySelector('#c button').click();
setTimeout(()=>{s('[name=email]','ada@example.com');s('[name=pw]','made-up-Passw0rd');document.querySelector('button').click()},2500)},800)</script>"""


class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        body = (PAGE if self.path == "/shop" else "<!doctype html><title>Done</title>Done").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
SHOP = f"http://127.0.0.1:{srv.server_address[1]}"
tmp = Path(tempfile.mkdtemp(prefix="ferrow-sync-"))
drive = subprocess.Popen([sys.executable, ROOT / "core/tests/drive_server.py", tmp / "port", tmp / "log"], stdout=subprocess.DEVNULL)
failed, runs = [], []


def check(ok, what):
    print(("ok    " if ok else "FAIL  ") + what, flush=True)
    if not ok:
        failed.append(what)


def wait(f, secs=20):
    end = time.time() + secs
    while time.time() < end:
        try:
            if r := f():
                return r
        except (OSError, sqlite3.Error):
            pass
        time.sleep(0.2)


class Ferrow:
    def __init__(self, name, *args, **env):
        self.data = tmp / name
        self.data.mkdir(exist_ok=True)
        (self.data / "session.json").unlink(missing_ok=True)
        base = f"http://127.0.0.1:{(tmp / 'port').read_text().strip()}"
        self.p = subprocess.Popen([a.exe, *args], env={**os.environ, "FERROW_DATA": str(self.data), "FERROW_SYNC_API": base, "FERROW_UI_TEST": "1", "CI": "1", **env},
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        self.lines = []
        threading.Thread(target=lambda: [self.lines.append(l.strip()) for l in self.p.stdout], daemon=True).start()
        runs.append(self)

    def do(self, *lines):
        wait(lambda: not (self.data / "ui-test").exists())
        t = self.data / "ui-test.part"
        t.write_text("\n".join(lines))
        t.rename(self.data / "ui-test")

    def ask(self, js, want, secs=15):
        """Runs `js` in the settings window until its value is `want`."""
        def once():
            (self.data / "ui-out").unlink(missing_ok=True)
            self.do(f"get settings String({js})")
            return wait(lambda: (self.data / "ui-out").read_text().strip('"'), 4)
        last = ""
        end = time.time() + secs
        while time.time() < end:
            last = once() or ""
            if want in last:
                return True
        print("      got:", last)
        return False

    def rows(self, sql):
        db = self.data / "passwords.db"
        return sqlite3.connect(db).execute(sql).fetchall() if db.exists() else []

    def shot(self, name):
        if not a.shots or sys.platform != "darwin":
            return
        Path(a.shots).mkdir(parents=True, exist_ok=True)
        time.sleep(1)
        code = f"""import CoreGraphics
let l=CGWindowListCopyWindowInfo([.optionOnScreenOnly],kCGNullWindowID) as! [[String:Any]]
for w in l where (w["kCGWindowOwnerPID"] as! Int)=={self.p.pid} && (w["kCGWindowLayer"] as! Int)==0 {{print(w["kCGWindowNumber"]!);break}}"""
        wid = subprocess.run(["swift", "-"], input=code, capture_output=True, text=True).stdout.strip()
        if wid:
            subprocess.run(["screencapture", "-x", "-o", "-l", wid, str(Path(a.shots) / f"{name}.png")])

    def stop(self):
        self.p.terminate()
        self.p.wait(10)


FORM = "document.getElementById('sp1').value='%s';document.getElementById('sp2').value='%s';document.getElementById('spform').requestSubmit()"
try:
    wait(lambda: (tmp / "port").read_text().strip())
    f = Ferrow("a", f"{SHOP}/shop", FERROW_MENU="pw:save,pw:fsave")
    check(wait(lambda: f.rows("SELECT 1 FROM logins") and f.rows("SELECT 1 FROM forms")), "a login and a card are saved on the first Ferrow")
    f.stop()
    f = Ferrow("a", "--sync-signin")
    check(wait(lambda: '"last_sync":0' not in (f.data / "sync/state.json").read_text() and "user@example.com" in (f.data / "sync/state.json").read_text()), "signed in and synced")
    f.do("settings sync")
    check(f.ask("document.getElementById('spstate').textContent", "do not sync yet"), "Settings say that passwords need a passphrase")
    f.do("settings-js document.getElementById('spset').click()")
    f.do("settings-js " + FORM % ("short", "short"))
    check(f.ask("document.getElementById('sperr').textContent", "at least 8"), "a short passphrase is refused")
    f.do("settings-js " + FORM % ("one passphrase", "one passphrasX"))
    check(f.ask("document.getElementById('sperr').textContent", "differ"), "two different ones are refused")
    f.shot("passphrase-form")
    f.do("settings-js " + FORM % ("one passphrase", "one passphrase"))
    check(f.ask("document.getElementById('sperr').textContent", "Not confirmed"), "without the user check it is not set")
    f.stop()
    f = Ferrow("a", FERROW_AUTH="allow")
    f.do("settings sync", "settings-js document.getElementById('spset').click()")
    f.do("settings-js " + FORM % ("one passphrase", "one passphrase"))
    check(f.ask("document.getElementById('spstate').textContent", "are encrypted with your sync passphrase"), "the passphrase is set")
    check(wait(lambda: (f.data / "sync/pw_shadow.json").exists()), "passwords are synced right away")
    f.shot("passphrase-set")
    f.stop()
    b = Ferrow("b", "--sync-signin", FERROW_AUTH="allow")
    b.do("settings sync")
    check(b.ask("document.getElementById('spstate').textContent", "are waiting"), "the second Ferrow says that passwords wait for the passphrase")
    b.shot("waiting")
    b.do("settings-js document.getElementById('spset').click()")
    b.do("settings-js " + FORM % ("one passphrase", "one passphrase"))
    check(wait(lambda: b.rows("SELECT username FROM logins") == [("ada@example.com",)] and b.rows("SELECT kind FROM forms") == [("card",)]), "the login and the card arrive")
    b.stop()
    # Every start syncs: a change on B reaches A with nothing but two starts.
    c = sqlite3.connect(b.data / "passwords.db")
    c.execute("DELETE FROM logins")
    c.commit()
    c.close()
    for x in ("b", "a"):
        last = (tmp / x / "sync/state.json").read_text()
        f = Ferrow(x)
        check(wait(lambda: (tmp / x / "sync/state.json").read_text() != last), f"{x} syncs by itself after the start")
        time.sleep(1)
        f.stop()
    check(f.rows("SELECT 1 FROM logins") == [] and len(f.rows("SELECT 1 FROM forms")) == 1, "a deleted login is gone on the first Ferrow too, the card stays")
    for p in [p for d in ("a", "b") for p in (tmp / d).rglob("*") if p.is_file() and "WebKit" not in str(p)]:
        raw = p.read_bytes()
        check_words = [w for w in ("made-up-Passw0rd", "4242424242424242", "one passphrase") if w.encode() in raw]
        if check_words:
            check(False, f"{p.relative_to(tmp)} holds {check_words}")
finally:
    for x in runs:
        x.stop()
    drive.terminate()
    shutil.rmtree(tmp, ignore_errors=True)
print("FAILED: " + "; ".join(failed) if failed else "all passed")
sys.exit(1 if failed else 0)
