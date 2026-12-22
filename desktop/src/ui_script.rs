//! Scripted UI messages for screenshots and frame captures.
//!
//! `FERROW_UI_SCRIPT=<file>` is read only together with `FERROW_DATA` (a test data folder), so a
//! normal start never looks at it. Each line of the file is `<ms after start> <target> <json>`;
//! target `ui` = a toolbar message, `page` = a message from one of Ferrow's own pages.

use std::time::{Duration, Instant};

use tao::event_loop::EventLoopProxy;

use crate::Ev;

/// A script runs: only then a message may come from `ferrow://ui-test/`.
pub fn on() -> bool {
    std::env::var_os("FERROW_DATA").is_some() && std::env::var_os("FERROW_UI_SCRIPT").is_some()
}

pub fn start(proxy: EventLoopProxy<Ev>) {
    let (Some(_), Some(file)) = (std::env::var_os("FERROW_DATA"), std::env::var_os("FERROW_UI_SCRIPT")) else { return };
    let Ok(text) = std::fs::read_to_string(file) else { return };
    let t0 = Instant::now();
    std::thread::spawn(move || {
        for (at, target, body) in text.lines().filter_map(parse) {
            std::thread::sleep(Duration::from_millis(at).saturating_sub(t0.elapsed()));
            let ev = if target == "ui" { Ev::Ui(body) } else { Ev::TabIpc(0, body, "ferrow://ui-test/".into()) };
            if proxy.send_event(ev).is_err() {
                break;
            }
        }
    });
}

fn parse(line: &str) -> Option<(u64, &str, String)> {
    let mut it = line.trim().splitn(3, ' ');
    Some((it.next()?.parse().ok()?, it.next()?, it.next()?.to_string()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn script_lines() {
        assert_eq!(super::parse("1500 ui {\"t\":\"downloads\"}"), Some((1500, "ui", "{\"t\":\"downloads\"}".to_string())));
        assert_eq!(super::parse("# comment"), None);
        assert_eq!(super::parse(""), None);
    }
}
