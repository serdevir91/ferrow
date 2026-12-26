#!/usr/bin/env python3
"""End-to-end test of saved payment cards and addresses with made-up data.

  python3 scripts/forms_test.py <path to ferrow binary> [--shots <folder>]

Own FERROW_DATA folder (no real Keychain or user check). Checks: a sent payment form and address
form are offered for saving, the security code never leaves the page, both are filled into forms of
another shape (Turkish labels, menus, split name, MM/YY), a hidden field gets nothing, a card needs
the user check, a foreign frame gets nothing, agents cannot read a filled page, and the Passwords
page adds a card. Exit 0 = all passed.
"""
import argparse, http.server, json, os, shutil, sqlite3, subprocess, sys, tempfile, threading, time, urllib.parse
from pathlib import Path

ap = argparse.ArgumentParser()
ap.add_argument("exe")
ap.add_argument("--shots")
a = ap.parse_args()
NUMBER, CVC = "4242424242424242", "739"
hits = []
STYLE = "<!doctype html><meta charset=utf-8><title>%s</title><style>body{font:16px system-ui;max-width:380px;margin:4vh auto}input,select,textarea,button{display:block;width:100%%;margin:6px 0;padding:8px;box-sizing:border-box;font:inherit}</style><h2>%s</h2>"
SEND = "<script>const send=t=>fetch('/hit?'+new URLSearchParams({page:t,data:JSON.stringify(Object.fromEntries([...document.querySelectorAll('input,select,textarea')].map(e=>[e.name,e.value])))}));%s</script>"
TYPE = "setTimeout(()=>{for(const [n,v] of Object.entries(%s))document.querySelector('[name=\"'+n+'\"]').value=v;document.querySelector('button').click()},700);"
WATCH = "let n=0;document.addEventListener('change',()=>{clearTimeout(n);n=setTimeout(()=>send('%s'),400)});"
PAGES = {
    "/pay": (STYLE % (("Shop pay",) * 2)) + '<form action="/done"><input name="cc" autocomplete="cc-number"><input name="nm" autocomplete="cc-name"><input name="ex" autocomplete="cc-exp" placeholder="MM / YY"><input name="cvc" autocomplete="cc-csc" type="password"><button>Pay</button></form>'
        + SEND % (TYPE % json.dumps({"cc": "4242 4242 4242 4242", "nm": "Ada Lovelace", "ex": "08 / 31", "cvc": CVC})),
    # Turkish checkout: no autocomplete values, menus for the date, and a trap field nobody can see.
    "/odeme": (STYLE % (("Ödeme",) * 2)) + '<form action="/done"><label>Kart Üzerindeki İsim<input name="a1"></label><label>Kart Numarası<input name="a2" autofocus></label>'
        '<label>Son Kullanma Ay<select name="a3"><option value="">Ay</option>' + "".join(f"<option>{m:02}</option>" for m in range(1, 13)) + '</select></label>'
        '<label>Son Kullanma Yıl<select name="a4"><option value="">Yıl</option>' + "".join(f"<option>{y}</option>" for y in range(2026, 2040)) + '</select></label>'
        '<label>Güvenlik Kodu<input name="a5"></label><input name="trap_card_number" style="position:absolute;left:-4000px"><button>Öde</button></form>' + SEND % (WATCH % "odeme"),
    "/ship": (STYLE % (("Shop address",) * 2)) + '<form action="/done"><input name="n" autocomplete="name"><textarea name="s" autocomplete="street-address"></textarea><input name="c" autocomplete="address-level2"><input name="z" autocomplete="postal-code"><select name="co" autocomplete="country"><option value="">-</option><option value="TR">Türkiye</option><option value="GB">United Kingdom</option></select><input name="t" autocomplete="tel"><button>Next</button></form>'
        + SEND % (TYPE % json.dumps({"n": "Ada King Lovelace", "s": "12 Main St\nFlat 3", "c": "London", "z": "W1 1AA", "co": "GB", "t": "+44 20 1234"})),
    "/adres": (STYLE % (("Adres",) * 2)) + '<form action="/done"><label>Ad<input name="ad" autofocus></label><label>Soyad<input name="soyad"></label><label>Cep Telefonu<input name="gsm" type="tel"></label><label>Şehir<input name="sehir"></label><label>Posta Kodu<input name="pk"></label><label>Ülke<select name="ulke"><option value="">Seç</option><option value="1">Türkiye</option><option value="2">Birleşik Krallık</option></select></label><label>Adres<textarea name="adres"></textarea></label><input name="mail_address" type="email" style="opacity:0"><button>Kaydet</button></form>' + SEND % (WATCH % "adres"),
    "/done": "<!doctype html><title>Done</title><h2>Done</h2>",
}


class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        path, _, q = self.path.partition("?")
        if path == "/hit":
            d = dict(urllib.parse.parse_qsl(q))
            hits.append((d["page"], json.loads(d["data"])))
        body = (f'<!doctype html><title>Framed</title><iframe src="http://localhost:{srv.server_address[1]}/odeme" width=420 height=600></iframe>' if path == "/framed" else PAGES.get(path, "")).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
BASE = f"http://127.0.0.1:{srv.server_address[1]}"
tmp = Path(tempfile.mkdtemp(prefix="ferrow-forms-"))
data = tmp / "data"
failed, runs = [], []


def check(ok, what):
    print(("ok    " if ok else "FAIL  ") + what, flush=True)
    if not ok:
        failed.append(what)


def wait(f, secs=15):
    end = time.time() + secs
    while time.time() < end:
        if r := f():
            return r
        time.sleep(0.2)
    return f()


class Ferrow:
    def __init__(self, url, **env):
        (data / "session.json").unlink(missing_ok=True)
        self.env = {**os.environ, "FERROW_DATA": str(data), "CI": "1", **env}
        self.p = subprocess.Popen([a.exe, url], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        self.lines, self.mcp = [], None
        runs.append(self)
        threading.Thread(target=lambda: [self.lines.append(l.strip()) for l in self.p.stdout], daemon=True).start()

    def said(self, text, secs=15):
        return wait(lambda: any(text in l for l in self.lines), secs)

    def tool(self, name, **args):
        if not self.mcp:
            self.mcp = subprocess.Popen([a.exe, "--mcp"], env=self.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8")
            self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})
        r = self.rpc("tools/call", {"name": name, "arguments": args})
        return ("error: " if r.get("isError") else "") + " ".join(c.get("text", c["type"]) for c in r["content"])

    def rpc(self, method, params):
        self.mcp.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}) + "\n")
        self.mcp.stdin.flush()
        return json.loads(self.mcp.stdout.readline())["result"]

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


def rows():
    db = data / "passwords.db"
    return sqlite3.connect(db).execute("SELECT kind FROM forms ORDER BY kind").fetchall() if db.exists() else []


def got(page):
    return next((d for p, d in reversed(hits) if p == page), {})


try:
    f = Ferrow(f"{BASE}/pay", FERROW_MENU="pw:fsave,pw:form")
    check(f.said("ask card on " + BASE), "a sent payment form asks to save the card")
    check(wait(lambda: rows() == [("card",)]), "the card is saved")
    f.shot("card-saved")
    f.stop()
    f = Ferrow(f"{BASE}/ship", FERROW_MENU="pw:fsave,pw:form")
    check(f.said("ask address on " + BASE), "a sent address form asks to save the address")
    check(wait(lambda: rows() == [("address",), ("card",)]), "the address is saved")
    f.stop()
    raw = b"".join(p.read_bytes() for p in data.glob("passwords.db*"))
    check(not any(w.encode() in raw for w in (NUMBER, "Lovelace", "Main St", "4242")), "nothing of them is readable in the file")
    f = Ferrow(f"{BASE}/pay", FERROW_MENU="pw:fsave,pw:none")
    check(not f.said("ask card", 6), "a known card is not asked about again")
    f.stop()

    f = Ferrow(f"{BASE}/odeme", FERROW_MENU="pw:form")
    check(f.said("user check (fill in a payment card) refused"), "a card asks who is at the computer")
    time.sleep(1.5)
    check(not got("odeme"), "refused: nothing is filled")
    f.stop()
    f = Ferrow(f"{BASE}/odeme", FERROW_MENU="pw:form", FERROW_AUTH="allow")
    check(f.said("form fill ok"), "the card is filled after the check")
    d = wait(lambda: got("odeme")) or {}
    check((d.get("a1"), d.get("a2", "").replace(" ", ""), d.get("a3"), d.get("a4")) == ("Ada Lovelace", NUMBER, "08", "2031"), f"every field has its value ({d})")
    check(d.get("a5") == "" and d.get("trap_card_number") == "", "no security code, and nothing in the invisible field")
    f.shot("card-filled")
    r = f.tool("evaluate", script="return document.querySelector('[name=a2]').value")
    check(r.startswith("error") and NUMBER not in r and f.tool("screenshot").startswith("error"), "an agent cannot read the filled page")
    f.stop()
    f = Ferrow(f"{BASE}/adres", FERROW_MENU="pw:form")
    check(f.said("form fill ok"), "the address is filled")
    d = wait(lambda: got("adres")) or {}
    check(d == {"ad": "Ada King", "soyad": "Lovelace", "gsm": "+44 20 1234", "sehir": "London", "pk": "W1 1AA", "ulke": "2", "adres": "12 Main St\nFlat 3", "mail_address": ""}, f"it fits the Turkish form ({d})")
    f.shot("address-filled")
    f.stop()
    n = len(hits)
    f = Ferrow(f"{BASE}/framed", FERROW_MENU="pw:form", FERROW_AUTH="allow")
    time.sleep(6)
    check(len(hits) == n and not any("fill" in l for l in f.lines), "a frame of another site gets nothing")
    f.stop()

    page = tmp / "page.js"
    page.write_text("(()=>{const wait=(f,g)=>{const i=setInterval(()=>{const r=f();if(r){clearInterval(i);g(r)}},100)};if(location.href.includes('passwords'))wait(()=>document.querySelector('#cardlist .login'),()=>{"
                    "document.querySelector('[data-new=card]').click();const v=(i,x)=>{document.getElementById(i).value=x};v('cnumber','5555 5555 5555 4445');v('cname','Work');v('cmonth','3');v('cyear',new Date().getFullYear()+2);"
                    "document.querySelector('#cardform [type=submit]').click();wait(()=>/card number/.test(document.getElementById('status').textContent),()=>{v('cnumber','5555 5555 5555 4444');document.querySelector('#cardform [type=submit]').click();"
                    "wait(()=>document.querySelectorAll('#cardlist .login').length===2,()=>{document.title='CARDS '+[...document.querySelectorAll('#cardlist b')].map(b=>b.textContent).join('|')})})})})()")
    f = Ferrow(f"{BASE}/adres", FERROW_MENU="pw:page", FERROW_PAGE_JS=str(page))
    f.said("password menu")
    t = wait(lambda: next((l for l in f.tool("list_tabs").splitlines() if "CARDS" in l), "")) or ""
    check("Visa •••• 4242|Mastercard •••• 4444" in t, f"the page lists and adds cards, a mistyped number is refused ({t})")
    f.shot("passwords-page")
    f.stop()
    check(not any(CVC in p.read_bytes().decode("latin1") for p in data.rglob("*") if p.is_file() and p.suffix in (".db", ".json")), "the security code is in no file")
finally:
    for x in runs:
        x.stop()
    shutil.rmtree(tmp, ignore_errors=True)
print("FAILED: " + "; ".join(failed) if failed else "all passed")
sys.exit(1 if failed else 0)
