//! Reader for ZIM archives, the format Wikipedia is distributed in for offline use.
//! Layout: <https://wiki.openzim.org/wiki/ZIM_file_format>.
//!
//! Archives can exceed 100 GB, so everything is looked up on demand with small reads.
//! Memory mapping is avoided on purpose: if the drive is unplugged, touching a mapped
//! page kills the process, while a failed read is just an error. All offsets come from
//! the file and are treated as hostile.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};

const MAGIC: u32 = 0x044D_495A;
const REDIRECT: u16 = 0xffff;
/// Real clusters unpack to a few megabytes.
const MAX_CLUSTER: u64 = 256 << 20;
const MAX_BLOB: u64 = 128 << 20;
const CACHED_CLUSTERS: usize = 6;

pub type Result<T> = io::Result<T>;

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("damaged archive: {what}"))
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
}
fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().expect("eight bytes"))
}

#[derive(Clone, Debug)]
enum Target {
    Redirect(u32),
    Blob { mime: u16, cluster: u32, blob: u32 },
}

#[derive(Clone, Debug)]
struct Dirent {
    namespace: u8,
    url: String,
    title: String,
    target: Target,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Namespace and URL, such as `C/Albert_Einstein`.
    pub path: String,
    pub title: String,
}

pub struct Page {
    pub path: String,
    pub title: String,
    pub mime: String,
    pub data: Vec<u8>,
}

/// Where the list of entries sorted by title is kept.
enum Titles {
    /// `count` four-byte entry numbers starting at this file offset.
    InFile {
        offset: u64,
        count: u32,
    },
    InMemory(Vec<u8>),
    None,
}

type Cluster = Arc<Vec<u8>>;

pub struct Zim {
    file: Mutex<File>,
    file_len: u64,
    entry_count: u32,
    cluster_count: u32,
    url_ptrs: u64,
    cluster_ptrs: u64,
    clusters_end: u64,
    main_page: Option<u32>,
    mimes: Vec<String>,
    titles: Titles,
    cache: Mutex<Vec<(u32, Cluster, bool)>>,
}

impl Zim {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let file_len = file.metadata()?.len();
        let mut h = [0u8; 80];
        file.read_exact(&mut h).map_err(|_| bad("too short"))?;
        if le32(&h, 0) != MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "this isn't a ZIM archive"));
        }
        let checksum = le64(&h, 72);
        let mut zim = Self {
            file: Mutex::new(file),
            file_len,
            entry_count: le32(&h, 24),
            cluster_count: le32(&h, 28),
            url_ptrs: le64(&h, 32),
            cluster_ptrs: le64(&h, 48),
            clusters_end: if checksum == 0 || checksum > file_len { file_len } else { checksum },
            main_page: Some(le32(&h, 64)).filter(|p| *p != u32::MAX),
            mimes: Vec::new(),
            titles: Titles::None,
            cache: Mutex::default(),
        };
        zim.mimes = zim.read_mimes(le64(&h, 56))?;
        let legacy_titles = le64(&h, 40);
        zim.titles = zim.find_titles(legacy_titles)?;
        Ok(zim)
    }

    pub(crate) fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        if offset.checked_add(buf.len() as u64).is_none_or(|end| end > self.file_len) {
            return Err(bad("points outside the file"));
        }
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(buf)
    }

    /// Up to `len` bytes, fewer at the end of the file.
    fn read_some(&self, offset: u64, len: usize) -> Result<Vec<u8>> {
        let len = (len as u64).min(self.file_len.saturating_sub(offset)) as usize;
        let mut buf = vec![0; len];
        self.read_at(offset, &mut buf)?;
        Ok(buf)
    }

    fn read_mimes(&self, offset: u64) -> Result<Vec<String>> {
        let bytes = self.read_some(offset, 64 * 1024)?;
        let mut out = Vec::new();
        for part in bytes.split(|b| *b == 0) {
            if part.is_empty() {
                return Ok(out);
            }
            out.push(String::from_utf8_lossy(part).into_owned());
        }
        Err(bad("media type list"))
    }

    fn find_titles(&self, legacy: u64) -> Result<Titles> {
        // Newer archives list just the articles, in an entry of its own.
        for name in ["listing/titleOrdered/v1", "listing/titleOrdered/v0"] {
            if let Some(i) = self.find(b'X', name)?
                && let Target::Blob { cluster, blob, .. } = self.dirent(i)?.target
            {
                // On a full Wikipedia this is ~80 MB, so leave it on the drive.
                return Ok(match self.blob_location(cluster, blob)? {
                    Some((offset, len)) => Titles::InFile { offset, count: (len / 4) as u32 },
                    None => Titles::InMemory(self.blob(cluster, blob)?),
                });
            }
        }
        if legacy != u64::MAX && legacy < self.file_len {
            return Ok(Titles::InFile { offset: legacy, count: self.entry_count });
        }
        Ok(Titles::None)
    }

    fn title_count(&self) -> u32 {
        match &self.titles {
            Titles::InFile { count, .. } => *count,
            Titles::InMemory(bytes) => (bytes.len() / 4) as u32,
            Titles::None => 0,
        }
    }

    fn by_title(&self, n: u32) -> Result<Dirent> {
        let index = match &self.titles {
            Titles::InFile { offset, .. } => {
                let mut b = [0; 4];
                self.read_at(offset + 4 * u64::from(n), &mut b)?;
                u32::from_le_bytes(b)
            }
            Titles::InMemory(bytes) => {
                let at = n as usize * 4;
                if at + 4 > bytes.len() {
                    return Err(bad("title list"));
                }
                le32(bytes, at)
            }
            Titles::None => return Err(bad("no title list")),
        };
        self.dirent(index)
    }

    fn dirent(&self, index: u32) -> Result<Dirent> {
        if index >= self.entry_count {
            return Err(bad("entry number"));
        }
        let mut ptr = [0; 8];
        self.read_at(self.url_ptrs.saturating_add(8 * u64::from(index)), &mut ptr)?;
        let offset = u64::from_le_bytes(ptr);
        // Nearly always enough; retry bigger for very long names.
        Self::parse_dirent(&self.read_some(offset, 512)?)
            .or_else(|| Self::parse_dirent(&self.read_some(offset, 128 * 1024).ok()?))
            .ok_or_else(|| bad("directory entry"))
    }

    fn parse_dirent(b: &[u8]) -> Option<Dirent> {
        if b.len() < 16 {
            return None;
        }
        let mime = u16::from_le_bytes([b[0], b[1]]);
        let (target, names) = if mime == REDIRECT {
            (Target::Redirect(le32(b, 8)), &b[12..])
        } else {
            (Target::Blob { mime, cluster: le32(b, 8), blob: le32(b, 12) }, &b[16..])
        };
        let url_end = names.iter().position(|c| *c == 0)?;
        let rest = &names[url_end + 1..];
        let title_end = rest.iter().position(|c| *c == 0)?;
        let url = String::from_utf8_lossy(&names[..url_end]).into_owned();
        let title = String::from_utf8_lossy(&rest[..title_end]).into_owned();
        // An empty title means "same as the URL".
        let title = if title.is_empty() { url.clone() } else { title };
        Some(Dirent { namespace: b[3], url, title, target })
    }

    /// First position in `0..count` for which `before` is false.
    fn partition(count: u32, mut before: impl FnMut(u32) -> Result<bool>) -> Result<u32> {
        let (mut lo, mut hi) = (0, count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if before(mid)? { lo = mid + 1 } else { hi = mid }
        }
        Ok(lo)
    }

    fn find(&self, namespace: u8, url: &str) -> Result<Option<u32>> {
        let key = |d: &Dirent| (d.namespace, d.url.clone().into_bytes());
        let want = (namespace, url.as_bytes().to_vec());
        let at = Self::partition(self.entry_count, |i| Ok(key(&self.dirent(i)?) < want))?;
        Ok((at < self.entry_count && key(&self.dirent(at)?) == want).then_some(at))
    }

    fn cluster_bounds(&self, cluster: u32) -> Result<(u64, u64)> {
        if cluster >= self.cluster_count {
            return Err(bad("cluster number"));
        }
        let mut b = [0; 8];
        let at = |n: u32| self.cluster_ptrs.saturating_add(8 * u64::from(n));
        self.read_at(at(cluster), &mut b)?;
        let start = u64::from_le_bytes(b);
        let mut end = self.clusters_end;
        if cluster + 1 < self.cluster_count {
            self.read_at(at(cluster + 1), &mut b)?;
            let next = u64::from_le_bytes(b);
            if next > start {
                end = end.min(next);
            }
        }
        if start >= end { Err(bad("cluster position")) } else { Ok((start, end)) }
    }

    /// The position and length of a blob in the file, or `None` if it is compressed.
    fn blob_location(&self, cluster: u32, blob: u32) -> Result<Option<(u64, u64)>> {
        let (start, end) = self.cluster_bounds(cluster)?;
        let mut info = [0; 1];
        self.read_at(start, &mut info)?;
        if info[0] & 15 > 1 {
            return Ok(None);
        }
        let wide = info[0] & 16 != 0;
        let width = if wide { 8 } else { 4 };
        let mut b = vec![0; 2 * width];
        self.read_at(start + 1 + width as u64 * u64::from(blob), &mut b)?;
        let (from, to) = if wide { (le64(&b, 0), le64(&b, 8)) } else { (le32(&b, 0).into(), le32(&b, 4).into()) };
        if from > to || to > end - start - 1 {
            return Err(bad("item position"));
        }
        Ok(Some((start + 1 + from, to - from)))
    }

    /// Unpacks a compressed cluster, keeping the most recent few.
    fn unpacked(&self, cluster: u32) -> Result<(Cluster, bool)> {
        let lock = || self.cache.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut cache = lock();
            if let Some(i) = cache.iter().position(|c| c.0 == cluster) {
                let hit = cache.remove(i);
                cache.push(hit.clone());
                return Ok((hit.1, hit.2));
            }
        }
        let (start, end) = self.cluster_bounds(cluster)?;
        if end - start > MAX_CLUSTER {
            return Err(bad("cluster too large"));
        }
        let packed = self.read_some(start, (end - start) as usize)?;
        let (info, body) = packed.split_first().ok_or_else(|| bad("empty cluster"))?;
        let mut out = Vec::new();
        match info & 15 {
            4 => {
                let mut limited = Limited { out: &mut out, max: MAX_CLUSTER as usize };
                lzma_rs::xz_decompress(&mut BufReader::new(body), &mut limited).map_err(|_| bad("compression"))?;
            }
            5 => {
                ruzstd::decoding::StreamingDecoder::new(body)
                    .map_err(|_| bad("compression"))?
                    .take(MAX_CLUSTER)
                    .read_to_end(&mut out)
                    .map_err(|_| bad("compression"))?;
            }
            _ => return Err(bad("unknown compression")),
        }
        let entry = (cluster, Arc::new(out), info & 16 != 0);
        let mut cache = lock();
        if cache.len() >= CACHED_CLUSTERS {
            cache.remove(0);
        }
        cache.push(entry.clone());
        Ok((entry.1, entry.2))
    }

    fn blob(&self, cluster: u32, blob: u32) -> Result<Vec<u8>> {
        if let Some((offset, len)) = self.blob_location(cluster, blob)? {
            if len > MAX_BLOB {
                return Err(bad("item too large"));
            }
            return self.read_some(offset, len as usize);
        }
        let (data, wide) = self.unpacked(cluster)?;
        let width = if wide { 8 } else { 4 };
        let offset = |n: u64| -> Option<usize> {
            let at = usize::try_from(n.checked_mul(width)?).ok()?;
            let b = data.get(at..at.checked_add(width as usize)?)?;
            usize::try_from(if wide { le64(b, 0) } else { le32(b, 0).into() }).ok()
        };
        let range = offset(blob.into()).zip(offset(u64::from(blob) + 1));
        range.and_then(|(a, b)| data.get(a..b)).map(<[u8]>::to_vec).ok_or_else(|| bad("item position"))
    }

    fn load(&self, mut index: u32) -> Result<Page> {
        for _ in 0..16 {
            let d = self.dirent(index)?;
            match d.target {
                Target::Redirect(to) => index = to,
                Target::Blob { mime, cluster, blob } => {
                    return Ok(Page {
                        path: format!("{}/{}", d.namespace as char, d.url),
                        title: d.title,
                        mime: self.mimes.get(mime as usize).cloned().unwrap_or_default(),
                        data: self.blob(cluster, blob)?,
                    });
                }
            }
        }
        Err(bad("redirects in a circle"))
    }

    /// Path and media type of the entry at a position; redirects have no type.
    pub fn entry_at(&self, index: u32) -> Option<(String, String)> {
        let d = self.dirent(index).ok()?;
        let mime = match d.target {
            Target::Blob { mime, .. } => self.mimes.get(mime as usize).cloned().unwrap_or_default(),
            Target::Redirect(_) => String::new(),
        };
        Some((format!("{}/{}", d.namespace as char, d.url), mime))
    }

    /// Where an uncompressed item sits in the file.
    pub(crate) fn raw_location(&self, path: &str) -> Option<(u64, u64)> {
        let (namespace, url) = path.split_once('/')?;
        let index = self.find(*namespace.as_bytes().first()?, url).ok()??;
        match self.dirent(index).ok()?.target {
            Target::Blob { cluster, blob, .. } => self.blob_location(cluster, blob).ok()?,
            Target::Redirect(_) => None,
        }
    }

    /// Fetches `C/Some_page`, following redirects. `Ok(None)` if there's no such page.
    pub fn get(&self, path: &str) -> Result<Option<Page>> {
        let Some((namespace, url)) = path.split_once('/') else { return Ok(None) };
        let &[namespace] = namespace.as_bytes() else { return Ok(None) };
        self.find(namespace, url)?.map(|i| self.load(i)).transpose()
    }

    pub fn main_page(&self) -> Result<Option<Page>> {
        self.main_page.map(|i| self.load(i)).transpose()
    }

    /// `Title`, `Date`, `Description`, `Language`…
    pub fn metadata(&self, name: &str) -> Option<String> {
        let page = self.get(&format!("M/{name}")).ok()??;
        Some(String::from_utf8_lossy(&page.data).trim().to_owned()).filter(|s| !s.is_empty())
    }

    pub fn article_count(&self) -> u32 {
        self.title_count()
    }

    /// Articles whose title starts with `query`. The list is sorted case-sensitively,
    /// so the usual capitalisations are tried too.
    pub fn search(&self, query: &str, max: usize) -> Result<Vec<Hit>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let each_word: String = query.split_inclusive(char::is_whitespace).map(capitalise).collect();
        let mut variants = vec![query.to_owned(), capitalise(query), each_word, query.to_uppercase()];
        variants.push(capitalise(&query.to_lowercase()));
        let mut seen = std::collections::HashSet::new();
        variants.retain(|v| seen.insert(v.clone()));

        let count = self.title_count();
        let mut hits: Vec<(Hit, bool)> = Vec::new();
        for v in &variants {
            // The legacy list covers all namespaces, articles being in A or C.
            let start = Self::partition(count, |i| {
                let d = self.by_title(i)?;
                let class = u8::from(d.namespace > b'C') as i32 - i32::from(d.namespace < b'A');
                Ok(class < 0 || class == 0 && d.title.as_bytes() < v.as_bytes())
            })?;
            for i in (start..count).take(max) {
                let d = self.by_title(i)?;
                if !d.title.starts_with(v.as_str()) {
                    break;
                }
                let alias = matches!(d.target, Target::Redirect(_));
                hits.push((Hit { path: format!("{}/{}", d.namespace as char, d.url), title: d.title }, alias));
            }
        }
        // Exact and short titles are what people usually mean.
        let wanted = query.to_lowercase();
        hits.sort_by_cached_key(|(h, alias)| {
            let lower = h.title.to_lowercase();
            (lower != wanted, h.title.chars().count(), lower, *alias)
        });
        // "Ray charles" only leads to "Ray Charles", which now comes first.
        hits.dedup_by_key(|(h, _)| h.title.to_lowercase());
        hits.truncate(max);
        Ok(hits.into_iter().map(|(h, _)| h).collect())
    }

    pub fn random(&self) -> Result<Option<Hit>> {
        for _ in 0..20 {
            let count = self.title_count();
            if count == 0 {
                break;
            }
            let d = self.by_title(crate::crypto::random_below(count as usize) as u32)?;
            if matches!(d.namespace, b'A' | b'C') {
                return Ok(Some(Hit { path: format!("{}/{}", d.namespace as char, d.url), title: d.title }));
            }
        }
        Ok(None)
    }
}

fn capitalise(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

/// Refuses to grow past a limit, so a tiny malicious file can't fill memory.
struct Limited<'a> {
    out: &'a mut Vec<u8>,
    max: usize,
}

impl io::Write for Limited<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.out.len() + b.len() > self.max {
            return Err(bad("cluster too large"));
        }
        self.out.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Resolves a link found on `page` (`C/Foo`) to an archive path and optional anchor.
/// `None` for links that lead to the live web.
pub fn resolve_link(page: &str, href: &str) -> Option<(String, Option<String>)> {
    let (href, anchor) = match href.split_once('#') {
        Some((h, a)) => (h, Some(percent_decode(a))),
        None => (href, None),
    };
    if href.is_empty() {
        return anchor.map(|a| (page.to_owned(), Some(a)));
    }
    let href = href.split('?').next().unwrap_or("");
    let scheme = href.split('/').next().unwrap_or("");
    // A colon in the first segment is a scheme, unless written as ./Foo:Bar.
    if href.starts_with("//") || scheme.contains(':') {
        return None;
    }
    let decoded = percent_decode(href);
    let (namespace, url) = page.split_once('/')?;
    let mut parts: Vec<&str> = if decoded.starts_with('/') {
        Vec::new()
    } else {
        let mut dir: Vec<&str> = url.split('/').collect();
        dir.pop();
        dir.insert(0, namespace);
        dir
    };
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            p => parts.push(p),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some((parts.join("/"), anchor))
}

pub fn percent_decode(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    let digit = |c: Option<&u8>| c.and_then(|c| (*c as char).to_digit(16));
    while i < b.len() {
        if b[i] == b'%'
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        let r = |href| resolve_link("C/Foo", href);
        assert_eq!(r("Bar_%28x%29"), Some(("C/Bar_(x)".into(), None)));
        assert_eq!(r("./Star_Wars:_A#Plot"), Some(("C/Star_Wars:_A".into(), Some("Plot".into()))));
        assert_eq!(r("#Notes"), Some(("C/Foo".into(), Some("Notes".into()))));
        assert_eq!(r("../I/pic.png?x"), Some(("I/pic.png".into(), None)));
        assert_eq!(resolve_link("C/AC/DC", "../Rock"), Some(("C/Rock".into(), None)));
        for web in ["https://example.com", "//example.com/x", "mailto:a@b", "../../.."] {
            assert_eq!(r(web), None, "{web}");
        }
        assert_eq!(percent_decode("100%_%zz%C3%A9%"), "100%_%zzé%");
    }
}
