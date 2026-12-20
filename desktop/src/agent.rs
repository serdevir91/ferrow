//! AI agent bridge and single-instance channel.
//!
//! A running Ferrow listens on 127.0.0.1 (random port) and writes `bridge.json` (port, token, pid) into
//! its data folder, readable by the user only. Every request needs `Authorization: Bearer <token>` and a
//! loopback `Host`; a request with an `Origin` header (a web page's fetch) is refused.
//! - `GET /ping`: alive check.
//! - `POST /open` `{"targets": [...]}`: a second launch hands over its URLs or files and exits.
//! - `POST /tool` `{"name", "arguments"}`: one MCP tool call; refused while Settings > AI agents is off.
//!
//! `ferrow --mcp` is the MCP server (stdio JSON-RPC) agents such as Claude Code start. It answers the
//! handshake and the tool list itself and starts Ferrow on the first tool call when it is not running,
//! so no browser extension has to connect. Agents never see incognito tabs or Ferrow's own pages.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tao::event_loop::EventLoopProxy;

use crate::{is_internal, load_target, App, Ev, VERSION};

/// Settings > AI agents (`look::Prefs::ai_agents`).
pub static ENABLED: AtomicBool = AtomicBool::new(true);
/// Unix time (s) of the last tool call, for the "AI agent" mark in the toolbar.
static LAST_USE: AtomicU64 = AtomicU64::new(0);

/// A request the event loop runs for an agent.
#[derive(Debug)]
pub enum Cmd {
    Tabs,
    NewTab(String),
    Select(u32),
    Close(u32),
    Navigate(Option<u32>, String),
    History(Option<u32>, &'static str),
    Eval(Option<u32>, String),
    Screenshot(Option<u32>),
}

pub type Reply = mpsc::Sender<Result<Value, String>>;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// An agent used Ferrow in the last few seconds.
pub fn active() -> bool {
    now().saturating_sub(LAST_USE.load(Ordering::Relaxed)) < 6
}

// ---------------------------------------------------------------- bridge file

fn bridge_path(data: &Path) -> PathBuf {
    data.join("bridge.json")
}

/// Port and token of the running Ferrow. A file left by a Ferrow that was killed is removed, so no
/// one connects to a dead port (Windows takes seconds to refuse a loopback connection).
fn read_bridge(data: &Path) -> Option<(u16, String)> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(bridge_path(data)).ok()?).ok()?;
    let pid = u32::try_from(v["pid"].as_u64()?).ok()?;
    if pid != std::process::id() && !alive(pid) {
        let _ = std::fs::remove_file(bridge_path(data));
        return None;
    }
    Some((u16::try_from(v["port"].as_u64()?).ok()?, v["token"].as_str()?.to_string()))
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code).is_ok() && code == STILL_ACTIVE.0 as u32;
        let _ = CloseHandle(h);
        ok
    }
}

#[cfg(not(windows))]
fn alive(pid: u32) -> bool {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let Ok(p) = i32::try_from(pid) else { return false };
    // Signal 0 only checks; EPERM (1) = alive but another user's.
    let ok = unsafe { kill(p, 0) } == 0;
    ok || std::io::Error::last_os_error().raw_os_error() == Some(1)
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(text.as_bytes())
    }
    #[cfg(not(unix))]
    {
        // %LOCALAPPDATA% is readable by the user (and administrators) only.
        std::fs::write(path, text)
    }
}

fn new_token() -> String {
    let mut h = Sha256::new();
    for i in 0..4u64 {
        let mut x = RandomState::new().build_hasher();
        x.write_u64(i);
        h.update(x.finish().to_le_bytes());
    }
    h.update(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0).to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Removes `bridge.json` when it is this process's (on exit).
pub fn shutdown(data: &Path) {
    let p = bridge_path(data);
    if let Some(v) = std::fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
        if v["pid"].as_u64() == Some(u64::from(std::process::id())) {
            let _ = std::fs::remove_file(p);
        }
    }
}

// ---------------------------------------------------------------- tiny HTTP

fn http(port: u16, token: &str, method: &str, path: &str, body: &str, timeout: Duration) -> Result<(u16, String), String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|e| e.to_string())?;
    let _ = s.set_read_timeout(Some(timeout));
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&buf);
    let (head, rest) = text.split_once("\r\n\r\n").ok_or("bad response")?;
    let code = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("bad status")?;
    Ok((code, rest.to_string()))
}

fn respond(s: &mut TcpStream, code: u16, body: &str) {
    let reason = match code {
        200 => "OK",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let _ = write!(
        s,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// Constant-time comparison for the token.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn handle(mut s: TcpStream, port: u16, token: &str, proxy: &EventLoopProxy<Ev>) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut r = BufReader::new(match s.try_clone() {
        Ok(c) => c,
        Err(_) => return,
    });
    let mut line = String::new();
    if r.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
    let (mut len, mut auth, mut host, mut origin) = (0usize, String::new(), String::new(), false);
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).is_err() || h.trim().is_empty() {
            break;
        }
        let (k, v) = h.split_once(':').unwrap_or((&h, ""));
        let v = v.trim().to_string();
        match k.trim().to_ascii_lowercase().as_str() {
            "content-length" => len = v.parse().unwrap_or(0),
            "authorization" => auth = v,
            "host" => host = v,
            "origin" => origin = true,
            _ => {}
        }
    }
    // Web pages (fetch sends Origin) and DNS-rebinding hosts are never served.
    if origin || (host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}")) {
        return respond(&mut s, 403, r#"{"error":"forbidden"}"#);
    }
    if !same(&auth, &format!("Bearer {token}")) {
        return respond(&mut s, 401, r#"{"error":"unauthorized"}"#);
    }
    if len > 4 << 20 {
        return respond(&mut s, 400, r#"{"error":"too large"}"#);
    }
    let mut body = vec![0u8; len];
    if r.read_exact(&mut body).is_err() {
        return;
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    match (method.as_str(), path.as_str()) {
        ("GET", "/ping") => respond(&mut s, 200, &json!({"ok": true, "ai": ENABLED.load(Ordering::Relaxed), "version": VERSION}).to_string()),
        ("POST", "/open") => {
            let targets: Vec<String> = body["targets"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default();
            let _ = proxy.send_event(Ev::External(targets, body["focus"].as_bool().unwrap_or(false)));
            respond(&mut s, 200, r#"{"ok":true}"#)
        }
        ("POST", "/tool") => {
            if !ENABLED.load(Ordering::Relaxed) {
                return respond(&mut s, 200, &text_result("AI agent access is turned off in Ferrow (Settings > AI agents).", true).to_string());
            }
            LAST_USE.store(now(), Ordering::Relaxed);
            let name = body["name"].as_str().unwrap_or("").to_string();
            let args = body.get("arguments").cloned().unwrap_or(Value::Null);
            let res = run_tool(proxy, &name, &args);
            LAST_USE.store(now(), Ordering::Relaxed);
            respond(&mut s, 200, &res.to_string())
        }
        _ => respond(&mut s, 404, r#"{"error":"not found"}"#),
    }
}

/// Starts the local server and writes `bridge.json`. Skipped (None) when the port cannot be opened.
pub fn start(data: &Path, proxy: EventLoopProxy<Ev>) -> Option<u16> {
    let l = TcpListener::bind("127.0.0.1:0").ok()?;
    let port = l.local_addr().ok()?.port();
    let token = new_token();
    write_private(&bridge_path(data), &json!({"port": port, "token": token, "pid": std::process::id(), "version": VERSION}).to_string()).ok()?;
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (t, p) = (token.clone(), proxy.clone());
            std::thread::spawn(move || handle(s, port, &t, &p));
        }
    });
    Some(port)
}

/// Second launch: hands `targets` to the running Ferrow. True = done, this process can exit.
pub fn forward(data: &Path, targets: &[String]) -> bool {
    let Some((port, token)) = read_bridge(data) else { return false };
    matches!(http(port, &token, "POST", "/open", &json!({"targets": targets}).to_string(), Duration::from_secs(3)), Ok((200, _)))
}

/// A Ferrow process runs on `data` (its `bridge.json` belongs to a live process).
pub fn running(data: &Path) -> bool {
    read_bridge(data).is_some()
}

/// Brings the running Ferrow of `data` to the front without opening a tab. False = not running.
pub fn focus(data: &Path) -> bool {
    let Some((port, token)) = read_bridge(data) else { return false };
    matches!(http(port, &token, "POST", "/open", r#"{"targets":[],"focus":true}"#, Duration::from_secs(3)), Ok((200, _)))
}

// ---------------------------------------------------------------- MCP over stdio

/// MCP server name: `ferrow`, or `ferrow-<id>` for a non-default profile.
pub fn server_name() -> String {
    if crate::profiles::is_default() { "ferrow".into() } else { format!("ferrow-{}", crate::profiles::current_id()) }
}

/// The command agents run: `ferrow --mcp`.
pub fn mcp_command() -> (String, Vec<String>) {
    #[cfg(windows)]
    if crate::update::store_package() {
        // Microsoft Store: the app execution alias (the package folder cannot be started by path).
        return ("ferrow".into(), [vec!["--mcp".into()], crate::profiles::profile_args()].concat());
    }
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "ferrow".into());
    (exe, [vec!["--mcp".into()], crate::profiles::profile_args()].concat())
}

fn ping(data: &Path) -> Option<(u16, String)> {
    let (port, token) = read_bridge(data)?;
    matches!(http(port, &token, "GET", "/ping", "", Duration::from_secs(3)), Ok((200, _))).then_some((port, token))
}

/// Ferrow's port and token, starting Ferrow first when it is not running (up to 30 s).
fn ensure_running(data: &Path) -> Result<(u16, String), String> {
    if let Some(b) = ping(data) {
        return Ok(b);
    }
    // macOS: through LaunchServices as a new instance of the bundle with `--profile` (a plain
    // `open` would only activate whichever Ferrow already runs); tests with FERROW_DATA start the
    // binary directly (`open` would drop the variable).
    let started = crate::profiles::start(crate::profiles::current_id(), true);
    started.map_err(|e| format!("Could not start Ferrow: {e}"))?;
    let until = Instant::now() + Duration::from_secs(30);
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(400));
        if let Some(b) = ping(data) {
            return Ok(b);
        }
    }
    Err("Ferrow did not start in 30 seconds.".into())
}

/// `ferrow --mcp`: MCP stdio server (newline-delimited JSON-RPC 2.0). Returns the exit code.
pub fn stdio(data: &Path) -> i32 {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => {
                let _ = writeln!(out, "{}", json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "Parse error"}}));
                let _ = out.flush();
                continue;
            }
        };
        for reply in mcp_message(data, &msg) {
            let _ = writeln!(out, "{reply}");
        }
        let _ = out.flush();
    }
    0
}

fn mcp_message(data: &Path, msg: &Value) -> Vec<Value> {
    if let Some(batch) = msg.as_array() {
        return batch.iter().flat_map(|m| mcp_message(data, m)).collect();
    }
    let id = msg.get("id").cloned();
    let method = msg["method"].as_str().unwrap_or("");
    let ok = |result: Value| vec![json!({"jsonrpc": "2.0", "id": id.clone(), "result": result})];
    let Some(_) = id else { return Vec::new() }; // notifications (initialized, cancelled) need no answer
    match method {
        "initialize" => {
            let v = msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18").to_string();
            ok(json!({
                "protocolVersion": v,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "ferrow", "title": "Ferrow browser", "version": VERSION},
                "instructions": INSTRUCTIONS,
            }))
        }
        "ping" => ok(json!({})),
        "tools/list" => ok(json!({"tools": tools()})),
        "resources/list" => ok(json!({"resources": []})),
        "prompts/list" => ok(json!({"prompts": []})),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("");
            let args = msg["params"].get("arguments").cloned().unwrap_or(json!({}));
            let res = match ensure_running(data) {
                Ok((port, token)) => {
                    match http(port, &token, "POST", "/tool", &json!({"name": name, "arguments": args}).to_string(), Duration::from_secs(120)) {
                        Ok((200, body)) => serde_json::from_str(&body).unwrap_or_else(|_| text_result("Bad answer from Ferrow.", true)),
                        Ok((code, body)) => text_result(&format!("Ferrow answered {code}: {body}"), true),
                        Err(e) => text_result(&format!("Ferrow did not answer: {e}"), true),
                    }
                }
                Err(e) => text_result(&e, true),
            };
            ok(res)
        }
        _ => vec![json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("Method not found: {method}")}})],
    }
}

const INSTRUCTIONS: &str = "Ferrow is the user's web browser. Use read_page to see a page as text with numbered elements, \
then click / type with those numbers. Numbers change after the page changes: call read_page again. \
Tabs you open stay open for the user. Incognito tabs and Ferrow's own pages (settings, passwords) are not available.";

fn tab_prop() -> Value {
    json!({"type": "integer", "description": "Tab id from list_tabs. Default: the active tab."})
}

/// MCP tool definitions.
fn tools() -> Value {
    let ro = json!({"readOnlyHint": true});
    json!([
        {"name": "list_tabs", "description": "List the open tabs (id, title, address; the active tab is marked).",
         "inputSchema": {"type": "object", "properties": {}}, "annotations": ro},
        {"name": "open_tab", "description": "Open a new tab with an address and wait until it has loaded. Returns the tab id.",
         "inputSchema": {"type": "object", "properties": {"url": {"type": "string", "description": "Address, e.g. https://example.com (https:// is added when missing)."}}, "required": ["url"]}},
        {"name": "navigate", "description": "Load an address in a tab and wait until it has loaded.",
         "inputSchema": {"type": "object", "properties": {"url": {"type": "string"}, "tab": tab_prop()}, "required": ["url"]}},
        {"name": "go_back", "description": "Go back in the tab's history.", "inputSchema": {"type": "object", "properties": {"tab": tab_prop()}}},
        {"name": "go_forward", "description": "Go forward in the tab's history.", "inputSchema": {"type": "object", "properties": {"tab": tab_prop()}}},
        {"name": "reload", "description": "Reload the tab.", "inputSchema": {"type": "object", "properties": {"tab": tab_prop()}}},
        {"name": "select_tab", "description": "Bring a tab to the front.", "inputSchema": {"type": "object", "properties": {"tab": tab_prop()}, "required": ["tab"]}},
        {"name": "close_tab", "description": "Close a tab.", "inputSchema": {"type": "object", "properties": {"tab": tab_prop()}, "required": ["tab"]}},
        {"name": "read_page", "description": "Read the page: address, title, the visible text, and the interactive elements (links, buttons, fields) with numbers to use in click, type and scroll.",
         "inputSchema": {"type": "object", "properties": {"tab": tab_prop(), "max_chars": {"type": "integer", "description": "Text limit (default 15000)."}}}, "annotations": ro},
        {"name": "click", "description": "Click an element by its number from read_page.",
         "inputSchema": {"type": "object", "properties": {"ref": {"type": "integer"}, "tab": tab_prop()}, "required": ["ref"]}},
        {"name": "type", "description": "Type text into a field by its number from read_page (replaces its text unless append is true). For a select box, picks the option with this label or value. submit=true presses Enter afterwards.",
         "inputSchema": {"type": "object", "properties": {"ref": {"type": "integer"}, "text": {"type": "string"}, "submit": {"type": "boolean"}, "append": {"type": "boolean"}, "tab": tab_prop()}, "required": ["ref", "text"]}},
        {"name": "press_key", "description": "Press a key in the focused element: Enter, Escape, Tab, Backspace, ArrowUp/Down/Left/Right, PageUp/PageDown, Home, End, or one character.",
         "inputSchema": {"type": "object", "properties": {"key": {"type": "string"}, "tab": tab_prop()}, "required": ["key"]}},
        {"name": "scroll", "description": "Scroll the page (up, down, top, bottom) or scroll an element into view by its number.",
         "inputSchema": {"type": "object", "properties": {"direction": {"type": "string", "enum": ["up", "down", "top", "bottom"]}, "ref": {"type": "integer"}, "tab": tab_prop()}}},
        {"name": "wait_for", "description": "Wait until some text appears on the page (up to timeout seconds), or just wait the given seconds.",
         "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}, "timeout": {"type": "number", "description": "Seconds, default 10, max 60."}, "tab": tab_prop()}}, "annotations": ro},
        {"name": "screenshot", "description": "Screenshot of the tab's visible area (PNG). Brings the tab to the front.",
         "inputSchema": {"type": "object", "properties": {"tab": tab_prop()}}, "annotations": ro},
        {"name": "evaluate", "description": "Run JavaScript in the page. `script` is a function body: use return to give back a JSON-serializable value.",
         "inputSchema": {"type": "object", "properties": {"script": {"type": "string"}, "tab": tab_prop()}, "required": ["script"]}},
    ])
}

fn text_result(text: &str, error: bool) -> Value {
    let mut v = json!({"content": [{"type": "text", "text": text}]});
    if error {
        v["isError"] = json!(true);
    }
    v
}

// ---------------------------------------------------------------- tool calls (server side)

fn call(proxy: &EventLoopProxy<Ev>, cmd: Cmd, timeout: Duration) -> Result<Value, String> {
    let (tx, rx) = mpsc::channel();
    proxy.send_event(Ev::Agent(cmd, tx)).map_err(|_| "Ferrow is closing.".to_string())?;
    rx.recv_timeout(timeout).map_err(|_| "The page did not answer in time.".to_string())?
}

fn eval(proxy: &EventLoopProxy<Ev>, tab: Option<u32>, js: String) -> Result<Value, String> {
    let v = call(proxy, Cmd::Eval(tab, js), Duration::from_secs(20))?;
    if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
        return Err(e.to_string());
    }
    Ok(v)
}

/// After an action that may start a page load: short pause, then until the document is complete (max 10 s).
fn settle(proxy: &EventLoopProxy<Ev>, tab: Option<u32>) {
    std::thread::sleep(Duration::from_millis(500));
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        match eval(proxy, tab, "return document.readyState".into()) {
            Ok(v) if v["value"] == "complete" => return,
            _ => std::thread::sleep(Duration::from_millis(300)),
        }
    }
}

fn page_line(proxy: &EventLoopProxy<Ev>, tab: Option<u32>) -> String {
    match eval(proxy, tab, "return {t: document.title, u: location.href}".into()) {
        Ok(v) => format!("Page: {} - {}", v["value"]["t"].as_str().unwrap_or(""), v["value"]["u"].as_str().unwrap_or("")),
        Err(_) => String::new(),
    }
}

fn js_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

fn run_tool(proxy: &EventLoopProxy<Ev>, name: &str, a: &Value) -> Value {
    let tab = a["tab"].as_u64().and_then(|t| u32::try_from(t).ok());
    let r: Result<Value, String> = (|| {
        Ok(match name {
            "list_tabs" => {
                let v = call(proxy, Cmd::Tabs, Duration::from_secs(5))?;
                let lines: Vec<String> = v
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|t| format!("{}tab {}: {} - {}", if t["active"] == true { "* " } else { "  " }, t["id"], t["title"].as_str().unwrap_or(""), t["url"].as_str().unwrap_or("")))
                            .collect()
                    })
                    .unwrap_or_default();
                text_result(&if lines.is_empty() { "No tabs.".to_string() } else { lines.join("\n") }, false)
            }
            "open_tab" | "navigate" => {
                let url = a["url"].as_str().ok_or("url is required")?;
                let url = agent_url(url)?;
                let v = if name == "open_tab" {
                    call(proxy, Cmd::NewTab(url), Duration::from_secs(40))?
                } else {
                    call(proxy, Cmd::Navigate(tab, url), Duration::from_secs(40))?
                };
                let id = v["tab"].as_u64().and_then(|t| u32::try_from(t).ok());
                let note = if v["loading"] == true { " (still loading)" } else { "" };
                text_result(&format!("tab {}{note}\n{}", v["tab"], page_line(proxy, id)), false)
            }
            "go_back" | "go_forward" | "reload" => {
                let act = match name {
                    "go_back" => "back",
                    "go_forward" => "forward",
                    _ => "reload",
                };
                call(proxy, Cmd::History(tab, act), Duration::from_secs(5))?;
                settle(proxy, tab);
                text_result(&page_line(proxy, tab), false)
            }
            "select_tab" | "close_tab" => {
                let id = tab.ok_or("tab is required")?;
                call(proxy, if name == "select_tab" { Cmd::Select(id) } else { Cmd::Close(id) }, Duration::from_secs(5))?;
                text_result("Done.", false)
            }
            "read_page" => {
                let max = a["max_chars"].as_u64().unwrap_or(15000).clamp(500, 200_000);
                let v = eval(proxy, tab, format!("return ({SNAPSHOT_JS})({max})"))?;
                text_result(v["value"].as_str().unwrap_or(""), false)
            }
            "click" => {
                let r = a["ref"].as_u64().ok_or("ref is required")?;
                eval(proxy, tab, format!("return ({CLICK_JS})({r})"))?;
                settle(proxy, tab);
                text_result(&format!("Clicked [{r}].\n{}", page_line(proxy, tab)), false)
            }
            "type" => {
                let r = a["ref"].as_u64().ok_or("ref is required")?;
                let text = a["text"].as_str().ok_or("text is required")?;
                let submit = a["submit"].as_bool().unwrap_or(false);
                let append = a["append"].as_bool().unwrap_or(false);
                eval(proxy, tab, format!("return ({TYPE_JS})({r},{},{append},{submit})", js_str(text)))?;
                if submit {
                    settle(proxy, tab);
                }
                text_result(&format!("Typed into [{r}]{}.\n{}", if submit { " and pressed Enter" } else { "" }, page_line(proxy, tab)), false)
            }
            "press_key" => {
                let key = a["key"].as_str().ok_or("key is required")?;
                eval(proxy, tab, format!("return ({KEY_JS})({})", js_str(key)))?;
                if key == "Enter" {
                    settle(proxy, tab);
                }
                text_result(&format!("Pressed {key}.\n{}", page_line(proxy, tab)), false)
            }
            "scroll" => {
                let js = match a["ref"].as_u64() {
                    Some(r) => format!("var e=document.querySelector('[data-ferrow-ref=\"{r}\"]');if(!e)return{{error:'No element [{r}]: call read_page again'}};e.scrollIntoView({{block:'center'}});return 1"),
                    None => match a["direction"].as_str().unwrap_or("down") {
                        "up" => "scrollBy(0,-innerHeight*0.8);return 1".into(),
                        "top" => "scrollTo(0,0);return 1".into(),
                        "bottom" => "scrollTo(0,document.documentElement.scrollHeight);return 1".into(),
                        _ => "scrollBy(0,innerHeight*0.8);return 1".into(),
                    },
                };
                eval(proxy, tab, js)?;
                text_result("Scrolled.", false)
            }
            "wait_for" => {
                let secs = a["timeout"].as_f64().unwrap_or(10.0).clamp(0.1, 60.0);
                match a["text"].as_str().filter(|t| !t.is_empty()) {
                    None => {
                        std::thread::sleep(Duration::from_secs_f64(secs));
                        text_result("Waited.", false)
                    }
                    Some(t) => {
                        let until = Instant::now() + Duration::from_secs_f64(secs);
                        let js = format!("return !!document.body&&document.body.innerText.indexOf({})>=0", js_str(t));
                        loop {
                            if eval(proxy, tab, js.clone()).map(|v| v["value"] == true).unwrap_or(false) {
                                break text_result(&format!("Found \"{t}\".\n{}", page_line(proxy, tab)), false);
                            }
                            if Instant::now() > until {
                                break text_result(&format!("\"{t}\" did not appear in {secs} s."), true);
                            }
                            std::thread::sleep(Duration::from_millis(400));
                        }
                    }
                }
            }
            "screenshot" => {
                let v = call(proxy, Cmd::Screenshot(tab), Duration::from_secs(20))?;
                json!({"content": [{"type": "image", "data": v["png"], "mimeType": "image/png"}]})
            }
            "evaluate" => {
                let script = a["script"].as_str().ok_or("script is required")?;
                let v = eval(proxy, tab, script.to_string())?;
                text_result(&serde_json::to_string_pretty(&v["value"]).unwrap_or_default(), false)
            }
            _ => return Err(format!("Unknown tool: {name}")),
        })
    })();
    r.unwrap_or_else(|e| text_result(&e, true))
}

/// Addresses agents may load: http(s) only (no Ferrow pages, files or scripts).
fn agent_url(u: &str) -> Result<String, String> {
    let t = u.trim();
    let url = if t.contains("://") || t.starts_with("about:") { t.to_string() } else { format!("https://{t}") };
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower == "about:blank" {
        Ok(url)
    } else {
        Err("Only http and https addresses can be opened by AI agents.".into())
    }
}

/// Wraps a function body: the page answers `{value}` or `{error}` as a JSON string.
fn wrap(body: &str) -> String {
    format!(
        "(function(){{try{{var __v=(function(){{\n{body}\n}}).call(window);if(__v&&__v.error)return JSON.stringify({{error:String(__v.error)}});return JSON.stringify({{value:__v===undefined?null:__v}})}}catch(e){{return JSON.stringify({{error:String(e&&e.message||e)}})}}}})()"
    )
}

/// Reads an evaluate_script_with_callback answer (a JSON string holding our JSON).
fn parse_eval(r: &str) -> Value {
    let v: Value = serde_json::from_str(r).unwrap_or(Value::Null);
    match v {
        Value::String(s) => serde_json::from_str(&s).unwrap_or(json!({"value": s})),
        Value::Null => json!({"error": "The page gave no answer (still loading?)."}),
        other => other,
    }
}

/// Page text plus numbered interactive elements (`data-ferrow-ref`).
const SNAPSHOT_JS: &str = r#"function(max){
var old=document.querySelectorAll('[data-ferrow-ref]');for(var i=0;i<old.length;i++)old[i].removeAttribute('data-ferrow-ref');
var sel='a[href],button,input:not([type=hidden]),textarea,select,summary,[role=button],[role=link],[role=tab],[role=menuitem],[role=checkbox],[role=radio],[role=switch],[role=option],[role=combobox],[role=textbox],[role=searchbox],[contenteditable=""],[contenteditable=true],[onclick]';
var els=document.querySelectorAll(sel),out=[],n=0;
function vis(e){var r=e.getBoundingClientRect();if(r.width<1||r.height<1)return false;var s=getComputedStyle(e);return s.visibility!=='hidden'&&s.display!=='none'&&s.opacity!=='0';}
function clean(t){return (t||'').replace(/\s+/g,' ').trim().slice(0,90);}
function label(e){var l=e.getAttribute('aria-label');if(l)return l;var by=e.getAttribute('aria-labelledby');if(by){var t=by.split(' ').map(function(id){var x=document.getElementById(id);return x?x.innerText:''}).join(' ');if(clean(t))return t;}
 if(e.id){var lb=document.querySelector('label[for="'+CSS.escape(e.id)+'"]');if(lb&&clean(lb.innerText))return lb.innerText;}
 if(e.closest('label')&&e.tagName!=='LABEL'){var p=clean(e.closest('label').innerText);if(p)return p;}
 return e.innerText||e.getAttribute('placeholder')||e.getAttribute('title')||e.getAttribute('alt')||(e.querySelector('img[alt]')||{}).alt||e.getAttribute('name')||'';}
for(var i=0;i<els.length&&n<500;i++){var e=els[i];if(!vis(e)||e.closest('[aria-hidden=true]'))continue;
 n++;e.setAttribute('data-ferrow-ref',n);var tag=e.tagName.toLowerCase(),role=e.getAttribute('role'),kind;
 if(tag==='a')kind='link';else if(tag==='input'){var ty=(e.type||'text').toLowerCase();kind=(ty==='submit'||ty==='button'||ty==='reset')?'button':(ty==='checkbox'||ty==='radio')?ty+(e.checked?' (checked)':''):'field '+ty;}
 else if(tag==='textarea')kind='field text';else if(tag==='select')kind='select';else if(e.isContentEditable)kind='field editable';else kind=role||tag;
 var s='['+n+'] '+kind+' "'+clean(label(e))+'"';
 if(tag==='input'||tag==='textarea'){if(e.value&&e.type!=='password')s+=' value="'+clean(e.value)+'"';}
 if(tag==='select'){s+=' value="'+clean(e.selectedOptions[0]?e.selectedOptions[0].text:'')+'" options: '+[].slice.call(e.options,0,15).map(function(o){return clean(o.text)}).join(' | ');}
 if(tag==='a'){var h=e.getAttribute('href')||'';if(h&&h.indexOf('javascript:')!==0)s+=' -> '+h.slice(0,120);}
 if(e.disabled)s+=' (disabled)';
 out.push(s);}
var text=(document.body?document.body.innerText:'').replace(/[ \t]+\n/g,'\n').replace(/\n{3,}/g,'\n\n').trim();
if(text.length>max)text=text.slice(0,max)+'\n... ('+(text.length-max)+' more characters; scroll or raise max_chars)';
return 'Address: '+location.href+'\nTitle: '+document.title+'\nScrolled: '+Math.round(scrollY)+' of '+Math.max(0,document.documentElement.scrollHeight-innerHeight)+' px\n\nElements:\n'+(out.join('\n')||'(none)')+'\n\nText:\n'+text;}"#;

const CLICK_JS: &str = r#"function(r){var e=document.querySelector('[data-ferrow-ref="'+r+'"]');if(!e)return{error:'No element ['+r+'] on the page: call read_page again'};
e.scrollIntoView({block:'center',inline:'center'});var b=e.getBoundingClientRect(),x=b.left+b.width/2,y=b.top+b.height/2;
var o={bubbles:true,cancelable:true,composed:true,view:window,clientX:x,clientY:y,button:0,buttons:1};
try{e.focus({preventScroll:true})}catch(_){}
try{e.dispatchEvent(new PointerEvent('pointerdown',Object.assign({pointerType:'mouse',isPrimary:true},o)))}catch(_){}
e.dispatchEvent(new MouseEvent('mousedown',o));
try{e.dispatchEvent(new PointerEvent('pointerup',Object.assign({pointerType:'mouse',isPrimary:true},o,{buttons:0})))}catch(_){}
e.dispatchEvent(new MouseEvent('mouseup',Object.assign({},o,{buttons:0})));
e.click();return 1;}"#;

const TYPE_JS: &str = r#"function(r,text,append,submit){var e=document.querySelector('[data-ferrow-ref="'+r+'"]');if(!e)return{error:'No element ['+r+'] on the page: call read_page again'};
e.scrollIntoView({block:'center'});try{e.focus()}catch(_){}
if(e.tagName==='SELECT'){var t=text.trim().toLowerCase(),hit=null;for(var i=0;i<e.options.length;i++){var o=e.options[i];if(o.text.trim().toLowerCase()===t||o.value.toLowerCase()===t){hit=o;break}}
 if(!hit)return{error:'No option "'+text+'"'};e.value=hit.value;e.dispatchEvent(new Event('input',{bubbles:true}));e.dispatchEvent(new Event('change',{bubbles:true}));}
else if(e.isContentEditable){if(!append){var s=getSelection(),rg=document.createRange();rg.selectNodeContents(e);s.removeAllRanges();s.addRange(rg);}document.execCommand('insertText',false,text);}
else if('value' in e){var p=e.tagName==='TEXTAREA'?HTMLTextAreaElement.prototype:HTMLInputElement.prototype,d=Object.getOwnPropertyDescriptor(p,'value');
 var v=append?e.value+text:text;if(d&&d.set)d.set.call(e,v);else e.value=v;
 e.dispatchEvent(new InputEvent('input',{bubbles:true,inputType:'insertText',data:text}));e.dispatchEvent(new Event('change',{bubbles:true}));}
else return{error:'Element ['+r+'] is not a text field'};
if(submit){var k={key:'Enter',code:'Enter',keyCode:13,which:13,bubbles:true,cancelable:true};var go=e.dispatchEvent(new KeyboardEvent('keydown',k));e.dispatchEvent(new KeyboardEvent('keypress',k));e.dispatchEvent(new KeyboardEvent('keyup',k));
 if(go&&e.form){if(e.form.requestSubmit)e.form.requestSubmit();else e.form.submit();}}
return 1;}"#;

const KEY_JS: &str = r#"function(key){var e=document.activeElement||document.body;var codes={Enter:13,Escape:27,Tab:9,Backspace:8,ArrowUp:38,ArrowDown:40,ArrowLeft:37,ArrowRight:39,PageUp:33,PageDown:34,Home:36,End:35,Delete:46,' ':32};
var kc=codes[key]||(key.length===1?key.toUpperCase().charCodeAt(0):0),k={key:key,code:key.length===1?'Key'+key.toUpperCase():key,keyCode:kc,which:kc,bubbles:true,cancelable:true};
var go=e.dispatchEvent(new KeyboardEvent('keydown',k));if(key.length===1||key==='Enter')e.dispatchEvent(new KeyboardEvent('keypress',k));e.dispatchEvent(new KeyboardEvent('keyup',k));
if(!go)return 1;
if(key==='Enter'&&e.form&&e.tagName==='INPUT'){if(e.form.requestSubmit)e.form.requestSubmit();else e.form.submit();}
else if(key==='Tab'){var f=[].slice.call(document.querySelectorAll('a[href],button,input,select,textarea,[tabindex]:not([tabindex="-1"])')).filter(function(x){return !x.disabled&&x.getClientRects().length});var i=f.indexOf(e);if(f.length)f[(i+1)%f.length].focus();}
else if(key==='Backspace'&&'value' in e&&e.value){var d=Object.getOwnPropertyDescriptor(e.tagName==='TEXTAREA'?HTMLTextAreaElement.prototype:HTMLInputElement.prototype,'value');d.set.call(e,e.value.slice(0,-1));e.dispatchEvent(new Event('input',{bubbles:true}));}
else if(key.length===1&&'value' in e&&e.tagName!=='SELECT'){var d2=Object.getOwnPropertyDescriptor(e.tagName==='TEXTAREA'?HTMLTextAreaElement.prototype:HTMLInputElement.prototype,'value');d2.set.call(e,e.value+key);e.dispatchEvent(new Event('input',{bubbles:true}));}
else if(key==='PageDown')scrollBy(0,innerHeight*0.8);else if(key==='PageUp')scrollBy(0,-innerHeight*0.8);else if(key==='Home'&&!('value' in e))scrollTo(0,0);else if(key==='End'&&!('value' in e))scrollTo(0,document.documentElement.scrollHeight);
return 1;}"#;

// ---------------------------------------------------------------- event loop side

/// Tabs waiting for an agent's page load: (tab id, reply).
#[derive(Default)]
pub struct Waits(Vec<(u32, Reply)>);

impl Waits {
    /// A tab finished loading: answers the agent that waits for it.
    pub fn loaded(&mut self, id: u32) {
        let (done, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.0).into_iter().partition(|(t, _)| *t == id);
        self.0 = rest;
        for (_, tx) in done {
            let _ = tx.send(Ok(json!({"tab": id})));
        }
    }
}

impl App {
    /// Tab index an agent may use: never incognito.
    fn agent_tab(&self, id: Option<u32>) -> Result<usize, String> {
        let i = match id {
            Some(id) => self.index_of(id).ok_or_else(|| format!("No tab {id}: call list_tabs."))?,
            None => self.active,
        };
        let t = self.tabs.get(i).ok_or("No tab is open.")?;
        if t.private {
            return Err("Incognito tabs are not available to AI agents.".into());
        }
        Ok(i)
    }

    /// The tab's webview for page access (scripts, screenshots): not on Ferrow's own pages.
    fn agent_page(&mut self, id: Option<u32>) -> Result<usize, String> {
        let i = self.agent_tab(id)?;
        if is_internal(&self.tabs[i].url) {
            return Err("This is one of Ferrow's own pages (new tab, settings ...): AI agents cannot read or use it. Open a web page first.".into());
        }
        if self.tabs[i].view.is_none() {
            self.switch_to(i);
        }
        Ok(i)
    }

    pub(crate) fn on_agent(&mut self, cmd: Cmd, tx: Reply) {
        let r: Result<Value, String> = match cmd {
            Cmd::Tabs => Ok(Value::Array(
                self.tabs
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| !t.private)
                    .map(|(i, t)| {
                        let url = if is_internal(&t.url) { "(Ferrow page)".to_string() } else { t.url.clone() };
                        json!({"id": t.id, "title": t.title, "url": url, "active": i == self.active})
                    })
                    .collect(),
            )),
            Cmd::NewTab(url) => {
                self.open_tab(&url, false);
                let id = self.tabs[self.active].id;
                self.agent_waits.0.push((id, tx.clone()));
                self.wait_timeout(id, tx);
                return;
            }
            Cmd::Navigate(id, url) => match self.agent_tab(id) {
                Ok(i) => {
                    let tid = self.tabs[i].id;
                    self.tabs[i].url = url.clone();
                    self.agent_waits.0.push((tid, tx.clone()));
                    match &self.tabs[i].view {
                        Some(v) => {
                            let _ = v.load_url(&load_target(&url));
                        }
                        None => self.switch_to(i),
                    }
                    self.render();
                    self.wait_timeout(tid, tx);
                    return;
                }
                Err(e) => Err(e),
            },
            Cmd::Select(id) => self.agent_tab(Some(id)).map(|i| {
                self.switch_to(i);
                json!(true)
            }),
            Cmd::Close(id) => self.agent_tab(Some(id)).and_then(|i| {
                if self.tabs[i].locked {
                    return Err("The tab is locked.".into());
                }
                self.close_tab(i);
                Ok(json!(true))
            }),
            Cmd::History(id, act) => self.agent_page(id).map(|i| {
                if let Some(v) = &self.tabs[i].view {
                    let _ = v.evaluate_script(match act {
                        "back" => "history.back()",
                        "forward" => "history.forward()",
                        _ => "location.reload()",
                    });
                }
                json!(true)
            }),
            Cmd::Eval(id, body) => match self.agent_page(id) {
                Ok(i) => match &self.tabs[i].view {
                    Some(v) => {
                        let t = tx.clone();
                        if v.evaluate_script_with_callback(&wrap(&body), move |r| {
                            let _ = t.send(Ok(parse_eval(&r)));
                        })
                        .is_err()
                        {
                            let _ = tx.send(Err("Script failed.".into()));
                        }
                        return;
                    }
                    None => Err("The tab has no page.".into()),
                },
                Err(e) => Err(e),
            },
            Cmd::Screenshot(id) => match self.agent_page(id) {
                Ok(i) => {
                    if i != self.active {
                        self.switch_to(i);
                    }
                    match &self.tabs[i].view {
                        Some(v) => {
                            let t = tx.clone();
                            capture_png(v, move |r| {
                                let _ = t.send(r.map(|png| json!({"png": base64::engine::general_purpose::STANDARD.encode(png)})));
                            });
                            return;
                        }
                        None => Err("The tab has no page.".into()),
                    }
                }
                Err(e) => Err(e),
            },
        };
        let _ = tx.send(r);
    }

    /// Answers "still loading" when a page takes longer than 30 s.
    fn wait_timeout(&self, id: u32, tx: Reply) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(30));
            let _ = tx.send(Ok(json!({"tab": id, "loading": true})));
        });
    }
}

// ---------------------------------------------------------------- screenshots

#[cfg(windows)]
fn capture_png(v: &wry::WebView, done: impl FnOnce(Result<Vec<u8>, String>) + 'static) {
    use webview2_com::CapturePreviewCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG;
    use windows::Win32::System::Com::{IStream, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};
    use windows::Win32::UI::Shell::SHCreateMemStream;
    use wry::WebViewExtWindows;
    let core = v.webview();
    let Some(stream): Option<IStream> = (unsafe { SHCreateMemStream(None) }) else {
        return done(Err("No memory stream.".into()));
    };
    let s2 = stream.clone();
    let handler = CapturePreviewCompletedHandler::create(Box::new(move |r| {
        let res = r.map_err(|e| e.to_string()).and_then(|_| unsafe {
            let mut st = STATSTG::default();
            s2.Stat(&mut st, STATFLAG_NONAME).map_err(|e| e.to_string())?;
            s2.Seek(0, STREAM_SEEK_SET, None).map_err(|e| e.to_string())?;
            let mut buf = vec![0u8; st.cbSize as usize];
            let mut read = 0u32;
            let _ = s2.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut read));
            buf.truncate(read as usize);
            Ok(buf)
        });
        done(res);
        Ok(())
    }));
    if let Err(e) = unsafe { core.CapturePreview(COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, &stream, &handler) } {
        // `done` moved into the handler; WebView2 does not call it after a failed start.
        eprintln!("capture: {e}");
    }
}

#[cfg(target_os = "macos")]
fn capture_png(v: &wry::WebView, done: impl FnOnce(Result<Vec<u8>, String>) + 'static) {
    crate::mac::snapshot_png(v, Box::new(done));
}

// ---------------------------------------------------------------- connect agents (Settings buttons)

/// MCP client config entry for Ferrow (`mcpServers.ferrow`).
pub fn config_json() -> Value {
    let (cmd, args) = mcp_command();
    let mut servers = serde_json::Map::new();
    servers.insert(server_name(), json!({"command": cmd, "args": args}));
    json!({"mcpServers": servers})
}

#[cfg(target_os = "macos")]
fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default()
}

/// Adds Ferrow to Claude Code (user scope) with its own CLI. Returns a status line.
pub fn connect_claude_code() -> String {
    let (cmd, args) = mcp_command();
    let mut add = vec!["mcp".to_string(), "add".into(), "--scope".into(), "user".into(), server_name(), "--".into(), cmd];
    add.extend(args);
    let run = |a: &[String]| -> Result<std::process::Output, String> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let mut c = std::process::Command::new("cmd");
            c.arg("/C").arg("claude").args(a).creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            c.output().map_err(|e| e.to_string())
        }
        #[cfg(not(windows))]
        {
            // A login shell, so the PATH from the user's profile finds `claude` (and node for npm installs).
            let quoted: Vec<String> = a.iter().map(|s| format!("'{}'", s.replace('\'', r"'\''"))).collect();
            std::process::Command::new("/bin/zsh").arg("-lc").arg(format!("claude {}", quoted.join(" "))).output().map_err(|e| e.to_string())
        }
    };
    let _ = run(&["mcp".into(), "remove".into(), "--scope".into(), "user".into(), server_name()]);
    match run(&add) {
        Ok(o) if o.status.success() => "Added to Claude Code. Start a new Claude Code session to use it.".into(),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr);
            if err.contains("not found") || err.contains("not recognized") {
                "Claude Code was not found. Install it, or add Ferrow by hand with the command below.".into()
            } else {
                format!("Claude Code said: {}", err.lines().next().unwrap_or("error"))
            }
        }
        Err(e) => format!("Could not run Claude Code: {e}"),
    }
}

/// Adds Ferrow to Claude Desktop's `claude_desktop_config.json`. Returns a status line.
pub fn connect_claude_desktop() -> String {
    let mut paths = Vec::new();
    #[cfg(target_os = "macos")]
    paths.push(home().join("Library/Application Support/Claude/claude_desktop_config.json"));
    #[cfg(windows)]
    {
        if let Some(a) = std::env::var_os("APPDATA") {
            paths.push(PathBuf::from(a).join("Claude").join("claude_desktop_config.json"));
        }
        // Store version of Claude: its own copy of Roaming.
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            if let Ok(rd) = std::fs::read_dir(PathBuf::from(l).join("Packages")) {
                for e in rd.flatten() {
                    if e.file_name().to_string_lossy().starts_with("Claude_") {
                        paths.push(e.path().join("LocalCache").join("Roaming").join("Claude").join("claude_desktop_config.json"));
                    }
                }
            }
        }
    }
    let mut done = 0;
    // MSIX redirects new files under AppData to the package's private copy (Claude would not see
    // them); changes to a file that already exists go to the real one.
    let store = crate::update::store_package();
    for p in paths.iter().filter(|p| p.parent().is_some_and(|d| d.is_dir()) && (!store || p.is_file())) {
        let mut cfg: Value = std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| json!({}));
        if !cfg.is_object() {
            continue;
        }
        if !cfg["mcpServers"].is_object() {
            cfg["mcpServers"] = json!({});
        }
        let name = server_name();
        cfg["mcpServers"][&name] = config_json()["mcpServers"][&name].clone();
        if std::fs::write(p, serde_json::to_string_pretty(&cfg).unwrap_or_default()).is_ok() {
            done += 1;
        }
    }
    if done > 0 {
        "Added to Claude Desktop. Quit and reopen Claude Desktop to use it.".into()
    } else {
        if store {
            "Claude Desktop has no config file yet. Use \"Copy config\" and add it in Claude Desktop (Settings > Developer > Edit Config).".into()
        } else {
            "Claude Desktop was not found on this computer.".into()
        }
    }
}
