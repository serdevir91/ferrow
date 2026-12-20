"""Fake Google OAuth token endpoint + Drive v3 for the sync transport test (tests/drive_it.rs).

usage: drive_server.py <port file> <log file>
Paths: POST /token (authorization_code: code "good-code"; refresh_token: "rt-1"),
GET/POST /drive/v3/files, GET /drive/v3/files/<id>?alt=media, POST /upload/drive/v3/files?uploadType=multipart,
PATCH /upload/drive/v3/files/<id>?uploadType=media (also POST with X-HTTP-Method-Override: PATCH),
DELETE /drive/v3/files/<id> (a folder with its files; 204),
GET /auth (consent stand-in: 302 to redirect_uri with code "good-code", or error=access_denied with deny=1),
GET /userinfo (Bearer; picture), GET /photo.png (no auth; a small PNG), GET /photo.svg (refused by Ferrow),
POST /_expire (revokes all access tokens -> 401), POST /_photo?mode=idtoken|userinfo|none|svg (where the
account photo comes from; default idtoken).
Lists return at most 2 files per page (exercises nextPageToken). Every request is logged as one
JSON line: method, path, query, auth, content_type, form (token), meta (multipart metadata), size.
"""
import base64
import hashlib
import json
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, quote, urlsplit

PORT_FILE, LOG_FILE = sys.argv[1], sys.argv[2]
LOCK = threading.Lock()
FILES = {}          # id -> dict(id, name, mimeType, parents, createdTime, modifiedTime, content)
TOKENS = set()      # valid access tokens
COUNTER = [0]
PAGE = 2
PHOTO = ["idtoken"]


def png(size=64):
    """Opaque test photo: a sunset gradient, so it is easy to see in a screenshot."""
    import struct
    import zlib
    rows = b"".join(b"\0" + b"".join(bytes((255 - y * 120 // size, 120 + x * 80 // size, 60 + y * 180 // size)) for x in range(size)) for y in range(size))
    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def nid(prefix):
    COUNTER[0] += 1
    return f"{prefix}{COUNTER[0]}"


def log(entry):
    with open(LOG_FILE, "a") as f:
        f.write(json.dumps(entry) + "\n")


def meta(f):
    m = {"id": f["id"], "name": f["name"], "modifiedTime": f["modifiedTime"]}
    if f["mimeType"] != "application/vnd.google-apps.folder":
        m["md5Checksum"] = hashlib.md5(f["content"]).hexdigest()
        m["size"] = str(len(f["content"]))
    return m


def stamp():
    COUNTER[0] += 1
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime()) + f".{COUNTER[0]:03d}Z"


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def reply(self, status, obj=None, raw=None):
        body = b"" if status == 204 else raw if raw is not None else json.dumps(obj if obj is not None else {}).encode()
        self.send_response(status)
        if status == 302:
            self.send_header("Location", obj["location"])
        self.send_header("Content-Type", "application/octet-stream" if raw is not None else "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def handle_any(self, method):
        u = urlsplit(self.path)
        q = {k: v[0] for k, v in parse_qs(u.query, keep_blank_values=True).items()}
        n = int(self.headers.get("Content-Length") or 0)
        data = self.rfile.read(n) if n else b""
        auth = self.headers.get("Authorization")
        ct = self.headers.get("Content-Type") or ""
        entry = {"method": method, "path": u.path, "query": q, "auth": auth, "content_type": ct, "size": len(data)}
        with LOCK:
            try:
                status, obj, raw = self.route(method, u.path, q, data, auth, ct, entry)
            except Exception as e:  # noqa
                status, obj, raw = 500, {"error": repr(e)}, None
            entry["status"] = status
            log(entry)
        self.reply(status, obj, raw)

    def route(self, method, path, q, data, auth, ct, entry):
        if path == "/_expire" and method == "POST":
            TOKENS.clear()
            return 200, {}, None
        if path == "/_photo" and method == "POST":
            PHOTO[0] = q.get("mode", "idtoken")
            return 200, {}, None
        if path == "/photo.png" and method == "GET":
            return 200, None, png()
        if path == "/photo.svg" and method == "GET":
            return 200, None, b"<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'/>"
        if path == "/auth" and method == "GET":
            # Consent page stand-in: approves at once (code "good-code"), or refuses with ?deny=1.
            sep = "&" if "?" in q.get("redirect_uri", "") else "?"
            st = quote(q.get("state", ""), safe="")
            loc = q.get("redirect_uri", "") + sep + ("error=access_denied" if q.get("deny") else "code=good-code") + "&state=" + st
            return 302, {"location": loc}, None
        if path == "/token" and method == "POST":
            form = {k: v[0] for k, v in parse_qs(data.decode()).items()}
            entry["form"] = form
            gt = form.get("grant_type")
            if gt == "authorization_code":
                if form.get("code") != "good-code" or len(form.get("code_verifier", "")) < 43 or not form.get("redirect_uri"):
                    return 400, {"error": "invalid_grant", "error_description": "Bad code"}, None
                at = nid("at-")
                TOKENS.add(at)
                claims = {"email": "user@example.com"}
                base = "http://" + (self.headers.get("Host") or "127.0.0.1")
                if PHOTO[0] in ("idtoken", "svg"):
                    claims["picture"] = base + ("/photo.svg" if PHOTO[0] == "svg" else "/photo.png")
                payload = base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")
                return 200, {"access_token": at, "refresh_token": "rt-1", "expires_in": 3599,
                             "id_token": f"e30.{payload}.sig", "token_type": "Bearer"}, None
            if gt == "refresh_token":
                if form.get("refresh_token") != "rt-1":
                    return 400, {"error": "invalid_grant", "error_description": "Token has been expired or revoked."}, None
                at = nid("at-")
                TOKENS.add(at)
                return 200, {"access_token": at, "expires_in": 3599, "token_type": "Bearer"}, None
            return 400, {"error": "unsupported_grant_type"}, None
        if not auth or not auth.startswith("Bearer ") or auth[7:] not in TOKENS:
            return 401, {"error": {"code": 401, "message": "Invalid Credentials"}}, None

        if path in ("/userinfo", "/oauth2/v3/userinfo") and method == "GET":
            out = {"sub": "1", "email": "user@example.com"}
            if PHOTO[0] != "none":
                out["picture"] = "http://" + (self.headers.get("Host") or "127.0.0.1") + "/photo.png"
            return 200, out, None
        if path == "/drive/v3/files" and method == "GET":
            qs = q.get("q", "")
            m1 = re.fullmatch(r"mimeType='([^']+)' and name='((?:[^'\\]|\\.)*)' and trashed=false", qs)
            m2 = re.fullmatch(r"'([^']+)' in parents and trashed=false", qs)
            if m1:
                sel = [f for f in FILES.values() if f["mimeType"] == m1.group(1) and f["name"] == m1.group(2).replace("\\'", "'")]
            elif m2:
                sel = [f for f in FILES.values() if m2.group(1) in f["parents"]]
            else:
                return 400, {"error": {"message": "bad q " + qs}}, None
            if q.get("orderBy") == "createdTime":
                sel.sort(key=lambda f: f["createdTime"])
            start = int(q.get("pageToken") or 0)
            page = sel[start:start + min(PAGE, int(q.get("pageSize", 100)))]
            out = {"files": [meta(f) for f in page]}
            if start + PAGE < len(sel):
                out["nextPageToken"] = str(start + PAGE)
            return 200, out, None
        if path == "/drive/v3/files" and method == "POST":
            m = json.loads(data)
            entry["meta"] = m
            t = stamp()
            f = {"id": nid("fold-"), "name": m["name"], "mimeType": m.get("mimeType", ""), "parents": m.get("parents", ["root"]),
                 "createdTime": t, "modifiedTime": t, "content": b""}
            FILES[f["id"]] = f
            return 200, {"id": f["id"]}, None
        mm = re.fullmatch(r"/drive/v3/files/([^/]+)", path)
        if mm and method == "DELETE":
            fid = mm.group(1)
            if fid not in FILES:
                return 404, {"error": "not found"}, None
            for k in [k for k, f in FILES.items() if k == fid or fid in f["parents"]]:
                del FILES[k]
            return 204, None, None
        if mm and method == "GET" and q.get("alt") == "media":
            f = FILES.get(mm.group(1))
            return (404, {"error": "not found"}, None) if f is None else (200, None, f["content"])
        if path == "/upload/drive/v3/files" and method == "POST" and q.get("uploadType") == "multipart":
            b = re.search(r"boundary=([^;]+)", ct).group(1).encode()
            parts = [p for p in data.split(b"--" + b) if p not in (b"", b"--\r\n", b"--")]
            head, _, mbody = parts[0].partition(b"\r\n\r\n")
            m = json.loads(mbody.strip())
            entry["meta"] = m
            phead, _, content = parts[1].partition(b"\r\n\r\n")
            content = content[:-2] if content.endswith(b"\r\n") else content
            t = stamp()
            f = {"id": nid("file-"), "name": m["name"], "mimeType": m.get("mimeType", ""), "parents": m.get("parents", []),
                 "createdTime": t, "modifiedTime": t, "content": content}
            FILES[f["id"]] = f
            return 200, meta(f), None
        mm = re.fullmatch(r"/upload/drive/v3/files/([^/]+)", path)
        if mm and method == "PATCH" and q.get("uploadType") == "media":
            f = FILES.get(mm.group(1))
            if f is None:
                return 404, {"error": "not found"}, None
            f["content"] = data
            f["modifiedTime"] = stamp()
            return 200, meta(f), None
        return 404, {"error": "no route " + method + " " + path}, None

    def do_GET(self):
        self.handle_any("GET")

    def do_POST(self):
        self.handle_any(self.headers.get("X-HTTP-Method-Override") or "POST")

    def do_PATCH(self):
        self.handle_any("PATCH")

    def do_DELETE(self):
        self.handle_any("DELETE")


srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
with open(PORT_FILE + ".tmp", "w") as f:
    f.write(str(srv.server_address[1]))
import os  # noqa: E402
os.replace(PORT_FILE + ".tmp", PORT_FILE)
srv.serve_forever()
