#!/usr/bin/env python3
"""Chrome Web Store install test (Windows and macOS): a real store page, Ferrow's "Add to Ferrow"
button, the CRX download and install, and the extension's content script on a local page.

  python3 scripts/ext_store_test.py <path to ferrow binary> [--port 8766] [--shots <dir>]

Uses Dark Reader (eimadpbcbfnmbkopoojfekhnkhdbieeh). Runs a throw-away profile `exttest` in
FERROW_DATA (a temp folder when unset) with FERROW_EXT_AUTO_ACCEPT=1 (install question answered
yes, only honoured with FERROW_DATA). Stops only the Ferrow it started (pid in bridge.json).
Exit: 0 ok, 11 no "Add to Ferrow" button, 12 extension not installed, 13 content script did not run,
14 Ferrow did not start.
"""
from __future__ import annotations

import argparse
import functools
import http.server
import json
import os
import signal
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "clients" / "python"))

EXT_ID = "eimadpbcbfnmbkopoojfekhnkhdbieeh"
STORE = f"https://chromewebstore.google.com/detail/dark-reader/{EXT_ID}"
PAGE = b"""<!doctype html><html><head><meta charset="utf-8"><title>Light page</title></head>
<body style="background:#fff;color:#111;font:16px sans-serif"><h1>A light page</h1>
<p>Dark Reader should turn this page dark.</p></body></html>"""


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("exe")
    ap.add_argument("--port", type=int, default=8766)
    ap.add_argument("--shots", default="")
    a = ap.parse_args()
    os.environ.setdefault("FERROW_DATA", tempfile.mkdtemp(prefix="ferrow-ext-"))
    os.environ["FERROW_EXT_AUTO_ACCEPT"] = "1"
    os.environ["FERROW_EXE"] = str(Path(a.exe).resolve())
    shots = Path(a.shots) if a.shots else None
    if shots:
        shots.mkdir(parents=True, exist_ok=True)

    site = Path(tempfile.mkdtemp(prefix="ferrow-ext-site-"))
    (site / "index.html").write_bytes(PAGE)
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(site))
    http.server.SimpleHTTPRequestHandler.log_message = lambda *_: None
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", a.port), handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()

    from ferrow import Ferrow, FerrowError

    try:
        f = Ferrow(profile="exttest", timeout=60)
    except FerrowError as e:
        print("FAIL: Ferrow did not start:", e)
        return 14
    pid = None
    try:
        pid = int(json.loads((f.dir / "bridge.json").read_text()).get("pid") or 0) or None
    except (OSError, ValueError):
        pass
    print("data:", f.dir, "pid:", pid)

    def shot(name: str) -> None:
        if shots:
            try:
                f.screenshot(str(shots / f"{name}.png"))
            except FerrowError as e:
                print("  screenshot failed:", e)

    code = 0
    try:
        code = run(f, a.port, shot)
    finally:
        if pid:
            try:
                os.kill(pid, signal.SIGTERM)
            except OSError:
                pass
        srv.shutdown()
    print("PASS" if code == 0 else f"FAIL ({code})")
    return code


def run(f, port: int, shot) -> int:
    from ferrow import FerrowError

    manifest = f.dir / "extensions" / EXT_ID / "manifest.json"
    f.open(STORE)
    try:
        f.wait(text="Add to Ferrow", timeout=45)
    except FerrowError as e:
        print("no Add to Ferrow button:", e)
        shot("store-no-button")
        return 11
    shot("store")
    # The store re-renders its header while it loads (React), which can drop Ferrow's button for
    # up to 250 ms until store.js puts it back: retry the click for a while.
    t = time.time()
    while True:
        try:
            f.click(text="Add to Ferrow")
            break
        except FerrowError as e:
            if time.time() - t > 20:
                print("Add to Ferrow button not clickable:", e)
                shot("store-no-click")
                return 11
            time.sleep(0.5)
    t = time.time()
    while time.time() - t < 120 and not manifest.exists():
        time.sleep(1)
    if not manifest.exists():
        print("extension not installed after", int(time.time() - t), "s")
        return 12
    print(f"installed in {time.time() - t:.1f} s")
    time.sleep(3)  # Windows: WebView2 add + per-profile enable; macOS: background start
    f.open(f"http://127.0.0.1:{port}/")
    dark = None
    for _ in range(30):
        time.sleep(1)
        try:
            dark = f.eval("""return { style: !!document.querySelector('style.darkreader, style[class*="darkreader"]'),
                bg: getComputedStyle(document.body).backgroundColor }""")
        except FerrowError as e:
            print("eval failed:", e)
            continue
        if dark and dark.get("style"):
            break
    print("page:", dark)
    shot("content-script")
    return 0 if dark and dark.get("style") else 13


if __name__ == "__main__":
    sys.exit(main())
