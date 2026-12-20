"""Ferrow browser automation from Python, through Ferrow's local AI-agent bridge.
Standard library only, Python 3.9+. Copy this one file next to your script.

Scripts: a small Playwright-like API (sync, timeouts in milliseconds, locators wait by themselves):

    from ferrow import launch

    with launch("agent") as browser:              # profile id; starts Ferrow with --automation when it is
        page = browser.new_page()                 # not running: behind other windows, no prompts
        page.goto("https://example.com/login")
        page.get_by_label("Email").fill("me@example.com")
        page.get_by_role("button", name="Next").click()
        page.locator("div.row", has_text="Draft").first.hover()
        page.locator("input[type=file]").set_input_files("/path/video.mp4")
        with page.expect_file_chooser() as fc:    # a button that opens the file dialog
            page.get_by_text("Select video").click()
        fc.value.set_files("/path/video.mp4")     # no dialog appears on screen
        page.wait_for_url(re.compile("/done"))
        print(page.evaluate("async (id) => (await fetch('/api/' + id)).json()", 7))
        page.screenshot(path="done.png")
    # leaving the block closes the pages it opened, and Ferrow when this script started it

Selectors: CSS with :has-text("x"), :text-is("x"), :visible; text=x, text="x", text=/re/i, role=button[name="x"],
nth=-1 and >> chains; same-origin frames and open shadow DOM are searched too. Like Playwright, an action on a
locator that matches several elements fails: use .first, .nth(i) or .filter(). Clicks, keys and text are native
browser input (isTrusted = true) and neither move the mouse pointer nor take the keyboard focus; `Page.last`
says how the last action was done. When native input is not possible an action fails, it does not fall back
to JavaScript events unless launch(js_events=True).

Agents and simple jobs: the raw tools (seconds, loose text matching), one method per tool:

    from ferrow import Ferrow
    b = Ferrow()                      # default profile; Ferrow(profile="work") for another profile
    tab = b.open("https://example.com")
    print(b.read())                   # page text + numbered elements
    b.click(text="More information")
    b.type("hello", field="Search", submit=True)
    b.upload(["/path/video.mp4"], text="Select file")
    b.wait(text="Uploaded", timeout=60)

The switch in Settings > AI agents of that profile must be on. Errors raise FerrowError with Ferrow's
message, waits that end without success FerrowTimeoutError.
"""
from __future__ import annotations

import base64
import http.client
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Callable, List, Optional, Union

__all__ = ["launch", "Browser", "Page", "Locator", "Ferrow", "FerrowError", "FerrowTimeoutError", "data_dir"]


class FerrowError(RuntimeError):
    pass


class FerrowTimeoutError(FerrowError, TimeoutError):
    """Something did not happen within the timeout."""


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


def _binary() -> str:
    """The Ferrow program itself (FERROW_EXE, or where it is installed)."""
    if os.environ.get("FERROW_EXE"):
        return os.environ["FERROW_EXE"]
    if sys.platform == "darwin":
        for app in (Path("/Applications/Ferrow.app"), Path.home() / "Applications/Ferrow.app"):
            if (app / "Contents/MacOS/ferrow").exists():
                return str(app / "Contents/MacOS/ferrow")
        raise FerrowError("Ferrow.app was not found in Applications (set FERROW_EXE).")
    return _app_command(None)[0]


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

    def call(self, name: str, /, **args: Any) -> dict:
        """Runs one tool; returns the raw MCP result ({content:[...]}). Raises FerrowError on errors."""
        args = {k: v for k, v in args.items() if v is not None}
        timeout = max(180.0, float(args.get("timeout") or 0) + 30)
        if "tab" not in args and self.tab is not None and name not in ("list_tabs", "open_tab", "list_downloads", "wait_download"):
            args["tab"] = self.tab
        try:
            status, raw = self._http(self._port, self._token, "POST", "/tool", {"name": name, "arguments": args}, timeout)
        except ConnectionRefusedError:  # restarted on another port; nothing was sent twice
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

    def text(self, name: str, /, **args: Any) -> str:
        return self._text(self.call(name, **args))

    # ------------------------------------------------------------------ helpers

    def open(self, url: str, background: bool = False) -> int:
        """New tab with url; it becomes the default tab of this object. Returns the tab id."""
        t = self.text("open_tab", url=url, background=background or None)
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

    def eval(self, script: str, arg: Any = None) -> Any:
        """Runs a function body in the page (use return, await is allowed); gives back the JSON value."""
        return json.loads(self.text("evaluate", script=script, arg=arg) or "null")

    def frames(self) -> list:
        """Frames of the page, also of other sites: [{"id", "url"}]. `eval_in` runs a script in one (macOS)."""
        return json.loads(self.text("list_frames"))

    def eval_in(self, frame: int, script: str, arg: Any = None) -> Any:
        return json.loads(self.text("evaluate", frame=frame, script=script, arg=arg) or "null")

    def choose_files(self, paths: list, timeout: float = 10) -> str:
        """Answers the file dialog the page opened ([] cancels it)."""
        return self.text("choose_files", paths=[str(Path(p).resolve()) for p in paths], timeout=timeout)

    def select(self, option: Any, ref: Optional[int] = None, *, text: Optional[str] = None, selector: Optional[str] = None) -> str:
        return self.text("select_option", option=option, ref=ref, text=text, selector=selector)

    def check(self, checked: bool = True, ref: Optional[int] = None, *, text: Optional[str] = None, selector: Optional[str] = None) -> str:
        return self.text("set_checkbox", checked=checked, ref=ref, text=text, selector=selector)

    def rect(self, ref: Optional[int] = None, *, text: Optional[str] = None, selector: Optional[str] = None) -> dict:
        return json.loads(self.text("element_rect", ref=ref, text=text, selector=selector))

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


# ---------------------------------------------------------------------- scripts (Playwright-like)

Match = Union[str, "re.Pattern[str]"]


def _rx(m: Any) -> Any:
    """A compiled pattern as {re, flags} for the page; strings stay."""
    if not isinstance(m, re.Pattern):
        return m
    src, flags = m.pattern, ""
    inline = re.match(r"\(\?([ims]+)\)", src)
    if inline:
        src = src[inline.end():]
    for f, c in ((re.I, "i"), (re.M, "m"), (re.S, "s")):
        if m.flags & f:
            flags += c
    return {"re": src, "flags": flags}


def _glob(url: str) -> str:
    """A Playwright URL glob (* ** ?) as a regular expression."""
    out, i = "", 0
    while i < len(url):
        if url.startswith("**", i):
            out, i = out + ".*", i + 2
        elif url[i] == "*":
            out, i = out + "[^/]*", i + 1
        else:
            out, i = out + re.escape(url[i]), i + 1
    return f"^{out}$"


def _held(button: str, modifiers: Optional[List[str]]) -> Optional[List[str]]:
    """Modifier keys of a click; other mouse buttons do not exist here (they would open the real context menu)."""
    if button != "left":
        raise FerrowError(f"Only left clicks are possible (button={button!r}).")
    return list(modifiers) if modifiers else None


def _paths(files: Any) -> List[str]:
    files = [files] if isinstance(files, (str, os.PathLike)) else list(files)
    return [str(Path(f).resolve()) for f in files]


def launch(profile: Optional[str] = None, *, timeout: float = 60_000, js_events: bool = False) -> "Browser":
    """Connects to the Ferrow of `profile`, or starts it with --automation: behind other windows, no
    questions, no session restore. Use it as a context manager, or call close()."""
    api = Ferrow.__new__(Ferrow)
    api.profile, api.dir, api._port, api._token, api.tab = profile, data_dir(profile), None, "", None
    started = None
    if not api._connect():
        args = [_binary(), *([] if profile in (None, "", "default") else ["--profile", profile]), "--automation"]
        flags = {"creationflags": 0x00000008 | 0x00000200} if os.name == "nt" else {"start_new_session": True}
        app = args[0].partition(".app/Contents/MacOS/")[0] + ".app" if ".app/Contents/MacOS/" in args[0] else None
        if app:  # macOS brings an app started from its binary to the front; `open -g` does not. -W: lives as long as Ferrow
            data = os.environ.get("FERROW_DATA")
            args = ["open", "-W", "-g", "-n", *(["--env", f"FERROW_DATA={data}"] if data else []), "-a", app, "--args", *args[1:]]
        started = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, **flags)
        until = time.time() + timeout / 1000
        while not api._connect():
            code = started.poll()
            if code == 3:
                raise FerrowError("AI agent access is turned off in this profile (Ferrow: Settings > AI agents).")
            if app and code is not None and not api._connect():  # `open` hides Ferrow's own exit code
                raise FerrowError("Ferrow ended while starting. Is AI agent access turned off in this profile (Settings > AI agents)?")
            if code is not None and code != 0:
                raise FerrowError(f"Ferrow ended while starting (exit code {code}).")
            if time.time() > until:
                started.kill()
                raise FerrowTimeoutError("Ferrow did not start in time.")
            time.sleep(0.1)
    return Browser(api, started, js_events)


class Browser:
    """A running Ferrow profile (also plays the part of Playwright's context)."""

    def __init__(self, api: Ferrow, process: Optional[subprocess.Popen], js_events: bool = False):
        self.api = api
        self.process = process  # set when launch() started Ferrow
        self.js_events = js_events
        self._timeout = 30_000.0
        self._mine: List[int] = []

    def __enter__(self) -> "Browser":
        return self

    def __exit__(self, *_: Any) -> None:
        self.close()

    @property
    def pages(self) -> List["Page"]:
        """Every web page that is open (not Ferrow's own pages, not incognito)."""
        tabs = json.loads(self.api.text("list_tabs", format="json"))
        return [Page(self, t["id"]) for t in tabs if t["url"] != "(Ferrow page)"]

    def new_page(self, url: str = "about:blank") -> "Page":
        """A new tab behind the one in front."""
        tab = int(self.api.text("open_tab", url=url, background=True).split()[1])
        self._mine.append(tab)
        return Page(self, tab)

    def set_default_timeout(self, timeout: float) -> None:
        self._timeout = timeout

    def close(self) -> None:
        """Closes the pages new_page() opened; ends Ferrow when launch() started it."""
        mine, self._mine = self._mine, []
        if self.process is None:
            for t in mine:
                try:
                    self.api.call("close_tab", tab=t)
                except FerrowError:
                    pass  # closed already
            return
        if self.process.poll() is not None:
            return
        try:
            status, _ = self.api._http(self.api._port, self.api._token, "POST", "/quit", {}, 10)
        except OSError:
            status = 200
        if status == 409:
            return  # the owner opened this profile meanwhile: it stays open
        try:
            self.process.wait(20)
        except subprocess.TimeoutExpired:
            self.process.terminate()


class _Scope:
    """What Page and Locator share: ways to find elements."""

    page: "Page"
    _chain: List[dict]
    _desc: str

    def _add(self, desc: str, *steps: dict) -> "Locator":
        return Locator(self.page, [*self._chain, *steps], f"{self._desc} {desc}".strip())

    def locator(self, selector: Union[str, "Locator"], *, has_text: Optional[Match] = None, has: Optional["Locator"] = None,
                has_not_text: Optional[Match] = None, has_not: Optional["Locator"] = None) -> "Locator":
        steps = list(selector._chain) if isinstance(selector, Locator) else [{"sel": selector}]
        l = self._add(selector._desc if isinstance(selector, Locator) else selector, *steps)
        return l.filter(has_text=has_text, has=has, has_not_text=has_not_text, has_not=has_not)

    def get_by_role(self, role: str, *, name: Optional[Match] = None, exact: bool = False) -> "Locator":
        st = {"role": role, "exact": exact}
        if name is not None:
            st["name"] = _rx(name)
        return self._add(f"role={role}" + (f"[{name!r}]" if name is not None else ""), st)

    def get_by_text(self, text: Match, *, exact: bool = False) -> "Locator":
        return self._add(f"text={text!r}", {"text": _rx(text), "exact": exact})

    def get_by_label(self, text: Match, *, exact: bool = False) -> "Locator":
        return self._add(f"label={text!r}", {"label": _rx(text), "exact": exact})

    def _by_attr(self, attr: str, text: Match, exact: bool) -> "Locator":
        return self._add(f"{attr}={text!r}", {"attr": attr, "value": _rx(text), "exact": exact})

    def get_by_placeholder(self, text: Match, *, exact: bool = False) -> "Locator":
        return self._by_attr("placeholder", text, exact)

    def get_by_title(self, text: Match, *, exact: bool = False) -> "Locator":
        return self._by_attr("title", text, exact)

    def get_by_alt_text(self, text: Match, *, exact: bool = False) -> "Locator":
        return self._by_attr("alt", text, exact)

    def get_by_test_id(self, test_id: Match) -> "Locator":
        return self._by_attr("data-testid", test_id, True)

    def frame_locator(self, selector: str) -> "Locator":
        """Only frames of the same origin can be searched."""
        return self.locator(selector)


class Locator(_Scope):
    """Elements found anew at every use; actions wait until the one element is ready."""

    def __init__(self, page: "Page", chain: List[dict], desc: str):
        self.page, self._chain, self._desc = page, chain, desc

    def __repr__(self) -> str:
        return f"<Locator {self._desc}>"

    def filter(self, *, has_text: Optional[Match] = None, has: Optional["Locator"] = None, has_not_text: Optional[Match] = None,
               has_not: Optional["Locator"] = None, visible: Optional[bool] = None) -> "Locator":
        st = {"has_text": _rx(has_text), "has": has and has._chain, "has_not_text": _rx(has_not_text), "has_not": has_not and has_not._chain, "visible": visible}
        st = {k: v for k, v in st.items() if v is not None}
        return self._add(f"filter({has_text or has or ''})", st) if st else self

    def nth(self, index: int) -> "Locator":
        return self._add(f"nth={index}", {"nth": index})

    @property
    def first(self) -> "Locator":
        return self.nth(0)

    @property
    def last(self) -> "Locator":
        return self.nth(-1)

    def or_(self, other: "Locator") -> "Locator":
        return self._add(f"or {other._desc}", {"or": other._chain})

    def and_(self, other: "Locator") -> "Locator":
        return self._add(f"and {other._desc}", {"and": other._chain})

    # -------------------------------------------------------------- actions

    def _do(self, tool: str, timeout: Optional[float] = None, **args: Any) -> str:
        return self.page._do(tool, timeout, locator=self._chain, strict=True, desc=self._desc, **args)

    def click(self, *, timeout: Optional[float] = None, force: bool = False, click_count: int = 1, button: str = "left",
              modifiers: Optional[List[str]] = None, **_: Any) -> None:
        self._do("click", timeout, force=force, double=click_count == 2, modifiers=_held(button, modifiers))

    def dblclick(self, *, timeout: Optional[float] = None, force: bool = False, **_: Any) -> None:
        self._do("click", timeout, force=force, double=True)

    def hover(self, *, timeout: Optional[float] = None, force: bool = False, **_: Any) -> None:
        self._do("hover", timeout, force=force)

    def fill(self, value: str, *, timeout: Optional[float] = None, **_: Any) -> None:
        self._do("type", timeout, text=value)

    def clear(self, *, timeout: Optional[float] = None) -> None:
        self.fill("", timeout=timeout)

    def press_sequentially(self, text: str, *, delay: float = 0, timeout: Optional[float] = None) -> None:
        """Types key by key at the end of the field."""
        self._do("type", timeout, text=text, keys=True, append=True, delay=delay)

    type = press_sequentially

    def press(self, key: str, *, timeout: Optional[float] = None, **_: Any) -> None:
        self._do("press_key", timeout, key=key)

    def focus(self, *, timeout: Optional[float] = None) -> None:
        self.evaluate("el => el.focus()", timeout=timeout)

    def set_checked(self, checked: bool, *, timeout: Optional[float] = None, force: bool = False, **_: Any) -> None:
        self._do("set_checkbox", timeout, checked=checked, force=force)

    def check(self, **kw: Any) -> None:
        self.set_checked(True, **kw)

    def uncheck(self, **kw: Any) -> None:
        self.set_checked(False, **kw)

    def select_option(self, value: Any = None, *, label: Any = None, index: Any = None, timeout: Optional[float] = None) -> None:
        many = lambda v: list(v) if isinstance(v, (list, tuple)) else [v]
        opts = many(value) if value is not None else [{"label": x} for x in many(label)] if label is not None else many(index)
        self._do("select_option", timeout, option=opts)

    def set_input_files(self, files: Any, *, timeout: Optional[float] = None, **_: Any) -> None:
        self._do("upload_file", timeout, paths=_paths(files))

    def drag_to(self, target: "Locator", *, timeout: Optional[float] = None, **_: Any) -> None:
        self._do("drag", timeout, to={"locator": target._chain, "strict": True, "desc": target._desc})

    def scroll_into_view_if_needed(self, *, timeout: Optional[float] = None) -> None:
        self._do("scroll", timeout)

    # -------------------------------------------------------------- state

    def _info(self) -> dict:
        return json.loads(self.page._do("element_rect", locator=self._chain, strict=True, desc=self._desc, format="json"))

    def count(self) -> int:
        return len(self.evaluate_all("els => els.map(() => 0)"))

    def all(self) -> List["Locator"]:
        return [self.nth(i) for i in range(self.count())]

    def is_visible(self, **_: Any) -> bool:
        return bool(self._info().get("visible"))

    def is_hidden(self, **_: Any) -> bool:
        return not self.is_visible()

    def _state(self, key: str, timeout: Optional[float]) -> Any:
        self.wait_for(state="attached", timeout=timeout)
        return self._info().get(key)

    def is_enabled(self, *, timeout: Optional[float] = None) -> bool:
        return bool(self._state("enabled", timeout))

    def is_disabled(self, *, timeout: Optional[float] = None) -> bool:
        return not self.is_enabled(timeout=timeout)

    def is_editable(self, *, timeout: Optional[float] = None) -> bool:
        return bool(self._state("editable", timeout))

    def is_checked(self, *, timeout: Optional[float] = None) -> bool:
        return bool(self._state("checked", timeout))

    def bounding_box(self, *, timeout: Optional[float] = None) -> Optional[dict]:
        self.wait_for(state="attached", timeout=timeout)
        i = self._info()
        return {k: i[k] for k in ("x", "y", "width", "height")} if i.get("visible") else None

    def wait_for(self, *, state: str = "visible", timeout: Optional[float] = None) -> None:
        self.page._do("wait_for", timeout, locator=self._chain, desc=self._desc, state=state)

    def evaluate(self, expression: str, arg: Any = None, *, timeout: Optional[float] = None) -> Any:
        """Runs a JS function (el, arg) on the element; waits until it exists."""
        until = time.time() + self.page._ms(timeout) / 1000
        while True:
            try:
                return json.loads(self.page._do("evaluate", timeout, locator=self._chain, strict=True, desc=self._desc, function=expression, arg=arg))
            except FerrowError as e:
                if "No element matches" not in str(e) and "gave no answer" not in str(e):
                    raise
                if time.time() > until:
                    raise FerrowTimeoutError(str(e)) from None
            time.sleep(0.1)

    def evaluate_all(self, expression: str, arg: Any = None) -> Any:
        return json.loads(self.page._do("evaluate", locator=self._chain, desc=self._desc, all=True, function=expression, arg=arg))

    def get_attribute(self, name: str, *, timeout: Optional[float] = None) -> Optional[str]:
        return self.evaluate("(el, n) => el.getAttribute(n)", name, timeout=timeout)

    def inner_text(self, *, timeout: Optional[float] = None) -> str:
        return self.evaluate("el => el.innerText ?? el.textContent", timeout=timeout)

    def text_content(self, *, timeout: Optional[float] = None) -> Optional[str]:
        return self.evaluate("el => el.textContent", timeout=timeout)

    def inner_html(self, *, timeout: Optional[float] = None) -> str:
        return self.evaluate("el => el.innerHTML", timeout=timeout)

    def input_value(self, *, timeout: Optional[float] = None) -> str:
        return self.evaluate("el => el.value ?? (el.control || {}).value ?? ''", timeout=timeout)

    def all_inner_texts(self) -> List[str]:
        return self.evaluate_all("els => els.map(e => e.innerText ?? e.textContent)")

    def all_text_contents(self) -> List[str]:
        return self.evaluate_all("els => els.map(e => e.textContent)")


class Page(_Scope):
    """One tab. Works in the background: the tab in front, the mouse pointer and the focus stay as they are."""

    def __init__(self, browser: Browser, tab: int):
        self.browser, self.context, self.tab, self.page = browser, browser, tab, self
        self._chain, self._desc = [], ""
        self._timeout: Optional[float] = None
        self.last = ""  # Ferrow's answer to the last action, e.g. "Clicked ... (native input)."
        self.keyboard, self.mouse = Keyboard(self), Mouse(self)

    def __eq__(self, other: object) -> bool:
        return isinstance(other, Page) and other.tab == self.tab and other.browser.api.dir == self.browser.api.dir

    def __hash__(self) -> int:
        return hash(self.tab)

    def _ms(self, timeout: Optional[float]) -> float:
        t = timeout if timeout is not None else self._timeout if self._timeout is not None else self.browser._timeout
        return t or 600_000  # 0 = no limit

    def _do(self, tool: str, timeout: Optional[float] = None, **args: Any) -> str:
        secs = self._ms(timeout) / 1000
        start = time.time()
        if not self.browser.js_events:
            args["js"] = False
        try:
            r = self.browser.api.text(tool, tab=self.tab, timeout=secs, wait=False, **args).strip()
            if tool not in ("evaluate", "element_rect", "wait_for"):
                self.last = r
            return r
        except FerrowError as e:
            if time.time() - start >= secs * 0.95:
                raise FerrowTimeoutError(str(e)) from None
            raise

    def set_default_timeout(self, timeout: float) -> None:
        self._timeout = timeout

    # -------------------------------------------------------------- navigation

    def goto(self, url: str, *, wait_until: str = "load", timeout: Optional[float] = None, **_: Any) -> None:
        self._load("navigate", wait_until, timeout, url=url)

    def reload(self, *, wait_until: str = "load", timeout: Optional[float] = None) -> None:
        self._load("reload", wait_until, timeout)

    def _load(self, tool: str, wait_until: str, timeout: Optional[float], **args: Any) -> None:
        r = self._do(tool, timeout, until="dom" if wait_until in ("domcontentloaded", "commit") else None, **args)
        if "(still loading)" in r.split("\n")[0]:
            raise FerrowTimeoutError(f"The page did not load in time: {args.get('url', self.url)}")
        if wait_until == "networkidle":
            self.wait_for_load_state("networkidle", timeout=timeout)

    def go_back(self, **_: Any) -> None:
        self._do("go_back")

    def go_forward(self, **_: Any) -> None:
        self._do("go_forward")

    @property
    def url(self) -> str:
        return self.evaluate("() => location.href")

    def title(self) -> str:
        return self.evaluate("() => document.title")

    def content(self) -> str:
        return self.evaluate("() => '<!DOCTYPE html>' + document.documentElement.outerHTML")

    def bring_to_front(self) -> None:
        self.browser.api.call("select_tab", tab=self.tab)

    def close(self) -> None:
        self.browser.api.call("close_tab", tab=self.tab)
        if self.tab in self.browser._mine:
            self.browser._mine.remove(self.tab)

    def is_closed(self) -> bool:
        return all(p.tab != self.tab for p in self.browser.pages)

    # -------------------------------------------------------------- waiting

    def wait_for_timeout(self, timeout: float) -> None:
        time.sleep(timeout / 1000)

    def wait_for_url(self, url: Union[Match, Callable[[str], bool]], *, timeout: Optional[float] = None, **_: Any) -> None:
        if callable(url):
            until = time.time() + self._ms(timeout) / 1000
            while not url(self.url):
                if time.time() > until:
                    raise FerrowTimeoutError(f"The address stayed {self.url}")
                time.sleep(0.1)
            return
        src = _rx(url)["re"] if isinstance(url, re.Pattern) else _glob(url)
        self._do("wait_for", timeout, url_regex=src)

    def wait_for_selector(self, selector: str, *, state: str = "visible", timeout: Optional[float] = None, **_: Any) -> Locator:
        l = self.locator(selector).first
        l.wait_for(state=state, timeout=timeout)
        return l

    def wait_for_function(self, expression: str, arg: Any = None, *, timeout: Optional[float] = None, **_: Any) -> Any:
        until = time.time() + self._ms(timeout) / 1000
        while True:
            v = self.evaluate(expression, arg)
            if v:
                return v
            if time.time() > until:
                raise FerrowTimeoutError("The condition did not come true in time.")
            time.sleep(0.1)

    def wait_for_load_state(self, state: str = "load", *, timeout: Optional[float] = None) -> None:
        until = time.time() + self._ms(timeout) / 1000
        quiet, seen = time.time(), None
        while True:
            ready, n = self.evaluate("() => [document.readyState, performance.getEntriesByType('resource').length]")
            if n != seen:
                quiet, seen = time.time(), n
            if ready == "complete" or (state == "domcontentloaded" and ready == "interactive"):
                if state != "networkidle" or time.time() - quiet > 0.5:
                    return
            if time.time() > until:
                raise FerrowTimeoutError(f"The page did not reach {state} in time.")
            time.sleep(0.1)

    def expect_file_chooser(self, *, timeout: Optional[float] = None) -> "_Expect":
        """`with page.expect_file_chooser() as fc: click`, then `fc.value.set_files(path)`."""
        return _Expect(lambda _: FileChooser(self, timeout))

    def expect_download(self, *, timeout: Optional[float] = None) -> "_Expect":
        """`with page.expect_download() as d: click`, then `d.value.save_as(path)`."""
        return _Expect(lambda start: Download(self, start, timeout))

    # -------------------------------------------------------------- page

    def evaluate(self, expression: str, arg: Any = None, *, timeout: Optional[float] = None) -> Any:
        """A JS expression or function (arg) => ...; promises are awaited; the result must be JSON."""
        return json.loads(self._do("evaluate", timeout, function=expression, arg=arg))

    def screenshot(self, *, path: Optional[Union[str, os.PathLike]] = None, **_: Any) -> bytes:
        """The visible part of the page (PNG)."""
        res = self.browser.api.call("screenshot", tab=self.tab)
        png = next((base64.b64decode(c["data"]) for c in res["content"] if c.get("type") == "image"), b"")
        if path:
            Path(path).write_bytes(png)
        return png

    def console(self, level: str = "all") -> str:
        """The page's console messages and script errors so far."""
        return self.browser.api.text("console_logs", tab=self.tab, level=level)

    def requests(self, filter: str = "") -> str:
        """The page's fetch/XHR requests so far (method, status, address)."""
        return self.browser.api.text("network_log", tab=self.tab, filter=filter)

    def dialogs(self, accept: bool = True, prompt_text: Optional[str] = None) -> str:
        """How alert/confirm/prompt are answered from now on (default: accept)."""
        return self.browser.api.text("handle_dialogs", tab=self.tab, accept=accept, prompt_text=prompt_text)

    # shortcuts with a selector, like Playwright's
    def click(self, selector: str, **kw: Any) -> None:
        self.locator(selector).click(**kw)

    def fill(self, selector: str, value: str, **kw: Any) -> None:
        self.locator(selector).fill(value, **kw)

    def press(self, selector: str, key: str, **kw: Any) -> None:
        self.locator(selector).press(key, **kw)

    def hover(self, selector: str, **kw: Any) -> None:
        self.locator(selector).hover(**kw)

    def set_input_files(self, selector: str, files: Any, **kw: Any) -> None:
        self.locator(selector).set_input_files(files, **kw)


class Keyboard:
    """Keys for the focused element of the page."""

    def __init__(self, page: Page):
        self._page = page

    def press(self, key: str, **_: Any) -> None:
        self._page._do("press_key", key=key)

    def type(self, text: str, *, delay: float = 0) -> None:
        self._page._do("type", text=text, keys=True, delay=delay)

    def insert_text(self, text: str) -> None:
        self._page._do("type", text=text)


class Mouse:
    """The page's own mouse (CSS px from the top left of the visible page); the real pointer stays put."""

    def __init__(self, page: Page):
        self._page, self._x, self._y, self._down = page, 0.0, 0.0, False

    def move(self, x: float, y: float, *, steps: int = 1) -> None:
        x0, y0 = self._x, self._y
        for i in range(1, max(1, steps) + 1):
            self._x, self._y = x0 + (x - x0) * i / max(1, steps), y0 + (y - y0) * i / max(1, steps)
            self._page._do("mouse", action="drag" if self._down else "move", x=self._x, y=self._y)

    def down(self, **_: Any) -> None:
        self._down = True
        self._page._do("mouse", action="down", x=self._x, y=self._y)

    def up(self, **_: Any) -> None:
        self._down = False
        self._page._do("mouse", action="up", x=self._x, y=self._y)

    def click(self, x: float, y: float, *, click_count: int = 1, button: str = "left", modifiers: Optional[List[str]] = None, **_: Any) -> None:
        self._x, self._y = x, y
        self._page._do("click", x=x, y=y, double=click_count == 2, modifiers=_held(button, modifiers))

    def dblclick(self, x: float, y: float, **_: Any) -> None:
        self.click(x, y, click_count=2)

    def wheel(self, delta_x: float, delta_y: float) -> None:
        self._page._do("scroll", x=self._x, y=self._y, dx=delta_x, dy=delta_y)


class _Expect:
    """`with ... as e:` and afterwards `e.value`."""

    def __init__(self, make: Callable[[float], Any]):
        self._make, self._value = make, None

    def __enter__(self) -> "_Expect":
        self._start = time.time()
        return self

    def __exit__(self, kind: Any, *_: Any) -> None:
        if kind is None:
            self._value = self._make(self._start)

    @property
    def value(self) -> Any:
        return self._value


class FileChooser:
    def __init__(self, page: Page, timeout: Optional[float]):
        self.page, self._timeout = page, timeout

    def set_files(self, files: Any, *, timeout: Optional[float] = None) -> None:
        """Gives the files to the dialog the page opened; [] cancels it."""
        self.page._do("choose_files", timeout if timeout is not None else self._timeout, paths=_paths(files))


class Download:
    """A finished download (Ferrow saves it in its download folder)."""

    def __init__(self, page: Page, start: float, timeout: Optional[float]):
        line = page._do("wait_download", timeout, recent=max(0.0, time.time() - start) + 1)
        self._path = Path(line.split("-> ", 1)[-1].strip())
        self.suggested_filename = self._path.name

    def path(self) -> Path:
        return self._path

    def save_as(self, path: Union[str, os.PathLike]) -> None:
        Path(path).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(self._path, path)

    def delete(self) -> None:
        self._path.unlink(missing_ok=True)


if __name__ == "__main__":
    b = Ferrow(profile=os.environ.get("FERROW_PROFILE"))
    print(b.tabs())
