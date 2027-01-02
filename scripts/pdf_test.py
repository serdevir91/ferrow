#!/usr/bin/env python3
"""The PDF viewer in the desktop app: files and web PDFs open in it, saving changes the file, nothing is lost by
closing, the address and the session keep the document's own address.

  uv run --with pypdf --with reportlab scripts/pdf_test.py <ferrow binary>

Everything is local and in a temp FERROW_DATA folder (then no dialog opens: "save as" goes to FERROW_SAVE, questions
are answered with No, or Yes with FERROW_CONFIRM). Exit 0 = all passed.
"""
import http.server
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from pypdf import PdfReader
from reportlab.pdfgen import canvas

EXE = str(Path(sys.argv[1]).resolve())
tmp = Path(tempfile.mkdtemp(prefix="ferrow-pdf-")).resolve()
failed = []


def made(name, pages=3):
    b = io.BytesIO()
    c = canvas.Canvas(b, pagesize=(595, 842))
    for i in range(1, pages + 1):
        c.setFont("Helvetica", 24)
        c.drawString(60, 760, f"{name} {i}")
        c.showPage()
    c.save()
    return b.getvalue()


def read(data):
    r = PdfReader(io.BytesIO(data))
    return [(p.extract_text().strip(), p.rotation) for p in r.pages], [str(a.get_object()["/Subtype"]) for p in r.pages for a in p.get("/Annots") or []]


WEB = made("Web")
STRICT = True


class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/paper.pdf":
            ok = not STRICT or "pass=1" in (self.headers.get("Cookie") or "")
            self.send_response(200 if ok else 403)
            self.send_header("Content-Type", "application/pdf")
            body = WEB if ok else b""
        else:
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Set-Cookie", "pass=1; HttpOnly")
            body = b"<!doctype html><title>start</title><a id=l href=/paper.pdf>paper</a>"
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
BASE = f"http://127.0.0.1:{srv.server_address[1]}"


def check(ok, what, got=""):
    print(("ok    " if ok else "FAIL  ") + what + ("" if ok else f": {got}"), flush=True)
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
    def __init__(self, data, *args, **env):
        self.data = data
        data.mkdir(exist_ok=True)
        self.p = subprocess.Popen([EXE, *args], env={**os.environ, "FERROW_DATA": str(data), "FERROW_UI_TEST": "1", "CI": "1", **env}, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def ui(self, *lines):
        f = self.data / "ui-test"
        wait(lambda: not f.exists())
        f.with_suffix(".tmp").write_text("\n".join(lines), encoding="utf-8")
        f.with_suffix(".tmp").rename(f)
        wait(lambda: not f.exists())

    def get(self, js, where="tab"):
        out = self.data / "ui-out"
        out.unlink(missing_ok=True)
        self.ui(f"get {where} {js}".replace("\n", ""))
        wait(out.exists, 4)
        time.sleep(0.05)
        try:
            return json.loads(out.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None

    def state(self):
        return self.get("window.ferrowPdf?ferrowPdf.state():null") or {}

    def ready(self, pages):
        return wait(lambda: (s := self.state()).get("pages") == pages and not s["busy"] and s, 25)

    def run(self, js):
        """Runs an async expression in the page and waits for its end."""
        self.ui("ui {}")
        self.get(f"(window.__r=0,(async()=>{{{js}}})().then(()=>window.__r=1,e=>window.__r=String(e)),1)")
        return wait(lambda: self.get("window.__r"), 25)

    def address(self):
        return self.get("(document.getElementById('addr')||document.querySelector('input')).value", "bar")

    def session(self):
        try:
            return json.loads((self.data / "session.json").read_text(encoding="utf-8"))["tabs"]
        except (OSError, ValueError):
            return []

    def kill(self):
        self.p.kill()
        self.p.wait()


DRAW = """
Element.prototype.setPointerCapture=()=>{};
const v=ferrowPdf.viewer;v.annotationEditorMode={mode:15};await new Promise(r=>setTimeout(r,800));
const l=document.querySelector('.page[data-page-number="1"] .annotationEditorLayer'),b=l.getBoundingClientRect();
const e=(t,x,y)=>l.dispatchEvent(new PointerEvent(t,{bubbles:true,cancelable:true,composed:true,clientX:b.x+x,clientY:b.y+y,button:0,buttons:1,pointerId:1,pointerType:'mouse',isPrimary:true}));
e('pointerdown',100,150);for(let i=1;i<12;i++)e('pointermove',100+i*10,150+(i%3)*10);e('pointerup',220,150);await new Promise(r=>setTimeout(r,500));
"""

one = tmp / "Übung 1.pdf"
one.write_bytes(made("File"))
f = Ferrow(tmp / "a", str(one), FERROW_SAVE=str(tmp / "copy.pdf"))
try:
    s = f.ready(3)
    check(s and s["worker"], "a file opens in the viewer, pdf.js has its worker", f.state())
    check(f.get("document.title") == "Übung 1.pdf", "the tab has the file's name", f.get("document.title"))
    check((f.address() or "").startswith("file:///") and (f.address() or "").endswith("1.pdf"), "the address bar shows the file", f.address())
    check(wait(lambda: any(t.startswith("file:///") for t in f.session())), "the session keeps the file's address", f.session())
    check(f.get("(()=>{localStorage.setItem('t','1');return localStorage.getItem('t')})()") == "1", "signatures and places can be kept")
    r = f.run(DRAW)
    check(f.state().get("changed"), "drawing changes the document", (r, f.state()))
    f.ui("key w")
    time.sleep(1)
    check(f.state().get("changed"), "a tab with changes does not close without a yes", f.state())
    before = one.read_bytes()
    f.run("await ferrowPdf.turn([1],90)")
    check(one.read_bytes() == before, "nothing is written before saving")
    r = f.run("await ferrowPdf.save()")
    got = read(one.read_bytes())
    check(got == ([("File 1", 0), ("File 2", 90), ("File 3", 0)], ["/Ink"]), "saving writes the drawing and the turned page into the file", (r, got, f.get("document.getElementById('toast').textContent")))
    check(not f.state().get("changed"), "saved means no more changes", f.state())
    check([p.name for p in tmp.iterdir() if ".tmp" in p.name] == [], "no left-over files")

    # Another program changes the file: no silent overwriting.
    f.run("await ferrowPdf.turn([0],90)")
    one.write_bytes(made("Newer", 1))
    f.run("await ferrowPdf.save()")
    check(read(one.read_bytes())[0][0][0] == "Newer 1" and f.state().get("changed"), "a newer file on the disk is not overwritten without a yes", f.state())
    f.run("document.getElementById('more').click();[...document.querySelectorAll('#menu button')].find(b=>b.textContent.startsWith('Save as')).click();await new Promise(r=>setTimeout(r,1500))")
    check((tmp / "copy.pdf").exists() and read((tmp / "copy.pdf").read_bytes())[0][0] == ("File 1", 90), "save as writes the other file")
    check(wait(lambda: (f.address() or "").endswith("copy.pdf")), "the tab then belongs to that file", f.address())
    f.ui("key r")
    check(f.ready(3), "reload opens it again", f.state())

    # A web PDF behind a cookie.
    f.ui("key t")
    f.ui("ui " + json.dumps({"t": "nav", "url": BASE + "/start"}))
    wait(lambda: f.get("document.title") == "start")
    f.get("document.getElementById('l').click()")
    check(f.ready(3), "a web PDF opens in the viewer, with the site's cookies", (f.get("location.href"), f.get("document.contentType")))
    check(f.address() == BASE + "/paper.pdf", "the address bar shows the website's address", f.address())
    check(wait(lambda: BASE + "/paper.pdf" in f.session()), "and so does the session", f.session())
    f.ui("key back")
    check(wait(lambda: f.get("document.title") == "start"), "back leads to the page before", (f.get("location.href")))
    f.ui("key fwd")
    check(f.ready(3), "forward shows the PDF again", f.get("location.href"))
    f.run("await ferrowPdf.turn([0],90)")
    f.ui("key back")
    time.sleep(1.5)
    check(f.state().get("changed"), "back asks before changes are lost", f.state())
    # Letters that plain pdf.js leaves out for other programs: the page's worker finds the font on this system too.
    b = io.BytesIO()
    c = canvas.Canvas(b, pagesize=(400, 300))
    c.drawString(20, 260, "Form")
    c.acroForm.textfield(name="who", x=20, y=200, width=200, height=24, fontSize=12)
    c.save()
    form = tmp / "form.pdf"
    form.write_bytes(b.getvalue())
    f.ui("key t")
    f.ui("ui " + json.dumps({"t": "nav", "url": form.as_uri()}))
    f.ready(1)
    r = f.run("const i=document.querySelector('input[name=who]');i.focus();i.value='Işık ğ ₺';i.dispatchEvent(new Event('input',{bubbles:true}));i.blur();await ferrowPdf.save()")
    w = PdfReader(io.BytesIO(form.read_bytes())).pages[0]["/Annots"][0].get_object()
    fonts = [x.get_object()["/BaseFont"] for x in w["/AP"]["/N"]["/Resources"]["/Font"].values()] if "/AP" in w else []
    check(w.get("/V") == "Işık ğ ₺" and "/FERROW+FerrowSans" in fonts, "Turkish letters are saved with their font", (r, w.get("/V"), fonts))
    f.ui("key w")
    time.sleep(1)
finally:
    f.kill()

STRICT = False  # a cookie for the visit only is gone after the restart
f = Ferrow(tmp / "a", FERROW_CONFIRM="1")
try:
    check(f.ready(3), "the web PDF is back after a kill", f.get("location.href"))
    f.run("await ferrowPdf.turn([0],90)")
    f.ui("key w")
    check(wait(lambda: not f.state().get("changed") and (f.address() or "").endswith("copy.pdf")), "with a yes the tab closes", f.address())
    f.ui("settings")
    wait(lambda: f.get("!!document.querySelector('[data-key=pdfViewer] .on')", "settings"))
    f.ui("settings-js document.querySelector('[data-key=pdfViewer] [data-v=false]').click()")
    check(wait(lambda: '"pdf_viewer":false' in re.sub(r"\s", "", (p := tmp / "a/ui.json").exists() and p.read_text(encoding="utf-8") or "")), "the viewer can be turned off")
    f.ui("ui " + json.dumps({"t": "nav", "url": BASE + "/start"}))
    wait(lambda: f.get("document.title") == "start")
    f.ui("ui " + json.dumps({"t": "nav", "url": BASE + "/paper.pdf"}))
    time.sleep(3)
    check(f.get("location.href") == BASE + "/paper.pdf", "then the engine shows PDFs", f.get("location.href"))
finally:
    f.kill()
print("FAILED: " + "; ".join(failed) if failed else "all passed")
sys.exit(bool(failed))
