"""Interaction test of the PDF viewer (android/app/src/main/assets/pdf) without the app.

Serves it at http://ferrow.pdf/ (its address on Windows, not a secure context) with the security policy of
desktop/src/pdf.rs to headless Chromium, works on a made-up document, saves, and reads the saved bytes with another
PDF library.  uv run --with playwright --with pypdf --with reportlab scripts/pdf_page_test.py [screenshot folder]
"""
import base64
import io
import json
import pathlib
import re
import sys

from playwright.sync_api import sync_playwright
from pypdf import PdfReader
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen import canvas

ROOT = pathlib.Path(__file__).resolve().parent.parent
VIEWER = ROOT / "android/app/src/main/assets/pdf"
RS = (ROOT / "desktop/src/pdf.rs").read_text()
CSP = re.search(r'"(default-src [^"]+)"', RS).group(1).replace("{nonce}", "abc").replace("{OWN}", "http://ferrow.pdf")
BASE = "http://ferrow.pdf/" + "0" * 32
MIME = {"html": "text/html; charset=utf-8", "js": "text/javascript", "mjs": "text/javascript", "css": "text/css", "wasm": "application/wasm", "svg": "image/svg+xml"}


def fixture(pages=6, password=None):
    b = io.BytesIO()
    c = canvas.Canvas(b, pagesize=(595, 842), encrypt=password)
    c.setTitle("Test document")
    for i in range(1, pages + 1):
        c.bookmarkPage(f"p{i}")
        c.addOutlineEntry(f"Chapter {i}", f"p{i}")
        c.setFont("Helvetica-Bold", 28)
        c.drawString(60, 760, f"Page number {i}")
        c.setFont("Helvetica", 12)
        for n in range(20):
            c.drawString(60, 700 - n * 20, f"Line {n} of page {i}: the quick brown fox jumps over the lazy dog.")
        if i == 1:
            c.acroForm.textfield(name="who", x=60, y=200, width=200, height=24, value="")
            c.linkURL("https://example.com/", (60, 150, 200, 170))
            c.drawString(60, 155, "A link to example.com")
        c.showPage()
    c.save()
    return b.getvalue()


def texts(data):
    return [(re.search(r"Page number (\d+)", p.extract_text() or "") or [0, "-"])[1] for p in PdfReader(io.BytesIO(data)).pages]


def kinds(data):
    return sorted(str(a.get_object()["/Subtype"]) for p in PdfReader(io.BytesIO(data)).pages for a in p.get("/Annots") or [])


def until(pg, js, arg=None, timeout=15000):
    """wait_for_function without eval, which the page's security policy forbids."""
    for _ in range(timeout // 50):
        if pg.evaluate(js, arg):
            return
        pg.wait_for_timeout(50)
    raise AssertionError(f"never true: {js}  errors: {pg.errors[-3:]}")


def main():
    shots = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else None
    if shots:
        shots.mkdir(parents=True, exist_ok=True)
    with sync_playwright() as p:
        browser = p.chromium.launch()

        def open_page(data, size=(1280, 820), scheme="dark", android=False, **ctx):
            c = browser.new_context(viewport={"width": size[0], "height": size[1]}, color_scheme=scheme, **ctx)
            pg = c.new_page()
            pg.sent, pg.saved, pg.errors, pg.data, pg.stash = [], [], [], data, None

            def ipc(body):
                m = json.loads(body)
                pg.sent.append((m["k"], m["data"]))
                if m["k"] in ("save", "saveAs", "export"):
                    pg.saved.append(pg.stash)
                    return json.dumps({"ok": True, "name": "test.pdf", "where": ""})

            def bridge(b64, how):
                """What PdfActivity does with the document it is given."""
                pg.stash = base64.b64decode(b64)
                return ipc(json.dumps({"k": how, "data": None}))

            def serve(route):
                path = route.request.url.split("ferrow.pdf", 1)[1].split("?")[0]
                if path.startswith("/a/") and path != "/a/doc":
                    f = VIEWER / path[3:]
                    return route.fulfill(body=f.read_bytes(), content_type=MIME.get(f.suffix[1:], "application/octet-stream")) if f.is_file() else route.fulfill(status=404)
                if path.endswith("/doc") or path == "/a/doc":
                    return route.fulfill(body=pg.data, content_type="application/pdf")
                if path.endswith("/stash"):
                    pg.stash = route.request.post_data_buffer
                    return route.fulfill(status=204)
                html = (VIEWER / "viewer.html").read_text().replace('href="pdfjs/', 'href="/a/pdfjs/').replace('href="viewer.css"', 'href="/a/viewer.css"').replace('src="viewer.js"', 'src="/a/viewer.js"')
                html = html.replace("</head>", "<script nonce=abc>window.FERROW_PDF={name:'test.pdf',file:true};window.ipc={postMessage:b=>window.__ipc(b).then(r=>r&&ferrowPdfDone(JSON.parse(r)))}</script></head>")
                route.fulfill(body=html, content_type="text/html; charset=utf-8", headers={"Content-Security-Policy": CSP})

            pg.expose_function("__ipc", ipc)
            pg.route("http://ferrow.pdf/**", serve)
            pg.on("pageerror", lambda e: pg.errors.append(str(e)))
            pg.on("console", lambda m: pg.errors.append(m.text) if m.type in ("error", "warning") and '"Helv"' not in m.text else None)
            if android:
                pg.expose_function("__bridge", bridge)
                pg.add_init_script("""let parts = [];
                    window.FerrowPdf = { begin() { parts = []; }, part(b) { parts.push(atob(b)); }, canDownload: () => false,
                      print() { __bridge(btoa(parts.join("")), "print"); },
                      save(how) { __bridge(btoa(parts.join("")), how).then(r => ferrowPdfDone(JSON.parse(r))); } };""")
            pg.goto("http://ferrow.pdf/a/viewer.html?name=test.pdf&file=1&light=0" if android else f"{BASE}/v/test.pdf")
            return pg

        def ready(pg, pages):
            until(pg, "n => window.ferrowPdf && ferrowPdf.state().pages === n && !ferrowPdf.state().busy && document.querySelector('.textLayer span')", arg=pages, timeout=15000)

        def shot(pg, name):
            if shots:
                pg.wait_for_timeout(400)
                pg.screenshot(path=str(shots / f"{name}.png"))

        def save(pg):
            n = len(pg.saved)
            pg.keyboard.press("ControlOrMeta+s")
            until(pg, "() => !ferrowPdf.state().busy && !ferrowPdf.state().changed", timeout=15000)
            assert len(pg.saved) == n + 1, "nothing was saved"
            return pg.saved[-1]

        def marks(pg, android=False):
            # A form field, a text, a highlight, a line and a typed signature.
            pg.locator("input[name='who']").fill("Ada Işık")
            pg.locator("input[name='who']").blur()
            until(pg, "ferrowPdf.state().changed")
            pg.evaluate("ferrowPdf.viewer.container.scrollTop = 0")
            pg.wait_for_timeout(300)
            page1 = pg.locator(".page[data-page-number='1']").bounding_box()
            x, y = page1["x"], max(page1["y"], 60)
            pg.click("#tools button[title='Add text']")
            until(pg, "ferrowPdf.state().mode === 3")
            shot(pg, "3_text_tool")
            pg.mouse.click(x + 380, y + 90)
            pg.keyboard.type("Hello from Ferrow: Şğıİ ₺")
            pg.keyboard.press("Escape")
            pg.click("#tools button[title='Draw']")
            until(pg, "ferrowPdf.state().mode === 15")
            pg.mouse.move(x + 380, y + 150)
            pg.mouse.down()
            for i in range(12):
                pg.mouse.move(x + 380 + i * 10, y + 150 + (i % 3) * 12)
            pg.mouse.up()
            pg.wait_for_timeout(200)
            assert not pg.locator("#save").is_disabled() and not pg.locator("#undo").is_disabled()
            pg.click("#tools button[title='Highlight']")
            until(pg, "ferrowPdf.state().mode === 9")
            line = pg.locator(".page[data-page-number='1'] .textLayer span", has_text="Line 2 of").bounding_box()
            pg.mouse.move(line["x"] + 2, line["y"] + line["height"] / 2)
            pg.mouse.down()
            pg.mouse.move(line["x"] + 180, line["y"] + line["height"] / 2, steps=6)
            pg.mouse.up()
            shot(pg, "4_marks")
            pg.click("#tools button[title='Add a signature']")
            pg.wait_for_selector("#dlg[open]")
            pg.click("#dlg .seg button:has-text('Type')")
            pg.fill("#dlg .pad input", "Ada Lovelace")
            shot(pg, "5_signature")
            pg.click("#dlg button:has-text('Add')")
            until(pg, "!document.getElementById('dlg').open")
            pg.wait_for_selector(".signatureEditor")
            shot(pg, "6_signed")
            out = save(pg)
            got = kinds(out)
            assert {"/FreeText", "/Ink", "/Highlight", "/Stamp"} <= set(got), (got, pg.errors, pg.locator(".highlightEditor").count(), android)
            assert PdfReader(io.BytesIO(out)).get_fields()["who"]["/V"] == "Ada Işık"
            assert texts(out) == list("123456")
            # Turkish letters keep their look in every program: text and form field carry the font.
            notes = [a.get_object() for a in PdfReader(io.BytesIO(out)).pages[0]["/Annots"]]
            fonts = {str(n["/Subtype"]): [f.get_object()["/BaseFont"] for f in n["/AP"]["/N"]["/Resources"]["/Font"].values()] for n in notes if n["/Subtype"] in ("/FreeText", "/Widget")}
            assert all("/FERROW+FerrowSans" in f for f in fonts.values()) and len(fonts) == 2, fonts
            # A mark that is saved already: moved, then deleted, counts as a change each time.
            pg.evaluate("ferrowPdf.viewer.container.scrollTop = 0")
            pg.click("#tools button[title='Add text']")
            until(pg, "ferrowPdf.state().mode === 3")
            assert not pg.evaluate("ferrowPdf.state().changed")
            pg.locator(".freeTextEditor").click()
            pg.keyboard.press("ArrowDown")
            until(pg, "ferrowPdf.state().changed")
            save(pg)
            pg.click("#tools button[title='Add text']")
            until(pg, "ferrowPdf.state().mode === 3")
            pg.locator(".freeTextEditor").click()
            pg.keyboard.press("Delete")
            until(pg, "ferrowPdf.state().changed")
            pg.keyboard.press("ControlOrMeta+z")
            until(pg, "document.querySelectorAll('.freeTextEditor').length === 1")
            pg.click("#tools button[title='Add text']")
            save(pg)

        pg = open_page(fixture())
        ready(pg, 6)
        assert pg.evaluate("ferrowPdf.state().worker"), "pdf.js runs without its worker"
        assert pg.evaluate("isSecureContext") is False
        assert pg.locator("#save").is_disabled()
        shot(pg, "1_open")

        # Side panel: pages and contents.
        if pg.locator("#panel").is_hidden():
            pg.click("#side")
        until(pg, "document.querySelectorAll('#thumbs canvas').length >= 4")
        pg.click("#toutline")
        pg.click("#outline button:has-text('Chapter 4')")
        until(pg, "ferrowPdf.viewer.currentPageNumber === 4")
        pg.click("#tpages")
        pg.click(".th[data-n='1']")
        until(pg, "ferrowPdf.viewer.currentPageNumber === 1")

        # Search.
        pg.keyboard.press("ControlOrMeta+f")
        pg.fill("#q", "page 3")
        until(pg, "/\\/ 20/.test(document.getElementById('count').textContent)")
        shot(pg, "2_find")
        pg.keyboard.press("Escape")
        assert pg.locator("#findbar").is_hidden()
        pg.evaluate("ferrowPdf.viewer.currentPageNumber = 1")
        pg.wait_for_timeout(300)

        marks(pg)

        # The signature is offered again; cancelling leaves nothing behind.
        pg.click("#tools button[title='Add a signature']")
        pg.wait_for_selector("#dlg .sigs .use")
        n = pg.locator(".signatureEditor").count()
        pg.click("#dlg button:has-text('Cancel')")
        until(pg, "n => document.querySelectorAll('.signatureEditor').length <= n", arg=n)

        # Whole pages: turn, move, delete, add, take back. The marks on page 1 stay.
        pg.evaluate("ferrowPdf.turn([1], 90)")
        until(pg, "ferrowPdf.state().changed && !ferrowPdf.state().busy")
        pg.evaluate("ferrowPdf.move([0], 3)")
        pg.evaluate("() => new Promise(r => setTimeout(r, 300))")
        ready(pg, 6)
        out = save(pg)
        assert texts(out) == list("231456"), (texts(out), pg.errors, pg.inner_text("#toast"))
        turned = [p.rotation for p in PdfReader(io.BytesIO(out)).pages]
        assert turned == [90, 0, 0, 0, 0, 0], (turned, pg.errors)
        assert {"/FreeText", "/Ink", "/Highlight", "/Stamp"} <= set(kinds(out)), kinds(out)
        pg.click(".th[data-n='5']")
        pg.click(".th[data-n='6']", modifiers=["Shift"])
        shot(pg, "7_pages")
        pg.click("#pgacts [data-a='del']")
        ready(pg, 4)
        pg.evaluate("ferrowPdf.blank(3)")
        ready(pg, 5)
        pg.evaluate("""async d => { const b = Uint8Array.from(atob(d), c => c.charCodeAt(0)); await ferrowPdf.add([new File([b], 'more.pdf', {type: 'application/pdf'})], 4) }""", __import__("base64").b64encode(fixture(2)).decode())
        ready(pg, 7)
        out = save(pg)
        assert texts(out) == ["2", "3", "1", "4", "-", "1", "2"], texts(out)
        pg.click("#undo")
        ready(pg, 5)
        pg.click("#redo")
        ready(pg, 7)

        # A page turned twice and a picture as a page.
        pg.evaluate("ferrowPdf.turn([0], 90)")
        pg.wait_for_timeout(200)
        ready(pg, 7)
        pg.evaluate("""async () => { const c = document.createElement('canvas'); c.width = 300; c.height = 200; const x = c.getContext('2d'); x.fillStyle = '#c33'; x.fillRect(0, 0, 300, 200);
          const b = await new Promise(r => c.toBlob(r)); await ferrowPdf.add([new File([b], 'a.png', {type: 'image/png'})], 6) }""")
        ready(pg, 8)
        out = save(pg)
        assert PdfReader(io.BytesIO(out)).pages[0].rotation == 180

        # Extracting gives a new document and leaves this one alone.
        pg.click(".th[data-n='3']")
        pg.click("#pgacts [data-a='extract']")
        until(pg, "!ferrowPdf.state().busy")
        assert texts(pg.saved[-1]) == ["1"] and not pg.evaluate("ferrowPdf.state().changed")

        # Printing makes one picture per page and then asks the app.
        pg.keyboard.press("ControlOrMeta+p")
        until(pg, "!ferrowPdf.state().busy", timeout=30000)
        assert pg.locator("#printbox img").count() == 8 and pg.sent[-1][0] == "print"
        paper = PdfReader(io.BytesIO(pg.pdf(prefer_css_page_size=True, print_background=True)))
        assert len(paper.pages) == 8 and [round(x) for x in paper.pages[1].mediabox[2:]] in ([595, 842], [596, 842]), (len(paper.pages), paper.pages[1].mediabox)
        # Links go to the app.
        pg.evaluate("ferrowPdf.viewer.currentPageNumber = 3")
        pg.click("#tools button[title='Highlight']")
        pg.click("#tools button[title='Highlight']")
        pg.locator(".page[data-page-number='3'] .linkAnnotation a").first.click()
        assert ("open", "https://example.com/") in pg.sent, pg.sent[-3:]
        # The menu and the properties.
        pg.click("#more")
        shot(pg, "8_menu")
        pg.click("#menu button:has-text('Document properties')")
        pg.wait_for_selector("#dlg dl")
        assert "210 × 297 mm" in pg.inner_text("#dlg")
        shot(pg, "9_properties")
        pg.click("#dlg button:has-text('Close')")
        assert not pg.errors, pg.errors

        # A tool that only gets the saved marks ready is no change; neither is a document after saving.
        pg = open_page(out)
        ready(pg, len(PdfReader(io.BytesIO(out)).pages))
        pg.click("#tools button[title='Add text']")
        until(pg, "ferrowPdf.state().mode === 3")
        pg.wait_for_timeout(500)
        assert not pg.evaluate("ferrowPdf.state().changed")
        pg.mouse.click(700, 300)
        pg.keyboard.type("More")
        pg.keyboard.press("Escape")
        save(pg)
        pg.wait_for_timeout(1000)
        assert not pg.evaluate("ferrowPdf.state().changed")
        assert not pg.errors, pg.errors

        # A password; a broken file; light and phone.
        pg = open_page(fixture(2, "secret"), scheme="light")
        pg.fill("#msg input", "wrong")
        pg.keyboard.press("Enter")
        pg.wait_for_selector("#msg:has-text('Wrong password')")
        pg.fill("#msg input", "secret")
        pg.keyboard.press("Enter")
        ready(pg, 2)
        shot(pg, "10_light")
        pg = open_page(b"%PDF-1.7 broken")
        pg.wait_for_selector("#msg:has-text('could not be opened')")
        pg = open_page(fixture(), size=(390, 800), has_touch=True, is_mobile=True, device_scale_factor=2)
        ready(pg, 6)
        shot(pg, "11_phone")
        pg.click("#side")
        until(pg, "document.querySelectorAll('#thumbs canvas').length >= 4")
        shot(pg, "12_phone_pages")
        assert pg.evaluate("ferrowBack()") and pg.locator("#panel").is_hidden()
        pg.click("#tools button[title='Draw']")
        shot(pg, "13_phone_draw")
        assert not pg.errors, pg.errors

        # Android saves over another way: a second document takes over the marks.
        pg = open_page(fixture(), android=True)
        ready(pg, 6)
        marks(pg, True)
        pg.evaluate("ferrowPdf.turn([1], 90)")
        until(pg, "ferrowPdf.state().changed && !ferrowPdf.state().busy")
        out = save(pg)
        assert PdfReader(io.BytesIO(out)).pages[1].rotation == 90 and "/Stamp" in kinds(out), ([p.rotation for p in PdfReader(io.BytesIO(out)).pages], kinds(out), pg.errors, pg.inner_text("#toast"))
        # Its print engine leaves marks out, so the page that has them is a picture on paper.
        pg.stash = None
        pg.evaluate("ferrowPdf.print()")
        until(pg, "!ferrowPdf.state().busy")
        pg.wait_for_timeout(300)
        paper = PdfReader(io.BytesIO(pg.stash))
        assert [len(p.images) for p in paper.pages] == [1, 0, 0, 0, 0, 0], [len(p.images) for p in paper.pages]
        assert texts(pg.stash)[1:] == list("23456") and paper.pages[1].rotation == 90
        assert not paper.pages[0].get("/Annots") and paper.pages[0].mediabox[2:] == PdfReader(io.BytesIO(out)).pages[0].mediabox[2:]
        if shots:
            (shots / "paper.pdf").write_bytes(pg.stash)
        assert not pg.errors, pg.errors
        browser.close()
    print("PDF viewer: all good")


if __name__ == "__main__":
    main()
