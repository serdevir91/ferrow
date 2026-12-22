//! Browser shortcuts on Windows. They come from WebView2 itself (`AcceleratorKeyPressed`), not from a script in
//! the page: a page could send made-up "close tab" or "open settings" messages. macOS: the menu bar (`mac.rs`).

/// Keys held with the pressed one.
#[derive(Clone, Copy, Default)]
pub struct Held {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// Command of `App::key` for a Windows virtual key code.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn command(vk: u32, h: Held) -> Option<&'static str> {
    const TABS: [&str; 9] = ["tab1", "tab2", "tab3", "tab4", "tab5", "tab6", "tab7", "tab8", "tab9"];
    let c = char::from_u32(vk).filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit()).unwrap_or('\0');
    match (h.ctrl, h.shift, h.alt) {
        // Ctrl+Alt is AltGr: it types characters.
        (true, _, true) => None,
        (true, false, false) => match (vk, c) {
            (_, 'T') => Some("t"),
            (_, 'W') | (0x73, _) => Some("w"), // F4
            (_, 'L') | (_, 'K') | (_, 'E') => Some("l"),
            (_, 'J') => Some("j"),
            (_, 'H') => Some("history"),
            (_, 'D') => Some("bookmark"),
            (0xBC, _) => Some("settings"), // comma
            (0x09, _) | (0x22, _) => Some("tab"), // Tab, Page Down
            (0x21, _) => Some("stab"),
            (_, '1'..='9') => Some(TABS[c as usize - '1' as usize]),
            _ => None,
        },
        (true, true, false) => match (vk, c) {
            (_, 'N') => Some("n"),
            (_, 'T') => Some("reopen"),
            (_, 'W') => Some("quit"),
            (_, 'O') => Some("bookmarks"),
            (_, 'B') => Some("stats"),
            (0x09, _) => Some("stab"),
            (0x2E, _) => Some("clear"), // Delete
            _ => None,
        },
        (false, false, true) => match (vk, c) {
            (0x25, _) => Some("back"),
            (0x27, _) => Some("fwd"),
            (0x24, _) => Some("home"),
            (_, 'D') => Some("l"),
            _ => None,
        },
        (false, false, false) => match vk {
            0x7A => Some("full"), // F11
            0x75 => Some("l"),    // F6
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts() {
        let (c, cs, a) = (Held { ctrl: true, ..Held::default() }, Held { ctrl: true, shift: true, alt: false }, Held { alt: true, ..Held::default() });
        assert_eq!(command('T' as u32, c), Some("t"));
        assert_eq!(command('T' as u32, cs), Some("reopen"));
        assert_eq!(command('9' as u32, c), Some("tab9"));
        assert_eq!(command(0x25, a), Some("back"));
        assert_eq!(command(0x7A, Held::default()), Some("full"));
        // Typing, AltGr combinations and the page's own shortcuts stay with the page.
        assert_eq!(command('T' as u32, Held::default()), None);
        assert_eq!(command('E' as u32, Held { ctrl: true, alt: true, shift: false }), None);
        assert_eq!(command('C' as u32, c), None);
        assert_eq!(command('F' as u32, c), None);
    }
}
