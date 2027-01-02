#!/usr/bin/env python3
"""End-to-end test of Ferrow's AI agent tools over `ferrow --mcp` (stdio MCP) and clients/python/ferrow.py.

  python3 scripts/agent_test.py <path to ferrow binary> [--port N] [--cold]

Serves scripts/agent_site on 127.0.0.1 and drives it: read_page, type, click (ref/selector/text),
shadow DOM, same-origin frame, upload_file (file input + drop zone), hover, dialogs, console/network
logs, downloads, screenshot. Then native input on elements that ignore script events (button, rich
editor, file dialog, slider), in the tab in front and in a background tab, and the Python client.
Ferrow runs with --automation, so its window is behind all others the whole time (nothing on the
screen changes). --cold (default on CI): `ferrow --mcp` starts Ferrow itself, with a normal window.
Run it with FERROW_DATA set to a temp folder. Exit 0 = all passed.
"""
from __future__ import annotations

import argparse
import base64
import functools
import http.server
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

SITE = Path(__file__).resolve().parent / "agent_site"


def native(tool, out, check, f1, clip):
    """Elements that only react to real input."""
    def done(want, what):
        for _ in range(20):
            if want in (got := out()):
                return
            time.sleep(0.1)
        check(False, f"{what}: {got}")

    def is_native(text, what):
        check("native input" in text, f"{what} used native input: {text}")

    is_native(tool("click", text="Trusted only"), "click")
    done("trusted click", "a button that ignores script clicks")
    is_native(tool("type", role="textbox", name="Trusted field", text="Grüße 😀"), "type")
    check("Grüße 😀" in tool("element_rect", selector="#ti"), "native text")
    is_native(tool("press_key", key="x"), "press_key")
    done("key x", "trusted keydown")
    tool("press_key", key="Control+a")
    tool("press_key", key="Backspace")
    check('"value":""' in tool("element_rect", selector="#ti"), "select all and delete with keys")

    is_native(tool("type", field="Rich editor", text="Hello rich text"), "rich editor")
    check("Hello rich text" in tool("evaluate", script="return model"), "rich text editor with its own model")
    tool("type", field="Rich editor", text="Second")
    check(tool("evaluate", script="return model") == '"Second"', "typing replaces the text")

    is_native(tool("click", text="Trusted only", modifiers=["Shift", "Alt"]), "click with modifiers")
    check(tool("evaluate", script="return held") == '"1100"', "modifier keys of a click")
    tool("click", text="Trusted only", modifiers=["Hyper"], expect_error=True)

    page = tool("click", text="Pick a video")
    check("choose_files" in page, "the click says that the page asks for a file")
    tool("choose_files", paths=[str(clip)])
    done("picked clip.mp4:5000000", "file dialog answered")
    tool("click", text="Pick a video")
    tool("choose_files", paths=[])
    tool("choose_files", expect_error=True, paths=[str(f1)], timeout=0.5)

    tool("select_option", role="combobox", name="Colour", option="Blue")
    done("colour b", "select_option")
    tool("select_option", selector="#sel", option="Pink", expect_error=True)
    is_native(tool("set_checkbox", text="Accept terms"), "set_checkbox")
    check('"checked":true' in tool("element_rect", selector="#cb"), "check box")
    check("Already" in tool("set_checkbox", selector="#cb", checked=True), "already checked")
    tool("set_checkbox", role="switch", name="Made with AI", checked=True)
    check('"checked":true' in tool("element_rect", selector="#sw"), "ARIA switch")

    is_native(tool("drag", selector="#knob", to={"selector": "#track"}), "drag")
    done("knob 1", "slider dragged to the middle")
    tool("drag", selector="#src", to={"selector": "#dst"})
    done("drop card", "page drag and drop")
    is_native(tool("scroll", selector="#list", dy=120), "wheel")
    time.sleep(0.5)
    check(float(tool("evaluate", script="return document.getElementById('list').scrollTop")) > 50, "wheel scrolls a list")
    is_native(tool("hover", text="Hover me"), "hover")
    time.sleep(0.4)  # the real pointer may rest over the window: it must not take the hover back
    check(tool("evaluate", script="return document.getElementById('hov').matches(':hover')") == "true", ":hover applies and stays")

    tool("evaluate", script="late()")
    tool("click", role="button", name="Late button")
    tool("wait_for", url_regex="#done$", timeout=5)
    check(tool("evaluate", script="const r = await fetch('data.json'); return (await r.json()).v + arg.n", arg={"n": 1}) == "43", "evaluate awaits and takes an argument")
    check(tool("evaluate", selector="#tb", script="return el.id") == '"tb"', "evaluate on an element")
    tool("click", selector="#hidb", timeout=0.3, expect_error=True)
    tool("wait_for", selector="#hidb", state="attached", timeout=2)


def frames(tool, check, base):
    """Locators that leave frames out, and scripts in a frame of another site (localhost is not 127.0.0.1)."""
    n = lambda *steps: int(json.loads(tool("evaluate", locator=[*steps], all=True, function="els => els.length")))
    check(n({"sel": "#fi"}) == 1 and n({"top": True}, {"sel": "#fi"}) == 0, "a first step {top} leaves frames out")
    check(n({"top": True}, {"sel": "#fr"}, {"sel": "#fi"}) == 1, "... except inside a frame element")
    check(n({"top": True}, {"sel": "#sb"}) == 1, "... and keeps shadow DOM")
    tool("evaluate", script=f"const f = document.createElement('iframe'); f.id = 'far'; f.src = '{base.replace('127.0.0.1', 'localhost')}frame.html?far'; document.body.append(f)")
    if sys.platform != "darwin":
        return tool("list_frames", expect_error=True)
    far = []
    for _ in range(50):
        far = [f for f in json.loads(tool("list_frames")) if f["url"].endswith("?far")]
        if far and "Frame button" in tool("evaluate", frame=far[0]["id"], script="return document.body ? document.body.innerText : ''"):
            break
        time.sleep(0.1)
    check(far, "list_frames shows the frame of another site")
    check(tool("evaluate", script="try { return document.getElementById('far').contentDocument.title } catch (e) { return null }") == "null", "the page cannot see into it")
    check(tool("evaluate", frame=far[0]["id"], script="await null; return location.hostname + arg", arg="!") == '"localhost!"', "evaluate in a frame")
    tool("evaluate", frame=1, script="return 1", expect_error=True)
    tool("click", frame=far[0]["id"], text="Frame button", expect_error=True)


def page_num(text, what):
    """Number of the element that `read_page` shows as `[12 what`."""
    m = re.search(r"\[(\d+) " + re.escape(what), text)
    if not m:
        sys.exit(f"FAILED: {what} is not in the page text")
    return int(m[1])


def helpers(call, tool, check, base):
    """What only the MCP side has: the page as text, answers that say what changed, several things in
    one call, parts of a page, page sizes, answers of requests, PDFs, and the agent's own tab."""
    def content(name, **args):
        return call("tools/call", {"name": name, "arguments": args})["content"]

    def size(c):
        d = base64.b64decode(next(x["data"] for x in c if x["type"] == "image"))
        return int.from_bytes(d[16:20], "big"), int.from_bytes(d[20:24], "big")

    tool("navigate", url=base + "index.html")
    tool("wait_for", selector="#fr", timeout=10)
    page = tool("read_page")
    greet = page_num(page, "button: Greet")
    check(page_num(tool("read_page"), "button: Greet") == greet, "numbers stay the same")
    check(not re.search(r"\[\d+ ", tool("read_page", show="text")), "show=text has no numbers")
    check("[" in tool("read_page", show="elements"), "show=elements")
    check(len(tool("read_page", max_chars=300)) < 900, "max_chars")

    said = tool("fill_form", fields=[{"field": "Your name", "value": "Filled"}], submit=True)
    check("Hello Filled" in said, "fill_form, and the answer shows what changed")
    check("Hello Filled clicked" in tool("click", text="Click me"), "click answers with the change")
    said = tool("run_steps", steps=[{"tool": "type", "field": "Your name", "text": "Steps", "submit": True}, {"tool": "wait_for", "text": "Hello Steps"}, {"tool": "click", "text": "Click me"}])
    check("Hello Steps clicked" in said, "run_steps")
    said = tool("run_steps", expect_error=True, steps=[{"tool": "click", "text": "No such thing here"}, {"tool": "click", "text": "Click me"}])
    check("2." not in said, "run_steps stops at the first error")
    check("Click me" in tool("click", expect_error=True, text="Click mee"), "a near miss names what is there")

    tool("click", text="Fetch")
    tool("wait_for", text="data 42", timeout=10)
    row = [x for x in tool("network_log", filter="data.json").split("\n") if "data.json" in x][-1]
    check("42" in tool("network_log", id=int(re.search(r"\d+", row)[0])), f"answer of a request: {row}")

    full, part = size(content("screenshot")), size(content("screenshot", ref=greet))
    check(part[0] < full[0] / 2 and part[1] < full[1] / 2, f"screenshot of one element: {part} of {full}")
    css = json.loads(tool("evaluate", script="return [innerWidth, innerHeight]"))
    check(abs(full[0] - css[0]) <= 1 and abs(full[1] - css[1]) <= 1, f"one picture point is one page point: {full} {css}")
    check(size(content("screenshot", marks=True)) == full, "screenshot with numbers")

    tool("page_look", width=390, height=600, scheme="dark")
    got = json.loads(tool("evaluate", script="return [innerWidth, matchMedia('(prefers-color-scheme: dark)').matches]"))
    check(got == [390, True], f"page_look: {got}")
    tool("page_look", reset=True)
    for _ in range(20):
        got = json.loads(tool("evaluate", script="return [innerWidth, innerHeight]"))
        if got == css:
            break
        time.sleep(0.1)
    check(got == css, f"page_look reset: {got} {css}")

    tool("navigate", url=base + "doc.pdf")
    text = tool("read_page")
    check("Ferrow agent report" in text and "total 4711" in text, "read_page reads a PDF")

    # A tab number is not needed: the calls stay in the agent's own tab, whatever tab is in front.
    other = int(tool("open_tab", url=base + "frame.html", background=True).split()[1])
    tool("navigate", url=base + "index.html")
    check("Greet" in tool("read_page", tab=other) or "Frame" in tool("read_page", tab=other), "a tab asked for by number")
    tool("close_tab", tab=other)
    tool("open_tab", url=base + "index.html")  # the next checks go on here
    tool("wait_for", selector="#fr", timeout=10)


def client(exe, base, check, f1, f2, clip, attached):
    """clients/python/ferrow.py: the Playwright-like API."""
    print(f"--- Python client ({'attached' if attached else 'starts Ferrow'})")
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "clients/python"))
    os.environ["FERROW_EXE"] = exe
    import re
    from ferrow import FerrowError, FerrowTimeoutError, launch

    with launch() as browser:
        check((browser.process is None) == attached, "launch() starts Ferrow only when needed")
        page = browser.new_page()
        page.set_default_timeout(8000)
        page.goto(base + "index.html")
        out = page.locator("#out")
        page.get_by_placeholder("Your name").fill("Client")
        page.keyboard.press("Enter")
        page.get_by_text("Hello Client").wait_for()
        page.get_by_role("button", name="Trusted only").click(modifiers=["Meta"])
        check(page.evaluate("held") == "0010", "click with a modifier")
        try:
            page.get_by_role("button", name="Trusted only").click(button="right")
            check(False, "a right click must be refused")
        except FerrowError:
            pass
        if sys.platform == "darwin":  # an address macOS cannot parse: refused, and Ferrow still runs
            try:
                page.goto("https://a:b.c")
                check(False, "a broken address must be refused")
            except FerrowError as e:
                check("Not a valid address" in str(e), "broken address")
        page.get_by_role("button", name="Trusted only").click()
        check(out.inner_text() == "trusted click" and "native input" in page.last, "client click is native")
        check(page.locator(".row").count() == 2, "count")
        page.locator(".row", has_text="Beta").get_by_role("button").click()
        check(out.inner_text() == "row 1", "filter by text")
        page.locator('.row:has-text("alpha") button:visible').click()
        check(out.inner_text() == "row 0", ":has-text")
        page.locator(".row").filter(has_text=re.compile("^beta", re.I)).locator("button").last.click()
        check(out.inner_text() == "row 1", "regex filter")
        check(page.locator("text=/trusted ONLY/i").count() == 1 and page.locator('text="trusted only"').count() == 0, "text= selectors")
        check(page.locator("#nope").or_(page.get_by_text("Trusted only", exact=True)).get_attribute("id") == "tb", "or_, get_attribute")
        try:
            page.locator(".row button").click()
            check(False, "a locator with two matches must fail")
        except FerrowError as e:
            check("2 elements" in str(e), "strict locators")
        try:
            page.get_by_role("button", name="Nobody").click(timeout=400)
            check(False, "missing element must time out")
        except FerrowTimeoutError:
            pass
        box = page.get_by_label("Accept terms")
        box.check()
        check(box.is_checked() and box.is_enabled(), "check")
        box.uncheck()
        check(not box.is_checked(), "uncheck")
        page.get_by_label("Colour").select_option(label="Green")
        check(out.inner_text() == "colour g", "select_option")
        with page.expect_file_chooser() as fc:
            page.get_by_text("Pick a video").click()
        fc.value.set_files(clip)
        page.get_by_text("picked clip.mp4:5000000").wait_for()
        page.locator("#file").set_input_files([f1, f2])
        page.get_by_text("files one.txt:11,two.png:3000000").wait_for()
        ed = page.get_by_role("textbox", name="Rich editor")
        ed.click()
        page.keyboard.insert_text("one ")
        page.keyboard.type("two", delay=5)
        check(page.evaluate("() => model") == "one two", "keyboard into a rich editor")
        ed.fill("new")
        check(page.evaluate("model") == "new", "fill a rich editor")
        with page.expect_download(timeout=30000) as d:
            page.get_by_text("Download file").click()
        copy = f1.parent / "copy.bin"
        d.value.save_as(copy)
        check(copy.stat().st_size == 200_000, "download")
        d.value.delete()
        page.evaluate("late()")
        page.get_by_role("button", name="Late button").click()
        page.wait_for_url(re.compile("#done"))
        check(page.evaluate("async ([a, b]) => { const r = await fetch('data.json'); return (await r.json()).v + a + b }", [1, 2]) == 45, "evaluate async with argument")
        check(page.get_by_label("Frame field").count() == 1 and page.frame_locator("#fr").locator("button").inner_text() == "Frame button", "same-origin frame")
        check(page.locator("#track").bounding_box()["width"] == 300, "bounding_box")
        check(page.screenshot()[:4] == b"\x89PNG", "screenshot")
        check(len(browser.pages) >= 1 and page in browser.pages, "pages")


def switch_off(exe, check):
    """Settings > AI agents off: --automation does not even start."""
    ui = Path(os.environ["FERROW_DATA"]) / "ui.json"
    cfg = json.loads(ui.read_text()) if ui.exists() else {}
    cfg["ai_agents"] = False
    ui.write_text(json.dumps(cfg))
    check(subprocess.run([exe, "--automation"], timeout=30).returncode == 3, "--automation respects the AI agents switch")


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8")  # Windows: the console code page has no emoji
    ap = argparse.ArgumentParser()
    ap.add_argument("exe")
    ap.add_argument("--port", type=int, default=0)
    ap.add_argument("--cold", action="store_true", default=bool(os.environ.get("CI")))
    a = ap.parse_args()
    if not os.environ.get("FERROW_DATA"):
        sys.exit("set FERROW_DATA to a temp folder")
    (SITE / "file.bin").write_bytes(os.urandom(200_000))
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(SITE))
    http.server.SimpleHTTPRequestHandler.log_message = lambda *_: None
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", a.port), handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{srv.server_port}/"

    app = None if a.cold else subprocess.Popen([a.exe, "--automation"])
    for _ in range(100):
        if a.cold or (Path(os.environ["FERROW_DATA"]) / "bridge.json").exists():
            break
        time.sleep(0.2)
    p = subprocess.Popen([a.exe, "--mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8")
    n = 0

    def call(method, params=None):
        nonlocal n
        n += 1
        p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": n, "method": method, "params": params or {}}) + "\n")
        p.stdin.flush()
        line = p.stdout.readline()
        if not line:
            sys.exit(f"no answer to {method}")
        r = json.loads(line)
        if "error" in r:
            sys.exit(f"{method}: {r['error']}")
        return r["result"]

    def tool(name, /, expect_error=False, **args):
        t = time.time()
        r = call("tools/call", {"name": name, "arguments": args})
        text = " | ".join(c.get("text", c["type"]) for c in r["content"])
        print(f"[{time.time() - t:.1f}s] {name} {json.dumps(args)[:120]}: {text[:300]}")
        if bool(r.get("isError")) != expect_error:
            sys.exit(f"{name}: {'expected an error' if expect_error else 'failed'}")
        return text

    def out():
        return tool("evaluate", script="return document.getElementById('out').textContent")

    def check(cond, what):
        if not cond:
            sys.exit(f"FAILED: {what}")

    init = call("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}})
    print("server:", init["serverInfo"])
    tools = [t["name"] for t in call("tools/list")["tools"]]
    for t in ("choose_files", "select_option", "set_checkbox", "element_rect", "drag", "upload_file", "find", "hover", "console_logs", "network_log", "handle_dialogs", "list_downloads", "wait_download"):
        check(t in tools, f"tool {t} listed")

    tool("open_tab", url=base + "index.html")
    tool("wait_for", selector="#fr", timeout=10)
    time.sleep(1)
    page = tool("read_page")
    check("field: Your name]" in page and "button: Greet]" in page, "read_page lists the form")
    check("button: Shadow button" in page, "read_page sees shadow DOM")
    check("button: Frame button" in page, "read_page sees the same-origin frame")
    check("file" in page.lower(), "read_page lists the hidden file input")

    tool("type", field="Your name", text="Agent", submit=True)
    tool("wait_for", text="Hello Agent", timeout=10)
    tool("click", text="Click me")
    check("Hello Agent clicked" in out(), "click by text")
    tool("click", text="Shadow button")
    check("shadow clicked" in out(), "click in shadow DOM")
    tool("type", field="Frame field", text="inside")
    tool("click", text="Frame button")
    check("frame inside" in out(), "type + click in a frame")
    tool("click", selector="#nothing-here", expect_error=True)

    tmp = Path(tempfile.mkdtemp())
    f1, f2, f3 = tmp / "one.txt", tmp / "two.png", tmp / "clip.mp4"
    f1.write_bytes(b"hello agent")
    f2.write_bytes(os.urandom(3_000_000))
    f3.write_bytes(os.urandom(5_000_000))
    tool("upload_file", text="Choose files", paths=[str(f1), str(f2)])
    check("files one.txt:11,two.png:3000000" in out(), "upload_file through the button's hidden input")
    tool("upload_file", selector="#drop", paths=[str(f1)])
    check("dropped one.txt:11" in out(), "upload_file onto a drop zone")

    tool("hover", text="Hover me")
    check(tool("evaluate", script="return document.getElementById('menu').className") == '"open"', "hover")

    tool("click", text="Ask")
    check("confirmed" in out(), "confirm answered (accept)")
    tool("handle_dialogs", accept=False)
    tool("click", text="Ask")
    check("cancelled" in out(), "confirm answered (dismiss)")
    check("Sure?" in tool("handle_dialogs", accept=True), "dialog messages listed")

    tool("click", text="Fetch")
    tool("wait_for", text="data 42", timeout=10)
    logs = tool("console_logs")
    check("agent-log-test" in logs and "agent-error-test" in logs, "console_logs")
    check("agent-log-test" not in tool("console_logs", level="error"), "console_logs level filter")
    check("data.json" in tool("network_log", filter="data.json"), "network_log")

    find = tool("find", text="Download file")
    ref = int(find.split("]")[0].lstrip("["))
    tool("click", ref=ref)
    done = tool("wait_download", timeout=60, recent=30)
    path = done.split("-> ", 1)[-1].strip()
    check(Path(path).is_file() and Path(path).stat().st_size == 200_000, "download saved with the right size")
    check("file.bin" in tool("list_downloads"), "list_downloads")
    try:
        Path(path).unlink()
    except OSError:
        pass

    native(tool, out, check, f1, f3)
    if a.cold:  # with --automation popups are background tabs
        tool("click", text="Continue with popup")
        for _ in range(100):
            if "closed" in out():
                break
            time.sleep(0.1)
        check("popup token abc123 closed" in out(), f"a sign-in popup answers through window.opener and closes: {out()}")
    frames(tool, check, base)
    print("--- the same in a background tab")
    other = tool("open_tab", url=base + "frame.html")
    tab = int(tool("open_tab", url=base + "index.html", background=True).split()[1])
    front = other.split()[1]
    check(f"* tab {front}:" in tool("list_tabs"), "a background tab does not come to the front")
    native(lambda name, /, **kw: tool(name, tab=tab, **kw), lambda: tool("evaluate", tab=tab, script="return document.getElementById('out').textContent"), check, f1, f3)
    check(f"* tab {front}:" in tool("list_tabs"), "the tab in front stayed in front")
    check(tool("evaluate", tab=tab, script="return document.visibilityState") == '"visible"', "the background tab runs like a visible one")
    tool("close_tab", tab=int(front))

    helpers(call, tool, check, base)

    tool("press_key", key="Escape")
    shot = call("tools/call", {"name": "screenshot", "arguments": {}})["content"]
    img = [c for c in shot if c["type"] == "image"]
    check(img and base64.b64decode(img[0]["data"])[:4] == b"\x89PNG", "screenshot PNG")
    open(os.environ.get("AGENT_SHOT", "agent-shot.png"), "wb").write(base64.b64decode(img[0]["data"]))
    tool("list_tabs")
    p.stdin.close()
    p.wait(10)
    client(a.exe, base, check, f1, f2, f3, attached=True)
    if app:
        check(subprocess.run([a.exe, "--automation"], timeout=20).returncode == 0, "second --automation start finds the running one")
        check(subprocess.run([a.exe, "--quit"], timeout=30).returncode == 0, "--quit")
        check(app.wait(10) == 0, "Ferrow ended")
        check(not (Path(os.environ["FERROW_DATA"]) / "session.json").exists(), "--automation saves no session")
        client(a.exe, base, check, f1, f2, f3, attached=False)
        check(not (Path(os.environ["FERROW_DATA"]) / "bridge.json").exists(), "the client ended the Ferrow it started")
        switch_off(a.exe, check)
    else:
        check(subprocess.run([a.exe, "--quit"], timeout=30).returncode == 4, "--quit leaves the owner's Ferrow alone")
        # A test data folder: quit the Ferrow the MCP server started (normal use keeps it open for the user).
        pid = json.loads((Path(os.environ["FERROW_DATA"]) / "bridge.json").read_text()).get("pid")
        try:
            os.kill(int(pid), 15)
        except OSError:
            pass
    srv.shutdown()
    print("AI agent tools OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
