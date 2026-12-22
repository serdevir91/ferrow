//! Sidebar data: bookmarks, history and notes as small JSON files in the data folder, plus the
//! `ferrow://panel/<kind>` page that shows them in the sidebar panel.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const PANEL_HTML: &str = include_str!("panel.html");
/// Shown at `ferrow://downloads/` until the download manager page exists.

/// Room for the history of another browser (`pw_ui.rs` import).
pub const HISTORY_MAX: usize = 20_000;
/// Entries sent to the history panel at once.
const HISTORY_SHOWN: usize = 400;

/// Sidebar panel page (`ferrow://panel/<kind>`) for a request URI.
pub fn page(uri: &str) -> Option<&'static str> {
    crate::logical_url(uri).starts_with("ferrow://panel").then_some(PANEL_HTML)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub time: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: u32,
    pub text: String,
    #[serde(default)]
    pub time: u64,
    /// Sync id (random, shared with other devices); empty until the first sync.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sid: String,
}

pub struct Stores {
    dir: PathBuf,
    pub bookmarks: Vec<Entry>,
    /// Newest first, one entry per URL.
    pub history: Vec<Entry>,
    pub notes: Vec<Note>,
    history_dirty: bool,
    history_saved: Instant,
    /// Counts every change (sync starts a while after one).
    pub rev: u64,
    /// While sync is on: history the user removed, for the next sync (`sync/history_removed.json`).
    pub removed: Option<crate::sync::Removed>,
}

fn read<T: for<'de> Deserialize<'de> + Default>(p: &Path) -> T {
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write<T: Serialize>(p: &Path, v: &T) {
    if let Ok(j) = serde_json::to_string(v) {
        let tmp = p.with_extension("tmp");
        if std::fs::write(&tmp, j).is_ok() {
            let _ = std::fs::rename(&tmp, p);
        }
    }
}

impl Stores {
    pub fn load(dir: &Path) -> Stores {
        Stores {
            dir: dir.to_path_buf(),
            bookmarks: read(&dir.join("bookmarks.json")),
            history: read(&dir.join("history.json")),
            notes: read(&dir.join("notes.json")),
            history_dirty: false,
            history_saved: Instant::now(),
            rev: 0,
            removed: None,
        }
    }

    /// Sync on/off: from now on, removed history is (not) remembered for the next sync.
    pub fn track_removals(&mut self, on: bool) {
        self.removed = on.then(|| crate::sync::load_removed(&self.dir));
    }

    fn save_removed(&self) {
        if let Some(r) = &self.removed {
            crate::sync::save_removed(&self.dir, r);
        }
    }

    /// A sync took these removals along: forget them (newer ones stay).
    pub fn removals_synced(&mut self, done: &crate::sync::Removed) {
        let Some(r) = self.removed.as_mut() else { return };
        r.urls.retain(|u| !done.urls.contains(u));
        if r.cleared == done.cleared {
            r.cleared = 0;
        }
        self.save_removed();
    }

    /// Gives every note a sync id; true when one was added (and saved).
    pub fn ensure_note_ids(&mut self) -> bool {
        let mut added = false;
        for n in self.notes.iter_mut().filter(|n| n.sid.is_empty()) {
            n.sid = crate::sync::new_note_id();
            added = true;
        }
        if added {
            self.save_notes();
        }
        added
    }

    /// Writes the stores a sync changed (does not count as a local change).
    pub fn save_synced(&mut self, bookmarks: bool, history: bool, notes: bool) {
        if bookmarks {
            self.save_bookmarks();
        }
        if notes {
            self.save_notes();
        }
        if history {
            self.history_dirty = true;
            self.flush(true);
        }
    }

    /// Records a finished page load (callers skip incognito and internal pages).
    pub fn visit(&mut self, url: &str, title: &str) {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return;
        }
        let title = match self.history.iter().position(|e| e.url == url) {
            Some(i) => {
                let old = self.history.remove(i);
                if title.is_empty() { old.title } else { title.to_string() }
            }
            None => title.to_string(),
        };
        self.history.insert(0, Entry { url: url.to_string(), title, time: now() });
        self.history.truncate(HISTORY_MAX);
        self.history_dirty = true;
        self.rev += 1;
    }

    /// A page title arrived after its load event.
    pub fn title(&mut self, url: &str, title: &str) {
        if let Some(e) = self.history.iter_mut().take(20).find(|e| e.url == url) {
            if e.title != title {
                e.title = title.to_string();
                self.history_dirty = true;
                self.rev += 1;
            }
        }
        if let Some(b) = self.bookmarks.iter_mut().find(|b| b.url == url && b.title.is_empty()) {
            b.title = title.to_string();
            self.rev += 1;
            self.save_bookmarks();
        }
    }

    /// After an import: everything is saved at once and counts as a local change (sync).
    pub fn imported(&mut self) {
        self.rev += 1;
        self.save_bookmarks();
        self.save_notes();
        self.history_dirty = true;
        self.flush(true);
    }

    /// History is written at most every 10 s, a long one every minute (`force` on exit).
    pub fn flush(&mut self, force: bool) {
        let wait = if self.history.len() > 5000 { 60 } else { 10 };
        if self.history_dirty && (force || self.history_saved.elapsed().as_secs() >= wait) {
            write(&self.dir.join("history.json"), &self.history);
            self.history_dirty = false;
            self.history_saved = Instant::now();
        }
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        !url.is_empty() && self.bookmarks.iter().any(|b| b.url == url)
    }

    /// Adds or removes a bookmark; returns true when the page is bookmarked afterwards.
    pub fn toggle_bookmark(&mut self, url: &str, title: &str) -> bool {
        if url.is_empty() {
            return false;
        }
        let on = if self.is_bookmarked(url) {
            self.bookmarks.retain(|b| b.url != url);
            false
        } else {
            self.bookmarks.insert(0, Entry { url: url.to_string(), title: title.to_string(), time: now() });
            true
        };
        self.rev += 1;
        self.save_bookmarks();
        on
    }

    pub fn remove_bookmark(&mut self, url: &str) {
        self.bookmarks.retain(|b| b.url != url);
        self.rev += 1;
        self.save_bookmarks();
    }

    fn save_bookmarks(&self) {
        write(&self.dir.join("bookmarks.json"), &self.bookmarks);
    }

    pub fn remove_history(&mut self, url: &str) {
        self.history.retain(|e| e.url != url);
        if let Some(r) = self.removed.as_mut() {
            if !r.urls.iter().any(|u| u == url) {
                r.urls.push(url.to_string());
            }
        }
        self.save_removed();
        self.rev += 1;
        self.history_dirty = true;
        self.flush(true);
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        if let Some(r) = self.removed.as_mut() {
            r.cleared = now();
            r.urls.clear();
        }
        self.save_removed();
        self.rev += 1;
        self.history_dirty = true;
        self.flush(true);
    }

    /// Removes what was visited at or after `from` (Unix time), also on the other synced devices.
    pub fn clear_history_since(&mut self, from: u64) {
        let gone: Vec<String> = self.history.iter().filter(|e| e.time >= from).map(|e| e.url.clone()).collect();
        self.history.retain(|e| e.time < from);
        if let Some(r) = self.removed.as_mut() {
            for u in gone {
                if !r.urls.contains(&u) {
                    r.urls.push(u);
                }
            }
        }
        self.save_removed();
        self.rev += 1;
        self.history_dirty = true;
        self.flush(true);
    }

    pub fn add_note(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let id = self.notes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        self.notes.insert(0, Note { id, text: text.to_string(), time: now(), sid: crate::sync::new_note_id() });
        self.rev += 1;
        self.save_notes();
    }

    pub fn edit_note(&mut self, id: u32, text: &str) {
        if text.trim().is_empty() {
            return self.delete_note(id);
        }
        if let Some(n) = self.notes.iter_mut().find(|n| n.id == id) {
            if n.text != text {
                n.text = text.to_string();
                n.time = now();
                self.rev += 1;
                self.save_notes();
            }
        }
    }

    pub fn delete_note(&mut self, id: u32) {
        self.notes.retain(|n| n.id != id);
        self.rev += 1;
        self.save_notes();
    }

    /// Writes every store now (after data was copied in from another profile).
    pub fn save_all(&mut self) {
        self.rev += 1;
        self.save_bookmarks();
        self.save_notes();
        self.history_dirty = true;
        self.flush(true);
    }

    fn save_notes(&self) {
        write(&self.dir.join("notes.json"), &self.notes);
    }

    /// Panel page state for `kind`; `query` filters bookmarks and history.
    pub fn panel_state(&self, kind: &str, query: &str) -> serde_json::Value {
        let q = query.trim().to_lowercase();
        let hit = |e: &&Entry| q.is_empty() || e.url.to_lowercase().contains(&q) || e.title.to_lowercase().contains(&q);
        match kind {
            "bookmarks" => serde_json::json!({ "items": self.bookmarks.iter().filter(hit).collect::<Vec<_>>() }),
            "history" => serde_json::json!({ "items": self.history.iter().filter(hit).take(HISTORY_SHOWN).collect::<Vec<_>>() }),
            "notes" => serde_json::json!({ "notes": self.notes }),
            _ => serde_json::json!({}),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ferrow-sidebar-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn history_dedupes_and_persists() {
        let d = tmp("hist");
        let mut s = Stores::load(&d);
        s.visit("https://a.example/", "A");
        s.visit("https://b.example/", "B");
        s.visit("https://a.example/", "");
        s.visit("ferrow://settings/", "Settings");
        assert_eq!(s.history.iter().map(|e| e.url.as_str()).collect::<Vec<_>>(), ["https://a.example/", "https://b.example/"]);
        assert_eq!(s.history[0].title, "A");
        s.flush(true);
        let s2 = Stores::load(&d);
        assert_eq!(s2.history.len(), 2);
        let st = s2.panel_state("history", "b.ex");
        assert_eq!(st["items"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn bookmarks_and_notes() {
        let d = tmp("bm");
        let mut s = Stores::load(&d);
        assert!(s.toggle_bookmark("https://a.example/", "A"));
        assert!(s.is_bookmarked("https://a.example/"));
        assert!(!s.toggle_bookmark("https://a.example/", "A"));
        assert!(s.bookmarks.is_empty());
        s.toggle_bookmark("https://c.example/", "");
        s.title("https://c.example/", "C");
        s.add_note("  first  ");
        s.add_note("second");
        s.edit_note(1, "first edited");
        let s2 = Stores::load(&d);
        assert_eq!(s2.bookmarks[0].title, "C");
        assert_eq!(s2.notes.len(), 2);
        assert_eq!(s2.notes[1].text, "first edited");
        s.edit_note(2, "  ");
        assert_eq!(Stores::load(&d).notes.len(), 1);
    }

    #[test]
    fn panel_and_downloads_pages() {
        assert!(page("ferrow://panel/notes").is_some());
        assert!(page("http://ferrow.panel/history").is_some());
        assert!(page("ferrow://downloads/").is_none());
        assert!(page("ferrow://settings/").is_none());
    }
}
