//! Size and place of the browser window (`window.json` per profile), so it opens where it was closed.

use std::path::Path;

use serde::{Deserialize, Serialize};
use tao::window::Window;

use crate::App;
use crate::screen::{self, R};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// The last frame that was not maximized.
    frame: R,
    max: bool,
}

const MIN: (f64, f64) = (300.0, 200.0);

fn load(data: &Path) -> Option<Saved> {
    let s: Saved = serde_json::from_slice(&std::fs::read(data.join("window.json")).ok()?).ok()?;
    let r = s.frame;
    (r.w >= MIN.0 && r.h >= MIN.1 && [r.x, r.y, r.w, r.h].iter().all(|v| v.is_finite())).then_some(s)
}

/// Puts the still hidden window where it was, on a screen that exists now.
pub fn restore(win: &Window, data: &Path) -> Saved {
    let Some(s) = load(data) else { return Saved::default() };
    let r = s.frame;
    screen::set_frame(win, screen::clamp_into(r, screen::at(r.x + r.w / 2.0, r.y + r.h / 2.0).work));
    s
}

impl App {
    /// The window comes on screen: as large as it was. Not earlier, maximizing shows it.
    pub fn restore_maximized(&self) {
        if self.place.max {
            self.window.set_maximized(true);
        }
    }

    /// Once a second and at the end; writes only when something changed.
    pub fn save_place(&mut self) {
        if self.automation || self.smoke.is_some() || self.hidden.is_some() || !self.window.is_visible() || self.window.is_minimized() || self.window.fullscreen().is_some() {
            return;
        }
        let max = self.window.is_maximized();
        let frame = if max { self.place.frame } else { screen::frame(&self.window) };
        let now = Saved { frame, max };
        if now == self.place || frame.w < MIN.0 || frame.h < MIN.1 {
            return;
        }
        self.place = now;
        if let Ok(j) = serde_json::to_string(&now) {
            let _ = crate::system::write_atomic(&self.data.join("window.json"), j.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_files_count_as_none() {
        let d = std::env::temp_dir().join(format!("ferrow-window-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let put = |s: &str| std::fs::write(d.join("window.json"), s).unwrap();
        assert_eq!(load(&d), None);
        put(r#"{"frame":{"x":5,"y":6,"w":900,"h":700},"max":true}"#);
        assert_eq!(load(&d), Some(Saved { frame: R::new(5.0, 6.0, 900.0, 700.0), max: true }));
        put(r#"{"frame":{"x":5,"y":6,"w":9,"h":700},"max":true}"#);
        assert_eq!(load(&d), None);
        put("{");
        assert_eq!(load(&d), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
