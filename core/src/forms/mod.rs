//! Saved payment cards and addresses: what a usable one is, how it is shown in menus, when to offer
//! saving, and the page scripts (shared by the desktop app and Android).
//!
//! The security code (CVC) is never read, stored or filled. Page scripts only send; a card or
//! address reaches a page only through [`fill_js`], after the user picked it.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::sync::sealed::{Form, KIND_ADDRESS, KIND_CARD};

pub type Fields = BTreeMap<String, String>;

const CARD: [&str; 5] = ["number", "name", "month", "year", "label"];
const ADDRESS: [&str; 10] = ["name", "company", "street", "district", "city", "region", "postal", "country", "phone", "email"];

fn luhn(digits: &str) -> bool {
    let sum: u32 = digits
        .bytes()
        .rev()
        .enumerate()
        .map(|(i, b)| {
            let d = u32::from(b - b'0');
            if i % 2 == 1 { if d > 4 { d * 2 - 9 } else { d * 2 } } else { d }
        })
        .sum();
    sum % 10 == 0
}

/// Known fields, trimmed; or why they cannot be saved.
pub fn clean(kind: &str, fields: &Fields) -> Result<Fields, String> {
    let get = |k: &str| fields.get(k).map(|v| v.trim().chars().take(300).collect::<String>()).unwrap_or_default();
    let names: &[&str] = if kind == KIND_CARD { &CARD } else { &ADDRESS };
    let mut out: Fields = names.iter().map(|k| (k.to_string(), get(k))).collect();
    if kind == KIND_CARD {
        let number: String = out["number"].chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
        if !(12..=19).contains(&number.len()) || !number.bytes().all(|b| b.is_ascii_digit()) || !luhn(&number) {
            return Err("Check the card number.".into());
        }
        let month: u32 = out["month"].parse().ok().filter(|m| (1..=12).contains(m)).ok_or("Check the expiry month.")?;
        let year: u32 = out["year"].parse().ok().map(|y| if y < 100 { 2000 + y } else { y }).filter(|y| (2000..2100).contains(y)).ok_or("Check the expiry year.")?;
        out.insert("number".into(), number);
        out.insert("month".into(), month.to_string());
        out.insert("year".into(), year.to_string());
    } else {
        let c = out["country"].to_ascii_uppercase();
        if !(c.is_empty() || c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic())) {
            return Err("Use the two-letter country code, e.g. TR.".into());
        }
        out.insert("country".into(), c);
        if ["name", "street", "city", "postal", "phone", "email"].iter().filter(|k| !out[**k].is_empty()).count() < 2 {
            return Err("Fill in at least a name and one more field.".into());
        }
    }
    out.retain(|_, v| !v.is_empty());
    Ok(out)
}

/// Card network by the first digits.
pub fn brand(number: &str) -> &'static str {
    let p = |n: usize| number.get(..n).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    match (p(1), p(2), p(4)) {
        (4, ..) => "Visa",
        (_, 51..=55, _) | (_, _, 2221..=2720) => "Mastercard",
        (_, 34 | 37, _) => "American Express",
        (_, _, 9792) => "Troy",
        (_, 65, _) | (_, _, 6011) => "Discover",
        (_, 36 | 38 | 39, _) | (_, _, 3000..=3059) => "Diners Club",
        (_, _, 3528..=3589) => "JCB",
        (_, 62, _) => "UnionPay",
        (_, 50 | 56..=58 | 60..=69, _) => "Maestro",
        _ => "Card",
    }
}

/// How a form is shown in menus and lists: title and second line. A card shows its last four digits only.
pub fn title(f: &Form) -> (String, String) {
    let get = |k: &str| f.fields.get(k).map(String::as_str).unwrap_or("");
    let join = |v: &[&str]| v.iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(", ");
    if f.kind == KIND_CARD {
        let n = get("number");
        let who = if get("label").is_empty() { get("name") } else { get("label") };
        let until = format!("{:0>2}/{}", get("month"), get("year"));
        (format!("{} •••• {}", brand(n), n.get(n.len().saturating_sub(4)..).unwrap_or("")), if who.is_empty() { until } else { format!("{until}  ·  {who}") })
    } else {
        let place = join(&[&get("street").replace('\n', ", "), get("district"), get("city"), get("postal")]);
        let who = if get("name").is_empty() { get("company") } else { get("name") };
        if who.is_empty() { (place, join(&[get("phone"), get("email")])) } else { (who.into(), if place.is_empty() { join(&[get("phone"), get("email")]) } else { place }) }
    }
}

/// What to do with a form that was sent on a page.
#[derive(Debug, Clone, PartialEq)]
pub enum Question {
    Known,
    New,
    /// The saved one with this id is out of date (a card's new expiry date).
    Update(String),
}

pub fn question(kind: &str, new: &Fields, saved: &[Form]) -> Question {
    let same = |f: &Form, k: &str| {
        let t = |m: &Fields| m.get(k).map(|v| v.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
        t(&f.fields) == t(new)
    };
    let mut of_kind = saved.iter().filter(|f| f.kind == kind);
    if kind == KIND_CARD {
        return match of_kind.find(|f| same(f, "number")) {
            Some(f) if same(f, "month") && same(f, "year") => Question::Known,
            Some(f) => Question::Update(f.id.clone()),
            None => Question::New,
        };
    }
    if of_kind.any(|f| ["name", "street", "city", "postal"].iter().all(|k| same(f, k))) { Question::Known } else { Question::New }
}

const FIELDS_JS: &str = include_str!("fields.js");

/// Page script; `post` = body of `function post(o)` that hands the message object to the browser:
/// `{k:'used', ext: kind, on: clicked}`, `{k:'left'}` (the field lost the focus) or `{k:'sent', ext: kind, data: JSON fields}`.
pub fn capture_js(post: &str) -> String {
    format!("(function(){{function post(o){{{post}}}\n{FIELDS_JS}{}}})();", include_str!("capture.js"))
}

/// Fills `f` on a page of `origin`; answers `ok`, `none`, `moved`, `touched` or `insecure`.
pub fn fill_js(origin: &str, f: &Form) -> String {
    format!("(function(o,k,d){{{FIELDS_JS}{}}})({},{},{})", include_str!("fill.js"), json!(origin), json!(f.kind), json!(f.fields))
}

/// All of it for Android (JNI): `{"op":"clean","kind","fields"}` → `{"fields"}` or `{"error"}`;
/// `titles` + `forms` → `{"titles":[[title,detail]]}`; `question` + `kind`, `fields`, `forms` →
/// `{"ask":"known|new|update","id"}`; `capture` + `post` and `fill` + `origin`, `form` → `{"js"}`.
pub fn forms_json(req: &str) -> String {
    let v: Value = serde_json::from_str(req).unwrap_or(Value::Null);
    let kind = v["kind"].as_str().unwrap_or(KIND_ADDRESS);
    let fields: Fields = v["fields"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect();
    let forms: Vec<Form> = v["forms"].as_array().into_iter().flatten().filter_map(Form::from_json).collect();
    let out = match v["op"].as_str() {
        Some("clean") => match clean(kind, &fields) {
            Ok(f) => json!({"fields": f}),
            Err(e) => json!({"error": e}),
        },
        Some("titles") => json!({"titles": forms.iter().map(title).collect::<Vec<_>>()}),
        Some("question") => match question(kind, &fields, &forms) {
            Question::Known => json!({"ask": "known"}),
            Question::New => json!({"ask": "new"}),
            Question::Update(id) => json!({"ask": "update", "id": id}),
        },
        Some("capture") => json!({"js": capture_js(v["post"].as_str().unwrap_or(""))}),
        Some("fill") => match Form::from_json(&v["form"]) {
            Some(f) => json!({"js": fill_js(v["origin"].as_str().unwrap_or(""), &f)}),
            None => json!({"error": "form"}),
        },
        _ => json!({"error": "op"}),
    };
    out.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(l: &[(&str, &str)]) -> Fields {
        l.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn form(kind: &str, l: &[(&str, &str)]) -> Form {
        Form { kind: kind.into(), id: "x".into(), fields: fields(l), created: 0, changed: 0 }
    }

    #[test]
    fn cards_are_checked_and_shown_short() {
        let c = clean(KIND_CARD, &fields(&[("number", "4242 4242-4242 4242"), ("month", "08"), ("year", "31"), ("name", " Ada "), ("cvc", "123")])).unwrap();
        assert_eq!(c, fields(&[("number", "4242424242424242"), ("month", "8"), ("year", "2031"), ("name", "Ada")]));
        for (n, m, y) in [("4242424242424241", "8", "31"), ("4242424242424242", "13", "31"), ("4242424242424242", "8", "x"), ("abc", "8", "31"), ("٤٢٤٢٤٢٤٢٤٢٤٢", "8", "31")] {
            assert!(clean(KIND_CARD, &fields(&[("number", n), ("month", m), ("year", y)])).is_err());
        }
        let f = Form { fields: c, ..form(KIND_CARD, &[]) };
        assert_eq!(title(&f), ("Visa •••• 4242".into(), "08/2031  ·  Ada".into()));
        for (n, b) in [("5555555555554444", "Mastercard"), ("2223003122003222", "Mastercard"), ("378282246310005", "American Express"), ("9792030394440796", "Troy"), ("", "Card")] {
            assert_eq!(brand(n), b);
        }
    }

    #[test]
    fn addresses_and_questions() {
        let a = clean(KIND_ADDRESS, &fields(&[("name", "Ada"), ("street", "12 Main St\nFlat 3"), ("city", "London"), ("country", "gb")])).unwrap();
        assert_eq!(a["country"], "GB");
        assert!(clean(KIND_ADDRESS, &fields(&[("name", "Ada")])).is_err());
        assert!(clean(KIND_ADDRESS, &fields(&[("name", "Ada"), ("city", "x"), ("country", "England")])).is_err());
        let f = Form { fields: a.clone(), ..form(KIND_ADDRESS, &[]) };
        assert_eq!(title(&f), ("Ada".into(), "12 Main St, Flat 3, London".into()));
        let mut b = a.clone();
        b.insert("city".into(), " LONDON".into());
        assert_eq!(question(KIND_ADDRESS, &b, std::slice::from_ref(&f)), Question::Known);
        b.insert("street".into(), "1 Other St".into());
        assert_eq!(question(KIND_ADDRESS, &b, &[f]), Question::New);
        let c = form(KIND_CARD, &[("number", "42"), ("month", "8"), ("year", "2031")]);
        assert_eq!(question(KIND_CARD, &fields(&[("number", "42"), ("month", "9"), ("year", "2035")]), &[c]), Question::Update("x".into()));
    }
}
