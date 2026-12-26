//! Builds without torrents (Mac App Store): the same calls, nothing behind them.

use std::path::{Path, PathBuf};

use ferrow_core::download::Item;
use serde_json::{Value, json};

use crate::{App, Msg};

pub fn init(_: &Path, _: PathBuf) {}
pub fn shutdown() {}
pub fn set_dir(_: &Path) {}
pub fn is_link(_: &str) -> bool {
    false
}
pub fn is_file(_: &Path) -> bool {
    false
}
pub fn list() -> Vec<Value> {
    Vec::new()
}
pub fn active() -> (usize, u64, u64) {
    (0, 0, 0)
}
pub fn files(_: &str) -> Value {
    json!([])
}
pub fn settings() -> Value {
    Value::Null
}
pub fn add_file(_: &Path, _: bool) {}
pub fn notes() -> Vec<String> {
    Vec::new()
}
pub fn watch(_: &[Item]) -> bool {
    false
}
pub fn program(_: &str, _: &str) -> Option<PathBuf> {
    None
}
pub fn ipc(_: &str, _: &str) -> bool {
    false
}
pub fn clear() {}

impl App {
    pub fn take_magnet(&mut self, _: &str, _: bool) -> bool {
        false
    }
    pub fn take_torrent_file(&mut self, _: &Path) -> bool {
        false
    }
    pub fn show_torrents(&mut self) {}
    pub fn on_torrent_msg(&mut self, _: &Msg) -> bool {
        false
    }
}
