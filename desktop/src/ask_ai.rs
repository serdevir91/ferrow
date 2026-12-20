//! "Ask AI about this page": the owner's click copies the page's title, address and the selected
//! text (or the main text) to the clipboard and opens the web AI they chose in the sidebar.
//! Nothing is sent: the owner pastes it there. Not for incognito tabs or Ferrow's own pages.

use wry::WebView;

use crate::{layout::Edge, look::WebPanel, App, Ev};

/// Web AIs: (id of the `askAi` setting, name, start page).
const AIS: [(&str, &str, &str); 3] =
    [("claude", "Claude", "https://claude.ai/new"), ("chatgpt", "ChatGPT", "https://chatgpt.com/"), ("gemini", "Gemini", "https://gemini.google.com/app")];

pub fn known(id: &str) -> bool {
    AIS.iter().any(|a| a.0 == id)
}

/// Selected text, or the largest article-like block, or the whole body. Never form values.
const READ_JS: &str = r#"(function(){try{
var clean=function(s){return (s||'').replace(/[ \t\u00a0]+\n/g,'\n').replace(/\n{3,}/g,'\n\n').trim()};
var sel=clean(String(getSelection()));if(sel)return JSON.stringify({sel:sel.slice(0,60000)});
var best='';document.querySelectorAll('article,main,[role=main]').forEach(function(e){var t=clean(e.innerText);if(t.length>best.length)best=t});
if(best.length<400)best=clean(document.body&&document.body.innerText);
return JSON.stringify({text:best.slice(0,60000)});}catch(e){return '{}'}})()"#;

/// Longest page text on the clipboard, in characters.
const MAX: usize = 30_000;

/// What goes to the clipboard. `raw` is the callback's answer: a JSON string holding our JSON.
fn compose(title: &str, url: &str, raw: &str) -> String {
    let v: serde_json::Value = serde_json::from_str::<String>(raw).ok().or_else(|| Some(raw.to_string())).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let (head, text) = match (v["sel"].as_str(), v["text"].as_str()) {
        (Some(s), _) if !s.is_empty() => ("Selected text", s),
        (_, Some(s)) if !s.is_empty() => ("Page text", s),
        _ => ("", ""),
    };
    let mut out = String::new();
    if !title.trim().is_empty() {
        out += &format!("Title: {}\n", title.trim());
    }
    out += &format!("Address: {url}\n");
    if !text.is_empty() {
        out += &format!("\n{head}:\n");
        match text.char_indices().nth(MAX) {
            Some((i, _)) => out += &format!("{}\n[shortened]", &text[..i]),
            None => out += text,
        }
        out.push('\n');
    }
    out
}

/// The address without a user name and password in it.
fn address(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.into() };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    match rest[..end].rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => url.into(),
    }
}

impl App {
    fn ai(&self) -> (&'static str, &'static str, &'static str) {
        AIS.into_iter().find(|a| a.0 == self.look.ask_ai).unwrap_or(AIS[0])
    }

    /// Main menu line: text and whether the current tab can be asked about.
    pub fn ask_ai_line(&self) -> crate::sync_ui::Line {
        let ok = self.tabs.get(self.active).is_some_and(|t| t.view.is_some() && !t.private && web(&t.url));
        crate::sync_ui::Line::Item("main:askai".into(), format!("Ask {} about this page", self.ai().1), ok)
    }

    /// The owner chose "Ask AI about this page".
    pub fn ask_ai(&mut self) {
        let Some(t) = self.tabs.get(self.active).filter(|t| !t.private && web(&t.url)) else { return };
        let (id, proxy) = (t.id, self.proxy.clone());
        if let Some(v) = &t.view {
            let _ = v.evaluate_script_with_callback(READ_JS, move |r| {
                let _ = proxy.send_event(Ev::AskAi(id, r));
            });
        }
    }

    /// The page's text is here: clipboard, then the AI's panel.
    pub fn on_ask_ai(&mut self, id: u32, raw: &str) {
        let (_, name, url) = self.ai();
        // The tab may have moved on to another page or closed since the click.
        let Some(t) = self.tabs.iter().find(|t| t.id == id && web(&t.url)) else { return };
        let ok = set_clipboard(&compose(&t.title, &address(&t.url), raw));
        if let Some(v) = &t.view {
            let keys = if cfg!(target_os = "macos") { "Cmd+V" } else { "Ctrl+V" };
            let text = if ok { format!("Page copied. Paste it into {name} with {keys}.") } else { "The page could not be copied.".into() };
            notice(v, &text);
        }
        if !ok {
            return;
        }
        let host = |u: &str| u.split('/').nth(2).unwrap_or_default().to_string();
        let panel = match self.look.web_panels.iter().find(|p| host(&p.url) == host(url)) {
            Some(p) => p.id,
            None => {
                let id = self.look.web_panels.iter().map(|p| p.id).max().unwrap_or(0) + 1;
                self.look.web_panels.push(WebPanel { id, url: url.into(), title: name.into() });
                id
            }
        };
        self.look.sidebar.get_or_insert(Edge::Left);
        self.look.panel = format!("web:{panel}");
        self.apply_look();
        if let Some(v) = &self.views.panel {
            crate::agent::by_owner(|| drop(v.focus()));
        }
    }
}

fn web(url: &str) -> bool {
    !crate::is_internal(url) && (url.starts_with("http://") || url.starts_with("https://"))
}

/// A line at the bottom of the page for some seconds.
fn notice(v: &WebView, text: &str) {
    let text = serde_json::to_string(text).unwrap_or_default();
    let _ = v.evaluate_script(&format!(
        "(function(){{var d=document.createElement('div');d.textContent={text};d.setAttribute('role','status');\
d.style.cssText='all:initial;position:fixed;left:50%;bottom:24px;transform:translateX(-50%);z-index:2147483647;max-width:80vw;padding:10px 16px;border-radius:10px;background:#1b1d21;color:#eceef1;font:500 14px system-ui,sans-serif;pointer-events:none';\
(document.body||document.documentElement).appendChild(d);setTimeout(function(){{d.remove()}},5000)}})()"
    ));
}

#[cfg(target_os = "macos")]
fn set_clipboard(text: &str) -> bool {
    write_to(&objc2_app_kit::NSPasteboard::generalPasteboard(), text)
}

#[cfg(target_os = "macos")]
fn write_to(p: &objc2_app_kit::NSPasteboard, text: &str) -> bool {
    use objc2_app_kit::NSPasteboardTypeString;
    p.clearContents();
    // SAFETY: a constant string of AppKit.
    p.setString_forType(&objc2_foundation::NSString::from_str(text), unsafe { NSPasteboardTypeString })
}

#[cfg(windows)]
fn set_clipboard(text: &str) -> bool {
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        },
    };
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.replace('\n', "\r\n").encode_utf16().chain([0]).collect();
    // SAFETY: the block holds `wide` with its end mark; the clipboard owns it after SetClipboardData.
    unsafe {
        // Another program may have the clipboard open for a moment.
        if !(0..10).any(|i| OpenClipboard(None).is_ok() || { std::thread::sleep(std::time::Duration::from_millis(i * 5)); false }) {
            return false;
        }
        let mut ok = false;
        if let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(mem) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(mem);
                ok = EmptyClipboard().is_ok() && SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))).is_ok();
            }
            if !ok {
                let _ = GlobalFree(Some(mem));
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn set_clipboard(_: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_text() {
        let raw = |v: serde_json::Value| serde_json::to_string(&v.to_string()).unwrap();
        assert_eq!(compose(" A ", "https://a.b/c", &raw(serde_json::json!({"sel": "x\ny"}))), "Title: A\nAddress: https://a.b/c\n\nSelected text:\nx\ny\n");
        assert_eq!(compose("", "https://a.b/", &raw(serde_json::json!({"text": "body"}))), "Address: https://a.b/\n\nPage text:\nbody\n");
        assert_eq!(compose("P", "https://a.b/x.pdf", "null"), "Title: P\nAddress: https://a.b/x.pdf\n");
        let long = compose("", "u", &raw(serde_json::json!({"text": "ğ".repeat(MAX + 5)})));
        assert!(long.ends_with("ğ\n[shortened]\n") && long.matches('ğ').count() == MAX);
    }

    /// On a private pasteboard: the owner's clipboard is not touched.
    #[cfg(target_os = "macos")]
    #[test]
    fn pasteboard() {
        use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
        let p = NSPasteboard::pasteboardWithUniqueName();
        assert!(write_to(&p, "Title: ğ\nx"));
        // SAFETY: a constant string of AppKit.
        assert_eq!(p.stringForType(unsafe { NSPasteboardTypeString }).map(|s| s.to_string()).as_deref(), Some("Title: ğ\nx"));
    }

    #[test]
    fn no_logins_in_the_address() {
        assert_eq!(address("https://me:pw@a.b/c?x=1@2"), "https://a.b/c?x=1@2");
        assert_eq!(address("https://a.b/@user"), "https://a.b/@user");
    }
}
