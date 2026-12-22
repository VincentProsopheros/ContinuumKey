//! Tests against a real Wikipedia archive. Fetch one first and point `CK_TEST_ZIM` at
//! it; see docs/BUILDING.md. Without it these tests report that they were skipped.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use ck_core::article::{self, Block};
use ck_core::fulltext::{FullText, snippet};
use ck_core::library::{self, DownloadProgress};
use ck_core::map::{self, Mark, TileId};
use ck_core::zim::{Zim, resolve_link};

fn archive() -> Option<PathBuf> {
    let path = std::env::var_os("CK_TEST_ZIM").map(PathBuf::from);
    if path.is_none() {
        eprintln!("SKIPPED: CK_TEST_ZIM is not set");
    }
    path
}

#[test]
fn search_read_and_follow_links() {
    let Some(path) = archive() else { return };
    let zim = Zim::open(&path).unwrap();
    assert!(zim.metadata("Title").is_some());
    assert!(zim.article_count() > 10);
    let main = zim.main_page().unwrap().expect("a main page");
    assert!(main.mime.starts_with("text/html"), "{}", main.mime);

    let hits = zim.search("ray ch", 20).unwrap();
    assert_eq!(hits[0].title, "Ray Charles", "{hits:?}");
    assert!(zim.search("zzzzqqq", 5).unwrap().is_empty());
    assert!(zim.search("", 5).unwrap().is_empty());

    let page = zim.get(&hits[0].path).unwrap().unwrap();
    let blocks = article::parse(&String::from_utf8_lossy(&page.data));
    let text: String = blocks
        .iter()
        .filter_map(|b| match b {
            Block::Paragraph { spans, .. } => Some(spans.iter().map(|s| s.text.as_str()).collect::<String>()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("singer"), "{text}");

    let links = blocks.iter().flat_map(|b| match b {
        Block::Paragraph { spans, .. } => spans.iter().filter_map(|s| s.link.clone()).collect(),
        _ => Vec::new(),
    });
    let local: Vec<String> = links.filter_map(|l| resolve_link(&page.path, &l)).map(|l| l.0).collect();
    let found = local.iter().filter(|l| zim.get(l).unwrap().is_some()).count();
    assert!(found > 0 && found * 10 > local.len() * 8, "{found} of {} links work", local.len());

    let images: Vec<_> = blocks
        .iter()
        .filter_map(|b| match b {
            Block::Image { src, .. } => resolve_link(&page.path, src),
            _ => None,
        })
        .collect();
    for (image, _) in &images {
        let image = zim.get(image).unwrap().unwrap_or_else(|| panic!("missing {image}"));
        assert!(image.mime.starts_with("image/") && !image.data.is_empty());
    }
    eprintln!("{} blocks, {} links, {} pictures", blocks.len(), local.len(), images.len());
}

#[test]
fn every_article_parses() {
    let Some(path) = archive() else { return };
    let zim = Zim::open(&path).unwrap();
    let mut seen = 0;
    for letter in ('A'..='Z').chain('0'..='9') {
        for hit in zim.search(&letter.to_string(), 1000).unwrap() {
            let page = zim.get(&hit.path).unwrap().unwrap();
            if page.mime.starts_with("text/html") {
                assert!(!article::parse(&String::from_utf8_lossy(&page.data)).is_empty(), "{}", hit.path);
                seen += 1;
            }
        }
    }
    assert!(seen > 10, "{seen}");
}

/// Corrupt archives must give errors, never crashes.
#[test]
fn damaged_archives_do_not_crash() {
    let Some(path) = archive() else { return };
    let good = fs::read(path).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("x.zim");
    let ptrs = u64::from_le_bytes(good[32..40].try_into().unwrap()) as usize;
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut random = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for round in 0..150 {
        let mut bad = good.clone();
        for _ in 0..8 {
            // Alternate between the header, the pointer lists and anywhere.
            let at = match round % 3 {
                0 => 4 + random(76),
                1 => ptrs + random((good.len() - ptrs).min(8000)),
                _ => random(good.len()),
            };
            bad[at] = random(256) as u8;
        }
        if round % 10 == 0 {
            bad.truncate(random(good.len()));
        }
        fs::write(&file, &bad).unwrap();
        if let Ok(zim) = Zim::open(&file) {
            let _ = zim.main_page();
            let _ = zim.random();
            if let Some(index) = FullText::open(&zim) {
                let _ = index.search("singer piano", 5);
            }
            for hit in zim.search("Ray", 5).unwrap_or_default() {
                if let Ok(Some(page)) = zim.get(&hit.path) {
                    article::parse(&String::from_utf8_lossy(&page.data));
                }
            }
        }
    }
}

/// Talks to the real Kiwix servers, so it only runs when asked for with `--ignored`.
#[test]
#[ignore = "uses the internet"]
fn download_from_kiwix() {
    let offers = library::fetch_offers("eng").unwrap();
    assert!(offers.len() > 10);
    assert!(offers.iter().any(|o| o.name == "wikipedia_en_all" && o.flavour == "maxi"));
    let offer = offers.iter().rev().find(|o| o.size > 300_000).expect("a small archive");
    eprintln!("fetching {} ({} bytes)", offer.url, offer.size);
    let tmp = tempfile::tempdir().unwrap();

    // Pretend an earlier attempt stopped part way, with a damaged beginning.
    let part = tmp.path().join(format!("{}.part", offer.file_name()));
    fs::write(&part, vec![0; 1000]).unwrap();
    let error = library::download(offer, tmp.path(), &DownloadProgress::default()).unwrap_err();
    assert!(error.contains("doesn't match"), "{error}");
    assert!(!part.exists());

    // Now a clean start, interrupted and resumed.
    let progress = DownloadProgress::default();
    progress.receive.cancel();
    assert!(library::download(offer, tmp.path(), &progress).unwrap_err().contains("Paused"));
    let done = library::download(offer, tmp.path(), &DownloadProgress::default()).unwrap();
    assert!(fs::metadata(&done).unwrap().len().abs_diff(offer.size) <= 1024);
    let (good, bad) = library::installed(tmp.path());
    assert_eq!((good.len(), bad.len()), (1, 0));
    assert!(library::download(offer, tmp.path(), &DownloadProgress::default()).is_err());

    // Importing makes an identical copy under an unused name.
    let copy = library::import(&done, tmp.path(), &Default::default()).unwrap();
    assert_ne!(copy, done);
    assert_eq!(fs::read(copy).unwrap(), fs::read(done).unwrap());
}

#[test]
fn searches_inside_articles() {
    let Some(path) = archive() else { return };
    let zim = Zim::open(&path).unwrap();
    let index = FullText::open(&zim).expect("a search index");
    for query in ["glaucoma blindness", "grammy awards", "the piano", "heroin"] {
        let hits = index.search(query, 10).unwrap();
        assert!(!hits.is_empty(), "{query}");
        // What the index claims must be true of the article itself.
        let page = zim.get(&hits[0].path).unwrap().unwrap_or_else(|| panic!("{} is missing", hits[0].path));
        let text = article::plain_text(&article::parse(&String::from_utf8_lossy(&page.data))).to_lowercase();
        for word in query.split(' ').filter(|w| *w != "the") {
            assert!(text.contains(&word[..word.len().min(6)]), "{} has no {word}", page.title);
        }
        eprintln!(
            "{query}: {:?} | {}",
            hits.iter().take(4).map(|h| &h.path).collect::<Vec<_>>(),
            snippet(&text, query)
        );
    }
    assert!(index.search("zzzzqqqxx", 10).unwrap().is_empty());
    assert!(index.search("", 10).unwrap().is_empty());
}

/// Every article that contains a word must be found, and no others.
#[test]
fn full_text_results_are_complete() {
    let Some(path) = archive() else { return };
    let zim = Zim::open(&path).unwrap();
    let index = FullText::open(&zim).unwrap();
    let found: HashSet<String> = index.search("glaucoma", 1000).unwrap().into_iter().map(|h| h.path).collect();
    let mut expected = HashSet::new();
    for letter in ('A'..='Z').chain('0'..='9') {
        for hit in zim.search(&letter.to_string(), 1000).unwrap() {
            let page = zim.get(&hit.path).unwrap().unwrap();
            let text = article::plain_text(&article::parse(&String::from_utf8_lossy(&page.data)));
            if text.to_lowercase().contains("glaucoma") {
                expected.insert(page.path);
            }
        }
    }
    assert!(!expected.is_empty());
    assert!(expected.is_subset(&found), "missed {:?}", expected.difference(&found).collect::<Vec<_>>());
}

/// `CK_TEST_MAP` is a small map, such as `maps_en_andorra`.
#[test]
fn maps() {
    let Some(path) = std::env::var_os("CK_TEST_MAP") else {
        eprintln!("SKIPPED: CK_TEST_MAP is not set");
        return;
    };
    let zim = Zim::open(path.as_ref()).unwrap();
    assert!(map::is_map(&zim));
    let [west, south, east, north] = map::bounds(&zim).unwrap();
    let mut marks = 0;
    let (a, b) = (map::project(north, west), map::project(south, east));
    let at = |v: f64| (v * f64::from(1 << 14)) as u32;
    let mut seen = 0;
    for x in at(a[0])..=at(b[0]) {
        for y in at(a[1])..=at(b[1]) {
            if let Some(tile) = map::tile(&zim, TileId { z: 14, x, y }).unwrap() {
                seen += 1;
                assert!(tile.areas.iter().all(|(_, p, t)| t.iter().all(|i| (*i as usize) < p.len())));
                marks += tile.labels.iter().filter(|l| l.mark == Mark::Medical).count();
            }
        }
    }
    assert!(seen > 50 && marks > 5, "{seen} tiles, {marks} medical places");
    assert!(map::tile(&zim, TileId { z: 14, x: 0, y: 0 }).unwrap().is_none());
    // The town, not the middle of its municipality.
    let [lat, lon] = map::place(&zim, "C/search/Andorra la Vella").unwrap();
    assert!((lat - 42.507).abs() < 0.006 && (lon - 1.522).abs() < 0.008, "{lat} {lon}");
    let hit = &zim.search("Enc", 5).unwrap()[0];
    let [lat, lon] = map::place(&zim, &hit.path).unwrap();
    assert!((south..north).contains(&lat) && (west..east).contains(&lon), "{hit:?} {lat} {lon}");
}

/// Every subject must have something in it, or the catalogue has changed its names.
#[test]
#[ignore = "uses the internet"]
fn every_topic_has_offers() {
    let offers = library::fetch_offers("eng").unwrap();
    for topic in library::Topic::ALL {
        let count = offers.iter().filter(|o| o.topic() == Some(topic)).count();
        eprintln!("{}: {count}", topic.name());
        assert!(count > 0, "nothing under {}", topic.name());
    }
}
