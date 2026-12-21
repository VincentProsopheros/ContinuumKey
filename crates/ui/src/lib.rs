//! Look and feel shared by the app and the installer.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use eframe::egui::{
    self, Align, Button, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Layout, Margin,
    Response, RichText, Stroke, TextStyle, TextureHandle, Ui, vec2,
};

pub const NAVY: Color32 = Color32::from_rgb(0x12, 0x1b, 0x2b);
pub const PANEL: Color32 = Color32::from_rgb(0x19, 0x25, 0x39);
pub const RAISED: Color32 = Color32::from_rgb(0x22, 0x31, 0x4a);
pub const LINE: Color32 = Color32::from_rgb(0x35, 0x47, 0x63);
pub const TEXT: Color32 = Color32::from_rgb(0xe9, 0xee, 0xf5);
pub const MUTED: Color32 = Color32::from_rgb(0xa6, 0xb3, 0xc6);
pub const AMBER: Color32 = Color32::from_rgb(0xf6, 0xa3, 0x13);
pub const GREEN: Color32 = Color32::from_rgb(0x6f, 0xcf, 0x97);
pub const RED: Color32 = Color32::from_rgb(0xff, 0x8a, 0x80);
pub const LINK: Color32 = Color32::from_rgb(0x8a, 0xbd, 0xff);

const ICON_PNG: &[u8] = include_bytes!("../../../assets/icon.png");

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}
pub fn italic() -> FontFamily {
    FontFamily::Name("italic".into())
}

pub fn apply_theme(ctx: &egui::Context) {
    ctx.set_fonts(fonts(Vec::new()));
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        let mut v = egui::Visuals::dark();
        v.override_text_color = Some(TEXT);
        v.weak_text_color = Some(MUTED);
        v.panel_fill = NAVY;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.extreme_bg_color = Color32::from_rgb(0x0c, 0x13, 0x20);
        v.faint_bg_color = PANEL;
        v.hyperlink_color = LINK;
        v.selection.bg_fill = Color32::from_rgb(0x7a, 0x52, 0x0a);
        v.selection.stroke = Stroke::new(1.0, AMBER);
        for (w, fill, line) in [
            (&mut v.widgets.noninteractive, PANEL, LINE),
            (&mut v.widgets.inactive, RAISED, LINE),
            (&mut v.widgets.hovered, Color32::from_rgb(0x2d, 0x40, 0x5f), AMBER),
            (&mut v.widgets.active, Color32::from_rgb(0x38, 0x4e, 0x72), AMBER),
            (&mut v.widgets.open, RAISED, AMBER),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, line);
            w.fg_stroke = Stroke::new(1.0, TEXT);
            w.corner_radius = CornerRadius::same(6);
        }
        s.visuals = v;
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.scroll = egui::style::ScrollStyle::solid();
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(13.0)),
            (TextStyle::Body, FontId::proportional(15.5)),
            (TextStyle::Button, FontId::proportional(15.5)),
            (TextStyle::Monospace, FontId::monospace(15.0)),
            (TextStyle::Heading, FontId::new(24.0, bold())),
        ]
        .into();
    });
}

fn fonts(system: Vec<Vec<u8>>) -> FontDefinitions {
    let mut f = FontDefinitions::default();
    let fallback = f.families[&FontFamily::Proportional].clone();
    let own: [(&str, FontFamily, &'static [u8]); 3] = [
        ("noto", FontFamily::Proportional, include_bytes!("../../../assets/fonts/NotoSans-Regular.ttf")),
        ("noto-bold", bold(), include_bytes!("../../../assets/fonts/NotoSans-Bold.ttf")),
        ("noto-italic", italic(), include_bytes!("../../../assets/fonts/NotoSans-Italic.ttf")),
    ];
    for (name, family, data) in own {
        f.font_data.insert(name.into(), Arc::new(FontData::from_static(data)));
        let mut list = vec![name.to_owned()];
        list.extend(fallback.iter().cloned());
        f.families.insert(family, list);
    }
    for (i, data) in system.into_iter().enumerate() {
        let name = format!("system-{i}");
        f.font_data.insert(name.clone(), Arc::new(FontData::from_owned(data)));
        for list in f.families.values_mut() {
            list.push(name.clone());
        }
    }
    f
}

/// Borrows this computer's fonts for scripts ours lacks. They are big, so this is only
/// done once an encyclopedia is opened.
pub fn add_system_fonts(ctx: &egui::Context) {
    const CANDIDATES: &[&str] = &[
        "C:/Windows/Fonts/segoeui.ttf",
        "C:/Windows/Fonts/seguisym.ttf",
        "C:/Windows/Fonts/msyh.ttc",
        "C:/Windows/Fonts/malgun.ttf",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        "/Library/Fonts/Arial Unicode.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
    ];
    let found: Vec<Vec<u8>> = CANDIDATES.iter().filter_map(|p| std::fs::read(p).ok()).collect();
    if !found.is_empty() {
        ctx.set_fonts(fonts(found));
    }
}

pub fn icon_image() -> image::RgbaImage {
    image::load_from_memory(ICON_PNG).expect("built-in icon").to_rgba8()
}

pub fn logo(ctx: &egui::Context) -> TextureHandle {
    let img = icon_image();
    let size = [img.width() as usize, img.height() as usize];
    let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &img);
    ctx.load_texture("logo", pixels, egui::TextureOptions::LINEAR)
}

pub type MakeApp = fn(&eframe::CreationContext) -> Box<dyn eframe::App>;

/// Opens the window. Emergency computers may have poor graphics support, so if one
/// renderer fails the other is tried.
pub fn run(title: &str, size: [f32; 2], make: MakeApp) {
    let icon = icon_image();
    let icon = Arc::new(egui::IconData { width: icon.width(), height: icon.height(), rgba: icon.into_raw() });
    let mut order = [eframe::Renderer::Wgpu, eframe::Renderer::Glow];
    if std::env::var("CK_RENDERER").is_ok_and(|r| r == "glow") {
        order.reverse();
    }
    let mut errors = Vec::new();
    for renderer in order {
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_title(title)
                .with_icon(icon.clone())
                .with_inner_size(size)
                .with_min_inner_size([760.0, 520.0]),
            renderer,
            centered: true,
            ..Default::default()
        };
        let start = Box::new(move |cc: &eframe::CreationContext| {
            apply_theme(&cc.egui_ctx);
            Ok(make(cc))
        });
        match eframe::run_native(title, options, start) {
            Ok(()) => return,
            Err(e) => errors.push(format!("{renderer:?}: {e}")),
        }
    }
    let message = format!(
        "This computer's graphics can't show the window.\n\nUse the program in the text-mode folder instead, or \
         try another computer.\n\n{}",
        errors.join("\n")
    );
    eprintln!("{message}");
    rfd::MessageDialog::new().set_title(title).set_description(message).set_level(rfd::MessageLevel::Error).show();
    std::process::exit(1);
}

// ---------------------------------------------------------------------------
// Background work

/// A job on another thread. The window is redrawn when it finishes.
pub struct Task<T, P = ck_core::Progress> {
    result: Receiver<Result<T, String>>,
    pub progress: Arc<P>,
}

impl<T: Send + 'static, P: Default + Send + Sync + 'static> Task<T, P> {
    pub fn spawn(ctx: &egui::Context, job: impl FnOnce(&P) -> Result<T, String> + Send + 'static) -> Self {
        let (send, result) = channel();
        let progress = Arc::new(P::default());
        let (shared, ctx) = (progress.clone(), ctx.clone());
        std::thread::spawn(move || {
            // Files come from anywhere; a decoder that panics must not take the app down.
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&shared)));
            let _ = send.send(run.unwrap_or_else(|_| Err("This couldn't be processed.".into())));
            ctx.request_repaint();
        });
        Self { result, progress }
    }

    /// The outcome, once. `None` while still working.
    pub fn poll(&self) -> Option<Result<T, String>> {
        match self.result.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("This was interrupted.".into())),
        }
    }
}

/// Takes the result out of a finished task, clearing the slot.
pub fn finished<T: Send + 'static, P: Default + Send + Sync + 'static>(
    slot: &mut Option<Task<T, P>>,
) -> Option<Result<T, String>> {
    let result = slot.as_ref()?.poll()?;
    *slot = None;
    Some(result)
}

// ---------------------------------------------------------------------------
// Widgets

pub fn primary(ui: &mut Ui, enabled: bool, text: &str) -> Response {
    let text = RichText::new(text).color(Color32::from_rgb(0x1a, 0x12, 0x02)).family(bold());
    ui.add_enabled(enabled, Button::new(text).fill(AMBER).stroke(Stroke::NONE).min_size(vec2(0.0, 34.0)))
}

pub fn danger(ui: &mut Ui, enabled: bool, text: &str) -> Response {
    let text = RichText::new(text).color(Color32::WHITE);
    ui.add_enabled(enabled, Button::new(text).fill(Color32::from_rgb(0xa8, 0x32, 0x2a)).min_size(vec2(0.0, 34.0)))
}

pub fn title(ui: &mut Ui, text: &str) {
    ui.heading(text);
}

pub fn subtitle(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).size(17.0).family(bold()));
}

pub fn muted(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.label(RichText::new(text).color(MUTED))
}

pub fn error(ui: &mut Ui, text: &str) {
    if !text.is_empty() {
        note(ui, RED, text);
    }
}

/// A message with a coloured bar beside it.
pub fn note(ui: &mut Ui, color: Color32, text: &str) {
    let r = Frame::new().fill(PANEL).corner_radius(4).inner_margin(Margin { left: 14, right: 12, top: 8, bottom: 8 });
    let r = r.show(ui, |ui| ui.label(RichText::new(text).color(color))).response;
    let bar = egui::Rect::from_min_size(r.rect.min, vec2(4.0, r.rect.height()));
    ui.painter().rect_filled(bar, 2.0, color);
}

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(8)
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A centred column for forms, scrolling if the window is small.
pub fn column<R>(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            let width = width.min(ui.available_width() - 32.0);
            let side = ((ui.available_width() - width) / 2.0).max(0.0);
            ui.horizontal_top(|ui| {
                ui.add_space(side);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    ui.add_space(24.0);
                    let r = add(ui);
                    ui.add_space(24.0);
                    r
                })
                .inner
            })
            .inner
        })
        .inner
}

pub fn right<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.with_layout(Layout::right_to_left(Align::Center), add).inner
}

/// Asks before something that can't be undone. Returns the user's answer.
pub fn confirm(ctx: &egui::Context, heading: &str, text: &str, action: &str) -> Option<bool> {
    let frame = Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).corner_radius(10).inner_margin(18);
    let modal = egui::Modal::new(egui::Id::unique("confirm")).frame(frame).show(ctx, |ui| {
        ui.set_width(420.0);
        subtitle(ui, heading);
        ui.label(text);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let yes = danger(ui, true, action).clicked();
            let no = ui.button("Cancel").clicked();
            if yes { Some(true) } else { no.then_some(false) }
        })
        .inner
    });
    modal.inner.or(modal.should_close().then_some(false))
}

/// A tick in a filled circle, or an empty circle. Drawn, so it doesn't depend on fonts.
pub fn tick(ui: &mut Ui, done: bool) {
    let (rect, r) = ui.allocate_exact_size(vec2(20.0, 20.0), egui::Sense::hover());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, if done { "Done:" } else { "Missing:" }));
    let c = rect.center();
    if done {
        ui.painter().circle_filled(c, 8.0, GREEN);
        let points = [c + vec2(-3.5, 0.2), c + vec2(-1.0, 3.0), c + vec2(3.8, -3.0)];
        ui.painter().line(points.to_vec(), Stroke::new(2.0, NAVY));
    } else {
        ui.painter().circle_stroke(c, 7.0, Stroke::new(1.5, MUTED));
    }
}
