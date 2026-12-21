//! A plain, printable copy of selected records. Paper needs no battery.

use zeroize::Zeroizing;

use crate::date;
use crate::model::{Category, Entry};

const STYLE: &str = "body{font:11pt/1.4 Georgia,serif;max-width:44em;margin:2em auto;padding:0 1em;color:#000}\
    h1{font-size:18pt}h2{font-size:14pt;border-bottom:1px solid #000;margin-top:1.6em}\
    h3{font-size:12pt;margin:1.1em 0 .2em}section{break-inside:avoid}table{border-collapse:collapse}\
    td{padding:.1em 1em .1em 0;vertical-align:top;white-space:pre-wrap}td:first-child{color:#444}\
    p{white-space:pre-wrap;margin:.4em 0}";

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

fn element(tag: &str, text: &str, out: &mut String) {
    out.push_str(&format!("<{tag}>"));
    escape(text, out);
    out.push_str(&format!("</{tag}>"));
}

fn row(label: &str, value: &str, out: &mut String) {
    out.push_str("<tr>");
    element("td", label, out);
    element("td", value, out);
    out.push_str("</tr>");
}

/// Self-contained HTML that any browser can print. Hidden values are left out unless
/// asked for.
pub fn printable_html(entries: &[&Entry], include_hidden: bool, now: i64) -> Zeroizing<String> {
    let mut h = Zeroizing::new(String::with_capacity(64 * 1024));
    h.push_str("<!DOCTYPE html><html lang=\"en\"><meta charset=\"utf-8\"><title>Emergency records</title><style>");
    h.push_str(STYLE);
    h.push_str("</style><h1>Emergency records</h1>");
    let printed = date::format_date(now);
    element("p", &format!("Printed {printed}. Confidential: store securely, shred when out of date."), &mut h);
    for category in Category::ALL {
        let mut entries = entries.iter().filter(|e| e.category == category).peekable();
        if entries.peek().is_none() {
            continue;
        }
        element("h2", category.name(), &mut h);
        for e in entries {
            h.push_str("<section>");
            let person = if e.person.is_empty() { String::new() } else { format!(" ({})", e.person) };
            element("h3", &format!("{}{person}", e.title), &mut h);
            h.push_str("<table>");
            for f in e.fields.iter().filter(|f| !f.value.is_empty()) {
                let withheld = f.hidden && !include_hidden;
                row(&f.label, if withheld { "(left out: see the drive)" } else { &f.value }, &mut h);
            }
            if !e.expires.is_empty() {
                row("Expires / review", &e.expires, &mut h);
            }
            for a in &e.attachments {
                row("On the drive", &a.name, &mut h);
            }
            h.push_str("</table>");
            if !e.notes.is_empty() {
                element("p", &e.notes, &mut h);
            }
            h.push_str("</section>");
        }
    }
    h.push_str("</html>");
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_and_withholds() {
        let mut e = Entry::new(Category::Bank);
        e.title = "<script>alert(1)</script>".into();
        e.fields[2].value = "12345678".into();
        let html = printable_html(&[&e], false, 0);
        assert!(!html.contains("<script>") && !html.contains("12345678"));
        assert!(printable_html(&[&e], true, 0).contains("12345678"));
    }
}
