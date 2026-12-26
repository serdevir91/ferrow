#!/usr/bin/env python3
"""Torrents in the desktop app: magnet links and .torrent files from a page, the address bar and the command
line, the card that asks for the files, downloading, sharing, removing. Also: typing on a new tab.

  python3 scripts/torrent_test.py <ferrow binary> [picture folder]

Needs `cargo build -p ferrow-core --features torrent --example torrent_site`. Everything is local and in a temp
FERROW_DATA folder. With a picture folder (macOS) the window is captured at some steps. Exit 0 = all passed.
"""
import json, os, re, subprocess, sys, tempfile, time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXE = str(Path(sys.argv[1]).resolve())
PICS = Path(sys.argv[2]) if len(sys.argv) > 2 else None
tmp = Path(tempfile.mkdtemp(prefix="ferrow-torrent-"))
data, got = tmp / "data", tmp / "got"
data.mkdir(), got.mkdir()
(data / "downloads.json").write_text(json.dumps({"dir": str(got), "connections": 4}))
failed = []


def check(ok, what, got=""):
    print(("ok    " if ok else "FAIL  ") + what + ("" if ok else f": {got}"), flush=True)
    if not ok:
        failed.append(what)


def wait(f, secs=20):
    end = time.time() + secs
    while time.time() < end:
        if r := f():
            return r
        time.sleep(0.2)
    return f()


site = subprocess.Popen([str(ROOT / "target/debug/examples/torrent_site"), "0", str(tmp / "site"), "127.0.0.1", "2000"], stdout=subprocess.PIPE, encoding="utf-8")
BASE = re.search(r"http://\S+", site.stdout.readline())[0]


class Ferrow:
    def __init__(self, *args):
        self.env = {**os.environ, "FERROW_DATA": str(data), "FERROW_UI_TEST": "1", "FERROW_PICK": str(tmp / "picked.torrent"), "FERROW_PICK_DIR": str(tmp / "other"), "CI": "1"}
        self.p = subprocess.Popen([EXE, *args], env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        bridge = data / "bridge.json"
        wait(lambda: bridge.exists() and str(self.p.pid) in bridge.read_text(), 30)
        self.mcp = subprocess.Popen([EXE, "--mcp"], env=self.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8")
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})

    def rpc(self, method, params):
        self.mcp.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}) + "\n")
        self.mcp.stdin.flush()
        return json.loads(self.mcp.stdout.readline())["result"]

    def tool(self, name, **args):
        r = self.rpc("tools/call", {"name": name, "arguments": args})
        return ("error: " if r.get("isError") else "") + " ".join(c.get("text", "") for c in r["content"])

    def ui(self, *lines):
        f = data / "ui-test"
        wait(lambda: not f.exists())
        f.with_suffix(".tmp").write_text("\n".join(lines))
        f.with_suffix(".tmp").rename(f)
        wait(lambda: not f.exists())

    def get(self, where, js):
        out = data / "ui-out"
        out.unlink(missing_ok=True)
        self.ui(f"get {where} {js}")
        wait(out.exists, 5)
        time.sleep(0.05)
        r = out.read_text() if out.exists() else "null"
        try:
            r = json.loads(r)
            return json.loads(r) if isinstance(r, str) and r[:1] in "[{" and r else r
        except ValueError:
            return r

    def rows(self):
        """Rows of the downloads panel: [status, name, text]."""
        return self.get("panel", "JSON.stringify([...document.querySelectorAll('.row:not(.out)')].map(r=>[r.className.replace('row ',''),r.querySelector('.nm').textContent,r.querySelector('.mt').textContent,r.dataset.id]))") or []

    def click(self, name, k):
        """Presses button `k` of the panel row `name`."""
        self.ui("dl-js " + f"[...document.querySelectorAll('.row')].find(r=>r.querySelector('.nm').textContent==={json.dumps(name)}).querySelector('[data-k={k}]').click()")

    def go(self, text):
        self.ui("ui " + json.dumps({"t": "nav", "url": text}))

    def pic(self, name):
        if PICS and sys.platform == "darwin":
            time.sleep(1.2)
            js = "import Quartz,sys;print([w['kCGWindowNumber'] for w in Quartz.CGWindowListCopyWindowInfo(1,0) if w['kCGWindowOwnerPID']==int(sys.argv[1]) and w['kCGWindowBounds']['Height']>500][0])"
            n = subprocess.run(["uv", "run", "-q", "--with", "pyobjc-framework-Quartz", "python", "-c", js, str(self.p.pid)], capture_output=True, text=True).stdout.strip()
            PICS.mkdir(exist_ok=True)
            subprocess.run(["screencapture", "-x", "-o", "-l", n, str(PICS / f"{name}.png")])

    def quit(self):
        self.ui("key quit")
        try:
            self.p.wait(10)
        except subprocess.TimeoutExpired:
            check(False, "quits within 10 s")
            self.p.kill()
        self.mcp.kill()


def row(f, name, *states):
    return next((r for r in f.rows() if r[1] == name and any(s in r[0].split() for s in states)), None)


f = Ferrow()
try:
    f.ui("size 1180,760")
    # ------------------------------------------------ typing on a new tab
    check(wait(lambda: f.get("bar", "document.activeElement.id") == "addr"), "a start with a new tab: the keyboard is in the address bar")
    f.ui("bar-js document.activeElement.blur()", "key t")
    check(wait(lambda: f.get("bar", "document.activeElement.id") == "addr"), "a new tab: the keyboard is in the address bar")
    key = "document.body.dispatchEvent(new KeyboardEvent('keydown',{key:'%s',bubbles:true,cancelable:true}));document.activeElement.getAttribute('aria-label')"
    check("Search" in str(f.get("tab", key % "a")), "a key on the page goes to the search box")
    check(f.get("tab", "document.activeElement.blur();" + key.replace("cancelable:true", "cancelable:true,metaKey:true") % "c") is None, "a shortcut does not")
    f.ui("key n")
    check(wait(lambda: f.get("bar", "document.activeElement.id") == "addr"), "a new incognito tab: the keyboard is in the address bar")
    f.ui("key w")

    # ------------------------------------------------ magnet link in a page
    f.go(BASE)
    wait(lambda: BASE in f.tool("list_tabs"))
    check(wait(lambda: BASE.split("//")[1].strip("/") in str(f.get("bar", "document.getElementById('addr').value")), 5), "the address bar follows")
    f.tool("click", selector="#m1")
    check(wait(lambda: any("add" in r[0] for r in f.rows())), "a click on a magnet link opens the card", f.rows())
    r = wait(lambda: next((r for r in f.rows() if "add" in r[0] and "Torrent" in r[2]), None), 40)
    check(r and "Test album" in r[1], "the file list arrives", f.rows())
    wait(lambda: f.get("panel", "document.querySelectorAll('.add .files label').length") == 5)
    f.pic("1-card")
    f.ui("dl-js document.querySelector('.add .files input[data-i=all]').click()")
    check(f.get("panel", "document.querySelector('.add [data-k=start]').disabled") is True, "nothing chosen: no download")
    f.ui("dl-js [...document.querySelectorAll('.add .files label')].filter(l=>/cover|First/.test(l.textContent)).forEach(l=>l.querySelector('input').click())")
    check("2 of 4 files" in str(f.get("panel", "document.querySelector('.add .mt').textContent")), "two files chosen")
    check(not list(got.iterdir()), "nothing is written before the user says so", list(got.iterdir()))
    f.click("Test album", "start")
    check(wait(lambda: row(f, "Test album", "done"), 60), "it downloads", f.rows())
    files = sorted(p.relative_to(got).as_posix() for p in got.rglob("*") if p.is_file())
    check(files == ["Test album/01 First.mp3", "Test album/Extras/cover.jpg"], "only the chosen files", files)
    same = all((got / p).read_bytes() == (tmp / "site/data" / p).read_bytes() for p in files)
    check(same, "their bytes are right")

    # ------------------------------------------------ .torrent file in a page
    f.tool("click", selector="#f0")
    r = wait(lambda: next((r for r in f.rows() if "add" in r[0]), None))
    check(r and "Test film" in r[1], "a downloaded .torrent file opens by itself", f.rows())
    f.click("Test film.mp4", "start") if r else None
    check(wait(lambda: row(f, "Test film.mp4", "running")), "it runs", f.rows())
    time.sleep(2.5)
    f.pic("2-running")
    # X asks; "Keep" goes on; "Delete" stops it for good and deletes what is there.
    f.click("Test film.mp4", "cancel")
    check(wait(lambda: "Cancel the download" in (row(f, "Test film.mp4", "asking") or [""] * 3)[2], 5), "X asks before it deletes", f.rows())
    f.pic("2-asks")
    f.click("Test film.mp4", "keep")
    check(wait(lambda: row(f, "Test film.mp4", "running") and not row(f, "Test film.mp4", "asking"), 5), "Keep goes on", f.rows())
    f.click("Test film.mp4", "cancel")
    f.click("Test film.mp4", "cancel")
    film = lambda: next((r for r in f.rows() if r[1] == "Test film.mp4" and "add" not in r[0].split()), None)
    check(wait(lambda: not film(), 5), "Delete takes it out of the list", f.rows())
    time.sleep(3)
    check(not film() and not (got / "Test film.mp4").exists(), "it does not come back, and its file is deleted", [f.rows(), list(got.iterdir())])
    # The downloaded .torrent file itself.
    f.click("Test film.mp4.torrent", "delete")
    check(wait(lambda: "from the disk" in (row(f, "Test film.mp4.torrent", "asking") or [""] * 3)[2], 5), "deleting a finished file asks", f.rows())
    f.pic("2-delete")
    f.click("Test film.mp4.torrent", "delete")
    check(wait(lambda: not any(r[1] == "Test film.mp4.torrent" for r in f.rows()), 5) and not (got / "Test film.mp4.torrent").exists(), "a finished file can be deleted from the panel", f.rows())
    f.tool("click", selector="#f0")
    wait(lambda: any("add" in r[0] for r in f.rows()))
    f.click("Test film.mp4", "start")
    check(wait(lambda: row(f, "Test film.mp4", "running")), "the same torrent again", f.rows())
    time.sleep(1.5)
    f.click("Test film.mp4", "pause")
    check(wait(lambda: row(f, "Test film.mp4", "paused")), "pause", f.rows())
    f.quit()
    f = Ferrow(str(got / "Test film.mp4.torrent"))
    f.ui("size 1180,760")
    time.sleep(1.5)
    check(row(f, "Test film.mp4", "paused"), "the same .torrent file from the command line leaves it paused", f.rows())
    f.click("Test film.mp4", "resume")
    check(wait(lambda: row(f, "Test film.mp4", "running", "queued", "done")), "resume", f.rows())
    check(wait(lambda: row(f, "Test film.mp4", "done"), 60), "it finishes after the restart", f.rows())
    check((got / "Test film.mp4").read_bytes() == (tmp / "site/data/Test film.mp4").read_bytes(), "its bytes are right after pause and restart")
    check(row(f, "Test album", "done"), "the finished one is still in the list", f.rows())

    f.ui("ui " + json.dumps({"t": "dl", "k": "fullView"}))
    f.go("ferrow://downloads/")
    f.ui("dl-js document.querySelectorAll('.row .chev').forEach((b,i)=>i<2&&b.click())")
    time.sleep(1)
    f.pic("3-full")
    f.ui("dl-js scrollTo(0,9999)")
    f.pic("4-settings")

    # ------------------------------------------------ address bar, wrong links
    f.go("magnet:?xt=urn:btih:" + "ab" * 20 + "&dn=Nobody+has+this")
    check(wait(lambda: any("Nobody has this" in r[1] for r in f.rows()) or "Nobody" in str(f.get("tab", "document.body.textContent"))), "a magnet link typed into the address bar", f.rows())
finally:
    f.quit()
    site.kill()
left = [p.name for p in (data / "torrents/parts").rglob("*") if p.is_file()] if (data / "torrents/parts").exists() else []
check(not left or len(left) <= 4, "no parts left behind", left)
print("FAILED: " + "; ".join(failed) if failed else "all passed")
sys.exit(1 if failed else 0)
