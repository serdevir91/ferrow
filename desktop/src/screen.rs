//! Native screen geometry for the menu popup and the settings window. All rectangles have their
//! origin at the top left. Units: macOS points (one global space, the same on every monitor),
//! Windows physical pixels (each monitor has its own scale). tao mixes the two on setups with
//! several monitor scales, so windows that must land on an exact spot use these functions.

use tao::window::Window;

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct R {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl R {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> R {
        R { x, y, w, h }
    }

    pub fn scaled(self, f: f64) -> R {
        R::new(self.x * f, self.y * f, self.w * f, self.h * f)
    }

    pub fn right(self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(self) -> f64 {
        self.y + self.h
    }
}

/// A monitor's work area (without menu bar, Dock or taskbar) and its units per CSS pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub work: R,
    pub scale: f64,
}

/// Window rectangle (restored or first position) pushed inside `work`.
pub fn clamp_into(r: R, work: R) -> R {
    let (w, h) = (r.w.min(work.w), r.h.min(work.h));
    R::new(r.x.clamp(work.x, work.right() - w), r.y.clamp(work.y, work.bottom() - h), w, h)
}

/// `w` x `h` centred over `over`.
pub fn centred(w: f64, h: f64, over: R) -> R {
    R::new(over.x + (over.w - w) / 2.0, over.y + (over.h - h) / 2.0, w, h)
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{R, Screen};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSEvent, NSScreen, NSWindow};
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use tao::platform::macos::WindowExtMacOS;
    use tao::window::Window;

    pub fn ns(w: &Window) -> Option<&NSWindow> {
        // SAFETY: tao's NSWindow lives as long as `w`; only used on the main thread (event loop).
        unsafe { (w.ns_window() as *const NSWindow).as_ref() }
    }

    /// Height of the primary screen: AppKit's origin is its bottom left corner.
    fn primary_height() -> f64 {
        MainThreadMarker::new().and_then(|m| NSScreen::screens(m).firstObject()).map(|s| s.frame().size.height).unwrap_or(0.0)
    }

    fn from_ns(r: NSRect) -> R {
        R::new(r.origin.x, primary_height() - r.origin.y - r.size.height, r.size.width, r.size.height)
    }

    pub fn frame(w: &Window) -> R {
        ns(w).map(|n| from_ns(n.frame())).unwrap_or_default()
    }

    pub fn set_frame(w: &Window, r: R) {
        if let Some(n) = ns(w) {
            n.setFrame_display(NSRect::new(NSPoint::new(r.x, primary_height() - r.y - r.h), NSSize::new(r.w, r.h)), false);
        }
    }

    pub fn content(w: &Window) -> R {
        ns(w).map(|n| from_ns(n.contentRectForFrameRect(n.frame()))).unwrap_or_default()
    }

    pub fn css(_w: &Window) -> f64 {
        1.0
    }

    pub fn cursor() -> (f64, f64) {
        let p = NSEvent::mouseLocation();
        (p.x, primary_height() - p.y)
    }

    pub fn at(x: f64, y: f64) -> Screen {
        let mut first = None;
        if let Some(m) = MainThreadMarker::new() {
            for s in NSScreen::screens(m).iter() {
                let f = from_ns(s.frame());
                let sc = Screen { work: from_ns(s.visibleFrame()), scale: 1.0 };
                if x >= f.x && x < f.right() && y >= f.y && y < f.bottom() {
                    return sc;
                }
                first.get_or_insert(sc);
            }
        }
        first.unwrap_or(Screen { work: R::new(0.0, 0.0, 1280.0, 800.0), scale: 1.0 })
    }
}

#[cfg(windows)]
mod imp {
    use super::{R, Screen};
    use tao::platform::windows::WindowExtWindows;
    use tao::window::Window;
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos};

    fn rect(r: RECT) -> R {
        R::new(r.left.into(), r.top.into(), (r.right - r.left).into(), (r.bottom - r.top).into())
    }

    pub fn frame(w: &Window) -> R {
        let mut r = RECT::default();
        let _ = unsafe { GetWindowRect(HWND(w.hwnd() as _), &mut r) };
        rect(r)
    }

    pub fn set_frame(w: &Window, r: R) {
        // Twice: the first call may move the window to a monitor with another scale, where tao
        // answers WM_DPICHANGED with a new size; the second one sets the wanted size.
        for _ in 0..2 {
            let _ = unsafe { SetWindowPos(HWND(w.hwnd() as _), None, r.x.round() as i32, r.y.round() as i32, r.w.round() as i32, r.h.round() as i32, SWP_NOZORDER | SWP_NOACTIVATE) };
        }
    }

    pub fn content(w: &Window) -> R {
        let (p, s) = (w.inner_position().unwrap_or_default(), w.inner_size());
        R::new(p.x.into(), p.y.into(), s.width.into(), s.height.into())
    }

    pub fn css(w: &Window) -> f64 {
        w.scale_factor()
    }

    pub fn cursor() -> (f64, f64) {
        let mut p = POINT::default();
        let _ = unsafe { GetCursorPos(&mut p) };
        (p.x.into(), p.y.into())
    }

    pub fn at(x: f64, y: f64) -> Screen {
        unsafe {
            let m = MonitorFromPoint(POINT { x: x as i32, y: y as i32 }, MONITOR_DEFAULTTONEAREST);
            let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let work = if GetMonitorInfoW(m, &mut i).as_bool() { rect(i.rcWork) } else { R::new(0.0, 0.0, 1280.0, 800.0) };
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            Screen { work, scale: f64::from(dx.max(48)) / 96.0 }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::{R, Screen};
    use tao::window::Window;

    pub fn frame(w: &Window) -> R {
        let (p, s) = (w.outer_position().unwrap_or_default(), w.outer_size());
        R::new(p.x.into(), p.y.into(), s.width.into(), s.height.into())
    }
    pub fn set_frame(w: &Window, r: R) {
        w.set_outer_position(tao::dpi::PhysicalPosition::new(r.x, r.y));
        w.set_inner_size(tao::dpi::PhysicalSize::new(r.w, r.h));
    }
    pub fn content(w: &Window) -> R {
        frame(w)
    }
    pub fn css(w: &Window) -> f64 {
        w.scale_factor()
    }
    pub fn cursor() -> (f64, f64) {
        (0.0, 0.0)
    }
    pub fn at(_x: f64, _y: f64) -> Screen {
        Screen { work: R::new(0.0, 0.0, 1280.0, 800.0), scale: 1.0 }
    }
}

#[cfg(target_os = "macos")]
pub use imp::ns;

/// Outer rectangle of a window.
pub fn frame(w: &Window) -> R {
    imp::frame(w)
}

/// Moves and resizes a window (outer rectangle) without activating it.
pub fn set_frame(w: &Window, r: R) {
    imp::set_frame(w, r)
}

/// Content area of a window.
pub fn content(w: &Window) -> R {
    imp::content(w)
}

/// Units per CSS pixel of a window's webviews.
pub fn css(w: &Window) -> f64 {
    imp::css(w)
}

pub fn cursor() -> (f64, f64) {
    imp::cursor()
}

/// The monitor at a point (the nearest or first one for points outside).
pub fn at(x: f64, y: f64) -> Screen {
    imp::at(x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_stay_on_the_monitor() {
        let work = R::new(1920.0, 30.0, 1280.0, 770.0); // a monitor right of the primary one
        assert_eq!(clamp_into(R::new(0.0, 0.0, 900.0, 600.0), work), R::new(1920.0, 30.0, 900.0, 600.0));
        assert_eq!(clamp_into(R::new(3000.0, 700.0, 900.0, 600.0), work), R::new(2300.0, 200.0, 900.0, 600.0));
        assert_eq!(clamp_into(R::new(0.0, 0.0, 2000.0, 2000.0), work), work);
        assert_eq!(centred(400.0, 200.0, R::new(100.0, 100.0, 1000.0, 800.0)), R::new(400.0, 400.0, 400.0, 200.0));
    }
}
