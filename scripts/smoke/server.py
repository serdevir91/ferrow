"""Tiny server for the Mac smoke test page: serves scripts/smoke/index.html at / and JavaScript at
/ok.js and /ads (any query). Usage: python3 server.py <port>"""
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

PORT = int(sys.argv[1])
PAGE = (Path(__file__).parent / "index.html").read_text().replace("__PORT__", str(PORT)).encode()
JS = {"/ok.js": b"window.__ferrowProbe.ok = 1;", "/ads": b"window.__ferrowProbe.ad = 1;"}


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        path = self.path.split("?")[0]
        body, ctype = (PAGE, "text/html; charset=utf-8") if path == "/" else (JS.get(path), "text/javascript")
        if body is None:
            self.send_response(404); self.end_headers(); return
        self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        sys.stderr.write("%s\n" % (a[0] % a[1:]))


ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
