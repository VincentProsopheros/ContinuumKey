//! Draws offline maps: drag to move, scroll to zoom, search for places.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use ck_core::Progress;
use ck_core::map::{self, Area, Line, MAX_ZOOM, Mark, Tile, TileId};
use ck_core::zim::{Hit, Zim};
use ck_ui::{Task, color, finished, muted};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Key, Painter, Pos2, Rect, ScrollArea, Sense, Shape, Stroke, TextEdit,
    Ui, Vec2, vec2,
};

/// Size of a tile on screen at its own zoom level.
const TILE: f64 = 512.0;
const CLOSEST: f64 = 18.0;
const KEEP_TILES: usize = 150;
const LOADING_AT_ONCE: usize = 4;

enum Slot {
    Loading(Option<Task<Option<Tile>>>),
    /// `None` if the map has nothing there.
    Ready(Option<Arc<Tile>>),
}

pub struct MapView {
    zim: Arc<Zim>,
    name: String,
    /// In the unit square of the projection.
    center: [f64; 2],
    zoom: f64,
    /// Until the first frame we don't know how big the window is.
    fit: Option<[f64; 4]>,
    /// With the frame each was last needed in.
    tiles: HashMap<TileId, (Slot, u64)>,
    frame: u64,
    query: String,
    searched: String,
    hits: Vec<Hit>,
    search: Option<Task<Vec<Hit>>>,
    pin: Option<[f64; 2]>,
}

/// Colours for land, for areas and for lines, in light and dark mode.
fn land() -> Color32 {
    if color::is_dark() { Color32::from_rgb(0x1b, 0x1d, 0x22) } else { Color32::from_rgb(0xf4, 0xf2, 0xec) }
}

fn area_color(area: Area) -> Color32 {
    let (light, dark) = match area {
        Area::Residential => (0xe9e6df, 0x23252b),
        Area::Industrial => (0xe6e2ea, 0x26242c),
        Area::Farmland => (0xeff0da, 0x20241f),
        Area::Grass => (0xd9ebc6, 0x1f2a1f),
        Area::Wood => (0xb9d9a8, 0x1c2f20),
        Area::Sand => (0xf3e8c6, 0x2d2a20),
        Area::Rock => (0xdcdad5, 0x2a2b2e),
        Area::Ice => (0xf2f9fc, 0x36404a),
        Area::Park => (0xcfe8bd, 0x1d2d20),
        Area::Hospital => (0xf9d7dc, 0x43232a),
        Area::Water => (0xa5cbea, 0x16324a),
        Area::Building => (0xd4cfc6, 0x34363d),
    };
    let c = if color::is_dark() { dark } else { light };
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// Colour, width in points at zoom 14, and the zoom from which it is shown.
fn line_style(line: Line) -> (Color32, f32, f64) {
    let (light, dark, width, from) = match line {
        Line::River => (0x8ab8de, 0x1f4a6b, 1.5, 7.0),
        Line::Path => (0xb08d6a, 0x7a6650, 1.0, 13.0),
        Line::Track => (0xa89272, 0x6b5f4d, 1.2, 12.0),
        Line::Street => (0xffffff, 0x4a4d56, 3.0, 12.0),
        Line::Rail => (0x8d8d99, 0x6b6b77, 1.2, 9.0),
        Line::Secondary => (0xf7e08f, 0x7d6b34, 3.6, 9.0),
        Line::Primary => (0xf5bf6a, 0x8f6630, 4.2, 7.0),
        Line::Motorway => (0xe8895a, 0xa65633, 4.8, 5.0),
        Line::Border => (0x7a6a92, 0x9a8ab5, 1.4, 0.0),
    };
    let c: u32 = if color::is_dark() { dark } else { light };
    (Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8), width, from)
}

fn mark_color(mark: Mark) -> Color32 {
    match mark {
        Mark::Medical => color::danger(),
        Mark::Safety => color::accent(),
        Mark::Supplies => color::success(),
        Mark::Water => area_color(Area::Water).lerp_to_gamma(color::text(), 0.55),
        Mark::Town | Mark::Road => color::text(),
        Mark::Peak | Mark::Other => color::muted(),
    }
}

impl MapView {
    pub fn open(path: &Path) -> Result<Self, String> {
        let zim = Zim::open(path).map_err(|e| e.to_string())?;
        Ok(Self {
            name: zim.metadata("Title").unwrap_or_else(|| "Map".into()),
            fit: Some(map::bounds(&zim).unwrap_or([-170.0, -60.0, 170.0, 75.0])),
            zim: Arc::new(zim),
            center: [0.5, 0.5],
            zoom: 1.0,
            tiles: HashMap::new(),
            frame: 0,
            query: String::new(),
            searched: String::new(),
            hits: Vec::new(),
            search: None,
            pin: None,
        })
    }

    /// Returns true when the user is done.
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        self.update(ui.ctx());
        let mut close = false;
        ui.horizontal(|ui| {
            close = ui.button("Close").clicked();
            if ui.button("Zoom in").clicked() {
                self.zoom = (self.zoom + 1.0).min(CLOSEST);
            }
            if ui.button("Zoom out").clicked() {
                self.zoom = (self.zoom - 1.0).max(0.0);
            }
            if ui.button("Whole area").clicked() {
                self.fit = map::bounds(&self.zim);
            }
            let label = format!("Search places in {}", self.name);
            let hint = format!("{label}, or coordinates");
            let r = ui.add(TextEdit::singleline(&mut self.query).hint_text(hint).desired_width(f32::INFINITY));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, &label));
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                if let Some(at) = coordinates(&self.query) {
                    self.go_to(at);
                } else if self.searched == self.query
                    && let Some(at) = self.hits.first().and_then(|h| map::place(&self.zim, &h.path))
                {
                    self.go_to(at);
                }
            }
        });
        if !self.query.trim().is_empty() {
            self.results(ui);
        }
        self.canvas(ui);
        close
    }

    fn go_to(&mut self, [lat, lon]: [f64; 2]) {
        self.center = map::project(lat, lon);
        self.pin = Some(self.center);
        self.zoom = self.zoom.max(13.0);
        self.fit = None;
        self.query.clear();
        self.hits.clear();
    }

    fn update(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        for (slot, _) in self.tiles.values_mut() {
            if let Slot::Loading(task) = slot
                && let Some(result) = finished(task)
            {
                *slot = Slot::Ready(result.ok().flatten().map(Arc::new));
            }
        }
        if self.tiles.len() > KEEP_TILES {
            let recent = self.frame.saturating_sub(2);
            self.tiles.retain(|_, (_, used)| *used >= recent);
        }
        if let Some(Ok(hits)) = finished(&mut self.search) {
            self.hits = hits;
        }
        if self.search.is_none() && self.query != self.searched {
            self.searched = self.query.clone();
            let (zim, query) = (self.zim.clone(), self.query.clone());
            self.search = Some(Task::spawn(ctx, move |_: &Progress| {
                let mut hits = zim.search(&query, 60).map_err(|e| e.to_string())?;
                hits.retain(|h| h.path.starts_with("C/search/"));
                Ok(hits)
            }));
        }
    }

    fn results(&mut self, ui: &mut Ui) {
        let mut open = None;
        ScrollArea::vertical().id_salt("places").max_height(180.0).show(ui, |ui| {
            ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                for hit in &self.hits {
                    if ui.selectable_label(false, &hit.title).clicked() {
                        open = map::place(&self.zim, &hit.path);
                    }
                }
            });
            if self.hits.is_empty() && self.search.is_none() && coordinates(&self.query).is_none() {
                muted(ui, "No place name starts with that.");
            }
        });
        if let Some(at) = open {
            self.go_to(at);
        }
    }

    /// The best tile available for a spot: its own, or a coarser one while that loads or
    /// if the map has no more detail there.
    fn best_tile(&mut self, ctx: &egui::Context, id: TileId) -> Option<(TileId, Arc<Tile>)> {
        let mut at = Some(id);
        while let Some(id) = at {
            let loading = self.tiles.values().filter(|(s, _)| matches!(s, Slot::Loading(_))).count();
            match self.tiles.get_mut(&id) {
                Some((slot, used)) => {
                    *used = self.frame;
                    if let Slot::Ready(Some(tile)) = slot {
                        return Some((id, tile.clone()));
                    }
                }
                None if loading < LOADING_AT_ONCE => {
                    let zim = self.zim.clone();
                    let task = Task::spawn(ctx, move |_: &Progress| map::tile(&zim, id).map_err(|e| e.to_string()));
                    self.tiles.insert(id, (Slot::Loading(Some(task)), self.frame));
                }
                None => ctx.request_repaint_after(std::time::Duration::from_millis(30)),
            }
            at = id.parent();
        }
        None
    }

    fn canvas(&mut self, ui: &mut Ui) {
        let (rect, r) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, format!("Map of {}", self.name)));
        if let Some([west, south, east, north]) = self.fit.take() {
            let (a, b) = (map::project(north, west), map::project(south, east));
            self.center = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
            let across = (f64::from(rect.width()) / (b[0] - a[0])).min(f64::from(rect.height()) / (b[1] - a[1]));
            self.zoom = (across * 0.9 / TILE).log2().clamp(0.0, CLOSEST);
        }
        self.navigate(ui, &r, rect);

        // Points on screen for the width of the whole world.
        let world = TILE * self.zoom.exp2();
        let origin = rect.center();
        let center = self.center;
        let to_screen = move |[x, y]: [f64; 2]| -> Pos2 {
            origin + vec2(((x - center[0]) * world) as f32, ((y - center[1]) * world) as f32)
        };
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 0.0, land());

        let z = (self.zoom.floor() as u8).min(MAX_ZOOM);
        let count = f64::from(1u32 << z);
        let half = [f64::from(rect.width()) / world / 2.0, f64::from(rect.height()) / world / 2.0];
        let range = |i: usize| {
            let edge = |v: f64| (v * count).floor().clamp(0.0, count - 1.0) as u32;
            edge(center[i] - half[i])..=edge(center[i] + half[i])
        };
        let mut shown: Vec<(TileId, Arc<Tile>)> = Vec::new();
        for x in range(0) {
            for y in range(1) {
                if let Some(found) = self.best_tile(ui.ctx(), TileId { z, x, y })
                    && !shown.iter().any(|(id, _)| *id == found.0)
                {
                    shown.push(found);
                }
            }
        }
        // Coarse tiles first; finer ones then cover them.
        shown.sort_by_key(|(id, _)| id.z);
        let placed: Vec<(Rect, &Tile)> = shown
            .iter()
            .map(|(id, tile)| {
                let n = f64::from(1u32 << id.z);
                let corner = |x: u32, y: u32| to_screen([f64::from(x) / n, f64::from(y) / n]);
                (Rect::from_min_max(corner(id.x, id.y), corner(id.x + 1, id.y + 1)), &**tile)
            })
            .collect();
        for (square, tile) in &placed {
            // Slightly enlarged, so that no seams show.
            let painter = painter.with_clip_rect(rect.intersect(square.expand(0.5)));
            painter.rect_filled(*square, 0.0, land());
            self.draw_tile(&painter, *square, tile);
        }
        self.draw_labels(&painter, rect, &placed);
        if let Some(pin) = self.pin {
            let at = to_screen(pin);
            painter.circle_filled(at, 7.0, color::accent());
            painter.circle_stroke(at, 7.0, Stroke::new(2.0, color::canvas()));
        }
        self.draw_frame(&painter, rect, &r, world);
        if shown.is_empty() {
            painter.text(rect.center(), Align2::CENTER_CENTER, "Loading…", FontId::proportional(14.0), color::muted());
        }
    }

    fn navigate(&mut self, ui: &mut Ui, r: &egui::Response, rect: Rect) {
        let world = TILE * self.zoom.exp2();
        if r.dragged() {
            let d = r.drag_delta();
            self.center[0] -= f64::from(d.x) / world;
            self.center[1] -= f64::from(d.y) / world;
        }
        let mut change = 0.0;
        if r.contains_pointer() {
            // Taken away from the page around the map, which would scroll otherwise.
            let (scroll, pinch) = ui.input_mut(|i| (std::mem::take(&mut i.smooth_scroll_delta), i.zoom_delta()));
            change += f64::from(scroll.y) / 200.0 + f64::from(pinch).log2();
        }
        if r.double_clicked() {
            change += 1.0;
        }
        if change != 0.0 {
            // Keep what is under the pointer where it is.
            let pointer = r.hover_pos().unwrap_or(rect.center()) - rect.center();
            let zoom = (self.zoom + change).clamp(0.0, CLOSEST);
            let after = TILE * zoom.exp2();
            for (i, p) in [pointer.x, pointer.y].into_iter().enumerate() {
                self.center[i] += f64::from(p) * (1.0 / world - 1.0 / after);
            }
            self.zoom = zoom;
        }
        self.center = self.center.map(|v| v.clamp(0.0, 1.0));
        if r.hovered() {
            ui.ctx().set_cursor_icon(if r.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
        }
    }

    fn draw_tile(&self, painter: &Painter, square: Rect, tile: &Tile) {
        let place = |p: &[f32; 2]| square.min + vec2(p[0] * square.width(), p[1] * square.height());
        let mut mesh = egui::Mesh::default();
        for (area, points, triangles) in &tile.areas {
            if *area == Area::Building && self.zoom < 14.0 {
                continue;
            }
            let (first, fill) = (mesh.vertices.len() as u32, area_color(*area));
            for p in points {
                mesh.colored_vertex(place(p), fill);
            }
            mesh.indices.extend(triangles.iter().map(|i| i + first));
        }
        painter.add(Shape::mesh(mesh));
        // Lines grow with the view, but less than the map does.
        let growth = 2f64.powf((self.zoom - 14.0) * 0.55).clamp(0.3, 6.0) as f32;
        let lines = |outline: bool| {
            for (line, points) in &tile.lines {
                let (fill, width, from) = line_style(*line);
                if self.zoom < from || (outline && *line < Line::Street) || (outline && *line == Line::Border) {
                    continue;
                }
                let points: Vec<Pos2> = points.iter().map(place).collect();
                let width = (width * growth).max(0.8);
                if *line == Line::Border {
                    painter.extend(Shape::dashed_line(&points, Stroke::new(width, fill), 6.0, 4.0));
                } else if outline {
                    painter.line(points, Stroke::new(width + 1.4, color::strong()));
                } else {
                    painter.line(points, Stroke::new(width, fill));
                }
            }
        };
        // Edges make white streets visible on light ground.
        if self.zoom >= 13.0 {
            lines(true);
        }
        lines(false);
    }

    fn draw_labels(&self, painter: &Painter, rect: Rect, placed: &[(Rect, &Tile)]) {
        let mut taken: Vec<Rect> = Vec::new();
        let mut labels: Vec<_> = placed
            .iter()
            .flat_map(|(square, tile)| tile.labels.iter().map(move |l| (square, l)))
            .filter(|(square, l)| {
                let at = square.min + vec2(l.at[0] * square.width(), l.at[1] * square.height());
                // Tiles overlap at the edges; each label belongs to one of them.
                rect.contains(at) && (0.0..1.0).contains(&l.at[0]) && (0.0..1.0).contains(&l.at[1])
            })
            .collect();
        labels.sort_by_key(|(_, l)| l.rank);
        let mut names: Vec<(&str, Pos2)> = Vec::new();
        for (square, label) in labels {
            if taken.len() >= 140 {
                break;
            }
            let small = matches!(label.mark, Mark::Other | Mark::Road);
            if small && self.zoom < 15.0 || label.mark == Mark::Peak && self.zoom < 11.0 {
                continue;
            }
            let at = square.min + vec2(label.at[0] * square.width(), label.at[1] * square.height());
            // Long roads repeat their name in every piece.
            if names.iter().any(|(n, p)| *n == label.text && p.distance(at) < 260.0) {
                continue;
            }
            let dotted = matches!(label.mark, Mark::Medical | Mark::Safety | Mark::Supplies | Mark::Peak | Mark::Other);
            let font = match label.mark {
                Mark::Town if label.rank < 10 => FontId::new(15.0, ck_ui::bold()),
                Mark::Town => FontId::new(13.0, ck_ui::medium()),
                _ => FontId::proportional(11.5),
            };
            let fill = mark_color(label.mark);
            let galley = painter.layout(label.text.clone(), font, fill, 150.0);
            let corner = if dotted { at + vec2(7.0, -galley.size().y / 2.0) } else { at - galley.size() / 2.0 };
            let space = Rect::from_min_size(corner, galley.size())
                .expand(3.0)
                .union(Rect::from_center_size(at, Vec2::splat(8.0)));
            if taken.iter().any(|t| t.intersects(space)) {
                // Never hide where help is, even if there's no room for its name.
                if matches!(label.mark, Mark::Medical | Mark::Safety | Mark::Supplies) {
                    painter.circle_filled(at, 3.5, fill);
                }
                continue;
            }
            for offset in [vec2(-1.0, 0.0), vec2(1.0, 0.0), vec2(0.0, -1.0), vec2(0.0, 1.0)] {
                painter.galley_with_override_text_color(corner + offset, galley.clone(), land());
            }
            painter.galley(corner, galley, fill);
            if dotted {
                painter.circle_filled(at, 4.0, fill);
                painter.circle_stroke(at, 4.0, Stroke::new(1.0, land()));
            }
            taken.push(space);
            names.push((&label.text, at));
        }
    }

    /// Scale, position, legend and credit.
    fn draw_frame(&self, painter: &Painter, rect: Rect, r: &egui::Response, world: f64) {
        let font = FontId::proportional(11.5);
        let backed = |at: Pos2, align: Align2, text: String| {
            let galley = painter.layout_no_wrap(text, font.clone(), color::secondary());
            let area = align.anchor_size(at, galley.size());
            painter.rect_filled(area.expand2(vec2(6.0, 3.0)), 4.0, color::canvas().gamma_multiply(0.85));
            painter.galley(area.min, galley, color::text());
        };
        let pointer = r.hover_pos().map_or(self.center, |p| {
            let d = p - rect.center();
            [self.center[0] + f64::from(d.x) / world, self.center[1] + f64::from(d.y) / world]
        });
        let [lat, lon] = map::unproject(pointer);
        backed(rect.left_bottom() + vec2(10.0, -8.0), Align2::LEFT_BOTTOM, format!("{lat:.5}, {lon:.5}"));
        backed(rect.right_bottom() + vec2(-10.0, -8.0), Align2::RIGHT_BOTTOM, "© OpenStreetMap contributors".into());

        // The longest round distance that fits in about a hundred points.
        let per_point = map::world_width(map::unproject(self.center)[0]) / world;
        let most = per_point * 110.0;
        let power = 10f64.powf(most.log10().floor());
        let distance = [5.0, 2.0, 1.0].into_iter().map(|n| n * power).find(|d| *d <= most).unwrap_or(power);
        let length = (distance / per_point) as f32;
        let text = if distance >= 1000.0 { format!("{} km", distance / 1000.0) } else { format!("{distance} m") };
        let start = rect.left_bottom() + vec2(10.0, -34.0);
        painter.line_segment([start, start + vec2(length, 0.0)], Stroke::new(2.0, color::text()));
        backed(start + vec2(6.0, -6.0), Align2::LEFT_BOTTOM, text);

        let mut at = rect.right_top() + vec2(-10.0, 10.0);
        for (mark, name) in
            [(Mark::Medical, "Medical"), (Mark::Safety, "Police, fire, shelter"), (Mark::Supplies, "Water, food, fuel")]
        {
            backed(at, Align2::RIGHT_TOP, format!("{name}      "));
            painter.circle_filled(at + vec2(-6.0, 7.5), 4.0, mark_color(mark));
            at.y += 21.0;
        }
    }
}

/// `42.5, 1.52` typed by hand.
fn coordinates(text: &str) -> Option<[f64; 2]> {
    let (a, b) = text.split_once([',', ' '])?;
    let (lat, lon) = (a.trim().parse::<f64>().ok()?, b.trim_matches([',', ' ']).parse::<f64>().ok()?);
    (lat.abs() <= 85.0 && lon.abs() <= 180.0).then_some([lat, lon])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_coordinates() {
        assert_eq!(coordinates("42.5, 1.52"), Some([42.5, 1.52]));
        assert_eq!(coordinates("-33.9 151.2"), Some([-33.9, 151.2]));
        assert_eq!(coordinates("Main Street"), None);
        assert_eq!(coordinates("95, 10"), None);
    }
}
