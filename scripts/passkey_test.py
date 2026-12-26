#!/usr/bin/env python3
"""End-to-end test of Ferrow's own passkeys (macOS) against an independent WebAuthn server library.

  uv run --with webauthn scripts/passkey_test.py <path to ferrow binary>

Own FERROW_DATA folder: the real Keychain and user check are never touched. A page on localhost creates a
passkey and signs in with it; py_webauthn verifies both. Also: the refused user check, a sign-in after
a restart, a foreign relying party, and a frame of another site. Exit 0 = all passed.
"""
import http.server, json, os, shutil, subprocess, sys, tempfile, threading, time
from pathlib import Path

from webauthn import verify_authentication_response, verify_registration_response

exe = sys.argv[1]
CHALLENGE = b"made-up-challenge-0123456789"
hits = []
PAGE = """<!doctype html><meta charset=utf-8><title>pk</title><script>
const b=s=>Uint8Array.from(s,c=>c.charCodeAt(0)),q=new URLSearchParams(location.search),ch=b('%s');
const say=(k,v)=>fetch('/hit',{method:'POST',body:JSON.stringify({k,v})});
const create=(rp,ex)=>navigator.credentials.create({publicKey:{rp:{id:rp,name:'Shop'},user:{id:b('user-1'),name:'ada@example.com',displayName:'Ada'},challenge:ch,
  pubKeyCredParams:[{type:'public-key',alg:-7},{type:'public-key',alg:-257}],excludeCredentials:ex||[],extensions:{credProps:true}}});
const get=a=>navigator.credentials.get({publicKey:{challenge:ch,rpId:'localhost',userVerification:'required',allowCredentials:a||[],timeout:5000}});
const run=async(k,f)=>{try{const c=await f();say(k,c instanceof PublicKeyCredential&&c.rawId instanceof ArrayBuffer?JSON.parse(JSON.stringify(c)):'wrong type')}catch(e){say(k,{error:e.name})}};
(async()=>{
  if(q.has('frame'))return run('frame',()=>get());
  say('platform',!!window.PublicKeyCredential&&await PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable());
  if(q.has('create')){
    let id;await run('create',async()=>{const c=await create('localhost');id=c.rawId;return c});
    if(id){await run('get',()=>get([{type:'public-key',id}]));await run('again',()=>create('localhost',[{type:'public-key',id}]))}
    if(id){const two=[get(),get()];await run('second',()=>two[1]);await two[0].catch(()=>0)}
    await run('foreign',()=>create('example.com'));
  }
  if(q.has('open')&&!window.open('/?get','pk','width=420,height=520'))say('end','blocked');
  if(q.has('open'))return;
  if(q.has('get'))await run('later',()=>get());
  say('end',1);
})()</script>""" % CHALLENGE.decode()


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
        port = self.server.server_address[1]
        framed = f'<!doctype html><title>f</title><iframe allow="publickey-credentials-get *" src="http://localhost:{port}/?frame"></iframe>'
        self.reply(framed.encode() if self.path == "/framed" else PAGE.encode())


srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
port = srv.server_address[1]
ORIGIN = f"http://localhost:{port}"
data = Path(tempfile.mkdtemp(prefix="ferrow-pk-"))
failed = []


def check(ok, what):
    print(("ok    " if ok else "FAIL  ") + what, flush=True)
    if not ok:
        failed.append(what)


def run(url, last, **env):
    """Opens `url` in a fresh Ferrow until the page reports `last`; returns what it reported."""
    hits.clear()
    (data / "session.json").unlink(missing_ok=True)
    p = subprocess.Popen([exe, url], env={**os.environ, "FERROW_DATA": str(data), "CI": "1", **env}, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    end = time.time() + 40
    while time.time() < end and not any(h["k"] == last for h in hits):
        time.sleep(0.2)
    p.terminate()
    p.wait(10)
    return {h["k"]: h["v"] for h in hits}


def verified(f):
    try:
        return f()
    except Exception as e:
        print("      ", type(e).__name__, e)


try:
    r = run(f"{ORIGIN}/?create", "end", FERROW_AUTH="refuse")
    check(r.get("platform") is True, "the page sees a platform authenticator")
    check(r.get("create") == {"error": "NotAllowedError"}, "nothing is created when the user check is refused")

    r = run(f"{ORIGIN}/?create", "end", FERROW_AUTH="allow")
    reg = verified(lambda: verify_registration_response(credential=r["create"], expected_challenge=CHALLENGE, expected_rp_id="localhost", expected_origin=ORIGIN, require_user_verification=True))
    check(reg, "the server library accepts the new passkey")

    def signed_in(c):
        return reg and verified(lambda: verify_authentication_response(credential=c, expected_challenge=CHALLENGE, expected_rp_id="localhost", expected_origin=ORIGIN,
            credential_public_key=reg.credential_public_key, credential_current_sign_count=reg.sign_count, require_user_verification=True))

    check(signed_in(r.get("get")), "the server library accepts the sign-in")
    check(r.get("again") == {"error": "InvalidStateError"}, "an account's second passkey is refused by name")
    check(r.get("second") == {"error": "NotAllowedError"}, "a page cannot line up two requests")
    check(r.get("foreign") == {"error": "SecurityError"}, "a foreign relying party is refused")

    r = run(f"{ORIGIN}/?get", "end", FERROW_AUTH="allow")
    check(signed_in(r.get("later")), "sign-in without a named passkey works after a restart")
    r = run(f"{ORIGIN}/?get", "end", FERROW_AUTH="refuse")
    check(r.get("later") == {"error": "NotAllowedError"}, "no sign-in when the user check is refused")
    r = run(f"{ORIGIN}/?open", "end", FERROW_AUTH="allow")
    check(signed_in(r.get("later")), "sign-in works in a popup window")
    r = run(f"http://127.0.0.1:{port}/framed", "frame", FERROW_AUTH="allow")
    check("error" in (r.get("frame") or {}), "a frame of another site gets no passkey")
    raw = (data / "passwords.db").read_bytes()
    check(b"localhost" in raw and b"ada@example.com" in raw, "the store holds the passkey")
finally:
    srv.shutdown()
    shutil.rmtree(data, ignore_errors=True)
print("FAILED: " + "; ".join(failed) if failed else "all passed")
sys.exit(bool(failed))
