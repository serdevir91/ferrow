//! Window layout: one pure function turns the window size and the layout settings into the
//! rectangles of every webview (toolbar chrome, tab list, sidebar strip, panel, page).
//!
//! Each webview is its own native child, and wry has no z-order control, so the rects never
//! overlap and together tile the whole window. All maths is in physical pixels: every shared edge
//! is computed once, so fractional DPI scales leave no 1px seams or overlaps.

use serde::{Deserialize, Serialize};

/// Toolbar (address bar) height, logical px.
pub const TOOLBAR: f64 = 48.0;
/// Horizontal tab strip height, logical px.
pub const TAB_STRIP: f64 = 40.0;
/// Sidebar icon strip width, logical px.
pub const STRIP: f64 = 44.0;
/// Default and limits of the vertical tab list width, logical px.
pub const VTABS: f64 = 220.0;
pub const VTABS_MIN: f64 = 140.0;
pub const VTABS_MAX: f64 = 420.0;
/// Panel width limits, logical px.
pub const PANEL_MIN: f64 = 200.0;
pub const PANEL_MAX: f64 = 900.0;
/// The page keeps at least this much width when the window is large enough.
pub const PAGE_MIN: f64 = 240.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabSide {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

impl TabSide {
    #[cfg(test)]
    pub const ALL: [TabSide; 4] = [TabSide::Top, TabSide::Bottom, TabSide::Left, TabSide::Right];

    pub fn vertical(self) -> bool {
        matches!(self, TabSide::Left | TabSide::Right)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Left,
    Right,
}

/// A rectangle in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Px {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[cfg_attr(not(test), allow(dead_code))]
impl Px {
    fn new(x: i32, y: i32, w: i32, h: i32) -> Px {
        Px { x, y, w: w.max(0) as u32, h: h.max(0) as u32 }
    }

    pub fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }

    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// True when both rects share at least one pixel.
    pub fn overlaps(&self, o: &Px) -> bool {
        !self.is_empty()
            && !o.is_empty()
            && self.x < o.x + o.w as i32
            && o.x < self.x + self.w as i32
            && self.y < o.y + o.h as i32
            && o.y < self.y + self.h as i32
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Input {
    /// Window inner size, physical px.
    pub width: u32,
    pub height: u32,
    /// DPI scale factor (1.0 = 96 dpi / non-retina).
    pub scale: f64,
    pub tabs: TabSide,
    /// Sidebar strip edge, `None` = sidebar off.
    pub sidebar: Option<Edge>,
    /// Open panel width in logical px; `None` = no panel open. Needs the sidebar or `dock`.
    pub panel: Option<f64>,
    /// How much of the panel's width it has now, 0 to 1. Below 1 only while it closes.
    pub panel_shown: f64,
    /// Edge of a panel shown without the sidebar strip (the downloads panel while the sidebar is
    /// off). Ignored while the sidebar is on (the panel sits next to the strip then).
    pub dock: Option<Edge>,
    /// Vertical tab list width in logical px (only for left/right tabs).
    pub tab_width: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// Toolbar webview; with tabs on top it also holds the tab strip.
    pub chrome: Px,
    /// Tab list. With tabs on top this is the upper band of `chrome` (no own webview).
    pub tabs: Px,
    /// True when the tab list is its own webview (bottom, left, right).
    pub tabs_own: bool,
    pub strip: Option<Px>,
    pub panel: Option<Px>,
    pub page: Px,
}

#[cfg_attr(not(test), allow(dead_code))]
impl Layout {
    /// Every webview rect, each pixel of the window in exactly one of them.
    pub fn views(&self) -> Vec<Px> {
        let mut v = vec![self.chrome, self.page];
        if self.tabs_own {
            v.push(self.tabs);
        }
        v.extend(self.strip);
        v.extend(self.panel);
        v
    }
}

/// Logical to physical, rounded once.
fn px(v: f64, scale: f64) -> i32 {
    (v * scale).round() as i32
}

/// Computes all webview rects. Order from each window edge inwards: sidebar strip, panel,
/// vertical tab list, then the page. The toolbar always spans the full width on top.
pub fn compute(i: &Input) -> Layout {
    let s = if i.scale.is_finite() && i.scale > 0.0 { i.scale } else { 1.0 };
    let (w, h) = (i.width as i32, i.height as i32);
    let strip_h = px(TAB_STRIP, s);
    let top_h = (px(TOOLBAR, s) + if i.tabs == TabSide::Top { strip_h } else { 0 }).min((h - 1).max(0));
    let chrome = Px::new(0, 0, w, top_h);
    let (y0, body_h) = (top_h, h - top_h);
    let mut lx = 0; // left edge of the free area
    let mut rx = w; // right edge of the free area

    // The page keeps PAGE_MIN when possible, never less than 1px.
    let page_min = px(PAGE_MIN, s).min(w / 3).max(1);

    let strip = i.sidebar.map(|edge| {
        let sw = px(STRIP, s).min((rx - lx - 1).max(0));
        match edge {
            Edge::Left => {
                lx += sw;
                Px::new(0, y0, sw, body_h)
            }
            Edge::Right => {
                rx -= sw;
                Px::new(rx, y0, sw, body_h)
            }
        }
    });

    let vtab_w = if i.tabs.vertical() { px(i.tab_width.clamp(VTABS_MIN, VTABS_MAX), s) } else { 0 };

    let panel = match (i.sidebar.or(i.dock), i.panel) {
        (Some(edge), Some(pw)) => {
            let room = rx - lx - vtab_w.min(px(VTABS_MIN, s)) - page_min;
            let want = px(pw.clamp(PANEL_MIN, PANEL_MAX), s);
            let pw = want.min(room);
            if pw < px(120.0, s) {
                None // window too narrow for a usable panel
            } else {
                let pw = ((f64::from(pw) * i.panel_shown.clamp(0.0, 1.0)).round() as i32).max(1);
                Some(match edge {
                    Edge::Left => {
                        let r = Px::new(lx, y0, pw, body_h);
                        lx += pw;
                        r
                    }
                    Edge::Right => {
                        rx -= pw;
                        Px::new(rx, y0, pw, body_h)
                    }
                })
            }
        }
        _ => None,
    };

    let (tabs, page) = match i.tabs {
        TabSide::Top => {
            let tabs = Px::new(0, 0, w, strip_h.min(top_h));
            (tabs, Px::new(lx, y0, rx - lx, body_h))
        }
        TabSide::Bottom => {
            let th = strip_h.min((body_h - 1).max(0));
            let tabs = Px::new(lx, h - th, rx - lx, th);
            (tabs, Px::new(lx, y0, rx - lx, body_h - th))
        }
        TabSide::Left | TabSide::Right => {
            let tw = vtab_w.min((rx - lx - page_min).max(0)).max(0);
            if i.tabs == TabSide::Left {
                let tabs = Px::new(lx, y0, tw, body_h);
                lx += tw;
                (tabs, Px::new(lx, y0, rx - lx, body_h))
            } else {
                rx -= tw;
                let tabs = Px::new(rx, y0, tw, body_h);
                (tabs, Px::new(lx, y0, rx - lx, body_h))
            }
        }
    };

    Layout { chrome, tabs, tabs_own: i.tabs != TabSide::Top, strip, panel, page }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(w: u32, h: u32, scale: f64, tabs: TabSide, sidebar: Option<Edge>, panel: Option<f64>) -> Input {
        Input { width: w, height: h, scale, tabs, sidebar, panel, panel_shown: 1.0, dock: None, tab_width: VTABS }
    }

    /// The rects are pairwise disjoint, lie inside the window and cover it exactly.
    fn assert_tiles(l: &Layout, w: u32, h: u32, what: &str) {
        let views = l.views();
        for (a, ra) in views.iter().enumerate() {
            assert!(ra.x >= 0 && ra.y >= 0, "{what}: negative origin {ra:?}");
            assert!(ra.x + ra.w as i32 <= w as i32 && ra.y + ra.h as i32 <= h as i32, "{what}: outside window {ra:?}");
            for rb in views.iter().skip(a + 1) {
                assert!(!ra.overlaps(rb), "{what}: {ra:?} overlaps {rb:?}");
            }
        }
        let sum: u64 = views.iter().map(Px::area).sum();
        assert_eq!(sum, w as u64 * h as u64, "{what}: rects do not cover the window: {l:?}");
        assert!(l.page.w >= 1 && l.page.h >= 1, "{what}: page too small {:?}", l.page);
    }

    #[test]
    fn every_combination_tiles_the_window() {
        let sizes = [(1280, 820, 1.0), (1600, 1025, 1.25), (1920, 1230, 1.5), (2240, 1435, 1.75), (2560, 1640, 2.0), (480, 320, 1.0), (720, 480, 1.5)];
        for (w, h, s) in sizes {
            for tabs in TabSide::ALL {
                for sidebar in [None, Some(Edge::Left), Some(Edge::Right)] {
                    for panel in [None, Some(320.0), Some(5000.0), Some(10.0)] {
                        let l = compute(&input(w, h, s, tabs, sidebar, panel));
                        let what = format!("{w}x{h}@{s} tabs={tabs:?} sidebar={sidebar:?} panel={panel:?}");
                        assert_tiles(&l, w, h, &what);
                        assert_eq!(l.strip.is_some(), sidebar.is_some(), "{what}");
                        if sidebar.is_none() {
                            assert!(l.panel.is_none(), "{what}: panel without sidebar");
                        }
                        // Docked panel (no strip): same tiling rules, the sidebar wins when on.
                        for dock in [Edge::Left, Edge::Right] {
                            let l2 = compute(&Input { dock: Some(dock), ..input(w, h, s, tabs, sidebar, panel) });
                            let what = format!("{what} dock={dock:?}");
                            assert_tiles(&l2, w, h, &what);
                            assert_eq!(l2.strip.is_some(), sidebar.is_some(), "{what}");
                            if sidebar.is_some() {
                                assert_eq!(l2, l, "{what}: dock must not change a layout with sidebar");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn tabs_top_is_part_of_the_chrome() {
        let l = compute(&input(1280, 820, 1.0, TabSide::Top, None, None));
        assert!(!l.tabs_own);
        assert_eq!(l.chrome, Px { x: 0, y: 0, w: 1280, h: 88 });
        assert_eq!(l.tabs, Px { x: 0, y: 0, w: 1280, h: 40 });
        assert_eq!(l.page, Px { x: 0, y: 88, w: 1280, h: 732 });
    }

    #[test]
    fn tabs_bottom_sit_under_the_page() {
        let l = compute(&input(1280, 820, 1.0, TabSide::Bottom, Some(Edge::Left), Some(300.0)));
        assert!(l.tabs_own);
        assert_eq!(l.chrome.h, 48);
        assert_eq!(l.strip, Some(Px { x: 0, y: 48, w: 44, h: 772 }));
        assert_eq!(l.panel, Some(Px { x: 44, y: 48, w: 300, h: 772 }));
        assert_eq!(l.tabs, Px { x: 344, y: 780, w: 936, h: 40 });
        assert_eq!(l.page, Px { x: 344, y: 48, w: 936, h: 732 });
    }

    #[test]
    fn tabs_left_with_sidebar_left_order_strip_panel_tabs_page() {
        let l = compute(&input(1280, 820, 1.0, TabSide::Left, Some(Edge::Left), Some(300.0)));
        let (strip, panel) = (l.strip.unwrap(), l.panel.unwrap());
        assert_eq!(strip.x, 0);
        assert_eq!(panel.x, 44);
        assert_eq!(l.tabs, Px { x: 344, y: 48, w: 220, h: 772 });
        assert_eq!(l.page, Px { x: 564, y: 48, w: 716, h: 772 });
    }

    #[test]
    fn tabs_right_with_sidebar_left() {
        let l = compute(&input(1280, 820, 2.0, TabSide::Right, Some(Edge::Left), None));
        assert_eq!(l.strip, Some(Px { x: 0, y: 96, w: 88, h: 724 }));
        assert_eq!(l.tabs, Px { x: 840, y: 96, w: 440, h: 724 });
        assert_eq!(l.page, Px { x: 88, y: 96, w: 752, h: 724 });
    }

    #[test]
    fn sidebar_right_mirrors_left() {
        let l = compute(&input(1280, 820, 1.0, TabSide::Right, Some(Edge::Right), Some(300.0)));
        assert_eq!(l.strip, Some(Px { x: 1236, y: 48, w: 44, h: 772 }));
        assert_eq!(l.panel, Some(Px { x: 936, y: 48, w: 300, h: 772 }));
        assert_eq!(l.tabs, Px { x: 716, y: 48, w: 220, h: 772 });
        assert_eq!(l.page.x + l.page.w as i32, 716);
    }

    #[test]
    fn panel_width_is_clamped_and_page_keeps_room() {
        let l = compute(&input(1280, 820, 1.0, TabSide::Top, Some(Edge::Left), Some(5000.0)));
        assert!(l.page.w >= PAGE_MIN as u32);
        let l = compute(&input(1280, 820, 1.0, TabSide::Top, Some(Edge::Left), Some(10.0)));
        assert_eq!(l.panel.unwrap().w, PANEL_MIN as u32);
        // A tiny window drops the panel instead of squeezing the page to nothing.
        let l = compute(&input(480, 320, 1.0, TabSide::Left, Some(Edge::Right), Some(400.0)));
        assert!(l.page.w >= 1);
    }

    #[test]
    fn docked_panel_without_strip() {
        let l = compute(&Input { dock: Some(Edge::Right), ..input(1280, 820, 1.0, TabSide::Top, None, Some(340.0)) });
        assert_eq!(l.strip, None);
        assert_eq!(l.panel, Some(Px { x: 940, y: 88, w: 340, h: 732 }));
        assert_eq!(l.page, Px { x: 0, y: 88, w: 940, h: 732 });
        // No panel width = nothing docked.
        let l = compute(&Input { dock: Some(Edge::Left), ..input(1280, 820, 1.0, TabSide::Left, None, None) });
        assert_eq!(l.panel, None);
    }

    #[test]
    fn fractional_scale_shares_edges_exactly() {
        let l = compute(&input(1601, 1001, 1.25, TabSide::Left, Some(Edge::Left), Some(333.3)));
        let (strip, panel) = (l.strip.unwrap(), l.panel.unwrap());
        assert_eq!(strip.x + strip.w as i32, panel.x);
        assert_eq!(panel.x + panel.w as i32, l.tabs.x);
        assert_eq!(l.tabs.x + l.tabs.w as i32, l.page.x);
        assert_eq!(l.page.x + l.page.w as i32, 1601);
        assert_eq!(l.chrome.h as i32, l.page.y);
    }
}
