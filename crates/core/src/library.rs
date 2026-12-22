//! Finding, downloading and keeping offline encyclopedias. Downloads come from Kiwix,
//! the non-profit that publishes Wikipedia for offline use.
//!
//! This is the only code in ContinuumKey that uses the network, and only when asked.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use quick_xml::events::Event;
use ureq::tls::{RootCerts, TlsConfig};

use crate::files::{self, with_suffix};
use crate::zim::Zim;
use crate::{Progress, human_size};

const CATALOGUE: &str = "https://library.kiwix.org/catalog/v2/entries?count=-1&lang=";
/// Each request fetches at most this much, so that a stalled connection is noticed.
const SEGMENT: u64 = 256 << 20;
const SEGMENT_TIMEOUT: Duration = Duration::from_secs(600);
const RETRIES: u32 = 6;
/// Leave this much room on the drive for the vault itself.
pub const RESERVE: u64 = 500_000_000;

/// Three-letter codes used by the catalogue.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("eng", "English"),
    ("spa", "Español"),
    ("fra", "Français"),
    ("deu", "Deutsch"),
    ("por", "Português"),
    ("ita", "Italiano"),
    ("nld", "Nederlands"),
    ("pol", "Polski"),
    ("swe", "Svenska"),
    ("ukr", "Українська"),
    ("rus", "Русский"),
    ("tur", "Türkçe"),
    ("vie", "Tiếng Việt"),
    ("ind", "Bahasa Indonesia"),
];

/// What there is to read, besides Wikipedia itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topic {
    Wikipedia,
    Medical,
    Maps,
    Practical,
    Repair,
    Travel,
}

impl Topic {
    pub const ALL: [Self; 6] =
        [Self::Wikipedia, Self::Medical, Self::Maps, Self::Practical, Self::Repair, Self::Travel];

    pub fn name(self) -> &'static str {
        match self {
            Self::Wikipedia => "Wikipedia",
            Self::Medical => "Medical guides",
            Self::Maps => "Maps",
            Self::Practical => "Water, food & shelter",
            Self::Repair => "Repair guides",
            Self::Travel => "Travel guides",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Self::Wikipedia => "The encyclopedia, complete or by subject.",
            Self::Medical => "Illnesses, medicines and first aid. No substitute for a doctor when you can reach one.",
            Self::Maps => "Streets, paths, hospitals and water by country, from OpenStreetMap.",
            Self::Practical => "Purifying water, keeping food, knots, and rebuilding after a disaster.",
            Self::Repair => "Step-by-step repairs for household devices, vehicles and tools.",
            Self::Travel => "Cities and regions, with phrasebooks for many languages.",
        }
    }
}

/// An archive available for download.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offer {
    pub name: String,
    pub flavour: String,
    pub title: String,
    pub summary: String,
    pub category: String,
    /// `YYYY-MM-DD`
    pub date: String,
    pub articles: u64,
    /// Approximate: the catalogue rounds it.
    pub size: u64,
    pub url: String,
}

impl Offer {
    /// Safe as a file name: `is_trustworthy` was checked when the offer was parsed.
    pub fn file_name(&self) -> &str {
        self.url.rsplit('/').next().unwrap_or_default()
    }

    /// `None` for archives this app can't show well, such as collections of videos.
    pub fn topic(&self) -> Option<Topic> {
        let name = self.name.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
        Some(match self.category.to_lowercase().as_str() {
            _ if name.starts_with("maps_") => Topic::Maps,
            "ted" | "phet" | "psiram" => return None,
            "wikipedia" if has(&["medicine"]) => Topic::Medical,
            "wikipedia" => Topic::Wikipedia,
            "wikivoyage" => Topic::Travel,
            "ifixit" => Topic::Repair,
            _ if has(&["medicine", "medicalsciences", "wikem"]) => Topic::Medical,
            _ if has(&["zimgit", "appropedia", "energypedia", "gardening.stackexchange", "outdoors.stackexchange"]) => {
                Topic::Practical
            }
            _ if has(&["diy.stackexchange", "mechanics.stackexchange"]) => Topic::Repair,
            _ => return None,
        })
    }

    pub fn contents(&self) -> &'static str {
        if self.topic() == Some(Topic::Maps) {
            return "Map";
        }
        match self.flavour.as_str() {
            "maxi" => "Full articles with pictures",
            "nopic" => "Full articles, no pictures",
            "mini" => "Introductions only",
            _ => "Articles",
        }
    }

    fn is_trustworthy(&self) -> bool {
        let host = self.url.strip_prefix("https://").and_then(|r| r.split('/').next()).unwrap_or("");
        let name = self.file_name();
        (host == "kiwix.org" || host.ends_with(".kiwix.org"))
            && name.ends_with(".zim")
            && name.len() < 200
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && self.size > 0
    }
}

fn agent(timeout: Duration, https_only: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        // Identifies the type of program, not the user.
        .user_agent(format!("{}/{}", crate::APP_NAME, crate::VERSION))
        .https_only(https_only)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_recv_body(Some(timeout))
        .tls_config(TlsConfig::builder().root_certs(RootCerts::WebPki).build())
        .build()
        .new_agent()
}

fn describe(e: ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(404) => "The file is no longer on the server. Refresh the list.".into(),
        ureq::Error::StatusCode(code) => format!("The server answered with error {code}."),
        ureq::Error::HostNotFound => "No internet connection, or the server can't be found.".into(),
        ureq::Error::Timeout(_) => "The connection timed out.".into(),
        e => format!("Network error: {e}."),
    }
}

/// Lists everything on offer in one language, largest first.
pub fn fetch_offers(language: &str) -> Result<Vec<Offer>, String> {
    let url = format!("{CATALOGUE}{language}");
    let mut response = agent(Duration::from_secs(90), true).get(&url).call().map_err(describe)?;
    let xml = response.body_mut().with_config().limit(32 << 20).read_to_string().map_err(describe)?;
    let mut offers = parse_catalogue(&xml).ok_or("The catalogue couldn't be understood.")?;
    offers.sort_by_key(|o| std::cmp::Reverse(o.size));
    Ok(offers)
}

fn parse_catalogue(xml: &str) -> Option<Vec<Offer>> {
    // Offers sit at feed/entry, their details at feed/entry/<detail>.
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut offers = Vec::new();
    let mut offer = Offer::default();
    let mut path: Vec<String> = Vec::new();
    let mut text = String::new();
    loop {
        match reader.read_event().ok()? {
            Event::Eof => return path.is_empty().then_some(offers),
            Event::Start(e) => {
                path.push(e.name().as_ref().to_owned());
                text.clear();
                if path.len() == 2 {
                    offer = Offer::default();
                }
            }
            Event::End(_) => {
                let tag = path.pop()?;
                if path.len() == 1 && tag == "entry" {
                    offers.extend(Some(std::mem::take(&mut offer)).filter(Offer::is_trustworthy));
                } else if path.len() == 2 {
                    let text = std::mem::take(&mut text);
                    match tag.as_str() {
                        "title" => offer.title = text,
                        "summary" => offer.summary = text,
                        "name" => offer.name = text,
                        "flavour" => offer.flavour = text,
                        "category" => offer.category = text,
                        "updated" => offer.date = text.chars().take(10).collect(),
                        "articleCount" => offer.articles = text.trim().parse().unwrap_or(0),
                        _ => {}
                    }
                }
            }
            Event::Empty(e) if path.len() == 2 && e.name().as_ref() == "link" => {
                let attribute = |name: &str| {
                    let a = e.try_get_attribute(name).ok()??;
                    Some(a.value.replace("&amp;", "&"))
                };
                if attribute("type").as_deref() == Some("application/x-zim") {
                    let href = attribute("href").unwrap_or_default();
                    offer.url = href.strip_suffix(".meta4").unwrap_or(&href).to_owned();
                    offer.size = attribute("length").and_then(|l| l.parse().ok()).unwrap_or(0);
                }
            }
            Event::Text(t) => text.push_str(&t),
            Event::GeneralRef(r) => text.push_str(match &*r {
                "amp" => "&",
                "lt" => "<",
                "gt" => ">",
                "apos" => "'",
                "quot" => "\"",
                _ => "",
            }),
            _ => {}
        }
    }
}

pub fn free_space(dir: &Path) -> Option<u64> {
    dir.ancestors().find(|d| d.exists()).and_then(|d| fs4::available_space(d).ok())
}

fn part_path(offer: &Offer, dir: &Path) -> PathBuf {
    with_suffix(&dir.join(offer.file_name()), ".part")
}

/// How much of this archive an interrupted download already fetched.
pub fn already_received(offer: &Offer, dir: &Path) -> u64 {
    fs::metadata(part_path(offer, dir)).map_or(0, |m| m.len())
}

/// Two passes over the file: receiving it, then reading it back from the drive to
/// check it. The second also catches counterfeit USB sticks that silently drop data.
#[derive(Default)]
pub struct DownloadProgress {
    pub receive: Progress,
    pub verify: Progress,
}

impl DownloadProgress {
    pub fn cancel(&self) {
        self.receive.cancel();
        self.verify.cancel();
    }
}

/// Downloads an archive, resuming an earlier attempt if there is one.
pub fn download(offer: &Offer, dir: &Path, progress: &DownloadProgress) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let done = dir.join(offer.file_name());
    if done.exists() {
        return Err("You already have this one.".into());
    }
    let needed = offer.size.saturating_sub(already_received(offer, dir));
    if free_space(dir).is_some_and(|free| free < needed + RESERVE) {
        return Err(format!("Not enough space: this needs {} plus some room for your records.", human_size(needed)));
    }
    let expected = fetch_checksum(&offer.url)?;
    let part = part_path(offer, dir);
    receive(offer, &part, &progress.receive)?;

    progress.verify.set_total(already_received(offer, dir));
    let actual = files::sha256_file(&part, &progress.verify).map_err(|e| {
        if progress.verify.cancelled() { "Cancelled.".into() } else { format!("The drive couldn't be read: {e}") }
    })?;
    if actual != expected {
        let _ = fs::remove_file(&part);
        return Err("The file on the drive doesn't match the original, so it was deleted. Try again. If it happens \
                    twice, the USB drive may be faulty or smaller than it claims."
            .into());
    }
    fs::rename(&part, &done).map_err(|e| e.to_string())?;
    Ok(done)
}

fn fetch_checksum(url: &str) -> Result<String, String> {
    // Mirrors may use plain HTTP, but the checksum always comes over HTTPS from Kiwix.
    let mut response = agent(Duration::from_secs(30), true).get(format!("{url}.sha256")).call().map_err(describe)?;
    let text = response.body_mut().with_config().limit(4096).read_to_string().map_err(describe)?;
    let hash = text.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(hash)
    } else {
        Err("The server didn't provide a checksum, so the download can't be trusted.".into())
    }
}

fn receive(offer: &Offer, part: &Path, progress: &Progress) -> Result<(), String> {
    let disk = |e: io::Error| format!("The drive couldn't be written: {e}");
    let mut file = OpenOptions::new().create(true).truncate(false).write(true).open(part).map_err(disk)?;
    let mut have = file.seek(SeekFrom::End(0)).map_err(disk)?;
    progress.set_total(offer.size);
    let agent = agent(SEGMENT_TIMEOUT, false);
    let mut failures = 0;
    loop {
        let before = have;
        let result = receive_segment(&agent, offer, &mut file, &mut have, progress);
        // Data must reach the drive before we rely on it when resuming.
        file.sync_data().map_err(disk)?;
        if progress.cancelled() {
            return Err("Paused. Choose the same download again to continue.".into());
        }
        let why = match result {
            Ok(total) if have == total => return Ok(()),
            Ok(_) => "The server stopped early.".into(),
            Err(Failure::Final(e)) => return Err(e),
            Err(Failure::Temporary(e)) => e,
        };
        if have > before {
            failures = 0;
            continue;
        }
        failures += 1;
        if failures >= RETRIES {
            return Err(format!("{why} What has arrived so far is kept; try again later to continue."));
        }
        for _ in 0..2u32 << failures {
            if progress.cancelled() {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

enum Failure {
    Temporary(String),
    Final(String),
}

/// Fetches the next stretch and returns the full size according to the server. (The
/// catalogue's sizes are rounded, so they only serve as an estimate.)
fn receive_segment(
    agent: &ureq::Agent,
    offer: &Offer,
    file: &mut File,
    have: &mut u64,
    progress: &Progress,
) -> Result<u64, Failure> {
    let disk = |e: io::Error| Failure::Final(format!("The drive couldn't be written: {e}"));
    let response = agent
        .get(&offer.url)
        .config()
        .http_status_as_error(false)
        .build()
        .header("Range", format!("bytes={have}-{}", *have + SEGMENT - 1))
        .call()
        .map_err(|e| Failure::Temporary(describe(e)))?;
    let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok());
    // "bytes 0-99/1234", or "bytes */1234" when we asked for more than there is.
    let range_total = header("content-range").and_then(|r| r.rsplit('/').next()?.parse::<u64>().ok());
    let total = match response.status().as_u16() {
        206 => range_total,
        200 => {
            // The server ignored the range and is sending everything from the start.
            *have = 0;
            header("content-length").and_then(|l| l.parse().ok())
        }
        416 => {
            if range_total.is_none_or(|total| total != *have) {
                *have = 0;
                file.set_len(0).map_err(disk)?;
                return Err(Failure::Temporary("The partial download didn't fit the file.".into()));
            }
            return Ok(*have);
        }
        code if code >= 500 || code == 429 || code == 408 => {
            return Err(Failure::Temporary(describe(ureq::Error::StatusCode(code))));
        }
        code => return Err(Failure::Final(describe(ureq::Error::StatusCode(code)))),
    };
    let total = total.ok_or_else(|| Failure::Final("The server didn't say how big the file is.".into()))?;
    progress.set_total(total);
    file.set_len(*have).map_err(disk)?;
    file.seek(SeekFrom::Start(*have)).map_err(disk)?;
    let mut body = response.into_body().into_reader();
    let mut buf = vec![0; 256 * 1024];
    loop {
        progress.set(*have);
        if progress.cancelled() {
            return Ok(total);
        }
        let n = body.read(&mut buf).map_err(|e| Failure::Temporary(format!("The connection broke: {e}.")))?;
        if n == 0 {
            return Ok(total);
        }
        if *have + n as u64 > total {
            return Err(Failure::Final("The server sent more data than announced.".into()));
        }
        file.write_all(&buf[..n]).map_err(disk)?;
        *have += n as u64;
    }
}

/// An archive that is on the drive.
#[derive(Clone)]
pub struct Installed {
    pub path: PathBuf,
    pub title: String,
    pub date: String,
    pub size: u64,
    pub articles: u32,
}

/// Archives on the drive, and the names of any that can't be opened.
pub fn installed(dir: &Path) -> (Vec<Installed>, Vec<String>) {
    let mut good = Vec::new();
    let mut bad = Vec::new();
    for file in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = file.path();
        let name = file.file_name().to_string_lossy().into_owned();
        if path.extension().is_none_or(|e| e != "zim") || name.starts_with("._") {
            continue;
        }
        match Zim::open(&path) {
            Ok(zim) => good.push(Installed {
                title: zim.metadata("Title").unwrap_or(name),
                date: zim.metadata("Date").unwrap_or_default(),
                size: file.metadata().map_or(0, |m| m.len()),
                articles: zim.article_count(),
                path,
            }),
            Err(_) => bad.push(name),
        }
    }
    good.sort_by_key(|i| std::cmp::Reverse(i.size));
    (good, bad)
}

/// Copies an archive the user already has onto the drive.
pub fn import(from: &Path, dir: &Path, progress: &Progress) -> Result<PathBuf, String> {
    Zim::open(from).map_err(|e| e.to_string())?;
    let size = fs::metadata(from).map_err(|e| e.to_string())?.len();
    if free_space(dir).is_some_and(|free| free < size + RESERVE) {
        return Err(format!("Not enough space on the drive for {}.", human_size(size)));
    }
    progress.set_total(size * 2);
    let name = files::safe_name(&from.file_name().unwrap_or_default().to_string_lossy());
    let to = files::unused_path(&dir.join(name));
    let part = with_suffix(&to, ".part");
    let result = (|| {
        let hash = files::copy_hashed(from, &part, progress)?;
        if files::sha256_file(&part, progress)? != hash {
            return Err(io::Error::other("The copy on the drive is damaged; the drive may be faulty."));
        }
        fs::rename(&part, &to)
    })();
    result.map(|()| to).map_err(|e| {
        let _ = fs::remove_file(&part);
        if progress.cancelled() { "Cancelled.".into() } else { e.to_string() }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics() {
        let topic = |name: &str, category: &str| {
            Offer { name: name.into(), category: category.into(), ..Default::default() }.topic()
        };
        assert_eq!(topic("wikipedia_en_all", "wikipedia"), Some(Topic::Wikipedia));
        assert_eq!(topic("wikipedia_en_medicine", "wikipedia"), Some(Topic::Medical));
        assert_eq!(topic("maps_en_malta", ""), Some(Topic::Maps));
        assert_eq!(topic("zimgit-water_en", "other"), Some(Topic::Practical));
        assert_eq!(topic("ifixit_en_all", "iFixit"), Some(Topic::Repair));
        assert_eq!(topic("ted_mul_medicine", "ted"), None);
        assert_eq!(topic("canadian-prepper_en_food", ""), None);
    }

    #[test]
    fn catalogue() {
        let entry = |url: &str| {
            format!(
                "<entry><title>Wikipedia &amp; more</title><updated>2026-08-25T00:00:00Z</updated>\
                 <name>wikipedia_en_all</name><flavour>maxi</flavour><articleCount>12</articleCount>\
                 <author><name>Someone</name></author>\
                 <link type=\"application/x-zim\" href=\"{url}\" length=\"99\" /></entry>"
            )
        };
        let xml = format!(
            "<?xml version=\"1.0\"?>\n<feed><title>All</title>{}{}{}</feed>\n",
            entry("https://lb.download.kiwix.org/zim/wikipedia/a_2026-08.zim.meta4"),
            entry("https://kiwix.org.evil.example/a.zim.meta4"),
            entry("https://download.kiwix.org/zim/..%2f..%2fa.zim"),
        );
        let offers = parse_catalogue(&xml).unwrap();
        assert_eq!(offers.len(), 1);
        let o = &offers[0];
        assert_eq!((o.name.as_str(), o.date.as_str(), o.articles, o.size), ("wikipedia_en_all", "2026-08-25", 12, 99));
        assert_eq!(o.title, "Wikipedia & more");
        assert_eq!(o.file_name(), "a_2026-08.zim");
        assert!(parse_catalogue("<feed><entry></feed>").is_none());
    }
}
