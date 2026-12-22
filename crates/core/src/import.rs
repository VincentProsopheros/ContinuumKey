//! Brings in contacts and passwords exported from phones, browsers and password managers.

use std::io::Read;
use std::path::Path;

use zeroize::Zeroizing;

use crate::model::{Category, Entry, Field};

/// Exports are text; anything bigger isn't one.
const MAX_SIZE: u64 = 50_000_000;
const MAX_ENTRIES: usize = 20_000;

/// Reads a vCard or CSV file. Nothing is stored yet, so the user can look first.
pub fn read(path: &Path) -> Result<Vec<Entry>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(MAX_SIZE + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_SIZE {
        return Err("This file is too big to be an export of contacts or passwords.".into());
    }
    let text = decode(&bytes);
    let entries = if text.trim_start_matches('\u{feff}').trim_start().to_ascii_uppercase().starts_with("BEGIN:VCARD") {
        vcards(&text)
    } else {
        table(&text)?
    };
    if entries.is_empty() {
        return Err("No contacts or passwords were found in this file.".into());
    }
    Ok(entries)
}

/// Exports are UTF-8, or UTF-16 from some Windows programs.
fn decode(bytes: &[u8]) -> Zeroizing<String> {
    let wide = |from: fn([u8; 2]) -> u16| {
        let units: Zeroizing<Vec<u16>> =
            Zeroizing::new(bytes[2..].as_chunks::<2>().0.iter().map(|b| from(*b)).collect());
        String::from_utf16_lossy(&units)
    };
    Zeroizing::new(match bytes {
        [0xff, 0xfe, ..] => wide(u16::from_le_bytes),
        [0xfe, 0xff, ..] => wide(u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    })
}

fn add(entry: &mut Entry, label: &str, value: &str, hidden: bool) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    // Fill the template's empty field first; repeats get a number.
    if let Some(f) = entry.fields.iter_mut().find(|f| f.label.eq_ignore_ascii_case(label) && f.value.is_empty()) {
        f.value = value.into();
        f.hidden |= hidden;
        return;
    }
    let taken = |l: &str| entry.fields.iter().any(|f| f.label.eq_ignore_ascii_case(l));
    let label = match taken(label) {
        false => label.to_owned(),
        true => (2..).map(|n| format!("{label} {n}")).find(|l| !taken(l)).expect("unbounded range"),
    };
    entry.fields.push(Field { label, value: value.into(), hidden });
}

fn finish(mut entry: Entry, fallback: &str) -> Option<Entry> {
    entry.fields.retain(|f| !f.value.is_empty());
    if entry.fields.is_empty() && entry.notes.is_empty() {
        return None;
    }
    if entry.title.trim().is_empty() {
        entry.title = fallback.into();
    }
    entry.title = entry.title.trim().chars().take(200).collect();
    Some(entry)
}

// ---------------------------------------------------------------------------
// vCard (versions 2.1, 3 and 4)

fn quoted_printable(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    let digit = |c: Option<&u8>| c.and_then(|c| (*c as char).to_digit(16));
    while i < b.len() {
        if b[i] == b'='
            && let (Some(hi), Some(lo)) = (digit(b.get(i + 1)), digit(b.get(i + 2)))
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Splits at a separator that isn't escaped, and resolves the escapes.
fn split_escaped(value: &str, separator: char) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        let last = parts.last_mut().expect("never empty");
        match c {
            '\\' => match chars.next() {
                Some('n' | 'N') => last.push('\n'),
                Some(c) => last.push(c),
                None => {}
            },
            c if c == separator => parts.push(String::new()),
            c => last.push(c),
        }
    }
    parts
}

fn vcards(text: &str) -> Vec<Entry> {
    // Long lines continue on the next one: after a space, or in quoted-printable after "=".
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        match lines.last_mut() {
            Some(last) if line.starts_with([' ', '\t']) => last.push_str(&line[1..]),
            Some(last) if last.ends_with('=') && last.to_ascii_uppercase().contains("QUOTED-PRINTABLE") => {
                last.pop();
                last.push_str(line);
            }
            _ => lines.push(line.to_owned()),
        }
    }
    let mut out = Vec::new();
    let mut card: Option<Entry> = None;
    for line in &lines {
        let Some((head, value)) = line.split_once(':') else { continue };
        let mut params = head.split(';');
        // "item1.TEL" groups a number with its label.
        let name = params.next().unwrap_or("").rsplit('.').next().unwrap_or("").to_ascii_uppercase();
        let params = params.collect::<Vec<_>>().join(";").to_ascii_uppercase();
        if name == "BEGIN" {
            card = Some(Entry::new(Category::Contact));
            continue;
        }
        if name == "END" {
            out.extend(card.take().and_then(|c| finish(c, "Contact")));
            if out.len() >= MAX_ENTRIES {
                break;
            }
            continue;
        }
        let Some(card) = &mut card else { continue };
        let value = if params.contains("QUOTED-PRINTABLE") { quoted_printable(value) } else { value.to_owned() };
        let whole = || split_escaped(&value, '\0').remove(0);
        let joined = |order: &[usize], glue: &str| {
            let parts = split_escaped(&value, ';');
            let used = order.iter().filter_map(|i| parts.get(*i)).map(|p| p.trim()).filter(|p| !p.is_empty());
            used.collect::<Vec<_>>().join(glue)
        };
        match name.as_str() {
            "FN" => card.title = whole(),
            // Prefix, first, middle, last, suffix. Only used if there is no full name.
            "N" if card.title.is_empty() => card.title = joined(&[3, 1, 2, 0, 4], " "),
            "ORG" => {
                let organisation = joined(&[0, 1, 2], ", ");
                if card.title.is_empty() {
                    card.title = organisation.clone();
                }
                add(card, "Organisation", &organisation, false);
            }
            "TITLE" | "ROLE" => add(card, "Role", &whole(), false),
            "TEL" => {
                let number = whole();
                let number = number.trim_start_matches("tel:");
                let free = |l: &str| card.fields.iter().any(|f| f.label == l && f.value.is_empty());
                let label = if params.contains("FAX") {
                    "Fax"
                } else if free("Phone") || !free("Second phone") {
                    "Phone"
                } else {
                    "Second phone"
                };
                add(card, label, number, false);
            }
            "EMAIL" => add(card, "Email", &whole(), false),
            "ADR" => add(card, "Address", &joined(&[0, 1, 2, 3, 4, 5, 6], ", "), false),
            "BDAY" => add(card, "Birthday", &whole(), false),
            "URL" => add(card, "Website", &whole(), false),
            "NOTE" => card.notes = whole(),
            _ => {}
        }
    }
    out
}

// ---------------------------------------------------------------------------
// CSV, from browsers, password managers and contact lists

/// Column names used by Chrome, Edge, Firefox, Safari, Bitwarden, 1Password, LastPass,
/// KeePass, Google Contacts and Outlook.
fn meaning(column: &str) -> Option<(&'static str, bool)> {
    let c = column.trim().to_lowercase();
    Some(match c.as_str() {
        "name" | "title" | "account" | "display name" | "full name" | "login_name" => ("title", false),
        "first name" | "given name" => ("first", false),
        "middle name" | "additional name" => ("middle", false),
        "last name" | "family name" | "surname" => ("last", false),
        "url" | "login_uri" | "website" | "web site" | "urls" | "web page" | "website 1 - value" => ("Website", false),
        "username" | "login_username" | "user name" | "login" | "login name" | "user" => ("Username", false),
        "password" | "login_password" => ("Password", true),
        "totp" | "login_totp" | "otpauth" | "otp" => ("Authenticator secret", true),
        "note" | "notes" | "extra" | "comments" => ("notes", false),
        "organization name" | "organization 1 - name" | "company" | "organization" => ("Organisation", false),
        "address" | "home address" | "address 1 - formatted" | "home street" => ("Address", false),
        _ if c.contains("e-mail") || c.contains("email") => {
            if c.contains("label") || c.contains("type") || c.contains("display") {
                return None;
            }
            ("Email", false)
        }
        _ if c.contains("phone") || c == "mobile" => {
            if c.contains("label") || c.contains("type") {
                return None;
            }
            ("Phone", false)
        }
        _ => return None,
    })
}

fn table(text: &str) -> Result<Vec<Entry>, String> {
    let first = text.lines().next().unwrap_or("");
    let delimiter = (*b",;\t").into_iter().max_by_key(|d| first.bytes().filter(|b| b == d).count());
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter.expect("three choices"))
        .flexible(true)
        .has_headers(true)
        .from_reader(text.as_bytes());
    let bad = |_| "This file isn't a table of contacts or passwords.".to_owned();
    let columns: Vec<_> = reader.headers().map_err(bad)?.iter().map(meaning).collect();
    let has = |name: &str| columns.iter().flatten().any(|(n, _)| *n == name);
    let category = if has("Password") {
        Category::Account
    } else if has("Phone") || has("Email") || has("Address") {
        Category::Contact
    } else {
        return Err("This file has no column for passwords, phone numbers or email addresses. The first line must \
                    name the columns."
            .into());
    };
    let mut out = Vec::new();
    for row in reader.records() {
        let row = row.map_err(bad)?;
        let mut entry = Entry::new(category);
        let mut names: [&str; 3] = [""; 3];
        for (value, column) in row.iter().zip(&columns) {
            let Some((name, hidden)) = column else { continue };
            match *name {
                "title" if entry.title.is_empty() => entry.title = value.trim().into(),
                "title" => {}
                "first" => names[0] = value.trim(),
                "middle" => names[1] = value.trim(),
                "last" => names[2] = value.trim(),
                "notes" => entry.notes = value.trim().into(),
                // Google joins several values with ":::".
                name => value.split(":::").for_each(|v| add(&mut entry, name, v, *hidden)),
            }
        }
        if entry.title.is_empty() {
            entry.title = names.into_iter().filter(|n| !n.is_empty()).collect::<Vec<_>>().join(" ");
        }
        let site = entry.fields.iter().find(|f| f.label == "Website").map(|f| host(&f.value).to_owned());
        if category == Category::Account {
            let name = entry.title.clone();
            add(&mut entry, "Service", if name.is_empty() { site.as_deref().unwrap_or("") } else { &name }, false);
        }
        let fallback = site.filter(|s| !s.is_empty()).unwrap_or_else(|| "Imported record".into());
        out.extend(finish(entry, &fallback));
        if out.len() >= MAX_ENTRIES {
            break;
        }
    }
    Ok(out)
}

fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?', '#']).next().unwrap_or(rest).trim_start_matches("www.")
}

/// Leaves out records that are already in the vault, so that importing the same file
/// twice does no harm.
pub fn without_duplicates(new: Vec<Entry>, existing: &[Entry]) -> Vec<Entry> {
    let same = |a: &Entry, b: &Entry| {
        a.category == b.category
            && a.title.eq_ignore_ascii_case(&b.title)
            && a.fields.iter().all(|f| b.fields.iter().any(|g| g.label == f.label && g.value == f.value))
    };
    new.into_iter().filter(|n| !existing.iter().any(|e| same(n, e))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field<'a>(e: &'a Entry, label: &str) -> &'a str {
        e.fields.iter().find(|f| f.label == label).map_or("", |f| &f.value)
    }

    #[test]
    fn vcard_versions() {
        let text = "BEGIN:VCARD\r\nVERSION:3.0\r\nN:Rivera;Ana;;Dr.;\r\nFN:Dr. Ana Rivera\r\nORG:Example Clinic;Cardiology\r\n\
            item1.TEL;type=CELL:+1 555 0142\r\nTEL;TYPE=WORK:555-0100\r\nTEL:555-0199\r\nEMAIL:ana@example.com\r\n\
            ADR;TYPE=WORK:;;1 Main St\\, Suite 2;Springfield;;12345;USA\r\nNOTE:Line one\\nline two is ver\r\n y long\r\nEND:VCARD\r\n\
            BEGIN:VCARD\r\nVERSION:2.1\r\nN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:M=C3=BCller;J=C3=B6rg;;;\r\nTEL;CELL:123\r\nEND:VCARD\r\n\
            BEGIN:VCARD\r\nFN:Empty\r\nEND:VCARD\r\n";
        let all = vcards(text);
        assert_eq!(all.len(), 2, "a card with nothing but a name is no use");
        let a = &all[0];
        assert_eq!((a.title.as_str(), a.category), ("Dr. Ana Rivera", Category::Contact));
        assert_eq!(
            (field(a, "Phone"), field(a, "Second phone"), field(a, "Phone 2")),
            ("+1 555 0142", "555-0100", "555-0199")
        );
        assert_eq!(field(a, "Address"), "1 Main St, Suite 2, Springfield, 12345, USA");
        assert_eq!(field(a, "Organisation"), "Example Clinic, Cardiology");
        assert_eq!(a.notes, "Line one\nline two is very long");
        assert_eq!(all[1].title, "Jörg Müller");
    }

    #[test]
    fn password_exports() {
        let chrome = "name,url,username,password,note\nExample Bank,https://bank.example/login,alex,\"p\"\"w,1\",\n,https://www.shop.example/x,sam,secret,hi\n";
        let all = table(chrome).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!((field(&all[0], "Password"), field(&all[0], "Username")), ("p\"w,1", "alex"));
        assert!(all[0].fields.iter().find(|f| f.label == "Password").unwrap().hidden);
        assert_eq!((all[1].title.as_str(), all[1].notes.as_str()), ("shop.example", "hi"));
        let bitwarden = "folder,favorite,type,name,notes,fields,reprompt,login_uri,login_username,login_password,login_totp\n,,login,Mail,,,0,https://mail.example,me,pw,ABC\n";
        let all = table(bitwarden).unwrap();
        assert_eq!((all[0].title.as_str(), field(&all[0], "Password")), ("Mail", "pw"));
        assert!(all[0].fields.iter().any(|f| f.label == "Authenticator secret" && f.hidden));
        assert!(table("a,b\n1,2\n").is_err());
    }

    #[test]
    fn contact_tables_and_duplicates() {
        let google = "First Name,Last Name,E-mail 1 - Label,E-mail 1 - Value,Phone 1 - Label,Phone 1 - Value\nSam,Example,Home,sam@example.com,Mobile,555 0001 ::: 555 0002\n";
        let all = table(google).unwrap();
        assert_eq!((all[0].title.as_str(), all[0].category), ("Sam Example", Category::Contact));
        assert_eq!((field(&all[0], "Phone"), field(&all[0], "Email")), ("555 0001", "sam@example.com"));
        assert!(without_duplicates(table(google).unwrap(), &all).is_empty());
        assert_eq!(table("Name;Phone\nA;1\n").unwrap()[0].title, "A");
    }

    #[test]
    fn files() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("x.csv");
        let wide: Vec<u8> = "\u{feff}Name,Phone\nZoë,1\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(&path, wide).unwrap();
        assert_eq!(read(&path).unwrap()[0].title, "Zoë");
        std::fs::write(&path, [0u8, 1, 2, 255]).unwrap();
        assert!(read(&path).is_err());
    }
}
