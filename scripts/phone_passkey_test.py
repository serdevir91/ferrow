#!/usr/bin/env python3
"""End-to-end test of phone passkeys (macOS, desktop/src/hybrid.rs) against a made-up phone and relay.

  uv run --with webauthn --with websockets scripts/phone_passkey_test.py <path to ferrow binary>

The phone below is written from the protocol on its own (cryptography + websockets, no code shared with Ferrow):
it reads the QR code's text, "advertises" through a file and answers over a local relay. The site's side is
checked by py_webauthn. Own FERROW_DATA folder; no Bluetooth and no real phone. Exit 0 = all passed.
"""
import base64, hashlib, hmac, http.server, json, os, shutil, struct, subprocess, sys, tempfile, threading, time
from pathlib import Path

from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.kdf.hkdf import HKDF
from webauthn import verify_authentication_response
from webauthn.helpers import encode_cbor, parse_cbor
from websockets.sync.server import serve

exe = sys.argv[1]
CHALLENGE, CRED, USER = b"made-up-challenge-0123456789", b"phone-credential", b"user-1"
key = ec.generate_private_key(ec.SECP256R1())
raw = lambda k: k.public_key().public_bytes(serialization.Encoding.X962, serialization.PublicFormat.UncompressedPoint)
b64 = lambda b: base64.urlsafe_b64encode(b).decode().rstrip("=")
hits, seen, failed = [], {}, []
work = Path(tempfile.mkdtemp(prefix="ferrow-phone-"))
box = work / "phone"
box.mkdir()
PAGE = """<!doctype html><meta charset=utf-8><title>phone</title><script>
const b=s=>Uint8Array.from(s,c=>c.charCodeAt(0)),q=new URLSearchParams(location.search);
const say=(k,v)=>fetch('/hit',{method:'POST',body:JSON.stringify({k,v})});
const get=(t,signal)=>navigator.credentials.get({signal,publicKey:{challenge:b('%s'),rpId:'localhost',userVerification:'required',allowCredentials:[{type:'public-key',id:b('%s'),transports:t}]}});
const run=async(k,f)=>{try{const c=await f();say(k,{...JSON.parse(JSON.stringify(c)),at:c.authenticatorAttachment})}catch(e){say(k,{error:e.name})}};
(async()=>{
  await run('usb',()=>get(['usb']));
  if(q.has('abort')){const a=new AbortController();setTimeout(()=>a.abort(),2500);await run('abort',()=>get(['hybrid'],a.signal))}
  await run('get',()=>get(['internal','hybrid']));say('end',1);
})()</script>""" % (CHALLENGE.decode(), CRED.decode())


def kdf(secret, purpose, salt=None, n=64):
    return HKDF(hashes.SHA256(), n, salt, struct.pack("<I", purpose)).derive(secret)


def read_code(text):
    """FIDO:/ + 17 digits per 7 bytes."""
    out, d = b"", text.removeprefix("FIDO:/")
    size = {17: 7, 15: 6, 13: 5, 10: 4, 8: 3, 5: 2, 3: 1}
    for i in range(0, len(d), 17):
        out += int(d[i:i + 17]).to_bytes(8, "little")[: size[len(d[i:i + 17])]]
    return parse_cbor(out)


class Noise:
    """Responder of Noise_KNpsk0_P256_AESGCM_SHA256."""

    def __init__(self, psk, peer):
        self.h = self.ck = b"Noise_KNpsk0_P256_AESGCM_SHA256".ljust(32, b"\0")
        self.k, self.n = b"", 0
        self.mix(b"\x01")
        self.mix(peer)
        self.ck, t, self.k = self.hk(psk, 3)
        self.mix(t)

    def mix(self, d):
        self.h = hashlib.sha256(self.h + d).digest()

    def hk(self, ikm, n):
        t = HKDF(hashes.SHA256(), 32 * n, self.ck, b"").derive(ikm)
        return [t[i:i + 32] for i in range(0, 32 * n, 32)]

    def key(self, ikm):
        (self.ck, self.k), self.n = self.hk(ikm, 2), 0

    def nonce(self):
        self.n += 1
        return struct.pack(">IQ", 0, self.n - 1)

    def open(self, c):
        p = AESGCM(self.k).decrypt(self.nonce(), c, self.h)
        self.mix(c)
        return p

    def seal(self, p):
        c = AESGCM(self.k).encrypt(self.nonce(), p, self.h)
        self.mix(c)
        return c


def phone(ws):
    """One connection: handshake, abilities, request, signature."""
    seen["path"], seen["protocol"] = ws.request.path, ws.subprotocol
    point = lambda b: ec.EllipticCurvePublicKey.from_encoded_point(ec.SECP256R1(), b)
    peer = point(seen["code"][0])
    n = Noise(kdf(seen["secret"], 3, seen["plain"])[:32], peer.public_bytes(serialization.Encoding.X962, serialization.PublicFormat.UncompressedPoint))
    m = ws.recv()
    n.mix(m[:65])
    n.key(m[:65])
    assert n.open(m[65:]) == b""
    mine = ec.generate_private_key(ec.SECP256R1())
    n.mix(raw(mine))
    n.key(raw(mine))
    n.key(mine.exchange(ec.ECDH(), point(m[:65])))
    n.key(mine.exchange(ec.ECDH(), peer))
    ws.send(raw(mine) + n.seal(b""))
    theirs, ours = n.hk(b"", 2)
    count = [0, 0]

    def send(p):
        ws.send(AESGCM(ours).encrypt(struct.pack(">IQ", 0, count[0]), p, None))
        count[0] += 1

    def recv():
        p = AESGCM(theirs).decrypt(struct.pack(">IQ", 0, count[1]), ws.recv(), None)
        count[1] += 1
        assert len(p) % 32 == 0
        return p[: -1 - p[-1]]

    info = encode_cbor({1: ["FIDO_2_0"], 3: bytes(16), 4: {"rk": True, "uv": True}})
    first = encode_cbor({1: info, 3: ["ctap"]})
    pad = 512 - len(first)
    send(first + bytes(pad - 2) + struct.pack("<H", pad - 2))
    m = recv()
    assert m[:2] == b"\x01\x02", m[:2]
    r = seen["request"] = parse_cbor(m[2:])
    auth = hashlib.sha256(r[1].encode()).digest() + b"\x1d" + bytes(4)
    sig = key.sign(auth + r[2], ec.ECDSA(hashes.SHA256()))
    time.sleep(float(os.environ.get("PHONE_WAIT", 0)))
    out = b"\x01\x00" + encode_cbor({1: {"id": CRED, "type": "public-key"}, 2: auth, 3: sig, 4: {"id": USER}})
    extra = 32 - len(out) % 32
    send(out + bytes(extra - 1) + bytes([extra - 1]))
    seen["bye"] = recv()


def scan(nth):
    """Waits for the `nth` code, then advertises for it."""
    f = box / "code"
    for _ in range(nth):
        while not f.exists():
            time.sleep(0.1)
        time.sleep(0.3)
        text = f.read_text()
        f.unlink()
        seen.setdefault("codes", []).append(text)
    code = seen["code"] = read_code(text)
    seen["secret"] = code[1]
    plain = seen["plain"] = b"\0" + os.urandom(10) + b"\x0a\x0b\x0c" + struct.pack("<H", 0)
    k = kdf(code[1], 1)
    c = Cipher(algorithms.AES(k[:32]), modes.ECB()).encryptor()
    sealed = c.update(plain) + c.finalize()
    time.sleep(float(os.environ.get("PHONE_WAIT", 0)))
    (box / "advert").write_text((sealed + hmac.digest(k[32:], sealed, "sha256")[:4]).hex() + "ff\n")


class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        hits.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        self.answer(b"")

    def do_GET(self):
        self.answer(PAGE.encode())

    def answer(self, body):
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def check(ok, what):
    print(("ok    " if ok else "FAIL  ") + what, flush=True)
    if not ok:
        failed.append(what)


relay = serve(phone, "127.0.0.1", 0, subprotocols=["fido.cable"])
threading.Thread(target=relay.serve_forever, daemon=True).start()
(box / "relay").write_text(f"127.0.0.1:{relay.socket.getsockname()[1]}")
web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=web.serve_forever, daemon=True).start()
ORIGIN = f"http://localhost:{web.server_address[1]}"
threading.Thread(target=scan, args=(2,), daemon=True).start()
p = subprocess.Popen([exe, f"{ORIGIN}/?abort"], env={**os.environ, "FERROW_DATA": str(work / "data"), "FERROW_PHONE": str(box), "FERROW_AUTH": "allow", "CI": "1"},
                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    end = time.time() + 60 + 3 * float(os.environ.get("PHONE_WAIT", 0))
    while time.time() < end and not any(h["k"] == "end" for h in hits):
        time.sleep(0.2)
    r = {h["k"]: h["v"] for h in hits}
    check("error" in r.get("usb", {}), "no code for a site that wants a USB key")
    check(r.get("abort") == {"error": "AbortError"}, "the page can give up")
    check(len(set(seen.get("codes", []))) == 2, "every request has its own code")
    code = seen.get("code", {})
    check(len(code) == 6 and code[5] == "ga" and abs(code[3] - time.time()) < 90 and code[4] is False, "the code says what phones expect")
    check(seen.get("protocol") == "fido.cable" and seen.get("path", "") == "/cable/connect/0a0b0c/" + kdf(code[1], 2)[:16].hex(), "the right address on the relay")
    q = seen.get("request", {})
    check(q.get(1) == "localhost" and q.get(3) == [{"id": CRED, "type": "public-key"}] and q.get(5) == {"uv": True}, "the phone is asked for this site and this passkey")
    pub = raw(key)
    cose = encode_cbor({1: 2, 3: -7, -1: 1, -2: pub[1:33], -3: pub[33:]})
    got = r.get("get", {})
    try:
        verify_authentication_response(credential={k: v for k, v in got.items() if k != "at"}, expected_challenge=CHALLENGE, expected_rp_id="localhost", expected_origin=ORIGIN,
                                       credential_public_key=cose, credential_current_sign_count=0, require_user_verification=True)
        ok = True
    except Exception as e:
        ok = print("      ", type(e).__name__, e, got)
    check(ok, "the server library accepts the phone's sign-in")
    check(got.get("at") == "cross-platform" and got.get("response", {}).get("userHandle") == b64(USER), "the page sees another device and the user's id")
    check(seen.get("bye") == b"\0", "the phone is told that it is over")
finally:
    p.terminate()
    p.wait(10)
    relay.shutdown()
    shutil.rmtree(work, ignore_errors=True)
print("FAILED: " + "; ".join(failed) if failed else "all passed")
sys.exit(bool(failed))
