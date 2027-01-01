#!/usr/bin/env python3
"""Ferrow next to the other browsers of a Windows machine: memory, data, ad connections and load time of the same pages.

  python scripts/bench_windows.py <ferrow.exe> <folder with easylist.txt and easyprivacy.txt> [rounds]

Every browser starts with an empty profile and its default settings, opens the same pages one after the other in
tabs of their own, and reaches the internet through one local proxy that counts bytes and host names (the content
stays encrypted). Memory = unique set size of the browser and all its child processes with every tab open.
Writes bench.json. Needs psutil and websocket-client. Workflow: bench.yml.
"""
import json, os, re, shutil, socket, statistics, subprocess, sys, tempfile, threading, time, urllib.request
from pathlib import Path
import psutil, websocket, winreg, ctypes

FERROW, LISTS = sys.argv[1], Path(sys.argv[2])
ROUNDS = int(sys.argv[3]) if len(sys.argv) > 3 else 3
PAGES = ["https://www.cnn.com", "https://www.theguardian.com/international", "https://www.dailymail.co.uk", "https://www.forbes.com", "https://www.cnet.com",
         "https://www.theverge.com", "https://www.techradar.com", "https://www.espn.com", "https://www.weather.com", "https://www.independent.co.uk",
         "https://www.hurriyet.com.tr", "https://www.sozcu.com.tr", "https://en.wikipedia.org/wiki/Web_browser", "https://github.com/trending", "https://www.imdb.com"]
DWELL, SETTLE = 12, 30
PF, PF86 = os.environ.get("ProgramFiles", ""), os.environ.get("ProgramFiles(x86)", "")
OTHERS = {"Chrome": [rf"{PF}\Google\Chrome\Application\chrome.exe", rf"{PF86}\Google\Chrome\Application\chrome.exe"],
          "Edge": [rf"{PF86}\Microsoft\Edge\Application\msedge.exe", rf"{PF}\Microsoft\Edge\Application\msedge.exe"]}

# Host names the lists block completely: "||host^" with no path and no exception for single sites.
ADS = set()
for f in ("easylist.txt", "easyprivacy.txt"):
    for line in (LISTS / f).read_text(encoding="utf-8").splitlines():
        if m := re.fullmatch(r"\|\|([a-z0-9.-]+)\^(\$third-party)?", line):
            ADS.add(m[1])


def is_ad(host):
    p = host.lower().split(".")
    return any(".".join(p[i:]) in ADS for i in range(len(p) - 1))


class Proxy:
    def __init__(self):
        self.down = self.up = 0
        self.hosts = []
        self.lock = threading.Lock()
        self.s = socket.create_server(("127.0.0.1", 0), backlog=512)
        self.port = self.s.getsockname()[1]
        threading.Thread(target=self.loop, daemon=True).start()

    def loop(self):
        while True:
            try:
                c, _ = self.s.accept()
            except OSError:
                return
            threading.Thread(target=self.serve, args=(c,), daemon=True).start()

    def serve(self, c):
        try:
            head = b""
            while b"\r\n\r\n" not in head:
                b = c.recv(65536)
                if not b:
                    return c.close()
                head += b
            method, target, _ = head.split(b"\r\n", 1)[0].decode("latin-1").split(" ", 2)
            if method == "CONNECT":
                host, port = target.rsplit(":", 1)
            else:
                at = re.match(r"http://([^/:]+)(?::(\d+))?", target)
                host, port = at[1], at[2] or 80
            with self.lock:
                self.hosts.append(host)
            o = socket.create_connection((host.strip("[]"), int(port)), 15)
            o.settimeout(None)
            if method == "CONNECT":
                c.sendall(b"HTTP/1.1 200 OK\r\n\r\n")
            else:
                o.sendall(re.sub(rb"(?i)\r\nproxy-connection:[^\r]*", b"\r\nConnection: close", head))
            threading.Thread(target=self.pump, args=(c, o, False), daemon=True).start()
            self.pump(o, c, True)
        except (OSError, ValueError, TypeError):
            c.close()

    def pump(self, a, b, down):
        try:
            while d := a.recv(262144):
                with self.lock:
                    if down:
                        self.down += len(d)
                    else:
                        self.up += len(d)
                b.sendall(d)
        except OSError:
            pass
        for s in (a, b):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            s.close()


def tree(pid):
    try:
        p = psutil.Process(pid)
        return [p, *p.children(recursive=True)]
    except psutil.NoSuchProcess:
        return []


def memory(pid):
    total = 0
    for p in tree(pid):
        try:
            total += p.memory_full_info().uss
        except psutil.Error:
            pass
    return total


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


LOAD = "(()=>{const n=performance.getEntriesByType('navigation')[0];return n?JSON.stringify([n.domContentLoadedEventEnd,n.loadEventEnd,document.title]):null})()"


class Chromium:
    def __init__(self, exe, prof, proxy):
        self.port = free_port()
        self.p = subprocess.Popen([exe, f"--user-data-dir={prof}", f"--remote-debugging-port={self.port}", "--remote-allow-origins=*",
                                   "--no-first-run", "--no-default-browser-check", "--window-size=1280,900", "about:blank"])
        self.pid = self.p.pid
        for _ in range(60):
            try:
                self.http("/json/version")
                break
            except OSError:
                time.sleep(0.5)
        self.version = self.http("/json/version")["Browser"]

    def http(self, path, method="GET"):
        return json.load(urllib.request.build_opener(urllib.request.ProxyHandler({})).open(urllib.request.Request(f"http://127.0.0.1:{self.port}{path}", method=method), timeout=20))

    def open(self, url):
        return self.http("/json/new?" + url, "PUT")["webSocketDebuggerUrl"]

    def timing(self, tab):
        w = websocket.create_connection(tab, timeout=20, suppress_origin=True)
        w.send(json.dumps({"id": 1, "method": "Runtime.evaluate", "params": {"expression": LOAD}}))
        while (r := json.loads(w.recv())).get("id") != 1:
            pass
        w.close()
        return r["result"]["result"].get("value")

    def close(self):
        pass


class Ferrow:
    def __init__(self, exe, prof, proxy):
        env = {**os.environ, "FERROW_DATA": str(prof), "CI": "1"}
        self.p = subprocess.Popen([exe], env=env)
        self.pid = self.p.pid
        bridge = Path(prof) / "bridge.json"
        for _ in range(60):
            if bridge.exists() and str(self.pid) in bridge.read_text():
                break
            time.sleep(0.5)
        self.mcp = subprocess.Popen([exe, "--mcp"], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8")
        self.version = self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "bench", "version": "1"}})["serverInfo"]["version"]

    def rpc(self, method, params):
        self.mcp.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}) + "\n")
        self.mcp.stdin.flush()
        return json.loads(self.mcp.stdout.readline())["result"]

    def tool(self, name, **args):
        return " ".join(c.get("text", "") for c in self.rpc("tools/call", {"name": name, "arguments": args})["content"])

    def open(self, url):
        t = self.tool("open_tab", url=url, timeout=1)
        m = re.search(r"tab (\d+)", t)
        if not m:
            print("open_tab:", t[:200])
        return int(m[1]) if m else None

    def timing(self, tab):
        r = self.tool("evaluate", tab=tab, script="return " + LOAD)
        try:
            return json.loads(r)
        except ValueError:
            return None

    def close(self):
        self.mcp.kill()


def system_proxy(port):
    """The same way for all of them: the proxy of the Windows settings."""
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Internet Settings", 0, winreg.KEY_SET_VALUE) as k:
        winreg.SetValueEx(k, "ProxyServer", 0, winreg.REG_SZ, f"127.0.0.1:{port}")
        winreg.SetValueEx(k, "ProxyOverride", 0, winreg.REG_SZ, "127.0.0.1;localhost;<local>")
        winreg.SetValueEx(k, "ProxyEnable", 0, winreg.REG_DWORD, 1)
    for option in (39, 37):  # settings changed, refresh
        ctypes.windll.wininet.InternetSetOptionW(0, option, 0, 0)


def run(name, make):
    prof = tempfile.mkdtemp(prefix="bench-")
    proxy = Proxy()
    system_proxy(proxy.port)
    b = make(prof, proxy.port)
    time.sleep(12)  # first-start work of the browser itself is not counted
    with proxy.lock:
        proxy.down = proxy.up = 0
        proxy.hosts.clear()
    tabs = []
    for u in PAGES:
        t = time.time()
        tabs.append(b.open(u))
        time.sleep(max(0, DWELL - (time.time() - t)))
    time.sleep(SETTLE)
    down, hosts = proxy.down, list(proxy.hosts)
    mem, procs = memory(b.pid), len(tree(b.pid))
    loads = {}
    for u, t in zip(PAGES, tabs):
        try:
            v = json.loads(b.timing(t) or "null")
        except Exception as e:
            v = None
            print("timing", name, u, repr(e)[:200])
        loads[u] = v
    b.close()
    for p in reversed(tree(b.pid)):
        try:
            p.kill()
        except psutil.Error:
            pass
    proxy.s.close()
    time.sleep(3)
    shutil.rmtree(prof, ignore_errors=True)
    ads = [h for h in hosts if is_ad(h)]
    if not hosts:
        sys.exit(f"{name} did not use the proxy")
    r = {"browser": name, "version": b.version, "memory_mb": round(mem / 2**20), "processes": procs, "data_mb": round(down / 1e6, 1), "connections": len(hosts),
         "ad_connections": len(ads), "ad_hosts": len(set(ads)), "loads": loads}
    print(json.dumps({k: v for k, v in r.items() if k != "loads"}), "loaded", sum(bool(v and v[1]) for v in loads.values()), "of", len(PAGES), flush=True)
    return r


makers = {"Ferrow": lambda d, p: Ferrow(FERROW, d, p)}
for n, paths in OTHERS.items():
    if exe := next((x for x in paths if os.path.exists(x)), None):
        makers[n] = lambda d, p, exe=exe: Chromium(exe, d, p)
runs, names = [], list(makers)
for i in range(ROUNDS):
    for n in names[i % len(names):] + names[:i % len(names)]:  # another one first in every round
        runs.append(run(n, makers[n]))
summary = {}
for n in names:
    mine = [r for r in runs if r["browser"] == n]
    # Only pages that finished loading in every run of every browser count for the time.
    ok = [u for u in PAGES if all(r["loads"][u] and r["loads"][u][1] > 0 for r in runs)]
    summary[n] = {"version": mine[0]["version"], **{k: statistics.median(r[k] for r in mine) for k in ("memory_mb", "data_mb", "connections", "ad_connections", "ad_hosts")},
                  "load_s": round(statistics.median(sum(r["loads"][u][1] for u in ok) for r in mine) / max(1, len(ok)) / 1000, 2), "load_pages": len(ok)}
Path("bench.json").write_text(json.dumps({"date": time.strftime("%Y-%m-%d"), "cpus": os.cpu_count(), "ram_gb": round(psutil.virtual_memory().total / 2**30), "pages": PAGES, "summary": summary, "runs": runs}, indent=1))
print(json.dumps(summary, indent=1))
