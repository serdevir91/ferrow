"""Interaction test of the new tab page (desktop/src/home.html) without the app.

Serves the page at http://ferrow.home/ (its address on Windows) with the same CSP as home.rs to
headless Chromium, the engine family of WebView2, and records what the page posts to the app.
Needs Python Playwright:  python scripts/home_page_test.py [screenshot folder]
"""
import base64
import json
import pathlib
import re
import sys

from playwright.sync_api import sync_playwright

SRC = pathlib.Path(__file__).resolve().parent.parent / "desktop/src"
DEFAULT = json.loads((SRC / "home_fixture.json").read_text())["default"]
CSP = re.search(r'format!\("(default-src [^"]+)"\)', (SRC / "home.rs").read_text()).group(1).replace("{nonce}", "abc")
TOKEN = "t" * 24
EVIL = '<img src=x onerror="window.pwned=1"><script>window.pwned=1</script>'


def html(state):
    data = json.dumps(state).replace("<", "\\u003c")
    page = (SRC / "home.html").read_text().replace("/*STATE*/", f"window.HOME={data};", 1).replace("__NONCE__", "abc")
    css = ":root{--accent:#38BDF8;--on-accent:#000}" + (SRC / "motion.css").read_text()
    js = (SRC / "motion.js").read_text()  # look::inject
    return page.replace("</head>", f"<style id=ferrow-theme>{css}</style><script nonce=abc>{js}</script></head>", 1)


def main():
    shots = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else None
    with sync_playwright() as p:
        browser = p.chromium.launch()

        def open_page(layout=None, data=None, private=False, size=(1200, 800), **ctx):
            c = browser.new_context(viewport={"width": size[0], "height": size[1]}, **ctx)
            pg = c.new_page()
            pg.sent, pg.asked, pg.errors = [], [], []
            state = {"private": True} if private else {"token": TOKEN, "layout": layout or json.loads(json.dumps(DEFAULT)), "data": data or {}}

            def route(r):
                pg.asked.append(r.request.url)
                if "/bg-" in r.request.url:
                    r.fulfill(body=picture(pg), content_type="image/jpeg")
                elif r.request.url.split("#")[0] == "http://ferrow.home/":
                    r.fulfill(body=html(state), content_type="text/html; charset=utf-8", headers={"Content-Security-Policy": CSP})
                else:
                    r.abort()

            c.route("**/*", route)
            c.expose_function("__send", lambda m: pg.sent.append(json.loads(m)))
            c.add_init_script("window.ipc={postMessage:m=>window.__send(m)}")
            pg.on("pageerror", lambda e: pg.errors.append(str(e)))
            pg.on("console", lambda m: pg.errors.append(m.text) if m.type == "error" else None)
            pg.goto("http://ferrow.home/")
            return pg

        def picture(_):
            return base64.b64decode(pic)

        def saved(pg):
            pg.wait_for_timeout(700)
            return json.loads([m for m in pg.sent if m["k"] == "save"][-1]["data"])

        def order(pg):
            return pg.eval_on_selector_all("#grid>.w:not(.leaving)", "a=>a.map(e=>e.dataset.type)")

        blank = browser.new_page()
        pic = blank.evaluate("""()=>{const c=document.createElement('canvas');c.width=4000;c.height=3000;const x=c.getContext('2d');
            const g=x.createLinearGradient(0,0,4000,3000);g.addColorStop(0,'#fff3c0');g.addColorStop(1,'#203a70');x.fillStyle=g;x.fillRect(0,0,4000,3000);
            return c.toDataURL('image/jpeg',.9).split(',')[1]}""")

        # 1. Default page: widgets, no request except the page itself, no CSP error.
        pg = open_page()
        assert order(pg) == ["search", "shortcuts", "stats"], order(pg)
        assert pg.asked == ["http://ferrow.home/"], pg.asked

        # 2. Edit mode: drag a widget, move with the keyboard, change size, remove, add.
        pg.click("#tune")
        pg.wait_for_timeout(500)  # the widgets glide to their places
        grip = pg.locator("#grid>.w[data-type=stats] .ctl .grab").bounding_box()
        goal = pg.locator("#grid>.w[data-type=search]").bounding_box()
        pg.mouse.move(grip["x"] + 8, grip["y"] + 8)
        pg.mouse.down()
        pg.mouse.move(goal["x"] + 300, goal["y"] + 60, steps=12)
        pg.mouse.move(goal["x"] + 300, goal["y"] + 12, steps=6)
        pg.mouse.up()
        assert order(pg)[0] == "stats", order(pg)
        assert [w["type"] for w in saved(pg)["widgets"]] == order(pg)
        pg.wait_for_timeout(400)
        # Downwards over a taller widget, and every pixel of the way gives a stable order.
        grip = pg.locator("#grid>.w[data-type=stats] .ctl .grab").bounding_box()
        goal = pg.locator("#grid>.w[data-type=shortcuts]").bounding_box()
        pg.mouse.move(grip["x"] + 8, grip["y"] + 8)
        pg.mouse.down()
        pg.mouse.move(grip["x"] + 8, goal["y"] + goal["height"] - 10, steps=80)
        pg.mouse.up()
        assert order(pg) == ["search", "shortcuts", "stats"], order(pg)
        pg.focus("#grid>.w[data-type=stats] .ctl .grab")
        pg.keyboard.press("ArrowUp")
        pg.keyboard.press("ArrowUp")
        assert order(pg)[0] == "stats", order(pg)
        # A shortcut moves by dragging the tile itself, and the drop does not open it.
        pg.wait_for_timeout(500)
        tile, third = (pg.locator(".tile").nth(i).bounding_box() for i in (0, 2))
        names = [x["name"] for x in DEFAULT["shortcuts"]]
        pg.mouse.move(tile["x"] + 40, tile["y"] + 30)
        pg.mouse.down()
        pg.mouse.move(third["x"] + third["width"] - 12, third["y"] + 30, steps=20)
        pg.mouse.up()
        got = [x["name"] for x in saved(pg)["shortcuts"]]
        assert got[:3] == [names[1], names[2], names[0]] and pg.url.endswith("home/"), (got, tile, third, pg.url)
        # While editing, a click on a tile edits it and does not leave the page.
        pg.locator(".tile a").first.click()
        assert pg.input_value("#modal input >> nth=0") == DEFAULT["shortcuts"][1]["url"]
        pg.keyboard.press("Escape")
        assert pg.locator("#modal").count() == 0 and pg.locator("#panel").is_visible()
        pg.focus("#grid>.w[data-type=stats] .ctl .grab")
        pg.keyboard.press("ArrowDown")
        assert order(pg)[1] == "stats", order(pg)
        for name in ["Clock", "Notes", "Bookmarks", "Recently closed", "Downloads", "To-do", "Weather"]:
            pg.locator("#panel .chips button", has_text=name).click()
        pg.wait_for_timeout(300)  # the empty list of buttons closes its place first
        assert len(order(pg)) == 10 and pg.locator("#panel .chips").count() == 0
        pg.click("#panel [aria-label='Notes: wide']")
        pg.click("#panel [aria-label='Remove Downloads from the page']")
        s = saved(pg)
        assert next(w for w in s["widgets"] if w["type"] == "notes")["size"] == "wide" and not any(w["type"] == "downloads" for w in s["widgets"])
        assert not [u for u in pg.asked if "ferrow.home" not in u], pg.asked

        # 3. Own picture: scaled and encoded in the page, then shown from the app's address.
        pg.set_input_files("#file", {"name": "a.jpg", "mimeType": "image/jpeg", "buffer": base64.b64decode(pic)})
        pg.wait_for_function("()=>!document.querySelector('#panel .hint[role=status]')||true")
        for _ in range(50):
            got = [m for m in pg.sent if m["k"] == "picture"]
            if got:
                break
            pg.wait_for_timeout(100)
        f = json.loads(got[0]["data"])
        raw = base64.b64decode(f["jpeg"])
        assert raw[:3] == b"\xff\xd8\xff" and len(raw) < 4_000_000 and 0 <= f["lo"] < f["hi"] <= 255 and re.fullmatch(r"#[0-9a-f]{6}", f["color"])
        w = pg.evaluate("async b=>{const i=new Image();i.src='data:image/jpeg;base64,'+b;await i.decode();return i.naturalWidth}", f["jpeg"])
        assert w == 2560, w
        lay = saved(pg)
        lay["bg"] = {**lay["bg"], "kind": "image", "image": {"rev": 7, "color": f["color"], "lo": f["lo"], "hi": f["hi"], "preview": f["preview"]}}
        pg.evaluate("l=>F.home({},l)", lay)
        pg.wait_for_timeout(500)
        assert any(f"/bg-7-{TOKEN}" in u for u in pg.asked), pg.asked
        pg.set_input_files("#file", {"name": "a.png", "mimeType": "image/png", "buffer": b"not a picture"})
        pg.wait_for_selector("text=This picture could not be opened")
        if shots:
            pg.screenshot(path=str(shots / "chromium-edit-picture.png"))

        # 4. Reset asks first.
        pg.click("#panel >> text=Reset to default")
        assert not [m for m in pg.sent if m["k"] == "reset"]
        pg.click("#modal >> text=Cancel")
        assert not [m for m in pg.sent if m["k"] == "reset"]
        pg.click("#panel >> text=Reset to default")
        pg.click("#modal button[type=submit]")
        pg.wait_for_timeout(200)
        assert [m for m in pg.sent if m["k"] == "reset"]
        assert not [e for e in pg.errors], pg.errors

        # 5. User text is text: hostile names, notes, tasks, titles, file names, cities.
        lay = json.loads(json.dumps(DEFAULT))
        lay["shortcuts"] = [{"name": EVIL, "url": "https://example.com/"}]
        lay["widgets"] += [{"type": t, "size": "medium"} for t in ("notes", "todo", "bookmarks", "closed", "downloads")] + [{"type": "weather", "size": "medium", "unit": "c", "city": {"name": EVIL, "lat": 1, "lon": 2}}]
        data = {"notes": [{"id": 1, "text": EVIL, "time": 1}], "todo": [{"id": 1, "text": EVIL, "done": False}], "bookmarks": [{"url": "https://e.com/", "title": EVIL}],
                "closed": [{"url": "https://e.com/", "title": EVIL}], "downloads": [{"id": 1, "name": EVIL, "status": "running", "done": 1, "total": 9, "speed": 1, "eta": 1}], "weather": {"cities": [], "error": ""}}
        pg = open_page(lay, data)
        pg.wait_for_timeout(300)
        assert pg.evaluate("window.pwned") is None and pg.locator("#grid img, #grid script").count() == 0
        assert pg.locator("#grid").inner_text().count("onerror") >= 5

        # 6. To-do, shortcut dialog, address check.
        pg.fill("[data-type=todo] input.in", "Buy <b>milk</b>")
        pg.keyboard.press("Enter")
        pg.click(".tile.add button")
        pg.fill("#modal input >> nth=0", "javascript:alert(1)")
        pg.click("#modal button[type=submit]")
        assert pg.locator("#modal .err").is_visible()
        pg.fill("#modal input >> nth=0", "example.org/a")
        pg.click("#modal button[type=submit]")
        assert saved(pg)["shortcuts"][1]["url"] == "https://example.org/a"
        assert [m["data"] for m in pg.sent if m["k"] == "todoAdd"] == ["Buy <b>milk</b>"]
        assert not pg.errors, pg.errors

        # 7. Incognito page: nothing of the user, nothing sent, no edit button.
        pg = open_page(private=True)
        assert pg.locator("#tune").is_hidden() and not pg.sent and pg.locator(".w").count() == 0

        # 8. No sideways scrolling from narrow to wide, with every widget and the edit panel.
        for width in (320, 480, 700, 900, 1280, 2200):
            pg = open_page(lay, data, size=(width, 800))
            assert pg.evaluate("document.documentElement.scrollWidth") <= width, width
            pg.click("#tune")
            assert pg.evaluate("document.documentElement.scrollWidth") <= width, (width, "edit")
            pg.context.close()
        browser.close()
    print("home page test passed")


if __name__ == "__main__":
    main()
