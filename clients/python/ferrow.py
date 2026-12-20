"""Ferrow browser automation from Python, through Ferrow's local AI-agent bridge (no MCP client needed).

    from ferrow import Ferrow
    b = Ferrow()                      # default profile; Ferrow(profile="work") for another profile
    tab = b.open("https://example.com")
    print(b.read())                   # page text + numbered elements
    b.click(text="More information")
    b.type("hello", field="Search", submit=True)
    b.upload(["/path/video.mp4"], text="Select file")
    b.wait(text="Uploaded", timeout=60)
    b.screenshot("shot.png")

Every call is one tool of `ferrow --mcp` (see Settings > AI agents in Ferrow; the switch there must be
on). Ferrow starts by itself when it is not running. Errors raise FerrowError with Ferrow's message.
Standard library only; Python 3.9+.
"""
from __future__ import annotations

import base64
import http.client
import json
import os
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Optional

__all__ = ["Ferrow", "FerrowError", "data_dir"]


class FerrowError(RuntimeError):
    pass


def data_dir(profile: Optional[str] = None) -> Path:
    """Ferrow's data folder for a profile (FERROW_DATA overrides the base, like the app)."""
    if os.environ.get("FERROW_DATA"):
        base = Path(os.environ["FERROW_DATA"])
    elif sys.platform == "darwin":
        base = Path.home() / "Library/Application Support/Ferrow"
    elif os.name == "nt":
        base = Path(os.environ.get("LOCALAPPDATA", Path.home() / "AppData/Local")) / "Ferrow"
    else:
        base = Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local/share")) / "Ferrow"
    return base if profile in (None, "", "default") else base / "Profiles" / profile


def _app_command(profile: Optional[str]) -> list:
    extra = [] if profile in (None, "", "default") else ["--profile", profile]
    exe = os.environ.get("FERROW_EXE")
    if exe:
        return [exe, *extra]
    if sys.platform == "darwin":
        for app in (Path("/Applications/Ferrow.app"), Path.home() / "Applications/Ferrow.app"):
            if app.exists():
                return ["open", "-g", *(["-n"] if extra else []), str(app), *(["--args", *extra] if extra else [])]
        return ["open", "-g", "-b", "com.erdevirlabs.ferrow.desktop", *(["--args", *extra] if extra else [])]
    if os.name == "nt":
        exe = Path(os.environ.get("LOCALAPPDATA", "")) / "Programs/Ferrow/ferrow.exe"
        return [str(exe) if exe.exists() else "ferrow.exe", *extra]
    return ["ferrow", *extra]


class Ferrow:
    """One Ferrow profile. `start=True` launches Ferrow when its bridge does not answer."""

    def __init__(self, profile: Optional[str] = None, start: bool = True, timeout: float = 30.0):
        self.profile = profile
        self.dir = data_dir(profile)
        self._port: Optional[int] = None
        self._token = ""
        if not self._connect():
            if not start:
                raise FerrowError(f"Ferrow is not running (no bridge in {self.dir}).")
            subprocess.Popen(_app_command(profile), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            until = time.time() + timeout
            while time.time() < until and not self._connect():
                time.sleep(0.5)
            if self._port is None:
                raise FerrowError("Ferrow did not start in time.")
        self.tab: Optional[int] = None  # default tab for calls; open() sets it

    # ------------------------------------------------------------------ transport

    def _connect(self) -> bool:
        try:
            b = json.loads((self.dir / "bridge.json").read_text())
            port, token = int(b["port"]), str(b["token"])
        except (OSError, ValueError, KeyError):
            return False
        try:
            status, _ = self._http(port, token, "GET", "/ping", None, 3)
        except OSError:
            return False
        if status != 200:
            return False
        self._port, self._token = port, token
        return True

    @staticmethod
    def _http(port: int, token: str, method: str, path: str, body: Optional[dict], timeout: float):
        c = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
        data = json.dumps(body).encode() if body is not None else None
        c.request(method, path, body=data, headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"})
        r = c.getresponse()
        return r.status, r.read()

    def call(self, name: str, **args: Any) -> dict:
        """Runs one tool; returns the raw MCP result ({content:[...]}). Raises FerrowError on errors."""
        args = {k: v for k, v in args.items() if v is not None}
        timeout = max(180.0, float(args.get("timeout") or 0) + 30)
        if "tab" not in args and self.tab is not None and name not in ("list_tabs", "open_tab", "list_downloads", "wait_download"):
            args["tab"] = self.tab
        try:
            status, raw = self._http(self._port, self._token, "POST", "/tool", {"name": name, "arguments": args}, timeout)
        except OSError:
            if not self._connect():
                raise FerrowError("Ferrow is not running any more.")
            status, raw = self._http(self._port, self._token, "POST", "/tool", {"name": name, "arguments": args}, timeout)
        if status != 200:
            raise FerrowError(f"bridge answered {status}")
        res = json.loads(raw)
        if res.get("isError"):
            raise FerrowError(self._text(res))
        return res

    @staticmethod
    def _text(res: dict) -> str:
        return "\n".join(c.get("text", "") for c in res.get("content", []) if c.get("type") == "text")

    def text(self, name: str, **args: Any) -> str:
        return self._text(self.call(name, **args))

    # ------------------------------------------------------------------ helpers

    def open(self, url: str) -> int:
        """New tab with url; it becomes the default tab of this object. Returns the tab id."""
        t = self.text("open_tab", url=url)
        self.tab = int(t.split()[1])
        return self.tab

    def goto(self, url: str) -> str:
        return self.text("navigate", url=url)

    def tabs(self) -> str:
        return self.text("list_tabs")

    def read(self, max_chars: int = 15000) -> str:
        return self.text("read_page", max_chars=max_chars)

    def find(self, text: Optional[str] = None, selector: Optional[str] = None, limit: int = 20) -> str:
        return self.text("find", text=text, selector=selector, limit=limit)

    def click(self, ref: Optional[int] = None, *, text: Optional[str] = None, selector: Optional[str] = None,
              nth: Optional[int] = None, double: bool = False) -> str:
        return self.text("click", ref=ref, text=text, selector=selector, nth=nth, double=double or None)

    def type(self, value: str, ref: Optional[int] = None, *, field: Optional[str] = None, selector: Optional[str] = None,
             nth: Optional[int] = None, submit: bool = False, append: bool = False) -> str:
        return self.text("type", text=value, ref=ref, field=field, selector=selector, nth=nth,
                         submit=submit or None, append=append or None)

    def hover(self, ref: Optional[int] = None, *, text: Optional[str] = None, selector: Optional[str] = None) -> str:
        return self.text("hover", ref=ref, text=text, selector=selector)

    def upload(self, paths: list, ref: Optional[int] = None, *, text: Optional[str] = None,
               selector: Optional[str] = None) -> str:
        return self.text("upload_file", paths=[str(Path(p).resolve()) for p in paths], ref=ref, text=text, selector=selector)

    def key(self, key: str) -> str:
        return self.text("press_key", key=key)

    def scroll(self, direction: str = "down", **loc: Any) -> str:
        return self.text("scroll", direction=direction, **loc)

    def wait(self, text: Optional[str] = None, selector: Optional[str] = None, url: Optional[str] = None,
             gone: bool = False, timeout: float = 10) -> str:
        return self.text("wait_for", text=text, selector=selector, url=url, gone=gone or None, timeout=timeout)

    def eval(self, script: str) -> Any:
        """Runs a function body in the page (use return); gives back the JSON value."""
        return json.loads(self.text("evaluate", script=script) or "null")

    def screenshot(self, path: Optional[str] = None) -> bytes:
        res = self.call("screenshot")
        png = next((base64.b64decode(c["data"]) for c in res["content"] if c.get("type") == "image"), b"")
        if path:
            Path(path).write_bytes(png)
        return png

    def logs(self, level: str = "all", since: int = 0) -> str:
        return self.text("console_logs", level=level, since=since)

    def network(self, filter: str = "", since: int = 0) -> str:
        return self.text("network_log", filter=filter, since=since)

    def dialogs(self, accept: bool = True, prompt_text: Optional[str] = None) -> str:
        return self.text("handle_dialogs", accept=accept, prompt_text=prompt_text)

    def downloads(self, limit: int = 10) -> str:
        return self.text("list_downloads", limit=limit)

    def wait_download(self, timeout: float = 60, recent: float = 10) -> str:
        """Waits for a finished download; returns its saved path."""
        line = self.text("wait_download", timeout=timeout, recent=recent)
        return line.split("-> ", 1)[-1].strip() if "-> " in line else line

    def back(self) -> str:
        return self.text("go_back")

    def reload(self) -> str:
        return self.text("reload")

    def close(self, tab: Optional[int] = None) -> str:
        return self.text("close_tab", tab=tab if tab is not None else self.tab)


if __name__ == "__main__":
    b = Ferrow(profile=os.environ.get("FERROW_PROFILE"))
    print(b.tabs())
