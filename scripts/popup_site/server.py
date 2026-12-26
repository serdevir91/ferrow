#!/usr/bin/env python3
"""Pop-up and redirect tricks of ad networks, as local pages (Android check of the pop-up guard).

  python3 scripts/popup_site/server.py [port]     then: adb reverse tcp:8099 tcp:8099
  open http://tube.localhost:8099/ in Ferrow; every page request is printed as "<host><path>".

`*.localhost` always means this device in Chromium, and two such names are two different sites, so nothing leaves the
machine. `ad.localhost` plays the ad network: a line "ad.localhost..." without "blocked" means an ad was loaded.
"""
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 8099
AD, seen = f"http://ad.localhost:{PORT}/", {}

CASES = [  # id, label, html
    ("moved", "1 Link to a site that moved (server)", f'<a href="http://old.localhost:{PORT}/">{{}}</a>'),
    ("movedjs", "2 Link to a site that moved (script)", f'<a href="http://oldjs.localhost:{PORT}/">{{}}</a>'),
    ("hijack", "3 First tap goes to an ad", '<a href="/video/3" onclick="if(!this.n){{this.n=1;event.preventDefault();location=AD+\'3\'}}">{}</a>'),
    ("under", "4 Link in a new tab, ad behind it", '<a href="/video/4" onclick="event.preventDefault();window.open(this.href);location=AD+\'4\'">{}</a>'),
    ("sameout", "5 Pop-up through the own site", '<button onclick="window.open(\'/pop\')">{}</button>'),
    ("late", "6 Empty pop-up, ad 3 s later", '<button onclick="var w=window.open(\'about:blank\');setTimeout(function(){{w.location=AD+\'6\'}},3000)">{}</button>'),
    ("button", "7 Button opens an ad", '<button onclick="window.open(AD+\'7\')">{}</button>'),
    ("listed", "8 Pop-up on a filter list", '<button onclick="window.open(\'https://dexpredict.com/x\')">{}</button>'),
    ("traded", "9 Own link sold once", '<a href="/trade/9">{}</a>'),
    ("leave", "10 Honest way out", f'<a href="/leave?u=http://other.localhost:{PORT}/10">{{}}</a>'),
    ("blank", "11 Honest link in a new tab", f'<a target="_blank" href="http://old.localhost:{PORT}/11">{{}}</a>'),
    ("overlay", "12 Clear ad link over the page", '<a href="/video/12">{}</a><button onclick="cover()">cover</button>'),
]

HEAD = '<!doctype html><meta name=viewport content="width=device-width"><style>body{font:18px sans-serif;margin:8px}p{margin:0 0 6px}a,button{display:inline-block;padding:9px;font:inherit}</style>'


def index():
    rows = "".join(f"<p id={i}>{h.format(label)}</p>" for i, label, h in CASES)
    return HEAD + f"<title>tube</title><script>var AD='{AD}';function cover(){{var a=document.createElement('a');a.href=AD+'12';a.target='_blank';a.style.cssText='position:fixed;inset:0;z-index:9';document.body.append(a)}}</script>{rows}" + \
        f"<iframe id=f13 style='width:100%;height:60px;border:0'></iframe><script>var d=f13.contentDocument;d.open();d.write('<button style=\"font:18px sans-serif\" onclick=\"window.open(\\'{AD}13\\')\">13 Button in a written frame</button>');d.close()</script>"


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        host, path = self.headers["Host"].split(":")[0], self.path
        if path == "/favicon.ico":
            return self.send(404, "")
        print(f"{host}{path}", flush=True)
        n = seen[host + path] = seen.get(host + path, 0) + 1
        if path == "/reset":
            seen.clear()
        if host == "old.localhost" or host == "tube.localhost" and (path == "/pop" or (path.startswith("/trade") and n == 1) or path.startswith("/leave?u=")):
            to = f"http://new.localhost:{PORT}{path}" if host == "old.localhost" else path.split("u=", 1)[1] if path.startswith("/leave") else AD + path[1:]
            return self.send(302, "", to)
        if host == "oldjs.localhost":
            return self.send(200, f"{HEAD}<script>setTimeout(function(){{location='http://new.localhost:{PORT}/js'}},300)</script>")
        self.send(200, index() if host == "tube.localhost" and path in ("/", "/reset") else f"{HEAD}<title>{host}</title><h2>{host}{path}</h2><p><a href='/'>home</a>")

    def send(self, code, body, to=None):
        b = body.encode()
        self.send_response(code)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(b)))
        if to:
            self.send_header("Location", to)
        self.end_headers()
        self.wfile.write(b)

    def log_message(self, *a):
        pass


ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
