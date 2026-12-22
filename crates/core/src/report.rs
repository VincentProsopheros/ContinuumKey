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
            element("h3", &e.title, &mut h);
            h.push_str("<table>");
            row("Owner", if e.person.is_empty() { "(not set)" } else { &e.person }, &mut h);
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

const SHEET_STYLE: &str = "@page{margin:12mm}body{font:10pt/1.35 Arial,sans-serif;max-width:48em;margin:1em auto;padding:0 1em;color:#000}\
    h1{font-size:20pt;margin:0}h2{font-size:11pt;margin:.9em 0 .2em;padding:.15em .4em;background:#000;color:#fff;\
    -webkit-print-color-adjust:exact;print-color-adjust:exact}table{border-collapse:collapse;width:100%}\
    td{border:1px solid #999;padding:.2em .5em;vertical-align:top;white-space:pre-wrap}td:first-child{width:30%;font-weight:bold}\
    .alert td{font-size:12pt}p{margin:.3em 0;white-space:pre-wrap}footer{margin-top:1em;font-size:8pt;color:#444}";

/// One page about one person, for a wallet, a fridge door or a paramedic: allergies and
/// medication first, then whom to call. Never includes hidden details, account numbers or
/// documents, because it is meant to be seen.
pub fn emergency_sheet(entries: &[Entry], owner: &str, now: i64) -> Zeroizing<String> {
    let mut h = Zeroizing::new(String::with_capacity(16 * 1024));
    h.push_str("<!DOCTYPE html><html lang=\"en\"><meta charset=\"utf-8\"><title>Emergency sheet</title><style>");
    h.push_str(SHEET_STYLE);
    h.push_str("</style>");
    element("h1", owner, &mut h);
    element("p", "Emergency information", &mut h);
    let theirs = |c: Category| entries.iter().filter(move |e| e.category == c && e.is_owned_by(owner));
    let shown = |e: &Entry| -> Vec<(String, String)> {
        e.fields
            .iter()
            .filter(|f| !f.hidden && !f.value.is_empty())
            .map(|f| (f.label.clone(), f.value.clone()))
            .collect()
    };

    let mut medical: Vec<(String, String)> = theirs(Category::Medical).flat_map(shown).collect();
    let urgent = |label: &str| {
        let order = ["allerg", "condition", "medication", "blood"];
        order.iter().position(|o| label.to_lowercase().contains(o)).unwrap_or(order.len())
    };
    medical.sort_by_key(|(label, _)| urgent(label));
    if !medical.is_empty() {
        element("h2", "MEDICAL", &mut h);
        h.push_str("<table class=\"alert\">");
        medical.iter().for_each(|(label, value)| row(label, value, &mut h));
        h.push_str("</table>");
        theirs(Category::Medical).filter(|e| !e.notes.is_empty()).for_each(|e| element("p", &e.notes, &mut h));
    }

    // Their own contacts, and those kept for everybody.
    let contacts: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.category == Category::Contact && (e.is_owned_by(owner) || e.person.is_empty() || e.pinned))
        .collect();
    if !contacts.is_empty() {
        element("h2", "CALL", &mut h);
        h.push_str("<table>");
        for e in contacts {
            let wanted = |f: &&crate::model::Field| {
                let label = f.label.to_lowercase();
                !f.hidden
                    && !f.value.is_empty()
                    && ["phone", "relationship", "address"].iter().any(|w| label.contains(w))
            };
            let details: Vec<&str> = e.fields.iter().filter(wanted).map(|f| f.value.as_str()).collect();
            row(&e.title, &details.join("  ·  "), &mut h);
        }
        h.push_str("</table>");
    }

    let plans: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.category == Category::Plan && (e.is_owned_by(owner) || e.person.is_empty() || e.pinned))
        .collect();
    for (i, e) in plans.iter().enumerate() {
        if i == 0 {
            element("h2", "PLAN", &mut h);
        }
        element("p", &e.title, &mut h);
        h.push_str("<table>");
        shown(e).iter().for_each(|(label, value)| row(label, value, &mut h));
        h.push_str("</table>");
        if !e.notes.is_empty() {
            element("p", &e.notes, &mut h);
        }
    }

    let insurance: Vec<(String, String)> = theirs(Category::Insurance).flat_map(shown).collect();
    if !insurance.is_empty() {
        element("h2", "INSURANCE", &mut h);
        h.push_str("<table>");
        insurance.iter().for_each(|(label, value)| row(label, value, &mut h));
        h.push_str("</table>");
    }
    element("footer", &format!("Printed {}. Replace when anything changes.", date::format_date(now)), &mut h);
    h.push_str("</html>");
    h
}

/// A calendar file with a reminder every six months. It lives outside the drive, where
/// people will see it, so it says nothing about what the drive holds.
pub fn reminder_calendar(now: i64) -> String {
    let day = |unix: i64| date::format_date(unix).replace('-', "");
    let first = now + 182 * 86_400;
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//ContinuumKey//EN\r\nBEGIN:VEVENT\r\nUID:{}@continuumkey\r\n\
         DTSTAMP:{}T000000Z\r\nDTSTART;VALUE=DATE:{}\r\nRRULE:FREQ=MONTHLY;INTERVAL=6\r\n\
         SUMMARY:Check the emergency drive\r\n\
         DESCRIPTION:Plug it in\\, unlock it with the key card\\, run the check\\, update what changed and make a backup.\r\n\
         END:VEVENT\r\nEND:VCALENDAR\r\n",
        crate::files::hex(&crate::crypto::random::<8>()),
        day(now),
        day(first)
    )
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

    #[test]
    fn emergency_sheet_shows_only_what_helps() {
        let mut medical = Entry::new(Category::Medical);
        medical.title = "Sam health".into();
        medical.person = "Sam".into();
        medical.fields[0].value = "1988-04-12".into();
        medical.fields[2].value = "Penicillin <severe>".into();
        let mut other = medical.clone();
        other.person = "Alex".into();
        other.fields[2].value = "Peanuts".into();
        let mut bank = Entry::new(Category::Bank);
        bank.person = "Sam".into();
        bank.fields[0].value = "Secret Bank".into();
        let mut doctor = Entry::new(Category::Contact);
        doctor.title = "Dr. Rivera".into();
        doctor.fields[1].value = "555 0142".into();
        let all = [medical, other, bank, doctor];
        let html = emergency_sheet(&all, "sam", 0);
        assert!(html.contains("Penicillin &lt;severe&gt;") && html.contains("555 0142"));
        assert!(!html.contains("Peanuts") && !html.contains("Secret Bank"));
        assert!(html.find("Penicillin") < html.find("1988-04-12"), "allergies come first");
        assert!(reminder_calendar(0).contains("DTSTART;VALUE=DATE:19700702"));
    }
}
