//! Shows attachments without writing them, decrypted, to any disk.

use std::io::Cursor;
use std::sync::Arc;

use ck_core::Progress;
use ck_core::model::Attachment;
use ck_core::vault::Blobs;
use ck_ui::{Task, error, finished, muted, right, title};
use eframe::egui::{self, Button, Color32, ColorImage, ScrollArea, TextEdit, TextureHandle, TextureOptions, Ui, vec2};
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use image::{DynamicImage, ImageDecoder, ImageReader};
use zeroize::Zeroizing;

type Bytes = Arc<Zeroizing<Vec<u8>>>;

/// Graphics hardware old enough to matter can't take larger textures.
const MAX_SIDE: u32 = 4096;
const MAX_VIEW: u64 = 500_000_000;

enum Loaded {
    Picture(ColorImage),
    Pdf { data: Bytes, pages: usize, first: ColorImage },
    Text(Zeroizing<String>),
}

enum Content {
    Loading(Option<Task<Loaded>>),
    Picture(TextureHandle),
    Pdf { data: Bytes, pages: usize, page: usize, texture: TextureHandle, task: Option<Task<ColorImage>> },
    Text(Zeroizing<String>),
    Failed(String),
}

pub struct Viewer {
    name: String,
    content: Content,
    zoom: f32,
}

impl Viewer {
    pub fn new(ctx: &egui::Context, blobs: Blobs, att: Attachment) -> Self {
        let name = att.name.clone();
        let task = Task::spawn(ctx, move |p: &Progress| {
            if att.size > MAX_VIEW {
                return Err("This file is too big to view here. Save a copy to open it.".into());
            }
            p.set_total(att.size);
            let data = blobs.read(&att, p).map_err(|e| e.to_string())?;
            load(data, &att.name)
        });
        Self { name, content: Content::Loading(Some(task)), zoom: 1.0 }
    }

    /// Shows something that isn't secret, such as a guide from the library.
    pub fn from_bytes(ctx: &egui::Context, name: String, data: Vec<u8>) -> Self {
        let file = name.clone();
        let task = Task::spawn(ctx, move |_: &Progress| load(Zeroizing::new(data), &file));
        Self { name, content: Content::Loading(Some(task)), zoom: 1.0 }
    }

    fn update(&mut self, ctx: &egui::Context) {
        let texture = |image| ctx.load_texture("attachment", image, TextureOptions::LINEAR);
        match &mut self.content {
            Content::Loading(task) => {
                if let Some(result) = finished(task) {
                    self.content = match result {
                        Ok(Loaded::Picture(image)) => Content::Picture(texture(image)),
                        Ok(Loaded::Pdf { data, pages, first }) => {
                            Content::Pdf { data, pages, page: 0, texture: texture(first), task: None }
                        }
                        Ok(Loaded::Text(text)) => Content::Text(text),
                        Err(e) => Content::Failed(e),
                    };
                }
            }
            Content::Pdf { texture: shown, task, .. } => match finished(task) {
                Some(Ok(image)) => *shown = texture(image),
                Some(Err(e)) => self.content = Content::Failed(e),
                None => {}
            },
            _ => {}
        }
    }

    /// Returns true when the user is done.
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        self.update(ui.ctx());
        let mut close = ui.input(|i| i.key_pressed(egui::Key::Escape));
        ui.horizontal(|ui| {
            close |= ui.button("Close").clicked();
            if let Content::Pdf { data, pages, page, task, .. } = &mut self.content {
                let mut go = *page;
                let idle = task.is_none();
                if ui.add_enabled(idle && *page > 0, Button::new("Previous page")).clicked() {
                    go -= 1;
                }
                ui.label(format!("Page {} of {pages}", *page + 1));
                if ui.add_enabled(idle && *page + 1 < *pages, Button::new("Next page")).clicked() {
                    go += 1;
                }
                if go != *page {
                    *page = go;
                    let data = data.clone();
                    *task = Some(Task::spawn(ui.ctx(), move |_: &Progress| render_page(&data, go).map(|(i, _)| i)));
                }
            }
            if matches!(self.content, Content::Picture(_) | Content::Pdf { .. }) {
                right(ui, |ui| {
                    if ui.button("Zoom in").clicked() {
                        self.zoom = (self.zoom * 1.25).min(6.0);
                    }
                    if ui.button("Zoom out").clicked() {
                        self.zoom = (self.zoom / 1.25).max(0.2);
                    }
                    if ui.button("Fit").clicked() {
                        self.zoom = 1.0;
                    }
                });
            }
        });
        title(ui, &self.name);
        match &mut self.content {
            Content::Loading(task) => {
                muted(ui, "Decrypting…");
                ck_ui::progress(ui, task.as_ref().map_or(1.0, |t| t.progress.fraction()));
            }
            Content::Failed(e) => error(ui, e),
            Content::Text(text) => {
                ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                    // A &str buffer makes the box selectable but not editable.
                    let mut text = text.as_str();
                    ui.add(TextEdit::multiline(&mut text).code_editor().desired_width(f32::INFINITY));
                });
            }
            Content::Picture(texture) | Content::Pdf { texture, .. } => {
                let size = texture.resolution_vec2();
                let room = ui.available_size() - vec2(16.0, 0.0);
                // Pictures fit the window; tall pages fit the width.
                let fit = (room.x / size.x).min(if size.y > size.x { f32::MAX } else { room.y / size.y });
                let scale = fit.min(2.0) * self.zoom;
                ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                    ui.image((texture.id(), size * scale));
                });
            }
        }
        close
    }
}

fn load(data: Zeroizing<Vec<u8>>, name: &str) -> Result<Loaded, String> {
    if data[..data.len().min(1024)].windows(5).any(|w| w == b"%PDF-") {
        let data: Bytes = Arc::new(data);
        let (first, pages) = render_page(&data, 0)?;
        return Ok(Loaded::Pdf { data, pages, first });
    }
    if is_heic(&data) {
        return decode_heic(&data, MAX_SIDE).map(Loaded::Picture);
    }
    if image::guess_format(&data).is_ok() {
        return decode_picture(&data, MAX_SIDE).map(Loaded::Picture);
    }
    if data.len() < 5_000_000
        && !data.contains(&0)
        && let Ok(text) = std::str::from_utf8(&data)
    {
        return Ok(Loaded::Text(Zeroizing::new(text.to_owned())));
    }
    let kind = name.rsplit_once('.').map(|(_, ext)| format!("“.{ext}” files")).unwrap_or("This kind of file".into());
    Err(format!(
        "{kind} can't be shown here. Go back and choose “Save a copy” to open it in another program. For documents that must be readable anywhere, add a PDF or JPEG version."
    ))
}

/// Photos from iPhones and some other phones.
fn is_heic(data: &[u8]) -> bool {
    const BRANDS: [&[u8]; 6] = [b"heic", b"heix", b"heim", b"heis", b"mif1", b"msf1"];
    data.get(4..8) == Some(b"ftyp") && data.get(8..12).is_some_and(|brand| BRANDS.contains(&brand))
}

fn decode_heic(data: &[u8], max_side: u32) -> Result<ColorImage, String> {
    let picture = heif_oxide::decode_bytes(data).map_err(|e| format!("This photo can't be read: {e}"))?;
    // Already the right way up.
    let pixels = image::RgbaImage::from_raw(picture.width, picture.height, picture.to_rgba8());
    let mut picture = DynamicImage::from(pixels.ok_or("This photo is damaged.")?);
    if picture.width() > max_side || picture.height() > max_side {
        picture = picture.resize(max_side, max_side, image::imageops::FilterType::Triangle);
    }
    let rgba = picture.into_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], &rgba))
}

pub fn decode_picture(data: &[u8], max_side: u32) -> Result<ColorImage, String> {
    let why = |e: image::ImageError| format!("This picture can't be read: {e}");
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(1 << 30);
    limits.max_image_width = Some(30_000);
    limits.max_image_height = Some(30_000);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(why)?;
    // Phones store photos sideways and note which way is up.
    let orientation = decoder.orientation().map_err(why)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(why)?;
    if picture.width() > max_side || picture.height() > max_side {
        picture = picture.resize(max_side, max_side, image::imageops::FilterType::Triangle);
    }
    picture.apply_orientation(orientation);
    let rgba = picture.into_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], &rgba))
}

/// Draws one page, and says how many there are.
fn render_page(data: &Bytes, page: usize) -> Result<(ColorImage, usize), String> {
    let pdf = Pdf::new(Arc::new(SharedBytes(data.clone())))
        .map_err(|_| "This PDF is damaged or protected with a password. Save a copy to open it elsewhere.")?;
    let pages = pdf.pages();
    let p = pages.get(page).ok_or("This PDF has no pages.")?;
    let (w, h) = p.render_dimensions();
    if !(w > 0.0 && h > 0.0) {
        return Err("This page has no size.".into());
    }
    // About 170 dpi: sharp when zoomed in a little.
    let scale = 2.4_f32.min(MAX_SIDE as f32 / w.max(h));
    let settings = PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE };
    let pixmap =
        hayro::render(p, &RenderCache::new(), &InterpreterSettings::default(), &RenderSettings::default(), &settings);
    let size = [pixmap.width() as usize, pixmap.height() as usize];
    let pixels = pixmap
        .data_as_u8_slice()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| Color32::from_rgba_premultiplied(c[0], c[1], c[2], c[3]))
        .collect();
    Ok((ColorImage::new(size, pixels), pages.len()))
}

struct SharedBytes(Bytes);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}
