#!/usr/bin/env python3
"""Draws the store images with measured numbers (no browser names or logos in what is published).

  python3 store/compare/make.py      -> store/screenshots/windows/compare.png (1920x1080, Microsoft Store),
                                        store/screenshots/{phone,tablet7,tablet10}/default/03_measured.png (Google Play)
Numbers: windows.json = bench.json of workflow bench.yml, android.json = blocker on and off on the emulator.
Turkish advertising rules (Ticari Reklam Yönetmeliği, article 8) forbid naming rivals in a comparison, so the published image
says Browser A and B; `--named` draws store/compare/named.png with the names, for the owner only, not for publishing.
Google Play forbids comparisons with other apps, so its image shows only Ferrow with its ad blocker on and off.
"""
import base64, glob, json, os, subprocess, sys, tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
STORE = HERE.parent
SHELL = sorted(glob.glob(os.path.expanduser("~/Library/Caches/ms-playwright/chromium_headless_shell-*/*/*headless*shell")))[-1]
ICON = "data:image/png;base64," + base64.b64encode((STORE / "icon_512.png").read_bytes()).decode()
CSS = """@font-face{font-family:SF;src:url(file:///System/Library/Fonts/SFNS.ttf);font-weight:100 900}
*{box-sizing:border-box;margin:0}
body{width:100vw;height:100vh;overflow:hidden;color:#F1F5F9;display:flex;flex-direction:column;font-family:SF,sans-serif;
background:radial-gradient(60vw 60vh at 90% 8%,#1c6187 0,transparent 70%),radial-gradient(50vw 50vh at 0 70%,#1a3766 0,transparent 70%),#0F1113}
.bar{height:var(--h);border-radius:8px;background:#56657a}.me .bar{background:#38BDF8}
.row{display:grid;align-items:center}.me{color:#fff;font-weight:700}.row:not(.me){color:#c3ccd8}
.v{font-variant-numeric:tabular-nums;white-space:nowrap}"""


def shot(html, css, w, h, out, scale=1):
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as t:
        p = Path(t) / "a.html"
        p.write_text(f"<!doctype html><meta charset=utf-8><style>{CSS}{css}</style>{html}", encoding="utf-8")
        subprocess.run([SHELL, "--headless", "--hide-scrollbars", f"--force-device-scale-factor={scale}", f"--window-size={w},{h}", f"--screenshot={out}", p.as_uri()], check=True, stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
    print(out)


def bars(rows, fmt):
    top = max(v for _, v in rows)
    return "".join(f"<div class='row{' me' if n.startswith('Ferrow') or n == 'Blocker on' else ''}'><span>{n}</span><div><div class=bar style='width:{max(1.5, v / top * 100):.1f}%'></div></div><span class=v>{fmt(v)}</span></div>" for n, v in rows)


def windows(named=False):
    d = json.loads((HERE / "windows.json").read_text())
    s = d["summary"]
    names = [("Ferrow", "Ferrow"), *((n, f"{n} {s[n]['version'].split('/')[1].split('.')[0]}" if named else f"Browser {'AB'[i]}") for i, n in enumerate(("Chrome", "Edge")))]
    get = lambda k: [(label, s[n][k]) for n, label in names]
    less = lambda k: round((1 - s["Ferrow"][k] / min(s[n][k] for n in ("Chrome", "Edge"))) * 100)
    cards = [("Memory", "memory_mb", lambda v: f"{v / 1024:.1f} GB", f"{less('memory_mb')}% less memory"),
             ("Average time until a page is loaded", "load_s", lambda v: f"{v:.1f} s", f"{less('load_s')}% shorter load time"),
             ("Connections to ad and tracker servers", "ad_connections", lambda v: f"{v:,.0f}", f"{less('ad_connections')}% fewer ad connections"),
             ("Connections in total", "connections", lambda v: f"{v:,.0f}", f"{less('connections')}% fewer connections")]  # data_mb is left out: it varied too much between the runs
    for k in ("memory_mb", "connections", "ad_connections", "load_s"):
        of = lambda r: sum(v[1] for v in r["loads"].values()) if k == "load_s" else r[k]
        worst, best = max(of(r) for r in d["runs"] if r["browser"] == "Ferrow"), min(of(r) for r in d["runs"] if r["browser"] != "Ferrow")
        assert worst < best, f"{k}: not ahead in every run, do not claim it"
    html = f"<header><img src='{ICON}'><div><h1>Lighter and faster, measured</h1><p>The same {len(d['pages'])} web pages open in tabs</p></div></header><main>" + "".join(
        f"<section><h2>{big}</h2><h3>{t}</h3>{bars(get(k), f)}</section>" for t, k, f, big in cards) + (
        f"</main><footer>Measured {d['date']} on a clean Windows virtual machine ({d['cpus']} CPU cores, {d['ram_gb']} GB RAM), new profiles, default settings, median of {len(d['runs']) // len(s)} runs. "
        f"Ad servers as listed by EasyList and EasyPrivacy. Percentages are against the better of the two other browsers. Ferrow {s['Ferrow']['version'].split('-')[0]}. Results differ by page and computer. {'' if named else 'Browsers A and B: two widely used Windows browsers, current versions. '}Method and raw data are public in Ferrow's repository.</footer>")
    shot(html, """body{padding:56px 88px 48px}header{display:flex;gap:32px;align-items:center}header img{width:112px;border-radius:10px}h1{font-size:68px;letter-spacing:-1.5px;line-height:1.1}
header p{font-size:31px;color:#c3ccd8;margin-top:6px}main{display:grid;grid-template-columns:1fr 1fr;gap:28px;margin-top:44px;flex:1}section{background:#1b2027e6;border-radius:10px;padding:30px 40px;--h:32px;display:flex;flex-direction:column;justify-content:center}
h2{font-size:48px;color:#38BDF8;letter-spacing:-.5px}h3{font-size:26px;font-weight:500;color:#c3ccd8;margin:4px 0 20px}.row{grid-template-columns:140px 1fr 110px;gap:18px;font-size:26px;height:50px}.v{text-align:right}
footer{font-size:19px;line-height:1.45;color:#a9b4c2;margin-top:28px}""", 1920, 1080, HERE / "named.png" if named else STORE / "screenshots/windows/compare.png")


def android():
    d = json.loads((HERE / "android.json").read_text())
    on, off = d["on"], d["off"]
    cards = [(k, t, f) for k, t, f in (("data_mb", "Data loaded", lambda v: f"{v:.0f} MB"), ("pss_mb", "Memory", lambda v: f"{v:,.0f} MB")) if on[k] < off[k] * 0.95]
    word = {"data_mb": "less data", "pss_mb": "less memory"}
    html = "<h1>Less to load,<br>more to read</h1><p class=s>Ferrow with its ad blocker on and off</p><main>" + "".join(
        f"<section><h2>{round((1 - on[k] / off[k]) * 100)}%</h2><h3>{word[k]}</h3>{bars([('Blocker on', on[k]), ('Blocker off', off[k])], f)}</section>" for k, t, f in cards) + (
        f"<section><h2>{on['blocked']:,}</h2><h3>ad and tracker requests blocked</h3></section></main>"
        f"<footer>{d['pages']} web pages, mostly news, opened in tabs. Measured {d['date']} on an Android {d['android']} emulator, median of {d['rounds']} runs. Results differ by page and device.</footer>")
    css = """body{padding:110px 64px 90px}h1{font-size:92px;line-height:1.05;letter-spacing:-2px;text-align:center}.s{font-size:38px;text-align:center;color:#d5dde7;margin-top:24px}main{margin-top:64px;display:grid;gap:30px;flex:1;grid-template-rows:5fr 5fr 3fr}
section{background:#1b2027e6;border-radius:10px;padding:34px 44px;--h:42px;display:flex;flex-direction:column;justify-content:center}h2{font-size:124px;line-height:1;color:#38BDF8;letter-spacing:-3px}h3{font-size:44px;font-weight:600;margin:10px 0 24px}section:last-child h3{margin-bottom:0}
.row{grid-template-columns:200px 1fr 180px;gap:20px;font-size:35px;height:70px}.v{text-align:right}footer{font-size:25px;line-height:1.4;color:#a9b4c2;margin-top:32px}"""
    shot(html, css, 1080, 1920, STORE / "screenshots/phone/default/03_measured.png")
    from PIL import Image
    for t in ("tablet7", "tablet10"):
        w, h = Image.open(sorted((STORE / f"screenshots/{t}/default").glob("0[1-8]*.png"))[0]).size
        k = h / 1920
        shot(html, css + f"body{{padding-left:{max(64, (w / k - 1000) / 2):.0f}px;padding-right:{max(64, (w / k - 1000) / 2):.0f}px}}", round(w / k), 1920, STORE / f"screenshots/{t}/default/03_measured.png", k)


if __name__ == "__main__":
    if (HERE / "windows.json").exists():
        windows("--named" in sys.argv)
    if (HERE / "android.json").exists():
        android()
