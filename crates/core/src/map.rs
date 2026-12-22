//! Offline maps: OpenStreetMap data as vector tiles, packed in an archive like the
//! encyclopedias. Decodes a tile into shapes the app can draw.
//!
//! Tiles follow the Mapbox Vector Tile format with the OpenMapTiles layers.

use std::collections::HashMap;
use std::io;

use crate::article;
use crate::zim::{Result, Zim};

/// Tiles exist down to this zoom level; closer views enlarge them.
pub const MAX_ZOOM: u8 = 14;
const MAX_POINTS: usize = 2_000_000;
const MAX_LABELS: usize = 5_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TileId {
    pub z: u8,
    pub x: u32,
    pub y: u32,
}

impl TileId {
    pub fn parent(self) -> Option<Self> {
        (self.z > 0).then(|| Self { z: self.z - 1, x: self.x / 2, y: self.y / 2 })
    }
}

/// Areas, in the order they are painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Area {
    Residential,
    Industrial,
    Farmland,
    Grass,
    Wood,
    Sand,
    Rock,
    Ice,
    Park,
    Hospital,
    Water,
    Building,
}

/// Lines, in the order they are painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Line {
    River,
    Path,
    Track,
    Street,
    Rail,
    Secondary,
    Primary,
    Motorway,
    Border,
}

/// Places worth finding in an emergency get their own colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Town,
    Water,
    Peak,
    Road,
    Medical,
    Safety,
    Supplies,
    Other,
}

#[derive(Clone, Debug)]
pub struct Label {
    pub at: [f32; 2],
    pub text: String,
    pub mark: Mark,
    /// Lower is more important.
    pub rank: u32,
}

/// Coordinates run from 0 to 1 across the tile, a little beyond at the edges.
#[derive(Clone, Debug, Default)]
pub struct Tile {
    /// Triangles: points, and three indices for each.
    pub areas: Vec<(Area, Vec<[f32; 2]>, Vec<u32>)>,
    pub lines: Vec<(Line, Vec<[f32; 2]>)>,
    pub labels: Vec<Label>,
}

pub fn is_map(zim: &Zim) -> bool {
    matches!(zim.get("C/tiles/0/0/0.pbf"), Ok(Some(_)))
}

/// `Ok(None)` where the map has no data, such as outside the country.
pub fn tile(zim: &Zim, id: TileId) -> Result<Option<Tile>> {
    let Some(page) = zim.get(&format!("C/tiles/{}/{}/{}.pbf", id.z, id.x, id.y))? else { return Ok(None) };
    decode(&page.data).map(Some).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "damaged map tile"))
}

/// West, south, east and north edges of the area the map is about, in degrees.
pub fn bounds(zim: &Zim) -> Option<[f64; 4]> {
    let page = zim.get("C/content/config.json").ok()??;
    let config: serde_json::Value = serde_json::from_slice(&page.data).ok()?;
    let b = &config["boundingBox"];
    let edges = [b[0][0].as_f64()?, b[0][1].as_f64()?, b[1][0].as_f64()?, b[1][1].as_f64()?];
    (edges[0] < edges[2] && edges[1] < edges[3]).then_some(edges)
}

/// Latitude and longitude of a place found by searching the archive's titles.
///
/// The archive gives the middle of a municipality, which may well be in the woods. If the
/// map has a town of that name nearby, that is what people mean.
pub fn place(zim: &Zim, path: &str) -> Option<[f64; 2]> {
    const LOOK_IN: u8 = 11;
    let rough = listed_place(zim, path)?;
    let name = path.rsplit('/').next().unwrap_or("");
    let count = f64::from(1u32 << LOOK_IN);
    let [x, y] = project(rough[0], rough[1]).map(|v| v * count);
    let mut best: Option<(f64, [f64; 2])> = None;
    for (dx, dy) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (dx, dy))) {
        let (tx, ty) = (x.floor() + f64::from(dx), y.floor() + f64::from(dy));
        if tx < 0.0 || ty < 0.0 || tx >= count || ty >= count {
            continue;
        }
        let Ok(Some(tile)) = tile(zim, TileId { z: LOOK_IN, x: tx as u32, y: ty as u32 }) else { continue };
        for label in tile.labels.iter().filter(|l| l.mark == Mark::Town && l.text.eq_ignore_ascii_case(name)) {
            let at = [tx + f64::from(label.at[0]), ty + f64::from(label.at[1])];
            let distance = (at[0] - x).hypot(at[1] - y);
            if best.is_none_or(|(d, _)| distance < d) {
                best = Some((distance, at));
            }
        }
    }
    Some(best.map_or(rough, |(_, at)| unproject(at.map(|v| v / count))))
}

fn listed_place(zim: &Zim, path: &str) -> Option<[f64; 2]> {
    let page = zim.get(path).ok()??;
    let html = String::from_utf8_lossy(&page.data);
    let number = |name: &str| {
        let rest = &html[html.find(name)? + name.len()..];
        rest[..rest.find(|c: char| !matches!(c, '0'..='9' | '.' | '-'))?].parse::<f64>().ok()
    };
    let (lat, lon) = (number("lat=")?, number("lon=")?);
    (lat.abs() <= 90.0 && lon.abs() <= 180.0).then_some([lat, lon])
}

// ---------------------------------------------------------------------------
// Map projection: the world as a square from 0 to 1, north up

pub fn project(lat: f64, lon: f64) -> [f64; 2] {
    let lat = lat.clamp(-85.05, 85.05).to_radians();
    [(lon + 180.0) / 360.0, (1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / std::f64::consts::PI) / 2.0]
}

pub fn unproject([x, y]: [f64; 2]) -> [f64; 2] {
    let lat = (std::f64::consts::PI * (1.0 - 2.0 * y)).sinh().atan().to_degrees();
    [lat, x * 360.0 - 180.0]
}

/// Metres across the whole square at a given latitude.
pub fn world_width(lat: f64) -> f64 {
    40_075_016.7 * lat.to_radians().cos()
}

// ---------------------------------------------------------------------------
// Protocol buffers

struct Reader<'a>(&'a [u8]);

enum Wire<'a> {
    Int(u64),
    Bytes(&'a [u8]),
    Fixed64([u8; 8]),
    Fixed32([u8; 4]),
}

impl<'a> Reader<'a> {
    fn int(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self.0.split_first()?;
            self.0 = rest;
            value |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Some(value);
            }
        }
        None
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    /// The next field: its number and value.
    fn field(&mut self) -> Option<(u64, Wire<'a>)> {
        let tag = self.int()?;
        let value = match tag & 7 {
            0 => Wire::Int(self.int()?),
            1 => Wire::Fixed64(self.take(8)?.try_into().ok()?),
            2 => {
                let n = usize::try_from(self.int()?).ok()?;
                Wire::Bytes(self.take(n)?)
            }
            5 => Wire::Fixed32(self.take(4)?.try_into().ok()?),
            _ => return None,
        };
        Some((tag >> 3, value))
    }
}

fn signed(n: u64) -> i64 {
    (n >> 1) as i64 ^ -((n & 1) as i64)
}

/// A property, as text or number.
#[derive(Clone)]
enum Property<'a> {
    Text(&'a str),
    Number(f64),
}

fn property(bytes: &[u8]) -> Option<Property<'_>> {
    let mut r = Reader(bytes);
    let (field, value) = r.field()?;
    Some(match (field, value) {
        (1, Wire::Bytes(b)) => Property::Text(std::str::from_utf8(b).ok()?),
        (2, Wire::Fixed32(b)) => Property::Number(f32::from_le_bytes(b).into()),
        (3, Wire::Fixed64(b)) => Property::Number(f64::from_le_bytes(b)),
        (4 | 5 | 7, Wire::Int(n)) => Property::Number(n as i64 as f64),
        (6, Wire::Int(n)) => Property::Number(signed(n) as f64),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Tiles

struct Feature<'a> {
    kind: u64,
    parts: Vec<Vec<[f32; 2]>>,
    properties: HashMap<&'a str, Property<'a>>,
}

impl<'a> Feature<'a> {
    fn text(&self, key: &str) -> &'a str {
        match self.properties.get(key) {
            Some(Property::Text(t)) => t,
            _ => "",
        }
    }
    fn number(&self, key: &str) -> Option<f64> {
        match self.properties.get(key)? {
            Property::Number(n) => Some(*n),
            Property::Text(_) => None,
        }
    }
    /// In Latin letters if there is such a name, since those are what we can draw.
    fn name(&self) -> String {
        let names = [self.text("name:en"), self.text("name_en"), self.text("name"), self.text("name_int")];
        let name = names.into_iter().find(|n| !n.is_empty()).unwrap_or("");
        name.chars().filter(|c| !c.is_control()).take(80).collect()
    }
    fn rank(&self) -> u32 {
        self.number("rank").map_or(50, |r| r.clamp(0.0, 100.0) as u32)
    }
}

/// Turns drawing commands into lists of points.
fn geometry(bytes: &[u8], extent: f32, budget: &mut usize) -> Option<Vec<Vec<[f32; 2]>>> {
    let mut r = Reader(bytes);
    let mut parts: Vec<Vec<[f32; 2]>> = Vec::new();
    let (mut x, mut y) = (0i64, 0i64);
    while !r.0.is_empty() {
        let command = r.int()?;
        match command & 7 {
            id @ (1 | 2) => {
                for _ in 0..command >> 3 {
                    x = x.checked_add(signed(r.int()?))?;
                    y = y.checked_add(signed(r.int()?))?;
                    *budget = budget.checked_sub(1)?;
                    let point = [x as f32 / extent, y as f32 / extent];
                    if id == 1 {
                        parts.push(vec![point]);
                    } else {
                        parts.last_mut()?.push(point);
                    }
                }
            }
            7 => {}
            _ => return None,
        }
    }
    Some(parts)
}

fn decode(bytes: &[u8]) -> Option<Tile> {
    let mut tile = Tile::default();
    let mut budget = MAX_POINTS;
    let mut r = Reader(bytes);
    while !r.0.is_empty() {
        if let (3, Wire::Bytes(layer)) = r.field()? {
            decode_layer(layer, &mut tile, &mut budget)?;
        }
    }
    tile.areas.sort_by_key(|a| a.0);
    tile.lines.sort_by_key(|l| l.0);
    tile.labels.sort_by_key(|l| l.rank);
    tile.labels.truncate(MAX_LABELS);
    Some(tile)
}

fn decode_layer(bytes: &[u8], tile: &mut Tile, budget: &mut usize) -> Option<()> {
    let mut name = "";
    let mut extent = 4096.0;
    let (mut keys, mut values, mut features) = (Vec::new(), Vec::new(), Vec::new());
    let mut r = Reader(bytes);
    while !r.0.is_empty() {
        match r.field()? {
            (1, Wire::Bytes(b)) => name = std::str::from_utf8(b).ok()?,
            (2, Wire::Bytes(b)) => features.push(b),
            (3, Wire::Bytes(b)) => keys.push(std::str::from_utf8(b).ok()?),
            (4, Wire::Bytes(b)) => values.push(property(b)),
            (5, Wire::Int(n)) if n > 0 => extent = n as f32,
            _ => {}
        }
    }
    if matches!(name, "housenumber" | "aeroway") {
        return Some(());
    }
    for bytes in features {
        let mut f = Feature { kind: 0, parts: Vec::new(), properties: HashMap::new() };
        let mut r = Reader(bytes);
        while !r.0.is_empty() {
            match r.field()? {
                (2, Wire::Bytes(b)) => {
                    let mut tags = Reader(b);
                    while !tags.0.is_empty() {
                        let (k, v) = (tags.int()? as usize, tags.int()? as usize);
                        if let (Some(k), Some(Some(v))) = (keys.get(k), values.get(v)) {
                            f.properties.insert(k, v.clone());
                        }
                    }
                }
                (3, Wire::Int(n)) => f.kind = n,
                (4, Wire::Bytes(b)) => f.parts = geometry(b, extent, budget)?,
                _ => {}
            }
        }
        add_feature(name, f, tile);
    }
    Some(())
}

fn area_of(layer: &str, f: &Feature) -> Option<Area> {
    let class = f.text("class");
    Some(match layer {
        "water" => Area::Water,
        "park" => Area::Park,
        "building" => Area::Building,
        "landcover" => match class {
            "wood" => Area::Wood,
            "grass" | "wetland" => Area::Grass,
            "farmland" => Area::Farmland,
            "sand" => Area::Sand,
            "rock" => Area::Rock,
            "ice" => Area::Ice,
            _ => return None,
        },
        "landuse" => match class {
            "residential" | "suburb" | "neighbourhood" | "quarter" => Area::Residential,
            "industrial" | "commercial" | "retail" | "railway" => Area::Industrial,
            "hospital" => Area::Hospital,
            _ => return None,
        },
        _ => return None,
    })
}

fn line_of(layer: &str, f: &Feature) -> Option<Line> {
    Some(match layer {
        "waterway" => Line::River,
        "boundary" => {
            let level = f.number("admin_level")?;
            if level > 4.0 || f.number("maritime") == Some(1.0) {
                return None;
            }
            Line::Border
        }
        "transportation" => match f.text("class") {
            "motorway" | "trunk" => Line::Motorway,
            "primary" => Line::Primary,
            "secondary" | "tertiary" => Line::Secondary,
            "minor" | "service" | "busway" => Line::Street,
            "track" => Line::Track,
            "path" | "pedestrian" => Line::Path,
            "rail" | "transit" => Line::Rail,
            _ => return None,
        },
        _ => return None,
    })
}

fn mark_of(layer: &str, f: &Feature) -> Option<Mark> {
    let (class, subclass) = (f.text("class"), f.text("subclass"));
    Some(match layer {
        "place" => Mark::Town,
        "water_name" => Mark::Water,
        "mountain_peak" => Mark::Peak,
        "transportation_name" => Mark::Road,
        "aerodrome_label" => Mark::Other,
        "poi" => match (class, subclass) {
            ("hospital" | "pharmacy" | "doctors" | "clinic" | "dentist" | "veterinary", _) => Mark::Medical,
            (_, "hospital" | "pharmacy" | "clinic" | "doctors" | "defibrillator") => Mark::Medical,
            ("police" | "fire_station" | "town_hall" | "embassy", _) => Mark::Safety,
            (_, "police" | "fire_station" | "ranger_station" | "shelter" | "alpine_hut" | "embassy") => Mark::Safety,
            ("fuel" | "grocery" | "drinking_water", _) => Mark::Supplies,
            (_, "drinking_water" | "supermarket" | "convenience" | "water_well" | "spring" | "fuel") => Mark::Supplies,
            _ => Mark::Other,
        },
        _ => return None,
    })
}

fn add_feature(layer: &str, f: Feature, tile: &mut Tile) {
    match f.kind {
        3 => {
            if let Some(area) = area_of(layer, &f) {
                for (points, triangles) in triangulate(&f.parts) {
                    tile.areas.push((area, points, triangles));
                }
            }
        }
        2 => {
            if let Some(line) = line_of(layer, &f) {
                tile.lines.extend(f.parts.iter().filter(|p| p.len() > 1).map(|p| (line, p.clone())));
            }
        }
        _ => {}
    }
    let Some(mark) = mark_of(layer, &f) else { return };
    let mut text = f.name();
    if mark == Mark::Peak
        && let Some(height) = f.number("ele")
    {
        text = format!("{text} {height:.0} m").trim().to_owned();
    }
    // An unnamed tap or first-aid post is still worth showing.
    if text.is_empty() && matches!(mark, Mark::Medical | Mark::Safety | Mark::Supplies) {
        let kind = if f.text("subclass").is_empty() { f.text("class") } else { f.text("subclass") };
        text = kind.replace('_', " ");
    }
    // Roads are labelled at their middle.
    let at = f.parts.iter().max_by_key(|p| p.len()).and_then(|p| p.get(p.len() / 2));
    if let Some(at) = at.filter(|_| !text.is_empty()) {
        let base = match (mark, f.text("class")) {
            (Mark::Town, "continent" | "country" | "state" | "city") => 0,
            (Mark::Town, "town") => 10,
            (Mark::Town, _) => 30,
            (Mark::Medical, _) => 15,
            (Mark::Safety | Mark::Supplies, _) => 25,
            (Mark::Water | Mark::Peak, _) => 40,
            (Mark::Road, _) => 60,
            (Mark::Other, _) => 80,
        };
        tile.labels.push(Label { at: *at, text, mark, rank: base + f.rank() / 4 });
    }
}

/// Splits rings into polygons (an outer ring and its holes) and those into triangles.
fn triangulate(rings: &[Vec<[f32; 2]>]) -> Vec<(Vec<[f32; 2]>, Vec<u32>)> {
    let signed_area = |r: &[[f32; 2]]| -> f32 {
        r.iter().zip(r.iter().cycle().skip(1)).map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum()
    };
    let mut out = Vec::new();
    let mut points: Vec<[f32; 2]> = Vec::new();
    let mut holes: Vec<u32> = Vec::new();
    let mut finish = |points: &mut Vec<[f32; 2]>, holes: &mut Vec<u32>| {
        if points.len() >= 3 {
            let mut triangles: Vec<u32> = Vec::new();
            earcut::Earcut::new().earcut(points.iter().copied(), holes, &mut triangles);
            if !triangles.is_empty() {
                out.push((std::mem::take(points), triangles));
            }
        }
        points.clear();
        holes.clear();
    };
    for ring in rings.iter().filter(|r| r.len() >= 3) {
        // The direction of a ring says whether it is an outline or a hole.
        if signed_area(ring) >= 0.0 {
            finish(&mut points, &mut holes);
        } else if points.is_empty() {
            continue;
        } else {
            holes.push(points.len() as u32);
        }
        points.extend_from_slice(ring);
    }
    finish(&mut points, &mut holes);
    out
}

/// The contents page of guides that are collections of documents. Their own page needs a
/// browser with JavaScript, but the list it shows is easy to read.
pub fn document_list(zim: &Zim) -> Option<Vec<article::Block>> {
    let page = zim.get("C/database.js").ok()??;
    let list = parse_documents(&String::from_utf8_lossy(&page.data));
    if list.is_empty() {
        return None;
    }
    let span = |text: &str| article::Span { text: text.into(), ..Default::default() };
    let title = zim.metadata("Title").unwrap_or_else(|| "Contents".into());
    let mut blocks = vec![article::Block::Heading { level: 1, text: title, id: String::new() }];
    for document in list {
        let mut spans = Vec::new();
        for (i, file) in document.files.iter().enumerate() {
            let text = if i == 0 { document.title.clone() } else { format!(" (part {})", i + 1) };
            let link = format!("files/{}", file.replace('%', "%25").replace('#', "%23").replace('?', "%3F"));
            spans.push(article::Span { link: Some(link), bold: true, ..span(&text) });
        }
        if !document.about.is_empty() {
            spans.push(span(&format!("\n{}", document.about)));
        }
        blocks.push(article::Block::Paragraph { spans, indent: 0, marker: String::new() });
    }
    Some(blocks)
}

#[derive(Default, Debug, PartialEq)]
struct Document {
    title: String,
    about: String,
    files: Vec<String>,
}

/// Reads lines like `{'ti': 'Name', 'dsc': 'About', 'fp': ['a.pdf']}`: neither JSON nor
/// quite JavaScript, with either kind of quote.
fn parse_documents(text: &str) -> Vec<Document> {
    let mut out = Vec::new();
    for line in text.lines().filter(|l| l.trim_start().starts_with('{')) {
        let mut strings = Vec::new();
        let mut chars = line.chars();
        while let Some(quote) = chars.by_ref().find(|c| matches!(c, '\'' | '"')) {
            let mut s = String::new();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => s.extend(chars.next().map(|c| if c == 'n' { ' ' } else { c })),
                    c if c == quote => break,
                    c => s.push(c),
                }
            }
            strings.push(s);
        }
        let mut document = Document::default();
        let mut i = 0;
        while i + 1 < strings.len() {
            let value = strings[i + 1].trim().to_owned();
            match strings[i].as_str() {
                "ti" => document.title = value,
                "dsc" => document.about = value,
                "fp" => {
                    document.files = strings[i + 1..].iter().take_while(|s| s.contains('.')).cloned().collect();
                    break;
                }
                _ => {}
            }
            i += 2;
        }
        if !document.files.is_empty() {
            if document.title.is_empty() {
                document.title = document.files[0].clone();
            }
            out.push(document);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_round_trip() {
        for (lat, lon) in [(0.0, 0.0), (42.5, 1.5), (-33.9, 151.2), (71.0, -156.8)] {
            let [a, b] = unproject(project(lat, lon));
            assert!((a - lat).abs() < 1e-9 && (b - lon).abs() < 1e-9);
        }
        assert_eq!(project(0.0, 0.0), [0.5, 0.5]);
    }

    #[test]
    fn triangles_leave_holes_open() {
        let square = |a: f32, b: f32| vec![[a, a], [b, a], [b, b], [a, b]];
        let mut hole = square(0.25, 0.75);
        hole.reverse();
        let shapes = triangulate(&[square(0.0, 1.0), hole, square(2.0, 3.0)]);
        assert_eq!(shapes.len(), 2);
        let (points, triangles) = &shapes[0];
        let area: f32 = triangles
            .chunks(3)
            .map(|t| {
                let [a, b, c] = [0, 1, 2].map(|i| points[t[i] as usize]);
                ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() / 2.0
            })
            .sum();
        assert!((area - 0.75).abs() < 1e-5, "{area}");
    }

    #[test]
    fn documents() {
        let text = "var DATABASE = [\n{'_id': '0', 'ti': \"Dad's knots\", 'dsc': 'It\\'s good', 'aut': 'X', 'fp': ['a (1).pdf', 'b.pdf']},\n{'ti': 'None', 'fp': []},\n];";
        let list = parse_documents(text);
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].title.as_str(), list[0].about.as_str()), ("Dad's knots", "It's good"));
        assert_eq!(list[0].files, ["a (1).pdf", "b.pdf"]);
    }

    #[test]
    fn garbage_is_refused() {
        assert!(decode(&[0x1a, 0xff, 0xff, 0xff, 0xff, 0x0f]).is_none());
        assert!(decode(&[0xff; 40]).is_none());
        assert!(decode(&[]).is_some_and(|t| t.areas.is_empty()));
    }
}
