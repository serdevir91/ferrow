#!/usr/bin/env python3
"""End-to-end test of Ferrow's AI agent tools over `ferrow --mcp` (stdio MCP, cold start).

  python3 scripts/agent_test.py <path to ferrow binary> [--port 8765]

Serves scripts/agent_site on 127.0.0.1 and drives it: read_page, type, click (ref/selector/text),
shadow DOM, same-origin frame, upload_file (file input + drop zone), hover, dialogs, console/network
logs, downloads, screenshot. Run it with FERROW_DATA set to a temp folder (CI and local tests).
Exit 0 = all passed.
"""
from __future__ import annotations

import argparse
import base64
import functools
import http.server
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

SITE = Path(__file__).resolve().parent / "agent_site"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("exe")
    ap.add_argument("--port", type=int, default=8765)
    a = ap.parse_args()
    (SITE / "file.bin").write_bytes(os.urandom(200_000))
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(SITE))
    http.server.SimpleHTTPRequestHandler.log_message = lambda *_: None
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", a.port), handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{a.port}/"

    p = subprocess.Popen([a.exe, "--mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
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

    def tool(name, expect_error=False, **args):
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
    for t in ("upload_file", "find", "hover", "console_logs", "network_log", "handle_dialogs", "list_downloads", "wait_download"):
        check(t in tools, f"tool {t} listed")

    tool("open_tab", url=base + "index.html")
    tool("wait_for", selector="#fr", timeout=10)
    time.sleep(1)
    page = tool("read_page")
    check('field text "Your name"' in page and 'button "Greet"' in page, "read_page lists the form")
    check("Shadow button" in page and "(in shadow)" in page, "read_page sees shadow DOM")
    check("Frame button" in page and "(in frame)" in page, "read_page sees the same-origin frame")
    check("hidden file input" in page, "read_page lists the hidden file input")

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
    f1, f2 = tmp / "one.txt", tmp / "two.png"
    f1.write_bytes(b"hello agent")
    f2.write_bytes(os.urandom(3_000_000))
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

    tool("press_key", key="Escape")
    shot = call("tools/call", {"name": "screenshot", "arguments": {}})["content"]
    img = [c for c in shot if c["type"] == "image"]
    check(img and base64.b64decode(img[0]["data"])[:4] == b"\x89PNG", "screenshot PNG")
    open(os.environ.get("AGENT_SHOT", "agent-shot.png"), "wb").write(base64.b64decode(img[0]["data"]))
    tool("list_tabs")
    p.stdin.close()
    p.wait(10)
    srv.shutdown()
    # A test data folder: quit the Ferrow the MCP server started (normal use keeps it open for the user).
    data = os.environ.get("FERROW_DATA")
    if data and (Path(data) / "bridge.json").is_file():
        pid = json.loads((Path(data) / "bridge.json").read_text()).get("pid")
        if pid:
            try:
                os.kill(int(pid), 15)
            except OSError:
                pass
    print("AI agent tools OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
