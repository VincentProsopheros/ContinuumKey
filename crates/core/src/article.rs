//! Turns article HTML into a simple list of blocks that the app draws itself.
//!
//! No browser engine is involved, so nothing in an archive can run scripts, reach the
//! network, or leave traces in the host computer's browser.

use scraper::{ElementRef, Html, Node};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub small: bool,
    pub mono: bool,
    pub link: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    pub spans: Vec<Span>,
    pub header: bool,
    pub colspan: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading { level: u8, text: String, id: String },
    Paragraph { spans: Vec<Span>, indent: usize, marker: String },
    Preformatted(String),
    Image { src: String, caption: String, link: Option<String>, width: f32, height: f32 },
    Table(Vec<Vec<Cell>>),
}

/// Deeper nesting than this is an attack, not an article.
const MAX_DEPTH: usize = 150;
const MAX_BLOCKS: usize = 20_000;
const MAX_CELLS: usize = 20_000;

const SKIP: &[&str] = &[
    "script", "style", "noscript", "template", "head", "link", "meta", "audio", "video", "iframe", "object", "form",
    "button", "input", "svg",
];
const SKIP_CLASSES: &[&str] = &[
    "mw-editsection",
    "navbox",
    "noprint",
    "metadata",
    "mw-empty-elt",
    "sistersitebox",
    "navbar",
    "toc",
    "mw-ref-linkback",
    "mw-cite-backlink",
    "catlinks",
    "mbox-small",
];
const BLOCKS: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "main",
    "header",
    "footer",
    "details",
    "summary",
    "figure",
    "figcaption",
    "blockquote",
    "center",
    "address",
    "nav",
    "aside",
    "ul",
    "ol",
    "dl",
    "li",
    "dd",
    "dt",
    "hr",
    "body",
];

pub fn parse(html: &str) -> Vec<Block> {
    let doc = Html::parse_document(html);
    let mut b = Builder::default();
    b.element(doc.root_element(), 0, &Span::default());
    b.flush();
    b.blocks
}

/// The words of an article, a line per block.
pub fn plain_text(blocks: &[Block]) -> String {
    let mut out = String::new();
    for block in blocks {
        match block {
            Block::Heading { text, .. } | Block::Preformatted(text) => out.push_str(text),
            Block::Paragraph { spans, marker, .. } => {
                if !marker.is_empty() {
                    out.push_str(marker);
                    out.push(' ');
                }
                spans.iter().for_each(|s| out.push_str(&s.text));
            }
            Block::Image { caption, .. } => out.push_str(caption),
            Block::Table(rows) => {
                for cell in rows.iter().flatten().filter(|c| !c.spans.is_empty()) {
                    cell.spans.iter().for_each(|s| out.push_str(&s.text));
                    out.push('\t');
                }
            }
        }
        out.push('\n');
    }
    out
}

#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    line: Vec<Span>,
    indent: usize,
    marker: String,
    /// `None` for a bulleted list, otherwise the next number.
    lists: Vec<Option<usize>>,
    /// Captions belong to the picture before them.
    in_figure: bool,
    cells: usize,
}

impl Builder {
    fn push_text(&mut self, text: &str, style: &Span) {
        let mut out = String::with_capacity(text.len());
        let mut space = self.line.last().is_none_or(|s| s.text.ends_with([' ', '\n']));
        for c in text.chars() {
            // Non-breaking spaces are kept: they are deliberate.
            if matches!(c, ' ' | '\n' | '\t' | '\r') {
                if !space {
                    out.push(' ');
                }
                space = true;
            } else if !matches!(c, '\u{200b}' | '\u{feff}' | '\u{2060}') {
                out.push(c);
                space = false;
            }
        }
        self.push_raw(out, style);
    }

    fn push_raw(&mut self, text: String, style: &Span) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.line.last_mut()
            && (last.bold, last.italic, last.small, last.mono) == (style.bold, style.italic, style.small, style.mono)
            && last.link == style.link
        {
            last.text.push_str(&text);
        } else {
            self.line.push(Span { text, ..style.clone() });
        }
    }

    fn take_line(&mut self) -> Vec<Span> {
        let mut line = std::mem::take(&mut self.line);
        while let Some(last) = line.last_mut() {
            last.text.truncate(last.text.trim_end_matches([' ', '\n']).len());
            if !last.text.is_empty() {
                break;
            }
            line.pop();
        }
        line
    }

    fn take_plain_line(&mut self) -> String {
        self.take_line().into_iter().map(|s| s.text).collect()
    }

    fn flush(&mut self) {
        let spans = self.take_line();
        if !spans.is_empty() {
            let marker = std::mem::take(&mut self.marker);
            self.add(Block::Paragraph { spans, indent: self.indent, marker });
        }
    }

    fn add(&mut self, block: Block) {
        if self.blocks.len() < MAX_BLOCKS {
            self.blocks.push(block);
        }
    }

    fn children(&mut self, e: ElementRef, depth: usize, style: &Span) {
        for child in e.children() {
            if let Node::Text(t) = child.value() {
                self.push_text(t, style);
            } else if let Some(e) = ElementRef::wrap(child) {
                self.element(e, depth + 1, style);
            }
        }
    }

    fn element(&mut self, e: ElementRef, depth: usize, style: &Span) {
        let el = e.value();
        let name = el.name();
        if depth > MAX_DEPTH || SKIP.contains(&name) || el.classes().any(|c| SKIP_CLASSES.contains(&c)) {
            return;
        }
        if el.attr("style").is_some_and(|s| s.replace(' ', "").contains("display:none")) {
            return;
        }
        let mut style = style.clone();
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush();
                // Older archives put the anchor on a span inside the heading.
                let own = el.attr("id");
                let id = own.or_else(|| e.child_elements().find_map(|d| d.value().attr("id")));
                self.children(e, depth, &Span::default());
                let text = self.take_plain_line();
                if !text.trim().is_empty() {
                    let level = name.as_bytes()[1] - b'0';
                    self.add(Block::Heading { level, text: text.trim().into(), id: id.unwrap_or_default().into() });
                }
                return;
            }
            "br" => return self.push_raw("\n".into(), &style),
            "img" => return self.image(e, &style),
            "math" => {
                // Normally accompanied by a fallback picture, whose alt text we use.
                let has_picture = e
                    .ancestors()
                    .take(3)
                    .filter_map(ElementRef::wrap)
                    .any(|a| a.child_elements().any(|d| d.value().name() == "img"));
                if !has_picture && let Some(tex) = el.attr("alttext") {
                    style.italic = true;
                    self.push_text(tidy_math(tex), &style);
                }
                return;
            }
            "table" => return self.table(e, depth),
            "pre" => {
                self.flush();
                let text: String = e.text().collect();
                self.add(Block::Preformatted(text.trim_end().into()));
                return;
            }
            "b" | "strong" | "th" => style.bold = true,
            "i" | "em" | "cite" | "var" => style.italic = true,
            "small" | "sub" | "sup" => style.small = true,
            "code" | "kbd" | "tt" | "samp" => style.mono = true,
            "a" => style.link = el.attr("href").map(str::to_owned).filter(|h| !h.is_empty()),
            _ => {}
        }
        if !BLOCKS.contains(&name) {
            return self.children(e, depth, &style);
        }

        self.flush();
        match name {
            "ul" | "ol" => {
                self.lists.push((name == "ol").then_some(1));
                self.children(e, depth, &style);
                self.flush();
                self.lists.pop();
            }
            "li" => {
                self.marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        *n += 1;
                        format!("{}.", *n - 1)
                    }
                    _ => "•".into(),
                };
                self.indented(e, depth, &style);
                self.marker.clear();
            }
            "dd" | "blockquote" => self.indented(e, depth, &style),
            "dt" => {
                style.bold = true;
                self.children(e, depth, &style);
                self.flush();
            }
            "figure" => {
                let outer = std::mem::replace(&mut self.in_figure, true);
                self.children(e, depth, &style);
                self.flush();
                self.in_figure = outer;
            }
            "figcaption" => {
                self.children(e, depth, &style);
                let text = self.take_plain_line();
                match self.blocks.last_mut() {
                    Some(Block::Image { caption, .. }) if self.in_figure => *caption = text,
                    _ => self.push_raw(text, &Span { italic: true, ..Span::default() }),
                }
                self.flush();
            }
            _ => {
                self.children(e, depth, &style);
                self.flush();
            }
        }
    }

    fn indented(&mut self, e: ElementRef, depth: usize, style: &Span) {
        self.indent += 1;
        self.children(e, depth, style);
        self.flush();
        self.indent -= 1;
    }

    fn image(&mut self, e: ElementRef, style: &Span) {
        let el = e.value();
        let alt = el.attr("alt").unwrap_or("").trim();
        if el.classes().any(|c| c.starts_with("mwe-math")) {
            let style = Span { italic: true, ..style.clone() };
            return self.push_text(tidy_math(alt), &style);
        }
        let size = |name| el.attr(name).and_then(|v| v.trim_end_matches("px").parse::<f32>().ok()).unwrap_or(0.0);
        let (width, height) = (size("width"), size("height"));
        // Flags, icons and spacers would only break up the text.
        if (width > 0.0 && width < 60.0) || (height > 0.0 && height < 40.0) {
            return;
        }
        let Some(src) = el.attr("src").filter(|s| !s.is_empty() && !s.starts_with("data:")) else { return };
        self.flush();
        self.add(Block::Image { src: src.into(), caption: alt.into(), link: style.link.clone(), width, height });
    }

    fn table(&mut self, table: ElementRef, depth: usize) {
        self.flush();
        let mut rows: Vec<Vec<Cell>> = Vec::new();
        // Columns still occupied by a cell from an earlier row, and for how many rows.
        let mut held: Vec<usize> = Vec::new();
        let mut pictures = Vec::new();
        for tr in own_rows(table) {
            let mut row: Vec<Cell> = Vec::new();
            let mut column = 0;
            let fill = |column: &mut usize, held: &mut [usize], row: &mut Vec<Cell>| {
                while held.get(*column).is_some_and(|n| *n > 0) {
                    held[*column] -= 1;
                    row.push(Cell { colspan: 1, ..Cell::default() });
                    *column += 1;
                }
            };
            for td in tr.child_elements().filter(|c| matches!(c.value().name(), "td" | "th")) {
                fill(&mut column, &mut held, &mut row);
                self.cells += 1;
                if self.cells > MAX_CELLS {
                    break;
                }
                let number =
                    |name| td.value().attr(name).and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).clamp(1, 60);
                let (colspan, rowspan) = (number("colspan"), number("rowspan"));
                let mut inner = Builder { cells: self.cells, ..Self::default() };
                inner.element(td, depth + 1, &Span::default());
                inner.flush();
                self.cells = inner.cells;
                let mut spans: Vec<Span> = Vec::new();
                for block in inner.blocks {
                    if matches!(block, Block::Image { .. }) {
                        pictures.push(block);
                        continue;
                    }
                    if let Some(last) = spans.last_mut() {
                        last.text.push('\n');
                    }
                    flatten(block, &mut spans);
                }
                row.push(Cell { spans, header: td.value().name() == "th", colspan });
                if held.len() < column + colspan {
                    held.resize(column + colspan, 0);
                }
                held[column..column + colspan].fill(rowspan - 1);
                column += colspan;
            }
            fill(&mut column, &mut held, &mut row);
            if row.iter().any(|c| !c.spans.is_empty()) {
                rows.push(row);
            }
        }
        for picture in pictures {
            self.add(picture);
        }
        if !rows.is_empty() {
            self.add(Block::Table(rows));
        }
    }
}

/// The rows of this table, not of tables nested inside it.
fn own_rows(table: ElementRef<'_>) -> Vec<ElementRef<'_>> {
    let mut rows = Vec::new();
    for child in table.child_elements() {
        match child.value().name() {
            "tr" => rows.push(child),
            "thead" | "tbody" | "tfoot" => {
                rows.extend(child.child_elements().filter(|c| c.value().name() == "tr"));
            }
            _ => {}
        }
    }
    rows
}

fn flatten(block: Block, out: &mut Vec<Span>) {
    let plain = |text| Span { text, ..Span::default() };
    match block {
        Block::Paragraph { spans, marker, .. } => {
            if !marker.is_empty() {
                out.push(plain(format!("{marker} ")));
            }
            out.extend(spans);
        }
        Block::Heading { text, .. } => out.push(Span { bold: true, ..plain(text) }),
        Block::Preformatted(text) => out.push(Span { mono: true, ..plain(text) }),
        Block::Table(rows) => {
            for (i, row) in rows.into_iter().enumerate() {
                if i > 0 {
                    out.push(plain("\n".into()));
                }
                for cell in row.into_iter().filter(|c| !c.spans.is_empty()) {
                    out.extend(cell.spans);
                    out.push(plain("  ".into()));
                }
            }
        }
        Block::Image { .. } => {}
    }
}

/// `{\displaystyle x^{2}}` becomes `x^{2}`.
fn tidy_math(tex: &str) -> &str {
    let tex = tex.trim();
    let inner = tex.strip_prefix('{').and_then(|t| t.strip_suffix('}')).unwrap_or(tex).trim();
    match inner.strip_prefix("\\displaystyle").or_else(|| inner.strip_prefix("\\textstyle")) {
        Some(rest) => rest.trim(),
        None => tex,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(spans: &[Span]) -> String {
        spans.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn basic_article() {
        let blocks = parse(
            "<html><head><title>x</title></head><body><h1 id='t'>Water</h1><script>evil()</script>\
             <p>Boil  <b>all</b>\n <a href='Tap_water'>tap water</a>.<sup>2</sup></p>\
             <ol><li>One<ul><li>Nested</li></ul></li><li>Two</li></ol>\
             <figure><a href='x'><img src='../I/a.webp' width='220' height='100'></a>\
             <figcaption>A <i>glass</i></figcaption></figure>\
             <span class='mwe-math-element'><math alttext='x'></math>\
             <img class='mwe-math-fallback-image-inline' alt='{\\displaystyle x^{2}}' src='m.svg'></span></body></html>",
        );
        assert_eq!(blocks[0], Block::Heading { level: 1, text: "Water".into(), id: "t".into() });
        let Block::Paragraph { spans, .. } = &blocks[1] else { panic!("{blocks:?}") };
        assert_eq!(text(spans), "Boil all tap water.2");
        assert_eq!(spans.iter().find_map(|s| s.link.clone()).as_deref(), Some("Tap_water"));
        let list: Vec<_> = blocks[2..5]
            .iter()
            .map(|b| match b {
                Block::Paragraph { spans, indent, marker } => (marker.as_str(), *indent, text(spans)),
                b => panic!("{b:?}"),
            })
            .collect();
        assert_eq!(list, [("1.", 1, "One".into()), ("•", 2, "Nested".into()), ("2.", 1, "Two".into())]);
        assert!(matches!(&blocks[5], Block::Image { caption, .. } if caption == "A glass"));
        assert!(matches!(&blocks[6], Block::Paragraph { spans, .. } if text(spans) == "x^{2}"), "{blocks:?}");
        assert_eq!(blocks.len(), 7);
    }

    #[test]
    fn table_spans_keep_columns_aligned() {
        let blocks = parse(
            "<table><tr><th rowspan=2>A</th><td>1</td></tr><tr><td>2</td></tr>\
             <tr><td colspan=2>wide</td></tr></table>",
        );
        let [Block::Table(rows)] = &blocks[..] else { panic!("{blocks:?}") };
        let widths: Vec<usize> = rows.iter().map(|r| r.iter().map(|c| c.colspan).sum()).collect();
        assert_eq!(widths, [2, 2, 2]);
        assert_eq!(text(&rows[1][1].spans), "2");
    }

    #[test]
    fn hostile_nesting_is_survivable() {
        parse(&"<div><b>".repeat(5_000));
        parse(&"<table><tr><td>".repeat(2_000));
    }
}
