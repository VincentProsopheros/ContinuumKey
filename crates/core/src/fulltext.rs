//! Searches inside articles, using the index that archives bring along.
//!
//! The index is a Xapian database in the "glass" format, stored uncompressed inside the
//! archive. This is an independent reader for the parts we need: the B-tree, posting
//! lists and document data. Like the rest of the archive it is read piece by piece with
//! small reads, and nothing in it is trusted.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use rust_stemmers::{Algorithm, Stemmer};
use unicode_normalization::UnicodeNormalization;

use crate::zim::{Result, Zim};

const MAGIC: &[u8; 14] = b"\x0f\x0dXapian Glass";
/// The only version of the format there has been since 2016.
const VERSION: u16 = (2016 - 2014) << 9 | 3 << 5 | 14;
const MAX_LEVELS: usize = 10;
const DIR_START: usize = 11;
/// Documents looked at for the rarest word of a query.
const MAX_CANDIDATES: usize = 2_000_000;
/// The best of those, for which the exact score is worked out.
const MAX_SCORED: usize = 400;
const MAX_TAG: usize = 1 << 20;

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "damaged search index")
}

// ---------------------------------------------------------------------------
// Number formats

struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }

    /// Seven bits at a time, least significant first.
    fn uint(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            value |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Some(value);
            }
        }
        None
    }

    /// The form used in keys, which sorts like the numbers do.
    fn sortable(&mut self) -> Option<u64> {
        let first = self.byte()?;
        if first == 0xff {
            return None;
        }
        // Leading ones say how many bytes follow, beyond the first two.
        let ones = first.leading_ones();
        let mut value = u64::from(first) & (0x7fu64 >> ones);
        for _ in 0..=ones {
            value = value << 8 | u64::from(self.byte()?);
        }
        Some(value)
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        self.0 = self.0.get(n..)?;
        Some(())
    }
}

fn push_sortable(key: &mut Vec<u8>, value: u64) {
    let mut extra = 0;
    while extra < 7 && value >> (15 + 7 * extra) != 0 {
        extra += 1;
    }
    let bytes = value.to_be_bytes();
    let used = &bytes[8 - (extra + 2).min(8)..];
    let mark = !(0xffu32 >> extra) as u8;
    if extra == 7 {
        key.push(mark);
        key.extend_from_slice(used);
    } else {
        key.push(used[0] | mark);
        key.extend_from_slice(&used[1..]);
    }
}

// ---------------------------------------------------------------------------
// B-tree

type Block = Arc<Vec<u8>>;

fn be16(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?)))
}

#[derive(Clone, Copy, Default)]
struct Table {
    root: u32,
    level: usize,
    block_size: usize,
    empty: bool,
}

struct Leaf<'a> {
    key: &'a [u8],
    component: usize,
    tag: &'a [u8],
    compressed: bool,
    last: bool,
}

fn leaf(block: &[u8], c: usize) -> Option<Leaf<'_>> {
    let at = be16(block, c)?;
    let info = be16(block, at)?;
    let size = (info & 0x1fff) + 3;
    let item = block.get(at..at + size)?;
    let key_len = usize::from(*item.get(2)?);
    let key = item.get(3..3 + key_len)?;
    let first = info & 0x2000 != 0;
    let component = if first { 1 } else { be16(item, 3 + key_len)? };
    let tag = item.get(3 + key_len + if first { 0 } else { 2 }..)?;
    Some(Leaf { key, component, tag, compressed: info & 0x8000 != 0, last: info & 0x4000 != 0 })
}

fn branch(block: &[u8], c: usize) -> Option<(u32, &[u8], usize)> {
    let at = be16(block, c)?;
    let child = u32::from_be_bytes(block.get(at..at + 4)?.try_into().ok()?);
    let key_len = usize::from(*block.get(at + 4)?);
    let key = block.get(at + 5..at + 5 + key_len)?;
    Some((child, key, be16(block, at + 5 + key_len)?))
}

struct Tree<'a> {
    index: &'a FullText<'a>,
    table: Table,
}

/// A position in a table: for each level a block and an offset in its directory.
struct Cursor<'a> {
    index: &'a FullText<'a>,
    table: Table,
    path: Vec<(Block, usize)>,
}

impl<'a> Tree<'a> {
    /// Moves to the last item that isn't after `key`.
    fn seek(&self, key: &[u8]) -> Result<Cursor<'a>> {
        let mut path = Vec::with_capacity(self.table.level + 1);
        let mut number = self.table.root;
        for level in (0..=self.table.level).rev() {
            let block = self.index.block(self.table, number, level)?;
            let end = be16(&block, 9).ok_or_else(bad)?;
            // Entries are two bytes each, starting at DIR_START.
            let (mut lo, mut hi) = (0, (end - DIR_START) / 2);
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                let c = DIR_START + 2 * mid;
                let (found, component) = if level == 0 {
                    leaf(&block, c).map(|l| (l.key, l.component)).ok_or_else(bad)?
                } else {
                    branch(&block, c).map(|b| (b.1, b.2)).ok_or_else(bad)?
                };
                if (found, component) <= (key, 1) { lo = mid } else { hi = mid }
            }
            let c = DIR_START + 2 * lo;
            if level > 0 {
                number = branch(&block, c).ok_or_else(bad)?.0;
            }
            path.push((block, c));
        }
        path.reverse();
        Ok(Cursor { index: self.index, table: self.table, path })
    }

    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if self.table.empty {
            return Ok(None);
        }
        let mut cursor = self.seek(key)?;
        if cursor.leaf()?.key != key { Ok(None) } else { cursor.read_tag().map(Some) }
    }
}

impl Cursor<'_> {
    fn leaf(&self) -> Result<Leaf<'_>> {
        let (block, c) = &self.path[0];
        leaf(block, *c).ok_or_else(bad)
    }

    /// Steps to the next item at the bottom. False at the end of the table.
    fn next(&mut self) -> Result<bool> {
        let mut level = 0;
        loop {
            let Some((block, c)) = self.path.get_mut(level) else { return Ok(false) };
            *c += 2;
            if *c < be16(block, 9).ok_or_else(bad)? {
                break;
            }
            level += 1;
        }
        while level > 0 {
            let (block, c) = &self.path[level];
            let child = branch(block, *c).ok_or_else(bad)?.0;
            level -= 1;
            self.path[level] = (self.index.block(self.table, child, level)?, DIR_START);
        }
        Ok(true)
    }

    /// Collects a value, which may be spread over several items.
    fn read_tag(&mut self) -> Result<Vec<u8>> {
        let compressed = self.leaf()?.compressed;
        let mut tag = Vec::new();
        loop {
            let item = self.leaf()?;
            tag.extend_from_slice(item.tag);
            if item.last {
                break;
            }
            if tag.len() > MAX_TAG || !self.next()? {
                return Err(bad());
            }
        }
        if compressed {
            tag = miniz_oxide::inflate::decompress_to_vec_with_limit(&tag, MAX_TAG).map_err(|_| bad())?;
        }
        Ok(tag)
    }
}

// ---------------------------------------------------------------------------
// Posting lists

/// Walks the documents containing a term, in order of document number.
struct Postings<'a> {
    tree: Tree<'a>,
    /// The key without a document number; continuation chunks add one.
    key: Vec<u8>,
    /// Number of documents, where known.
    count: u64,
    chunk: Vec<u8>,
    at: usize,
    doc: u64,
    frequency: u64,
    last_in_chunk: u64,
    last_chunk: bool,
    done: bool,
}

impl<'a> Postings<'a> {
    fn open(index: &'a FullText<'a>, term: &str) -> Result<Option<Self>> {
        // Zero bytes would need escaping; no word has any.
        let key = if term.is_empty() { vec![0, 0xe0] } else { term.as_bytes().to_vec() };
        let tree = Tree { index, table: index.postlist };
        let Some(chunk) = tree.get(&key)? else { return Ok(None) };
        let mut b = Bytes(&chunk);
        let count = b.uint().ok_or_else(bad)?;
        let _occurrences = b.uint().ok_or_else(bad)?;
        let first = b.uint().ok_or_else(bad)? + 1;
        let at = chunk.len() - b.0.len();
        let mut list = Self {
            tree,
            key,
            count,
            chunk,
            at,
            doc: first,
            frequency: 0,
            last_in_chunk: 0,
            last_chunk: false,
            done: false,
        };
        list.start_chunk(first)?;
        Ok(Some(list))
    }

    fn start_chunk(&mut self, first: u64) -> Result<()> {
        let mut b = Bytes(&self.chunk[self.at..]);
        let last = b.byte().ok_or_else(bad)?;
        let span = b.uint().ok_or_else(bad)?;
        self.frequency = b.uint().ok_or_else(bad)?;
        self.at = self.chunk.len() - b.0.len();
        self.last_chunk = last == b'1';
        self.doc = first;
        self.last_in_chunk = first.saturating_add(span);
        Ok(())
    }

    /// The document number at the end of a continuation chunk's key.
    fn chunk_start(&self, key: &[u8]) -> Option<u64> {
        let rest = key.strip_prefix(&self.key[..])?;
        // A term is followed by a zero byte; the list of lengths isn't a term.
        let rest = if self.key[0] == 0 { rest } else { rest.strip_prefix(&[0])? };
        Bytes(rest).sortable()
    }

    /// Moves to the chunk that would contain `doc`.
    fn load_chunk_for(&mut self, doc: u64) -> Result<bool> {
        let mut key = self.key.clone();
        if key[0] != 0 {
            key.push(0);
        }
        push_sortable(&mut key, doc);
        let mut cursor = self.tree.seek(&key)?;
        let mut first = self.chunk_start(cursor.leaf()?.key);
        if first.is_none_or(|f| f <= self.doc) {
            // Landed on a chunk we've already read, so the one wanted comes after it.
            cursor.read_tag()?;
            first = if cursor.next()? { self.chunk_start(cursor.leaf()?.key) } else { None };
        }
        let Some(first) = first else { return Ok(false) };
        self.chunk = cursor.read_tag()?;
        self.at = 0;
        self.start_chunk(first)?;
        Ok(true)
    }

    fn next(&mut self) -> Result<()> {
        if self.at < self.chunk.len() {
            let mut b = Bytes(&self.chunk[self.at..]);
            let step = b.uint().ok_or_else(bad)?;
            self.frequency = b.uint().ok_or_else(bad)?;
            self.at = self.chunk.len() - b.0.len();
            self.doc = self.doc.saturating_add(step).saturating_add(1);
        } else if self.last_chunk || !self.load_chunk_for(self.doc.saturating_add(1))? {
            self.done = true;
        }
        Ok(())
    }

    /// Moves to `doc`, or the first one after it.
    fn advance_to(&mut self, doc: u64) -> Result<()> {
        if !self.done && doc > self.last_in_chunk && (self.last_chunk || !self.load_chunk_for(doc)?) {
            self.done = true;
        }
        while !self.done && self.doc < doc {
            self.next()?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Searching

pub struct FullText<'a> {
    zim: &'a Zim,
    base: u64,
    len: u64,
    postlist: Table,
    docdata: Table,
    documents: u64,
    average_length: f64,
}

/// An article containing the words searched for.
#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub path: String,
    pub score: f64,
}

impl<'a> FullText<'a> {
    /// `None` if the archive has no index, or one we can't read.
    pub fn open(zim: &'a Zim) -> Option<Self> {
        let (base, len) =
            zim.raw_location("X/fulltext/xapian").or_else(|| zim.raw_location("Z//fulltextIndex/xapian"))?;
        let mut head = vec![0; len.min(1024) as usize];
        zim.read_at(base, &mut head).ok()?;
        let version = u16::from_be_bytes(head.get(14..16)?.try_into().ok()?);
        if !head.starts_with(MAGIC) || version != VERSION {
            return None;
        }
        let mut b = Bytes(&head[32..]);
        let _revision = b.uint()?;
        // postlist, docdata, termlist, position, spelling, synonym
        let mut tables = [Table::default(); 6];
        for table in &mut tables {
            let root = u32::try_from(b.uint()?).ok()?;
            let flags = b.uint()?;
            let _entries = b.uint()?;
            let block_size = usize::try_from(b.uint()?).ok()?.checked_mul(2048)?;
            let _compress_min = b.uint()?;
            let free_list = usize::try_from(b.uint()?).ok()?;
            b.skip(free_list)?;
            let level = (flags >> 2) as usize;
            if level >= MAX_LEVELS || !(2048..=65536).contains(&block_size) {
                return None;
            }
            *table = Table { root, level, block_size, empty: flags & 1 != 0 };
        }
        let documents = b.uint()?;
        for _ in 0..5 {
            b.uint()?; // highest document number, and bounds we don't need
        }
        let total_length = b.uint()?;
        let average_length = (total_length as f64 / documents.max(1) as f64).max(1.0);
        let [postlist, docdata, ..] = tables;
        (documents > 0 && !postlist.empty && !docdata.empty).then_some(Self {
            zim,
            base,
            len,
            postlist,
            docdata,
            documents,
            average_length,
        })
    }

    fn block(&self, table: Table, number: u32, level: usize) -> Result<Block> {
        let offset = u64::from(number) * table.block_size as u64;
        if offset + table.block_size as u64 > self.len {
            return Err(bad());
        }
        let mut block = vec![0; table.block_size];
        self.zim.read_at(self.base + offset, &mut block)?;
        let end = be16(&block, 9).ok_or_else(bad)?;
        if usize::from(block[4]) != level || end < DIR_START + 2 || end > block.len() {
            return Err(bad());
        }
        Ok(Arc::new(block))
    }

    /// Articles containing all the words (in any form: "burn" also finds "burning"),
    /// best first.
    pub fn search(&self, query: &str, max: usize) -> Result<Vec<Match>> {
        let stemmer = self.zim.metadata("Language").and_then(|l| stemmer_for(&l));
        let mut lists: BTreeMap<String, Postings> = BTreeMap::new();
        for word in words(query) {
            // Archives differ in how they mark words reduced to their stem.
            let stem = stemmer.as_ref().map_or_else(|| word.clone(), |s| s.stem(&word).into_owned());
            let mut found = None;
            for term in [format!("Z{stem}"), stem, word] {
                if found.is_none()
                    && let Some(list) = Postings::open(self, &term)?
                {
                    found = Some((term, list));
                }
            }
            lists.extend(found);
        }
        let mut lists: Vec<Postings> = lists.into_values().collect();
        lists.sort_by_key(|l| l.count);
        // Words like "the" are in nearly every article: slow to check, and no help.
        while lists.len() > 1 && lists.last().is_some_and(|l| l.count > self.documents / 2) {
            lists.pop();
        }
        let Some((rarest, others)) = lists.split_first_mut() else { return Ok(Vec::new()) };

        let weight = |count: u64| (1.0 + self.documents as f64 / count.max(1) as f64).ln();
        // How much a word's repetition counts, for an article of a given relative length.
        let score = |frequency: u64, length: f64| {
            let f = frequency as f64;
            f * 2.2 / (f + 1.2 * (0.25 + 0.75 * length))
        };
        let mut found: Vec<Candidate> = Vec::new();
        for _ in 0..MAX_CANDIDATES {
            if rarest.done {
                break;
            }
            let doc = rarest.doc;
            let mut parts = vec![(weight(rarest.count), rarest.frequency)];
            for list in others.iter_mut() {
                list.advance_to(doc)?;
                if list.done || list.doc != doc {
                    break;
                }
                parts.push((weight(list.count), list.frequency));
            }
            if parts.len() == 1 + others.len() {
                found.push((parts.iter().map(|(w, f)| w * score(*f, 1.0)).sum(), doc, parts));
                if found.len() >= 4 * MAX_SCORED {
                    keep_best(&mut found);
                }
            }
            if others.iter().any(|l| l.done) {
                break;
            }
            rarest.next()?;
        }
        keep_best(&mut found);

        // Long articles mention everything, so take length into account for the best.
        found.sort_by_key(|f| f.1);
        if let Some(mut lengths) = Postings::open(self, "")? {
            for (total, doc, parts) in &mut found {
                lengths.advance_to(*doc)?;
                if lengths.done || lengths.doc != *doc {
                    continue;
                }
                let length = lengths.frequency as f64 / self.average_length;
                *total = parts.iter().map(|(w, f)| w * score(*f, length)).sum();
            }
        }
        found.sort_by(|a, b| b.0.total_cmp(&a.0));

        let documents = Tree { index: self, table: self.docdata };
        let mut out = Vec::new();
        for (score, doc, _) in found.into_iter().take(max) {
            let mut key = Vec::new();
            push_sortable(&mut key, doc);
            if let Some(path) = documents.get(&key)? {
                let path = String::from_utf8_lossy(&path).into_owned();
                out.push(Match { path, score });
            }
        }
        Ok(out)
    }
}

/// Score, document number, and the weight and frequency of each word.
type Candidate = (f64, u64, Vec<(f64, u64)>);

fn keep_best(found: &mut Vec<Candidate>) {
    if found.len() > MAX_SCORED {
        found.select_nth_unstable_by_key(MAX_SCORED, |f| Reverse((f.0 * 1e6) as i64));
        found.truncate(MAX_SCORED);
    }
}

/// Lower-case words without accents, the way they were indexed.
pub fn words(text: &str) -> Vec<String> {
    let plain: String =
        text.nfd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)).collect::<String>().to_lowercase();
    plain.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && w.len() < 60).map(str::to_owned).collect()
}

fn stemmer_for(language: &str) -> Option<Stemmer> {
    let algorithm = match language.split(',').next()?.trim() {
        "eng" | "en" => Algorithm::English,
        "spa" | "es" => Algorithm::Spanish,
        "fra" | "fr" => Algorithm::French,
        "deu" | "de" => Algorithm::German,
        "por" | "pt" => Algorithm::Portuguese,
        "ita" | "it" => Algorithm::Italian,
        "nld" | "nl" => Algorithm::Dutch,
        "swe" | "sv" => Algorithm::Swedish,
        "rus" | "ru" => Algorithm::Russian,
        "tur" | "tr" => Algorithm::Turkish,
        _ => return None,
    };
    Some(Stemmer::create(algorithm))
}

/// Finds a passage around the words searched for.
pub fn snippet(text: &str, query: &str) -> String {
    const BEFORE: usize = 60;
    const LENGTH: usize = 200;
    // Match on the start of words, so that other endings are found too.
    let starts: Vec<String> = words(query).iter().map(|w| w.chars().take(w.chars().count().min(5)).collect()).collect();
    let chars: Vec<char> = text.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).collect();
    let mut best = (0, 0);
    let mut at = 0;
    while at < chars.len() {
        if at == 0 || chars[at - 1] == ' ' {
            let window: String = chars[at..(at + LENGTH - BEFORE).min(chars.len())].iter().collect();
            let found = words(&window);
            let first = found.first().is_some_and(|w| starts.iter().any(|s| w.starts_with(s.as_str())));
            if first {
                let hits = starts.iter().filter(|s| found.iter().any(|w| w.starts_with(s.as_str()))).count();
                if hits > best.0 {
                    best = (hits, at);
                }
                if hits == starts.len() {
                    break;
                }
            }
        }
        at += 1;
        // Cheap skip to the next word.
        while at < chars.len() && chars[at - 1] != ' ' {
            at += 1;
        }
    }
    let mut from = best.1.saturating_sub(BEFORE);
    while from > 0 && chars[from - 1] != ' ' {
        from -= 1;
    }
    let to = (from + LENGTH).min(chars.len());
    let body: String = chars[from..to].iter().collect();
    format!("{}{}{}", if from > 0 { "…" } else { "" }, body.trim(), if to < chars.len() { "…" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sortable_numbers_round_trip_in_order() {
        let mut previous = Vec::new();
        for n in
            [0, 1, 0x7fff, 0x8000, 0x3f_ffff, 0x40_0000, 0x1fff_ffff, 0x2000_0000, 0x0f_ffff_ffff, 1 << 40, 1 << 52]
        {
            let mut key = Vec::new();
            push_sortable(&mut key, n);
            assert_eq!(Bytes(&key).sortable(), Some(n), "{n:#x} {key:02x?}");
            assert!(previous < key);
            previous = key;
        }
        assert_eq!(Bytes(&[0x96, 0x01]).uint(), Some(150));
        assert_eq!(Bytes(&[0x80]).uint(), None);
    }

    #[test]
    fn words_and_snippets() {
        assert_eq!(words("Café: Burning, 2nd-degree"), ["cafe", "burning", "2nd", "degree"]);
        let text = format!(
            "{}Cool the burn under running water for twenty minutes. {}",
            "Filler. ".repeat(80),
            "More. ".repeat(80)
        );
        let s = snippet(&text, "burning water");
        assert!(s.contains("burn under running water") && s.starts_with('…') && s.ends_with('…'), "{s}");
        assert_eq!(snippet("Short.", "nothing"), "Short.");
    }
}
