"""Test HTTP server for the download engine (tests/download_it.rs).

usage: dl_server.py <root dir> <port file> <log file> <mode> <bytes per second per connection>
mode: range   = Range + If-Range support, strong ETag
      norange = ignores Range, always 200 with the whole file
      429     = like range, but the first 2 requests get 429 with Retry-After: 1
      stall   = like range, but every connection goes silent after 400 KB and stays open
      crawl   = like range, but the first 4 connections send only 1 KB per second after 400 KB
      outage  = like range, but 1 s after the first request every connection breaks for 45 s
      few     = like range, but only 2 connections are served at a time, the others get no answer
      once    = like norange, but the file is sent once per visit of /page.html, else a redirect to
                /again.html, which does not count as a visit ("oncer": it does)
      page    = every file is answered with a web page
      label   = like norange, but the file is labelled text/html
?cd=1 adds a Content-Disposition with an RFC 5987 file name; ?attach=1 a plain attachment;
/page.html sets a cookie and navigates to /big.bin?attach=1 (manual WebView check).
Every request is logged as one JSON line: t, path, range, if_range, cookie, ua, status.
"""
import json
import os
import socketserver
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlsplit

ROOT, PORT_FILE, LOG_FILE, MODE, RATE = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4], int(sys.argv[5])
LOCK = threading.Lock()
COUNT = [0]
FIRST = [0.0]
VISITS = [0]
WHOLE = ("norange", "once", "oncer", "label")
SLOTS = threading.Semaphore(2)
STALL_AT = 400 * 1024


def broken():
    return MODE == "outage" and 1 <= time.time() - FIRST[0] < 46


def log(entry):
    with LOCK:
        with open(LOG_FILE, "a") as f:
            f.write(json.dumps(entry) + "\n")
            f.flush()


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def do_GET(self):
        if MODE != "few":
            return self.answer()
        with SLOTS:
            self.close_connection = True
            self.answer()

    def answer(self):
        u = urlsplit(self.path)
        rng = self.headers.get("Range")
        ifr = self.headers.get("If-Range")
        entry = {"t": time.time(), "path": u.path, "query": u.query, "range": rng, "if_range": ifr,
                 "cookie": self.headers.get("Cookie"), "ua": self.headers.get("User-Agent")}
        with LOCK:
            COUNT[0] += 1
            n = COUNT[0]
            FIRST[0] = FIRST[0] or time.time()
        if broken():
            self.close_connection = True
            return
        if u.path == "/page.html":
            body = (b"<!doctype html><title>dl test</title><p>Downloading...</p>"
                    b"<a id=a href='/big.bin?attach=1'>file</a>"
                    b"<script>setTimeout(()=>{location.href='/big.bin?attach=1'},800)</script>")
            VISITS[0] = 1
            entry["status"] = 200
            log(entry)
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Set-Cookie", "sess=abc123; Path=/")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if u.path == "/again.html" or MODE == "page":
            VISITS[0] = int(MODE == "oncer")
            body = b"<!DOCTYPE html>\n<html lang=en><title>Click download again</title></html>"
            entry["status"] = 200
            log(entry)
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if MODE in ("once", "oncer"):
            if not VISITS[0]:
                entry["status"] = 302
                log(entry)
                self.send_response(302)
                self.send_header("Location", "../again.html")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            VISITS[0] = 0
        if MODE == "429" and n <= 2:
            entry["status"] = 429
            log(entry)
            self.send_response(429)
            self.send_header("Retry-After", "1")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        path = os.path.join(ROOT, u.path.lstrip("/"))
        if not os.path.isfile(path):
            entry["status"] = 404
            log(entry)
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        size = os.path.getsize(path)
        etag = '"v1-%d"' % size
        start, end, status = 0, size - 1, 200
        if MODE not in WHOLE and rng and rng.startswith("bytes=") and (ifr is None or ifr == etag):
            a, _, b = rng[6:].partition("-")
            start = int(a)
            end = min(int(b), size - 1) if b else size - 1
            if start >= size:
                entry["status"] = 416
                log(entry)
                self.send_response(416)
                self.send_header("Content-Range", "bytes */%d" % size)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            status = 206
        entry["status"] = status
        log(entry)
        self.send_response(status)
        self.send_header("Content-Type", "text/html" if MODE == "label" else "application/octet-stream")
        self.send_header("Content-Length", str(end - start + 1))
        if MODE not in WHOLE:
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("ETag", etag)
        if status == 206:
            self.send_header("Content-Range", "bytes %d-%d/%d" % (start, end, size))
        if "cd=1" in u.query:
            self.send_header("Content-Disposition", "attachment; filename=\"fallback.bin\"; filename*=UTF-8''na%C3%AFve%20file.bin")
        elif "attach=1" in u.query:
            self.send_header("Content-Disposition", "attachment; filename=\"manual-test.bin\"")
        self.end_headers()
        chunk = 16 * 1024
        t0 = time.time()
        sent = 0
        try:
            with open(path, "rb") as f:
                f.seek(start)
                left = end - start + 1
                while left > 0:
                    if broken():
                        self.close_connection = True
                        return
                    if MODE == "stall" and sent >= STALL_AT:
                        time.sleep(600)
                    if MODE == "crawl" and n <= 4 and sent >= STALL_AT:
                        chunk = 1024
                        time.sleep(1)
                    data = f.read(min(chunk, left))
                    if not data:
                        break
                    self.wfile.write(data)
                    left -= len(data)
                    sent += len(data)
                    ahead = sent / RATE - (time.time() - t0)
                    if ahead > 0:
                        time.sleep(ahead)
        except (BrokenPipeError, ConnectionResetError):
            pass


class Server(ThreadingHTTPServer):
    def server_bind(self):
        # HTTPServer.server_bind calls getfqdn(), a reverse DNS lookup that can take many seconds.
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]

    def handle_error(self, request, client_address):
        pass  # clients drop connections on purpose (segment ends, kill test)


srv = Server(("127.0.0.1", 0), H)
srv.daemon_threads = True
with open(PORT_FILE + ".tmp", "w") as f:
    f.write(str(srv.server_address[1]))
os.replace(PORT_FILE + ".tmp", PORT_FILE)
srv.serve_forever()
