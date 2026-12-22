//! Reads offline encyclopedia articles.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ck_core::Progress;
use ck_core::article::{self, Block, Cell, Span};
use ck_core::fulltext::{FullText, snippet};
use ck_core::zim::{Hit, Zim, resolve_link};
use ck_ui::{Task, bold, color, error, finished, italic, muted};
use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::text_selection::LabelSelectionState;
use eframe::egui::{
    self, Align, Button, Color32, ColorImage, ComboBox, CursorIcon, FontFamily, FontId, Galley, Key, Pos2, Rect,
    ScrollArea, Sense, Stroke, StrokeKind, TextEdit, TextureHandle, TextureOptions, Ui, pos2, vec2,
};

use crate::viewer::{Viewer, decode_picture};

const TEXT_SIZE: f32 = 16.0;
const MAX_ROWS: usize = 300;

/// What a link leads to.
enum Loaded {
    Page(Page),
    Document { name: String, data: Vec<u8> },
}

/// An article found by what it says.
struct Found {
    path: String,
    title: String,
    snippet: String,
}

/// How many articles to look through for a passage to show.
const DEEP_RESULTS: usize = 20;

struct Page {
    path: String,
    title: String,
    blocks: Vec<Block>,
    anchor: Option<String>,
}

enum Picture {
    Loading(Option<Task<ColorImage>>),
    Ready(TextureHandle),
    Failed,
}

#[derive(Clone)]
struct Place {
    path: String,
    anchor: Option<String>,
}

pub struct Reader {
    zim: Arc<Zim>,
    name: String,
    query: String,
    /// The query that `hits` belong to.
    searched: String,
    hits: Vec<Hit>,
    search: Option<Task<Vec<Hit>>>,
    /// Searching inside articles takes longer, so it waits for a pause in typing.
    edited: Instant,
    deep_searched: String,
    found: Vec<Found>,
    deep: Option<Task<Vec<Found>>>,
    has_index: bool,
    is_wikipedia: bool,

    find: String,
    /// Blocks containing `find`, once per occurrence.
    matches: Vec<usize>,
    current_match: usize,

    page: Option<Page>,
    document: Option<Viewer>,
    loading: Option<Task<Loaded>>,
    history: Vec<Place>,
    position: usize,
    pictures: HashMap<String, Picture>,
    /// Height of each block when last drawn, to skip those out of sight.
    heights: Vec<f32>,
    width: f32,
    scroll_to: Option<usize>,
    to_top: bool,
    error: String,
}

impl Reader {
    pub fn open(ctx: &egui::Context, path: &Path) -> Result<Self, String> {
        let zim = Arc::new(Zim::open(path).map_err(|e| e.to_string())?);
        ck_ui::add_system_fonts(ctx);
        let mut reader = Self {
            name: zim.metadata("Title").unwrap_or_else(|| "Encyclopedia".into()),
            has_index: FullText::open(&zim).is_some(),
            is_wikipedia: zim.metadata("Name").is_some_and(|n| n.starts_with("wikipedia")),
            zim,
            query: String::new(),
            edited: Instant::now(),
            deep_searched: String::new(),
            found: Vec::new(),
            deep: None,
            find: String::new(),
            matches: Vec::new(),
            current_match: 0,
            document: None,
            searched: String::new(),
            hits: Vec::new(),
            search: None,
            page: None,
            loading: None,
            history: Vec::new(),
            position: 0,
            pictures: HashMap::new(),
            heights: Vec::new(),
            width: 0.0,
            scroll_to: None,
            to_top: false,
            error: String::new(),
        };
        reader.go_main(ctx);
        Ok(reader)
    }

    fn go_main(&mut self, ctx: &egui::Context) {
        self.visit(ctx, Place { path: String::new(), anchor: None });
    }

    fn visit(&mut self, ctx: &egui::Context, place: Place) {
        self.history.truncate(self.position + 1);
        self.history.push(place);
        self.position = self.history.len() - 1;
        self.load(ctx);
    }

    fn load(&mut self, ctx: &egui::Context) {
        let Place { path, anchor } = self.history[self.position].clone();
        self.query.clear();
        self.hits.clear();
        self.found.clear();
        self.deep_searched.clear();
        self.error.clear();
        let zim = self.zim.clone();
        self.loading = Some(Task::spawn(ctx, move |_: &Progress| {
            if path.is_empty()
                && let Some(blocks) = ck_core::map::document_list(&zim)
            {
                let title = "Contents".to_owned();
                return Ok(Loaded::Page(Page { path: "C/home".into(), title, blocks, anchor }));
            }
            let page = if path.is_empty() { zim.main_page() } else { zim.get(&path) };
            let page = page.map_err(|e| e.to_string())?;
            let page = page.ok_or("That page isn't included in this edition.")?;
            if page.mime == "application/pdf" {
                let name = page.path.rsplit('/').next().unwrap_or_default().to_owned();
                return Ok(Loaded::Document { name, data: page.data });
            }
            if !page.mime.starts_with("text/html") {
                return Err("That link leads to a file, not an article.".into());
            }
            let blocks = article::parse(&String::from_utf8_lossy(&page.data));
            Ok(Loaded::Page(Page { path: page.path, title: page.title, blocks, anchor }))
        }));
    }

    fn follow(&mut self, ctx: &egui::Context, href: &str) {
        let Some(page) = &self.page else { return };
        match resolve_link(&page.path, href) {
            None => self.error = format!("That link leads to the live web: {href}"),
            Some((path, Some(anchor))) if path == page.path => self.scroll_to = page.find(&anchor),
            Some((path, anchor)) => self.visit(ctx, Place { path, anchor }),
        }
    }

    fn update(&mut self, ctx: &egui::Context) {
        match finished(&mut self.loading) {
            Some(Ok(Loaded::Document { name, data })) => {
                self.document = Some(Viewer::from_bytes(ctx, name, data));
                // It opens on top of the page it was linked from.
                if self.history.len() > 1 {
                    self.history.truncate(self.position);
                    self.position -= 1;
                }
            }
            Some(Ok(Loaded::Page(page))) => {
                self.find.clear();
                self.matches.clear();
                self.pictures.clear();
                self.heights = vec![0.0; page.blocks.len()];
                self.scroll_to = page.anchor.as_ref().and_then(|a| page.find(a));
                self.to_top = self.scroll_to.is_none();
                self.page = Some(page);
            }
            Some(Err(e)) => {
                self.error = e;
                // Don't leave a dead end in the history.
                if self.history.len() > 1 && self.position == self.history.len() - 1 {
                    self.history.pop();
                    self.position -= 1;
                }
            }
            None => {}
        }
        if let Some(Ok(hits)) = finished(&mut self.search) {
            self.hits = hits;
        }
        if self.search.is_none() && self.query != self.searched {
            self.searched = self.query.clone();
            let (zim, query) = (self.zim.clone(), self.query.clone());
            self.search = Some(Task::spawn(ctx, move |_: &Progress| zim.search(&query, 40).map_err(|e| e.to_string())));
        }
        if let Some(Ok(found)) = finished(&mut self.deep) {
            self.found = found;
        }
        if self.deep.is_none() && self.query != self.deep_searched {
            let pause = Duration::from_millis(350);
            if self.edited.elapsed() < pause {
                ctx.request_repaint_after(pause);
            } else {
                self.deep_searched = self.query.clone();
                let (zim, query) = (self.zim.clone(), self.query.clone());
                self.deep = Some(Task::spawn(ctx, move |_: &Progress| Ok(search_inside(&zim, &query))));
            }
        }
        for picture in self.pictures.values_mut() {
            if let Picture::Loading(task) = picture {
                match finished(task) {
                    Some(Ok(image)) => {
                        *picture = Picture::Ready(ctx.load_texture("picture", image, TextureOptions::LINEAR));
                    }
                    Some(Err(_)) => *picture = Picture::Failed,
                    None => {}
                }
            }
        }
    }

    /// Returns true when the user is done reading.
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        self.update(ui.ctx());
        let ctx = ui.ctx().clone();
        if let Some(document) = &mut self.document {
            if document.show(ui) {
                self.document = None;
            }
            return false;
        }
        let mut close = false;
        ui.horizontal(|ui| {
            close = ui.button("Close").clicked();
            let (back, forward) = (self.position > 0, self.position + 1 < self.history.len());
            if ui.add_enabled(back, Button::new("Back")).clicked() {
                self.position -= 1;
                self.load(&ctx);
            }
            if ui.add_enabled(forward, Button::new("Forward")).clicked() {
                self.position += 1;
                self.load(&ctx);
            }
            if ui.button("Main page").clicked() {
                self.go_main(&ctx);
            }
            if ui.button("Random").clicked()
                && let Ok(Some(hit)) = self.zim.random()
            {
                self.visit(&ctx, Place { path: hit.path, anchor: None });
            }
            let label = format!("Search {}", self.name);
            let r = ui.add(TextEdit::singleline(&mut self.query).hint_text(&label).desired_width(f32::INFINITY));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, &label));
            if r.changed() {
                self.edited = Instant::now();
            }
            if r.lost_focus()
                && ui.input(|i| i.key_pressed(Key::Enter))
                && self.searched == self.query
                && let Some(path) = self.hits.first().map(|h| &h.path).or(self.found.first().map(|f| &f.path)).cloned()
            {
                self.visit(&ctx, Place { path, anchor: None });
            }
        });
        error(ui, &self.error);

        if !self.query.trim().is_empty() {
            self.results(ui);
        } else if self.loading.is_some() && self.page.is_none() {
            ui.spinner();
        } else if let Some(page) = self.page.take() {
            let clicked = self.article(ui, &page);
            self.page = Some(page);
            if let Some(href) = clicked {
                self.follow(&ctx, &href);
            }
        }
        close
    }

    fn results(&mut self, ui: &mut Ui) {
        let searching = self.search.is_some() || self.deep.is_some() || self.query != self.deep_searched;
        let mut open = None;
        ScrollArea::vertical().id_salt("results").auto_shrink(false).show(ui, |ui| {
            if !self.hits.is_empty() {
                ui.label(ck_ui::caption("Titles"));
            }
            ui.with_layout(egui::Layout::top_down_justified(Align::Min), |ui| {
                for hit in &self.hits {
                    if ui.selectable_label(false, &hit.title).clicked() {
                        open = Some(hit.path.clone());
                    }
                }
            });
            if !self.found.is_empty() {
                ui.add_space(12.0);
                ui.label(ck_ui::caption("In the text"));
            }
            for found in &self.found {
                ui.push_id(&found.path, |ui| {
                    if ui.link(egui::RichText::new(&found.title).family(bold())).clicked() {
                        open = Some(found.path.clone());
                    }
                    ui.label(egui::RichText::new(&found.snippet).color(color::muted()));
                    ui.add_space(4.0);
                });
            }
            if searching {
                ui.spinner();
            } else if self.hits.is_empty() && self.found.is_empty() {
                muted(ui, "Nothing found. Try fewer or simpler words.");
            }
            if !self.has_index {
                muted(ui, "This edition can only be searched by title.");
            }
        });
        if let Some(path) = open {
            let ctx = ui.ctx().clone();
            self.visit(&ctx, Place { path, anchor: None });
        }
    }

    /// The bar above an article: contents, copying, and finding words on the page.
    fn tools(&mut self, ui: &mut Ui, page: &Page) {
        let headings: Vec<(usize, u8, &str)> = page
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| match b {
                Block::Heading { level, text, .. } => Some((i, *level, text.as_str())),
                _ => None,
            })
            .collect();
        ui.horizontal(|ui| {
            muted(ui, &page.title);
            if headings.len() > 2 {
                ComboBox::from_id_salt("contents").selected_text("Contents").height(420.0).show_ui(ui, |ui| {
                    for (i, level, text) in headings {
                        let indent = "    ".repeat(level.saturating_sub(1).min(4) as usize);
                        if ui.selectable_label(false, format!("{indent}{text}")).clicked() {
                            self.scroll_to = Some(i);
                        }
                    }
                });
            }
            let copy = ui.button("Copy article").on_hover_text("Or select part of the text and press Ctrl+C");
            if copy.clicked() {
                ui.ctx().copy_text(article::plain_text(&page.blocks));
            }
            ck_ui::right(ui, |ui| {
                let count = self.matches.len();
                if ui.add_enabled(count > 0, Button::new("Next")).clicked() {
                    self.step(1);
                }
                if ui.add_enabled(count > 0, Button::new("Previous")).clicked() {
                    self.step(count.wrapping_sub(1));
                }
                if !self.find.is_empty() {
                    let at = if count == 0 { 0 } else { self.current_match + 1 };
                    muted(ui, format!("{at} of {count}"));
                }
                let r = ui.add(TextEdit::singleline(&mut self.find).hint_text("Find on page").desired_width(150.0));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Find on page"));
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F)) {
                    r.request_focus();
                }
                if r.changed() {
                    self.find_all(page);
                } else if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && count > 0 {
                    self.step(1);
                    r.request_focus();
                }
            });
        });
    }

    /// Notes which blocks contain the words to find, once per occurrence.
    fn find_all(&mut self, page: &Page) {
        let wanted: Vec<char> = self.find.trim().chars().map(lower).collect();
        self.matches.clear();
        self.current_match = 0;
        if wanted.len() < 2 {
            return;
        }
        for (i, block) in page.blocks.iter().enumerate() {
            let text: Vec<char> = article::plain_text(std::slice::from_ref(block)).chars().map(lower).collect();
            self.matches.extend(occurrences(&text, &wanted).map(|_| i));
        }
        self.scroll_to = self.matches.first().copied();
    }

    fn step(&mut self, by: usize) {
        self.current_match = (self.current_match + by) % self.matches.len();
        self.scroll_to = Some(self.matches[self.current_match]);
    }

    fn article(&mut self, ui: &mut Ui, page: &Page) -> Option<String> {
        self.tools(ui, page);
        let mut area = ScrollArea::vertical().id_salt("article").auto_shrink(false);
        if std::mem::take(&mut self.to_top) {
            area = area.vertical_scroll_offset(0.0);
        }
        let mut clicked = None;
        area.show(ui, |ui| {
            let width = (ui.available_width() - 16.0).min(820.0);
            if width != self.width {
                self.width = width;
                self.heights.fill(0.0);
            }
            ui.set_max_width(width);
            for (i, block) in page.blocks.iter().enumerate() {
                let top = ui.cursor().min;
                let known = self.heights[i];
                let expected = Rect::from_min_size(top, vec2(width, known));
                if self.scroll_to == Some(i) {
                    self.scroll_to = None;
                    ui.scroll_to_rect(expected, Some(Align::TOP));
                }
                // Only lay out what can be seen; long articles have thousands of blocks.
                if known > 0.0 && !ui.is_rect_visible(expected.expand(200.0)) {
                    ui.allocate_space(vec2(width, known));
                    continue;
                }
                let shown = ui.push_id(i, |ui| self.block(ui, page, block, width));
                clicked = clicked.take().or(shown.inner);
                self.heights[i] = shown.response.rect.height();
            }
            ui.add_space(16.0);
            if self.is_wikipedia {
                muted(ui, "Text from Wikipedia, available under the Creative Commons Attribution-ShareAlike licence.");
            }
        });
        clicked
    }

    fn block(&mut self, ui: &mut Ui, page: &Page, block: &Block, width: f32) -> Option<String> {
        match block {
            Block::Heading { level, text, .. } => {
                let size = [28.0, 23.0, 19.5, 17.5][(*level as usize).clamp(1, 4) - 1];
                ui.add_space(if *level <= 2 { 12.0 } else { 6.0 });
                let span = Span { text: text.clone(), bold: true, ..Span::default() };
                let (job, links) = layout(std::slice::from_ref(&span), width, size, true, &self.find);
                let galley = ui.painter().layout_job(job);
                let (rect, _) = ui.allocate_exact_size(vec2(width, galley.size().y), Sense::hover());
                self::text(ui, 0, rect.min, galley, &links);
                if *level <= 2 {
                    ui.separator();
                }
                None
            }
            Block::Paragraph { spans, indent, marker } => {
                let left = 22.0 * *indent as f32;
                let (job, links) = layout(spans, width - left, TEXT_SIZE, false, &self.find);
                let galley = ui.painter().layout_job(job);
                let (rect, _) = ui.allocate_exact_size(vec2(width, galley.size().y), Sense::hover());
                if !marker.is_empty() {
                    let at = rect.min + vec2(left - 6.0, 0.0);
                    let font = FontId::proportional(TEXT_SIZE);
                    ui.painter().text(at, egui::Align2::RIGHT_TOP, marker, font, color::muted());
                }
                text(ui, 0, rect.min + vec2(left, 0.0), galley, &links)
            }
            Block::Preformatted(code) => {
                egui::Frame::new().fill(color::subtle()).inner_margin(8).show(ui, |ui| {
                    ScrollArea::horizontal().id_salt(code.as_ptr()).show(ui, |ui| ui.monospace(code));
                });
                None
            }
            Block::Image { src, caption, link, width: w, height: h } => {
                let clicked = self.picture(ui, page, src, caption, vec2(*w, *h), width);
                // Most pictures link to a page about the file, which archives leave out.
                let target = link.as_ref().filter(|l| !l.contains("File:"));
                target.filter(|_| clicked).cloned()
            }
            Block::Table(rows) => table(ui, rows, width, &self.find),
        }
    }

    /// Returns whether it was clicked.
    fn picture(&mut self, ui: &mut Ui, page: &Page, src: &str, caption: &str, size: egui::Vec2, width: f32) -> bool {
        // Formats we can't draw: leave them out rather than show an empty frame.
        if src.split('?').next().is_some_and(|s| s.to_ascii_lowercase().ends_with(".svg")) {
            return false;
        }
        let picture = self.pictures.entry(src.to_owned()).or_insert_with(|| {
            let (zim, path) = (self.zim.clone(), resolve_link(&page.path, src).map(|l| l.0));
            Picture::Loading(Some(Task::spawn(ui.ctx(), move |_: &Progress| {
                let page = zim.get(&path.unwrap_or_default()).map_err(|e| e.to_string())?.ok_or("missing")?;
                decode_picture(&page.data, 2048)
            })))
        });
        let mut clicked = false;
        let shown = match picture {
            Picture::Ready(texture) => {
                let natural = texture.resolution_vec2();
                let target = if size.x > 0.0 { size.x * 1.4 } else { natural.x };
                let scale = (target.min(width).min(460.0) / natural.x).min(520.0 / natural.y);
                let (rect, r) = ui.allocate_exact_size(natural * scale, Sense::click());
                clicked = r.clicked();
                // Signatures and diagrams are often black on transparent.
                ui.painter().rect_filled(rect, 0.0, Color32::from_gray(235));
                let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                ui.painter().image(texture.id(), rect, whole, Color32::WHITE);
                true
            }
            Picture::Loading(_) => {
                let (rect, _) =
                    ui.allocate_exact_size(vec2(size.x.max(120.0), size.y.clamp(60.0, 300.0)), Sense::hover());
                ui.painter().rect_filled(rect, 4.0, color::subtle());
                true
            }
            Picture::Failed => false,
        };
        if shown && !caption.is_empty() {
            let text = egui::RichText::new(caption).small().color(color::muted());
            clicked |= ui.add(egui::Label::new(text).sense(Sense::click())).clicked();
        }
        clicked
    }
}

impl Page {
    fn find(&self, anchor: &str) -> Option<usize> {
        let plain = anchor.replace('_', " ");
        self.blocks.iter().position(
            |b| matches!(b, Block::Heading { id, text, .. } if id == anchor || text.eq_ignore_ascii_case(&plain)),
        )
    }
}

fn lower(c: char) -> char {
    // One character for one, so that positions still match the original.
    c.to_lowercase().next().unwrap_or(c)
}

/// Where `wanted` starts in `text`, without overlaps.
fn occurrences<'a>(text: &'a [char], wanted: &'a [char]) -> impl Iterator<Item = usize> + 'a {
    let mut at = 0;
    std::iter::from_fn(move || {
        while !wanted.is_empty() && at + wanted.len() <= text.len() {
            if text[at..at + wanted.len()] == *wanted {
                at += wanted.len();
                return Some(at - wanted.len());
            }
            at += 1;
        }
        None
    })
}

fn search_inside(zim: &Zim, query: &str) -> Vec<Found> {
    let hits = FullText::open(zim).and_then(|index| index.search(query, DEEP_RESULTS).ok()).unwrap_or_default();
    let mut found: Vec<Found> = Vec::new();
    for hit in hits {
        let Ok(Some(page)) = zim.get(&hit.path) else { continue };
        if found.iter().any(|f| f.path == page.path) {
            continue;
        }
        let snippet = if page.mime.starts_with("text/html") {
            let blocks = article::parse(&String::from_utf8_lossy(&page.data));
            snippet(&article::plain_text(&blocks), query)
        } else {
            String::new()
        };
        found.push(Found { path: page.path, title: page.title, snippet });
    }
    found
}

type Links = Vec<(Range<usize>, String)>;

/// Builds styled text, and notes which characters belong to which link.
fn layout(spans: &[Span], width: f32, size: f32, strong: bool, find: &str) -> (LayoutJob, Links) {
    let wanted: Vec<char> = find.trim().chars().map(lower).collect();
    let marked: Vec<usize> = if wanted.len() < 2 {
        Vec::new()
    } else {
        let all: Vec<char> = spans.iter().flat_map(|s| s.text.chars()).map(lower).collect();
        occurrences(&all, &wanted).collect()
    };
    let mut job = LayoutJob::default();
    job.wrap.max_width = width.max(20.0);
    let mut links = Links::new();
    let mut at = 0;
    for span in spans {
        let family = match span {
            Span { mono: true, .. } => FontFamily::Monospace,
            Span { bold: true, .. } => bold(),
            _ if strong => bold(),
            Span { italic: true, .. } => italic(),
            _ => FontFamily::Proportional,
        };
        let size = if span.small { size * 0.78 } else { size };
        let color = if span.link.is_some() { color::link() } else { ck_ui::color::text() };
        let format = TextFormat { valign: Align::Center, ..TextFormat::simple(FontId::new(size, family), color) };
        let end = at + span.text.chars().count();
        if marked.is_empty() {
            job.append(&span.text, 0.0, format);
        } else {
            // Cut the text where a match starts or ends.
            let is_marked = |i: usize| marked.iter().any(|m| (*m..m + wanted.len()).contains(&i));
            let mut run = String::new();
            let mut lit = is_marked(at);
            for (i, c) in (at..).zip(span.text.chars()) {
                if is_marked(i) != lit {
                    let background = if lit { color::highlight() } else { Color32::TRANSPARENT };
                    job.append(&std::mem::take(&mut run), 0.0, TextFormat { background, ..format.clone() });
                    lit = !lit;
                }
                run.push(c);
            }
            let background = if lit { color::highlight() } else { Color32::TRANSPARENT };
            job.append(&run, 0.0, TextFormat { background, ..format });
        }
        if let Some(link) = &span.link {
            links.push((at..end, link.clone()));
        }
        at = end;
    }
    (job, links)
}

/// Draws text that can be selected; returns the link that was clicked, if any. `part`
/// tells pieces of one block apart.
fn text(ui: &mut Ui, part: usize, at: Pos2, galley: Arc<Galley>, links: &Links) -> Option<String> {
    let rect = Rect::from_min_size(at, galley.size());
    let mut clicked = None;
    let r = ui.interact(rect, ui.scope_id().with(("text", part)), Sense::click_and_drag());
    if !links.is_empty()
        && let Some(pointer) = r.hover_pos()
    {
        let index: usize = galley.cursor_from_pos(pointer - at).index.into();
        // The cursor snaps to the nearer side of a letter, so allow both.
        let hit = links.iter().find(|(range, _)| range.contains(&index) || range.end == index);
        if let Some((_, href)) = hit {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            if r.clicked() {
                clicked = Some(href.clone());
            }
        }
    }
    LabelSelectionState::label_text_selection(ui, &r, at, galley, color::text(), Stroke::NONE);
    clicked
}

fn table(ui: &mut Ui, rows: &[Vec<Cell>], width: f32, find: &str) -> Option<String> {
    const PAD: f32 = 6.0;
    const SIZE: f32 = 14.5;
    let columns = rows.iter().map(|r| r.iter().map(|c| c.colspan).sum::<usize>()).max().unwrap_or(0);
    if columns == 0 {
        return None;
    }
    let limit = if columns <= 2 { width * 0.62 } else { 260.0 };
    let rows_shown = &rows[..rows.len().min(MAX_ROWS)];

    // Each column is as wide as its widest cell, up to a limit.
    let mut widths = vec![36.0_f32; columns];
    for row in rows_shown {
        let mut c = 0;
        for cell in row {
            if cell.colspan == 1 {
                let (job, _) = layout(&cell.spans, limit, SIZE, cell.header, "");
                widths[c] = widths[c].max(ui.painter().layout_job(job).size().x + 2.0 * PAD + 1.0);
            }
            c += cell.colspan;
        }
    }
    let total: f32 = widths.iter().sum();
    let mut clicked = None;
    let mut draw = |ui: &mut Ui| {
        let mut part = 0;
        for row in rows_shown {
            let mut cells = Vec::with_capacity(row.len());
            let (mut c, mut x, mut height) = (0, 0.0, 0.0_f32);
            for cell in row {
                let w: f32 = widths[c..(c + cell.colspan).min(columns)].iter().sum();
                let (job, links) = layout(&cell.spans, w - 2.0 * PAD, SIZE, cell.header, find);
                let galley = ui.painter().layout_job(job);
                height = height.max(galley.size().y + 2.0 * PAD);
                cells.push((x, w, galley, links, cell.header));
                x += w;
                c += cell.colspan;
            }
            let (rect, _) = ui.allocate_exact_size(vec2(total, height), Sense::hover());
            for (x, w, galley, links, header) in cells {
                let cell = Rect::from_min_size(pos2(rect.min.x + x, rect.min.y), vec2(w, height));
                let fill = if header { color::subtle() } else { color::canvas() };
                ui.painter().rect(cell, 0.0, fill, Stroke::new(1.0, color::hairline()), StrokeKind::Inside);
                clicked = clicked.take().or(text(ui, part, cell.min + vec2(PAD, PAD), galley, &links));
                part += 1;
            }
        }
    };
    ui.spacing_mut().item_spacing.y = 0.0;
    if total > width {
        ScrollArea::horizontal().id_salt(rows.as_ptr()).show(ui, draw);
    } else {
        draw(ui);
    }
    if rows.len() > MAX_ROWS {
        ui.colored_label(color::warning(), format!("{} more rows aren't shown.", rows.len() - MAX_ROWS));
    }
    ui.add_space(10.0);
    clicked
}
