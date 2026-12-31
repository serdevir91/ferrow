#!/usr/bin/env python3
"""Mac: a site's stored WebCrypto key survives a restart and never touches the login Keychain (`page_keys.rs`).

  python3 scripts/site_keys_test.py <Ferrow.app>

Works on a copy with a bundle id of its own, signed anew before the second start: to macOS that is an update.
Data in a temp FERROW_DATA folder. Exit 0 = all passed.
"""
import http.server, json, os, plistlib, shutil, subprocess, sys, tempfile, threading, time
from pathlib import Path

ID = f"com.erdevirlabs.ferrow.keytest{os.getpid()}"
tmp = Path(tempfile.mkdtemp(prefix="ferrow-sitekeys-"))
app, data = tmp / "Ferrow.app", tmp / "data"
data.mkdir()
shutil.copytree(sys.argv[1], app, symlinks=True)
hits, failed = [], []

PAGE = """<!doctype html><title>k</title><script>
const q = new URLSearchParams(location.search), who = q.get('who');
const tell = v => fetch('/hit', {method: 'POST', body: JSON.stringify({k: who, v})});
const wait = r => new Promise((ok, no) => { r.onsuccess = () => ok(r.result); r.onerror = () => no(r.error); });
(async () => {
  const open = indexedDB.open('keys-' + who, 1);
  open.onupgradeneeded = () => open.result.createObjectStore('s');
  const db = await wait(open), store = m => db.transaction('s', m).objectStore('s');
  const iv = new Uint8Array(12);
  if (q.has('make')) {
    const key = await crypto.subtle.generateKey({name: 'AES-GCM', length: 256}, false, ['encrypt', 'decrypt']);
    const text = await crypto.subtle.encrypt({name: 'AES-GCM', iv}, key, new TextEncoder().encode('hello'));
    await wait(store('readwrite').put({key, text}, 1));
    tell('made');
  } else {
    const r = await wait(store('readonly').get(1));
    tell(new TextDecoder().decode(await crypto.subtle.decrypt({name: 'AES-GCM', iv}, r.key, r.text)));
  }
})().catch(e => tell('error ' + e));
if (who === 'page') {
  const f = document.createElement('iframe');
  f.src = location.href.replace('localhost', '127.0.0.1').replace('who=page', 'who=frame');
  document.documentElement.append(f);
}
</script>"""


class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, body):
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        hits.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        self.reply(b"")

    def do_GET(self):
        self.reply(PAGE.encode())


srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
URL = f"http://localhost:{srv.server_address[1]}/?who=page"


def check(ok, what, got=""):
    print(("ok    " if ok else "FAIL  ") + what + ("" if ok else f": {got}"), flush=True)
    if not ok:
        failed.append(what)


def sign(build):
    p = app / "Contents/Info.plist"
    i = plistlib.loads(p.read_bytes())
    i["CFBundleIdentifier"], i["FerrowTestBuild"] = ID, build
    p.write_bytes(plistlib.dumps(i))
    subprocess.run(["codesign", "--force", "--deep", "--sign", "-", "--identifier", ID, str(app)], check=True, capture_output=True)


def run(url):
    hits.clear()
    (data / "session.json").unlink(missing_ok=True)
    env = {**os.environ, "FERROW_DATA": str(data), "CI": "1"}
    p = subprocess.Popen([str(app / "Contents/MacOS/ferrow"), url], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    end = time.time() + 30
    while time.time() < end and len(hits) < 2:
        time.sleep(0.2)
    time.sleep(1)
    p.terminate()
    p.wait(10)
    return {h["k"]: h["v"] for h in hits}


def in_keychain():
    return ID in subprocess.run(["security", "dump-keychain"], capture_output=True, text=True).stdout


try:
    sign("1")
    r = run(URL + "&make")
    check(r == {"page": "made", "frame": "made"}, "a page and a frame of another site store a key", r)
    check(not in_keychain(), "no Keychain item was made")
    if not in_keychain():  # an item would make macOS ask now
        sign("2")
        r = run(URL)
        check(r.get("page") == "hello", "the key works after an update", r)
finally:
    srv.shutdown()
    if in_keychain():
        subprocess.run(["security", "delete-generic-password", "-a", f"com.apple.WebKit.WebCrypto.master+{ID}"], capture_output=True)
    shutil.rmtree(tmp, ignore_errors=True)
print("FAILED: " + "; ".join(failed) if failed else "all passed")
sys.exit(bool(failed))
