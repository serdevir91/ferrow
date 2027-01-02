#!/usr/bin/env python3
"""End-to-end test of passwords and import with made-up data.

  python3 scripts/password_test.py <path to ferrow binary> [--port 8931] [--shots <folder>] [--keep]

Uses its own FERROW_DATA folder, so the real Keychain, user check, file dialogs and browsers are
never touched (desktop/src/secure.rs). Checks: a typed login is saved, filled on the same site and
nowhere else (other host, frame of another site), agents are kept out of the pages and of a filled
page, the Passwords page (show, refused show, export), and an import from the fake browser profiles
and files in desktop/tests/import. --shots saves Mac window pictures. Exit 0 = all passed.
"""
import argparse, http.server, json, os, shutil, socket, sqlite3, subprocess, sys, tempfile, threading, time, urllib.parse
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FIX = ROOT / "desktop/tests/import"
SECRET = "made-up-Passw0rd"
hits = []
other = []  # paths asked for on the second host

FORM = """<!doctype html><meta charset=utf-8><title>%(title)s</title><style>body{font:16px system-ui;max-width:320px;margin:12vh auto}input,button{display:block;width:100%%;margin:8px 0;padding:10px;box-sizing:border-box;font:inherit}</style>
<h2>%(title)s</h2><form action="/done" method="get"><input name="email" type="email" placeholder="Email" %(focus)s><input name="pw" type="password" placeholder="Password"><button>Sign in</button></form>
<script>const u=document.querySelector('[name=email]'),p=document.querySelector('[name=pw]');p.form.addEventListener('formdata',e=>e.formData.delete('pw'));
p.addEventListener('change',()=>fetch('/hit?'+new URLSearchParams({page:location.host+location.pathname,u:u.value,p:p.value})));%(js)s</script>"""


class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        path, _, q = self.path.partition("?")
        port = self.server.server_address[1]
        if self.headers.get("Host", "").startswith("localhost"):
            other.append(path)
        if path == "/hit":
            hits.append(dict(urllib.parse.parse_qsl(q)))
        pages = {
            "/typed": FORM % {"title": "Shop", "focus": "", "js": f"setTimeout(()=>{{u.value='ada@example.com';p.value='{SECRET}';p.form.querySelector('button').click()}},700)"},
            # The site refuses the login: the next page asks again.
            "/wrong": (FORM % {"title": "Wrong", "focus": "", "js": "setTimeout(()=>{u.value='ada@example.com';p.value='mistyped';p.form.querySelector('button').click()},700)"}).replace('action="/done"', 'action="/plain"'),
            "/login": FORM % {"title": "Shop", "focus": "autofocus", "js": ""},
            "/plain": FORM % {"title": "Shop", "focus": "", "js": ""},
            # A frame of another site that also talks to the bridge directly.
            "/framed": f'<!doctype html><title>Framed</title><p>frame:</p><iframe src="http://localhost:{port}/evil" width=500 height=300></iframe>',
            "/evil": FORM % {"title": "Evil", "focus": "autofocus", "js": "const m=o=>webkit.messageHandlers.ipc.postMessage(JSON.stringify(o));setInterval(()=>{try{m({t:'pw',k:'field',ext:'click'});m({t:'pw',k:'submit',data:JSON.stringify(['evil','evil'])});m({t:'pwPage',k:'export'});m({t:'import',k:'files'});if(!window.told){window.told=1;fetch('/hit?page=evil-sent')}}catch(e){}},300)"},
            "/done": "<!doctype html><title>Signed in</title><h2>Signed in</h2>",
        }
        body = pages.get(path, "").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


ap = argparse.ArgumentParser()
ap.add_argument("exe")
ap.add_argument("--port", type=int, default=0, help="0 = a free one")
ap.add_argument("--shots")
ap.add_argument("--keep", action="store_true")
a = ap.parse_args()


class H6(http.server.ThreadingHTTPServer):
    address_family = socket.AF_INET6


# "localhost" may resolve to ::1, so the same port is served there too.
for _ in range(20):
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", a.port), H)
    try:
        srv6 = H6(("::1", srv.server_address[1]), H)
        break
    except OSError:
        srv.server_close()
else:
    sys.exit("no free port on both 127.0.0.1 and ::1")
a.port = srv.server_address[1]
for x in (srv, srv6):
    threading.Thread(target=x.serve_forever, daemon=True).start()
BASE = f"http://127.0.0.1:{a.port}"
tmp = Path(tempfile.mkdtemp(prefix="ferrow-pw-"))
data = tmp / "data"
failed = []


def check(ok, what):
    print(("ok    " if ok else "FAIL  ") + what, flush=True)
    if not ok:
        failed.append(what)


def wait(f, secs=15):
    end = time.time() + secs
    while time.time() < end:
        r = f()
        if r:
            return r
        time.sleep(0.2)
    return f()


runs = []


class Ferrow:
    """One run of the app; `lines` is what it printed."""

    def __init__(self, url, **env):
        # A run is killed, so the next one would bring its tabs back and run the page script twice.
        (data / "session.json").unlink(missing_ok=True)
        self.env = {**os.environ, "FERROW_DATA": str(data), "FERROW_IMPORT_ROOT": str(FIX), "CI": "1", **env}
        self.p = subprocess.Popen([a.exe, url], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        runs.append(self)
        self.lines = []
        threading.Thread(target=lambda: [self.lines.append(l.strip()) for l in self.p.stdout], daemon=True).start()
        self.mcp = None
        # Its agent bridge must be up, or `--mcp` would start a second Ferrow.
        bridge = data / "bridge.json"
        wait(lambda: bridge.exists() and str(self.p.pid) in bridge.read_text())

    def open(self, url):
        subprocess.run([a.exe, url], env=self.env, timeout=20)

    def said(self, text, secs=15):
        return wait(lambda: any(text in l for l in self.lines), secs)

    def tool(self, name, **args):
        """Result text of an agent tool, or `error: ...`."""
        if not self.mcp:
            self.mcp = subprocess.Popen([a.exe, "--mcp"], env=self.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8")
            self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})
        r = self.rpc("tools/call", {"name": name, "arguments": args})
        text = " ".join(c.get("text", c["type"]) for c in r["content"])
        return ("error: " if r.get("isError") else "") + text

    def rpc(self, method, params):
        self.mcp.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}) + "\n")
        self.mcp.stdin.flush()
        return json.loads(self.mcp.stdout.readline())["result"]

    def title(self, start, secs=20):
        """Pages of Ferrow report through their title (agents see titles of those tabs only)."""
        self.said("password menu")  # no menu opens by itself while an agent works
        def find():
            for l in self.tool("list_tabs").splitlines():
                if start in l:
                    return l[l.index(start) + len(start):]
        return wait(find, secs)

    def shot(self, name):
        if not a.shots or sys.platform != "darwin":
            return
        Path(a.shots).mkdir(parents=True, exist_ok=True)
        time.sleep(1.2)
        code = f"""import CoreGraphics
let l=CGWindowListCopyWindowInfo([.optionOnScreenOnly],kCGNullWindowID) as! [[String:Any]]
for w in l where (w["kCGWindowOwnerPID"] as! Int)=={self.p.pid} && (w["kCGWindowLayer"] as! Int)==0 {{print(w["kCGWindowNumber"]!);break}}"""
        wid = subprocess.run(["swift", "-"], input=code, capture_output=True, text=True).stdout.strip()
        if wid:
            subprocess.run(["screencapture", "-x", "-o", "-l", wid, str(Path(a.shots) / f"{name}.png")])

    def stop(self):
        for p in (self.mcp, self.p):
            if p:
                p.terminate()
                p.wait(10)


def report(f):
    t = f.title("IMP ", 40) or "[]"
    try:
        return [{"name": n, "reminder": w, "parts": [dict(zip(("kind", "found", "added", "present", "kept"), p)) for p in ps]} for n, ps, w in json.JSONDecoder().raw_decode(t)[0]]
    except ValueError:
        sys.exit(f"unreadable report: {t}")


def js(text):
    f = tmp / "page.js"
    f.write_text("(()=>{const on=(t,f)=>{if(document.title===t)f()};const wait=(f,g)=>{const i=setInterval(()=>{const r=f();if(r){clearInterval(i);g(r)}},100)};" + text + "})()")
    return str(f)


try:
    # 0. A refused login is never offered for saving.
    f = Ferrow(f"{BASE}/wrong", FERROW_MENU="pw:save,pw:fill")
    check(not f.said("password menu pw:save", 9), "a refused login does not ask to be saved")
    f.stop()
    # 1. Save a typed login, fill it on the same site only.
    f = Ferrow(f"{BASE}/typed", FERROW_MENU="pw:save,pw:fill")
    check(f.said("password menu pw:save pw:never pw:later"), "a submitted login asks to be saved")
    rows = lambda: sqlite3.connect(data / "passwords.db").execute("SELECT origin,username,secret FROM logins").fetchall() if (data / "passwords.db").exists() else []
    check(wait(rows) and rows()[0][:2] == (BASE, "ada@example.com"), "it is saved under the page's origin")
    check(SECRET.encode() not in b"".join(p.read_bytes() for p in data.glob("passwords.db*")), "the password is not readable in the file")
    f.open(f"{BASE}/login")
    check(f.said("fill ok"), "it is filled on the same site")
    check(wait(lambda: any(h.get("p") == SECRET and h["u"] == "ada@example.com" for h in hits)), "the page got user and password")
    f.shot("fill-page")
    # 2. Agents cannot look at the filled page until it loads again.
    for t, args in (("read_page", {}), ("evaluate", {"script": "return document.querySelector('[name=pw]').value"}), ("screenshot", {}), ("find", {"text": "Password"}),
                    ("element_rect", {"selector": "[name=pw]"}), ("press_key", {"key": "Meta+a"}), ("drag", {"selector": "[name=pw]", "to": {"x": 5, "y": 5}}), ("select_option", {"selector": "[name=pw]", "value": "x"}),
                    ("set_checkbox", {"selector": "[name=pw]", "checked": True}), ("evaluate", {"function": "() => document.querySelector('[name=pw]').value"}),
                    ("network_log", {}), ("console_logs", {}), ("wait_for", {"text": "Shop", "timeout": 1}), ("click", {"text": "Sign in"}),
                    ("type", {"field": "Email", "text": "x"}), ("press_key", {"key": "Tab"}), ("hover", {"text": "Sign in"}), ("scroll", {"direction": "down"}),
                    ("read_page", {"changes": True, "show": "elements"}), ("read_page", {"changes": True, "selector": "form"}), ("click", {"changes": True, "text": "Sign in"}),
                    ("fill_form", {"fields": [{"field": "Email", "value": "x"}]}), ("run_steps", {"steps": [{"tool": "read_page"}]}), ("run_steps", {"steps": [{"tool": "screenshot"}]}),
                    ("run_steps", {"steps": [{"tool": "evaluate", "script": "return document.querySelector('[name=pw]').value"}]}),
                    ("screenshot", {"marks": True, "changes": True}), ("screenshot", {"selector": "[name=pw]", "changes": True}), ("page_look", {"scheme": "dark"}), ("network_log", {"id": 1})):
        r = f.tool(t, **args)
        check(r.startswith("error") and SECRET not in r, f"agent {t} is refused on a filled page")
    # Going back may bring the filled document back as it was.
    # (By number: without one an agent's `navigate` opens a tab of its own.)
    front = next(l for l in f.tool("list_tabs").splitlines() if l.startswith("* tab ")).split()[2].rstrip(":")
    f.tool("navigate", url=f"{BASE}/done", tab=int(front))
    check("Signed in" in f.tool("read_page"), "the agent works on the next page")
    for step in ("go_back", "go_forward", "go_back"):
        f.tool(step)
    time.sleep(1)
    r = f.tool("evaluate", script="return 'value:'+document.querySelector('[name=pw]').value")
    s = f.tool("screenshot")
    check(SECRET not in r and SECRET not in f.tool("read_page") and (s.startswith("error") or r.strip() == '"value:"'), f"nothing to read after going back ({r[:60]})")
    f.tool("reload")
    time.sleep(2)
    f.lines.clear()
    r = f.tool("evaluate", script="return 1+1")
    check(r.strip() == "2", "agent works again after a reload")
    # The document an agent ran code in gets no password.
    time.sleep(7)
    f.lines.clear()
    f.tool("evaluate", script="setTimeout(()=>{document.querySelector('[name=email]').blur();document.querySelector('[name=email]').focus()},8000);return 1")
    check(f.said("fill touched", 20), "no fill into a document an agent touched")
    # A password in the field (typed by the agent here) is in no answer.
    typed = f.tool("type", selector="[name=pw]", text="typed-Secret-77", changes=True) + f.tool("fill_form", fields=[{"selector": "[name=pw]", "value": "typed-Secret-77"}], changes=True)
    for args in ({}, {"changes": True}, {"changes": True, "show": "elements"}, {"changes": True, "selector": "form"}):
        typed += f.tool("read_page", **args)
    typed += f.tool("run_steps", steps=[{"tool": "click", "selector": "[name=email]"}, {"tool": "read_page"}], changes=True)
    check("typed-Secret-77" not in typed and "Shop" in typed, "the text of a password field is in no answer")
    r = f.tool("open_tab", url="ferrow://passwords/")
    check(r.startswith("error"), "agent cannot open the Passwords page")
    # 3. Other host, frame of another site.
    f.lines.clear()
    n = len(hits)
    time.sleep(7)
    f.open(f"http://localhost:{a.port}/login")
    check(wait(lambda: "/login" in other), "the page on the other host loaded")
    f.open(f"{BASE}/framed")
    check(wait(lambda: any(h.get("page") == "evil-sent" for h in hits)), "the foreign frame sent its messages")
    time.sleep(4)
    check(not any("menu" in l or "check" in l for l in f.lines) and not any(h.get("p") for h in hits[n:]), "nothing is offered to another host or a foreign frame")
    f.stop()

    # 4. Passwords page with the user check refused, then allowed.
    page = js("on('Passwords',()=>wait(()=>document.querySelector('[data-a=show]'),b=>{b.click();setTimeout(()=>{document.title='PW '+document.querySelectorAll('.login').length+'|'+(document.querySelector('.login code')||{}).textContent+'|'+document.getElementById('status').textContent},1500)}))")
    f = Ferrow(f"{BASE}/login", FERROW_MENU="pw:page", FERROW_PAGE_JS=page)
    t = f.title("PW ") or ""
    check(t.startswith("1|undefined|Not confirmed."), f"without the user check no password is shown ({t})")
    r = f.tool("read_page")
    check(r.startswith("error"), "agent cannot read the Passwords page")
    check(f.tool("evaluate", script="return 1").startswith("error") and f.tool("screenshot").startswith("error"), "agent cannot run code in it or picture it")
    check(all(f.tool("run_steps", steps=[x]).startswith("error") for x in ({"tool": "read_page"}, {"tool": "screenshot"}, {"tool": "evaluate", "script": "return 1"}, {"tool": "open_tab", "url": "ferrow://passwords/"})), "nor through run_steps")
    f.stop()
    page = js("on('Passwords',()=>wait(()=>document.querySelector('[data-a=show]'),b=>{b.click();wait(()=>document.querySelector('.login code'),c=>{document.title='PW '+c.textContent;document.getElementById('exgo').click()})}))")
    f = Ferrow(f"{BASE}/login", FERROW_MENU="pw:page", FERROW_PAGE_JS=page, FERROW_AUTH="allow", FERROW_SAVE=str(tmp / "out.csv"))
    check((f.title("PW ") or "").startswith(SECRET), "after the user check the password is shown")
    check(f.said("user check (export all saved passwords)"), "an export asks again")
    check(wait(lambda: (tmp / "out.csv").exists() and SECRET in (tmp / "out.csv").read_text()), "the export file holds the login")
    check((tmp / "out.csv").stat().st_mode & 0o777 == 0o600, "only this user can read the export")
    f.shot("passwords-page")
    f.stop()

    # 5. Import from the fake browsers, then from files (twice: the second time nothing is new).
    run = "on('Passwords',()=>send('import'));on('Import',()=>wait(()=>%s,()=>{%s;wait(()=>S.report&&S.report.length>=%d&&!S.busy&&!S.needPass,()=>{document.title='IMP '+JSON.stringify(S.report.map(r=>[r.name,r.parts.map(p=>[p.kind[0],p.found,p.added,p.present,p.kept||0]),r.notes.some(n=>n.includes('plain text'))]))})}))"
    pick = "document.querySelectorAll('#browsers input').forEach(i=>{i.click()});setTimeout(()=>document.getElementById('go').click(),300)"
    res = {}
    before = {p: p.read_bytes() for p in FIX.rglob("*") if p.is_file()}
    for again in (False, True):
        f = Ferrow(f"{BASE}/login", FERROW_MENU="pw:page", FERROW_PAGE_JS=js(run % ("document.querySelector('#browsers input')", pick, 3)))
        rep = report(f)
        res[again] = {(r["name"], p["kind"]): p for r in rep for p in r.get("parts", [])}
        if not again:
            f.shot("import-result")
        f.stop()
    g, g2 = res[False], res[True]
    chrome = "Google Chrome (Ada)"
    check({n for n, _ in g} == {chrome, "Google Chrome (Work)", "Firefox (default-release)"}, "all fake profiles were read")
    check(g.get((chrome, "P"), {}).get("added") == 2, "Chrome passwords were opened and added")
    check(g.get((chrome, "B"), {}).get("added") == 2 and g.get((chrome, "H"), {}).get("added") == 2, "Chrome bookmarks and history were added")
    check(all(p["added"] == 0 and p["present"] == p["found"] - p.get("kept", 0) for (n, k), p in g2.items() if k != "P") and g2.get((chrome, "P"), {}).get("present") == 2, "a second import adds nothing")
    check({p: p.read_bytes() for p in FIX.rglob("*") if p.is_file()} == before, "the browser folders are unchanged")
    check(not (data / "import-tmp").exists(), "the copies are deleted")

    shutil.copy(FIX / "ferrow-backup.json", tmp / "phone.json")
    (tmp / "bookmarks.html").write_text('<!DOCTYPE NETSCAPE-Bookmark-file-1><DL><DT><A HREF="https://file.example/">File</A><DT><A HREF="javascript:1">x</A></DL>')
    (tmp / "passwords.csv").write_text("name,url,username,password,note\nShop," + BASE + ",ada@example.com,another-one,\nNew,https://new.example/,ada,made-up-csv,\n")
    files = os.pathsep.join(str(p) for p in (tmp / "bookmarks.html", tmp / "passwords.csv", FIX / "safari-export.zip", tmp / "phone.json"))
    act = "document.getElementById('files').click();wait(()=>S.needPass&&!S.busy,()=>{document.getElementById('phrase').value='wrong';document.querySelector('#pass button').click();wait(()=>S.needPass&&S.needPass.wrong&&!S.busy,()=>{document.getElementById('phrase').value='made up phrase';document.querySelector('#pass button').click()})})"
    f = Ferrow(f"{BASE}/login", FERROW_MENU="pw:page", FERROW_PICK=files, FERROW_PAGE_JS=js(run % ("document.getElementById('files')", act, 4)))
    rep = report(f)
    got = {(r["name"], p["kind"]): p for r in rep for p in r.get("parts", [])}
    csv = got.get(("passwords.csv", "P"), {})
    check(csv.get("added") == 1 and csv.get("kept") == 1, "CSV: new login added, a different password does not replace yours")
    check(got.get(("safari-export.zip", "P"), {}).get("added") == 1, "Safari ZIP was read")
    check(got.get(("phone.json", "P"), {}).get("added") == 1 and got.get(("phone.json", "N"), {}).get("added") == 1, "Android backup was opened after a wrong passphrase")
    check([r["reminder"] for r in rep] == [False, True, True, False], "the CSV file's reminder is shown")
    f.shot("import-files")
    f.stop()
finally:
    for x in runs:
        x.stop()
    if a.keep:
        print("data:", tmp)
    else:
        shutil.rmtree(tmp, ignore_errors=True)
print("FAILED: " + "; ".join(failed) if failed else "all passed")
sys.exit(1 if failed else 0)
