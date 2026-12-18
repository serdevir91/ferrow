//! Converts filter lists into WebKit content-blocker JSON (`WKContentRuleList`) with the
//! `adblock` crate's `content-blocking` conversion (the one Brave for iOS uses). Only network
//! rules go out: cosmetic hiding stays with `Blocker::page_script`, as on Windows and Android.

use adblock::content_blocking::{CbRule, CbType};
use adblock::lists::{FilterSet, ParseOptions};

/// Content rules of a set of lists, ready to be split into WebKit rule lists.
pub struct WebKitRules {
    /// `block`, `block-cookies` and `make-https` rules, one JSON object each.
    pub blocks: Vec<String>,
    /// `ignore-previous-rules` (exceptions) and the closing first-party document rule. An exception
    /// only cancels rules of its own list, so every chunk must end with all of these.
    pub tail: Vec<String>,
}

impl WebKitRules {
    /// Rule lists of at most `max` rules each: a slice of `blocks` followed by the whole `tail`.
    pub fn chunks(&self, max: usize) -> Vec<String> {
        let room = max.saturating_sub(self.tail.len()).max(1);
        self.blocks.chunks(room).map(|c| rule_list(c.iter().chain(&self.tail))).collect()
    }
}

/// A JSON array from rule objects.
pub fn rule_list<'a>(rules: impl IntoIterator<Item = &'a String>) -> String {
    let mut s = String::from("[");
    for (i, r) in rules.into_iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(r);
    }
    s.push(']');
    s
}

/// Converts whole filter-list texts. Lines with cosmetic rules are skipped before parsing.
pub fn convert<'a>(lists: impl IntoIterator<Item = &'a str>) -> WebKitRules {
    // Debug mode keeps the raw lines, which the conversion needs.
    let mut set = FilterSet::new(true);
    for list in lists {
        let network: String = list
            .lines()
            .filter(|l| !(l.contains("##") || l.contains("#@#") || l.contains("#?#") || l.contains("#$#") || l.contains("#%#")))
            .flat_map(|l| [l, "\n"])
            .collect();
        set.add_filter_list(network, ParseOptions::default());
    }
    let (rules, _) = set.into_content_blocking().unwrap_or_default();
    let mut out = WebKitRules { blocks: Vec::new(), tail: Vec::new() };
    for r in rules {
        let tail = match r.action.typ {
            CbType::CssDisplayNone => continue,
            CbType::IgnorePreviousRules => true,
            _ => false,
        };
        let Ok(json) = serde_json::to_string::<CbRule>(&r) else { continue };
        if tail { out.tail.push(json) } else { out.blocks.push(json) }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_network_rules_and_exceptions() {
        let r = convert(["||ads.example.com^\n@@||ads.example.com/ok.js\nexample.com##.banner\n/ads?zone="]);
        assert_eq!(r.blocks.len(), 2, "{:?}", r.blocks);
        assert!(r.blocks.iter().all(|b| b.contains("\"block\"")));
        // The exception plus the first-party document rule.
        assert_eq!(r.tail.len(), 2, "{:?}", r.tail);
        assert!(r.tail.iter().all(|t| t.contains("ignore-previous-rules")));
        let chunks = r.chunks(3);
        assert_eq!(chunks.len(), 2);
        for c in &chunks {
            let v: serde_json::Value = serde_json::from_str(c).unwrap();
            assert_eq!(v.as_array().unwrap().last().unwrap()["action"]["type"], "ignore-previous-rules");
        }
    }

    /// Counts with real lists: `FERROW_LISTS=<dir with *.txt> cargo test -p ferrow-core --features content-blocking -- --ignored webkit --nocapture`.
    #[test]
    #[ignore]
    fn webkit_real_lists() {
        let dir = std::env::var("FERROW_LISTS").expect("FERROW_LISTS");
        let texts: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
            .map(|e| std::fs::read_to_string(e.path()).unwrap())
            .collect();
        let t = std::time::Instant::now();
        let r = convert(texts.iter().map(String::as_str));
        println!("blocks={} tail={} chunks(50k)={} in {:?}", r.blocks.len(), r.tail.len(), r.chunks(50_000).len(), t.elapsed());
        assert!(r.blocks.len() > 1000);
    }
}
