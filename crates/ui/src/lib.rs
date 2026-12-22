//! Look and feel shared by the app and the installer: the "Violet Monolith" design system.
//!
//! Mostly white and grey, with near-black for text and primary actions, and violet
//! kept for focus, selection and progress. Light and dark modes use the same tokens;
//! the system setting decides which applies.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use eframe::egui::{
    self, Align, Button, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Layout, Margin,
    ProgressBar, Response, RichText, Shadow, Stroke, StrokeKind, TextStyle, TextureHandle, Theme, Ui, vec2,
};

const ICON_PNG: &[u8] = include_bytes!("../../../assets/icon.png");

/// Colour tokens. Call [`begin_frame`] at the start of each frame so that they follow the
/// current light or dark mode.
pub mod color {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    use eframe::egui::Color32;

    static DARK: AtomicBool = AtomicBool::new(false);

    pub(crate) fn set_dark(dark: bool) {
        DARK.store(dark, Relaxed);
    }

    const fn hex(rgb: u32) -> Color32 {
        Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }

    macro_rules! tokens {
        ($($(#[$doc:meta])* $name:ident: $light:literal, $dark:literal;)*) => {
            $(
                $(#[$doc])*
                pub fn $name() -> Color32 {
                    if DARK.load(Relaxed) { hex($dark) } else { hex($light) }
                }
            )*
            pub(crate) fn for_theme(dark: bool) -> Palette {
                Palette { $($name: if dark { hex($dark) } else { hex($light) },)* }
            }
            #[allow(dead_code)] // All tokens exist in both modes, used or not.
            pub(crate) struct Palette { $(pub $name: Color32,)* }
        };
    }

    tokens! {
        /// Main canvas, reading surfaces, cards.
        canvas: 0xFFFFFF, 0x09090B;
        /// Side panels, table headers, input wells.
        subtle: 0xF7F7F9, 0x0F0F13;
        /// Hover states, pill backgrounds.
        elevated: 0xEFEFF3, 0x1C1C23;
        /// Dividers and outlines.
        hairline: 0xE2E2E8, 0x262630;
        /// Disabled controls, stronger outlines.
        strong: 0xC7C7D1, 0x3A3A46;
        /// Captions, metadata, placeholders.
        muted: 0x6E6E7A, 0xA1A1AD;
        /// Secondary labels, inactive navigation.
        secondary: 0x3B3B45, 0xC9C9D3;
        /// Main text and icons.
        text: 0x0D0D10, 0xF4F4F7;
        /// Primary buttons and other anchors. Inverted in dark mode so they stand out.
        obsidian: 0x09090B, 0xF4F4F7;
        /// Text on [`obsidian`].
        on_obsidian: 0xFFFFFF, 0x09090B;
        /// Focus, active tabs, progress.
        accent: 0x7C3AED, 0x8B5CF6;
        /// Pressed and hovered accent; links.
        accent_strong: 0x6D28D9, 0xA78BFA;
        /// Selected rows and active navigation.
        accent_soft: 0xF5F3FF, 0x1E1631;
        /// Badges and text selection.
        accent_tint: 0xEDE9FE, 0x2E2150;
        /// Words found on a page.
        highlight: 0xFDE68A, 0x854D0E;
        success: 0x0F766E, 0x2DD4BF;
        warning: 0xB45309, 0xFBBF24;
        danger: 0xBE123C, 0xFB7185;
    }

    pub fn link() -> Color32 {
        accent_strong()
    }

    pub fn is_dark() -> bool {
        DARK.load(Relaxed)
    }
}

pub fn bold() -> FontFamily {
    FontFamily::Name("semibold".into())
}
pub fn medium() -> FontFamily {
    FontFamily::Name("medium".into())
}
pub fn italic() -> FontFamily {
    FontFamily::Name("italic".into())
}

/// Corner radii of the design system.
pub mod radius {
    pub const CONTROL: u8 = 8;
    pub const CARD: u8 = 12;
    pub const MODAL: u8 = 16;
}

fn visuals(dark: bool) -> egui::Visuals {
    let p = color::for_theme(dark);
    let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.override_text_color = Some(p.text);
    v.weak_text_color = Some(p.muted);
    v.panel_fill = p.canvas;
    v.window_fill = p.canvas;
    v.window_stroke = Stroke::new(1.0, p.hairline);
    v.window_corner_radius = CornerRadius::same(radius::MODAL);
    v.menu_corner_radius = CornerRadius::same(radius::CONTROL);
    let shadow = |y, blur, alpha| Shadow {
        offset: [0, y],
        blur,
        spread: 0,
        color: Color32::from_black_alpha(if dark { alpha * 4 } else { alpha }),
    };
    v.window_shadow = shadow(12, 32, 22);
    v.popup_shadow = shadow(4, 14, 18);
    v.extreme_bg_color = p.subtle;
    v.text_edit_bg_color = Some(p.subtle);
    v.faint_bg_color = p.subtle;
    v.hyperlink_color = p.accent_strong;
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.danger;
    // Text selection, and the border of the focused input.
    v.selection.bg_fill = p.accent_tint;
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.text_cursor.stroke = Stroke::new(2.0, p.accent);
    v.slider_trailing_fill = true;
    for (w, fill, line, fg) in [
        (&mut v.widgets.noninteractive, p.canvas, p.hairline, p.text),
        (&mut v.widgets.inactive, p.canvas, p.hairline, p.text),
        (&mut v.widgets.hovered, p.subtle, p.strong, p.text),
        (&mut v.widgets.active, p.elevated, p.strong, p.text),
        (&mut v.widgets.open, p.subtle, p.strong, p.text),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0, line);
        w.fg_stroke = Stroke::new(1.0, fg);
        w.corner_radius = CornerRadius::same(radius::CONTROL);
        w.expansion = 0.0;
    }
    // Checkboxes and radio buttons draw their mark in this colour.
    v.widgets.inactive.fg_stroke = Stroke::new(1.5, p.text);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    v
}

pub fn apply_theme(ctx: &egui::Context) {
    ctx.set_fonts(fonts(Vec::new()));
    ctx.set_theme(theme_preference());
    for theme in [Theme::Light, Theme::Dark] {
        ctx.style_mut_of(theme, |s| {
            s.visuals = visuals(theme == Theme::Dark);
            // Base-4 spacing.
            s.spacing.item_spacing = vec2(8.0, 8.0);
            s.spacing.button_padding = vec2(12.0, 6.0);
            s.spacing.interact_size.y = 32.0;
            s.spacing.menu_margin = Margin::same(6);
            s.spacing.window_margin = Margin::same(16);
            s.spacing.scroll = egui::style::ScrollStyle::thin();
            s.animation_time = 0.15;
            s.text_styles = [
                (TextStyle::Small, FontId::proportional(12.0)),
                (TextStyle::Body, FontId::proportional(14.0)),
                (TextStyle::Button, FontId::proportional(14.0)),
                (TextStyle::Monospace, FontId::monospace(13.5)),
                (TextStyle::Heading, FontId::new(26.0, bold())),
            ]
            .into();
        });
    }
    begin_frame(ctx);
}

/// Follows the system unless `CK_THEME` says `light` or `dark`.
fn theme_preference() -> egui::ThemePreference {
    match std::env::var("CK_THEME").as_deref() {
        Ok("light") => egui::ThemePreference::Light,
        Ok("dark") => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    }
}

/// Points the colour tokens at the current mode. Call first thing in every frame.
pub fn begin_frame(ctx: &egui::Context) {
    // Something else (a test harness, say) may have changed it since.
    let wanted = theme_preference();
    if wanted != egui::ThemePreference::System && ctx.options(|o| o.theme_preference) != wanted {
        ctx.set_theme(wanted);
    }
    color::set_dark(ctx.theme() == Theme::Dark);
}

/// Draws a violet ring around whatever has keyboard focus. Call last thing in every frame.
pub fn focus_ring(ctx: &egui::Context) {
    let Some(id) = ctx.memory(|m| m.focused()) else { return };
    let Some(r) = ctx.read_response(id) else { return };
    let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("focus ring"));
    let ring = Color32::from_rgba_unmultiplied(124, 58, 237, if color::is_dark() { 70 } else { 36 });
    let painter = ctx.layer_painter(layer).with_clip_rect(r.interact_rect.expand(6.0));
    let radius = CornerRadius::same(radius::CONTROL + 2);
    painter.rect_stroke(r.rect.expand(2.0), radius, Stroke::new(3.0, ring), StrokeKind::Outside);
}

fn fonts(system: Vec<Vec<u8>>) -> FontDefinitions {
    let mut f = FontDefinitions::default();
    let symbols = f.families[&FontFamily::Proportional].clone();
    let own: [(&str, FontFamily, &'static [u8]); 5] = [
        ("inter", FontFamily::Proportional, include_bytes!("../../../assets/fonts/Inter-Regular.ttf")),
        ("inter-medium", medium(), include_bytes!("../../../assets/fonts/Inter-Medium.ttf")),
        ("inter-semibold", bold(), include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf")),
        ("inter-italic", italic(), include_bytes!("../../../assets/fonts/Inter-Italic.ttf")),
        ("jetbrains-mono", FontFamily::Monospace, include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf")),
    ];
    for (name, family, data) in own {
        f.font_data.insert(name.into(), Arc::new(FontData::from_static(data)));
        // egui's own fonts stay behind ours for symbols and emoji.
        let mut list = vec![name.to_owned()];
        list.extend(symbols.iter().cloned());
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

const BUTTON_HEIGHT: f32 = 32.0;

/// The main action on a screen: obsidian fill, white text.
pub fn primary(ui: &mut Ui, enabled: bool, text: &str) -> Response {
    let text = RichText::new(text).color(color::on_obsidian()).family(medium());
    let button = Button::new(text).fill(color::obsidian()).stroke(Stroke::NONE);
    ui.add_enabled(enabled, button.min_size(vec2(0.0, BUTTON_HEIGHT)))
}

pub fn danger(ui: &mut Ui, enabled: bool, text: &str) -> Response {
    let text = RichText::new(text).color(Color32::WHITE).family(medium());
    // The same crimson in both modes: the lighter dark-mode red is too pale under white text.
    let button = Button::new(text).fill(Color32::from_rgb(0xBE, 0x12, 0x3C)).stroke(Stroke::NONE);
    ui.add_enabled(enabled, button.min_size(vec2(0.0, BUTTON_HEIGHT)))
}

/// Page title: 26 px semibold with slightly tightened letters.
pub fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(26.0).family(bold()).extra_letter_spacing(-0.6).color(color::text()));
}

/// Section heading: 16 px semibold.
pub fn subtitle(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).size(16.0).family(bold()).extra_letter_spacing(-0.16).color(color::text()));
}

/// Small uppercase label above a value.
pub fn caption(text: &str) -> RichText {
    RichText::new(text.to_uppercase()).size(11.0).family(medium()).extra_letter_spacing(0.66).color(color::muted())
}

pub fn muted(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.label(RichText::new(text).color(color::muted()))
}

pub fn error(ui: &mut Ui, text: &str) {
    if !text.is_empty() {
        note(ui, color::danger(), text);
    }
}

/// A message with a coloured bar beside it.
pub fn note(ui: &mut Ui, color: Color32, text: &str) {
    let frame = Frame::new()
        .fill(color::subtle())
        .stroke(Stroke::new(1.0, color::hairline()))
        .corner_radius(radius::CONTROL)
        .inner_margin(Margin { left: 14, right: 12, top: 8, bottom: 8 });
    let r = frame.show(ui, |ui| ui.label(RichText::new(text).color(color))).response;
    let bar = egui::Rect::from_min_size(r.rect.min, vec2(3.0, r.rect.height()));
    let rounding = CornerRadius { nw: radius::CONTROL, sw: radius::CONTROL, ne: 0, se: 0 };
    ui.painter().rect_filled(bar, rounding, color);
}

/// A flat panel with a hairline border.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(color::canvas())
        .stroke(Stroke::new(1.0, color::hairline()))
        .corner_radius(radius::CARD)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A slim bar with the percentage beside it.
pub fn progress(ui: &mut Ui, fraction: f32) {
    let fraction = fraction.clamp(0.0, 1.0);
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 52.0).max(40.0);
        let bar = ProgressBar::new(fraction).fill(color::accent()).corner_radius(4).desired_height(8.0);
        ui.add(bar.desired_width(width));
        ui.label(RichText::new(format!("{}%", (fraction * 100.0) as u32)).size(12.0).color(color::muted()));
    });
}

/// Outlines of small controls need more contrast than those of big ones.
fn outlined<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        for w in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active] {
            w.bg_stroke = Stroke::new(1.0, color::muted());
        }
        add(ui)
    })
    .inner
}

pub fn checkbox(ui: &mut Ui, checked: &mut bool, text: impl Into<String>) -> Response {
    outlined(ui, |ui| ui.checkbox(checked, text.into()))
}

pub fn radio(ui: &mut Ui, selected: bool, text: &str) -> Response {
    outlined(ui, |ui| ui.radio(selected, text))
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
                    ui.add_space(32.0);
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
    let frame = Frame::new()
        .fill(color::canvas())
        .stroke(Stroke::new(1.0, color::hairline()))
        .corner_radius(radius::MODAL)
        .inner_margin(24)
        .shadow(ctx.global_style().visuals.window_shadow);
    let modal = egui::Modal::new(egui::Id::unique("confirm")).frame(frame).show(ctx, |ui| {
        ui.set_width(420.0);
        ui.label(RichText::new(heading).size(18.0).family(bold()));
        ui.label(text);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let yes = danger(ui, true, action).clicked();
            let no = ui.add(Button::new("Cancel").min_size(vec2(0.0, BUTTON_HEIGHT))).clicked();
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
        ui.painter().circle_filled(c, 8.0, color::success());
        let points = [c + vec2(-3.5, 0.2), c + vec2(-1.0, 3.0), c + vec2(3.8, -3.0)];
        ui.painter().line(points.to_vec(), Stroke::new(2.0, color::canvas()));
    } else {
        ui.painter().circle_stroke(c, 7.0, Stroke::new(1.5, color::muted()));
    }
}

/// A navigation item: a soft violet pill with a violet edge while selected.
pub fn nav_item(ui: &mut Ui, selected: bool, name: &str, count: &str) -> Response {
    let text = RichText::new(name)
        .color(if selected { color::text() } else { color::secondary() })
        .family(if selected { medium() } else { FontFamily::Proportional });
    let button = Button::new(text)
        .shortcut_text(RichText::new(count).color(color::muted()))
        .fill(if selected { color::accent_soft() } else { Color32::TRANSPARENT })
        .stroke(Stroke::NONE)
        .frame_when_inactive(selected)
        .min_size(vec2(ui.available_width(), 32.0));
    let r = ui.add(button);
    if selected {
        let bar = egui::Rect::from_min_size(r.rect.min + vec2(0.0, 7.0), vec2(3.0, r.rect.height() - 14.0));
        ui.painter().rect_filled(bar, 2.0, color::accent());
    }
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, name));
    r
}

/// One of a row of choices, as a pill.
pub fn tab(ui: &mut Ui, selected: bool, name: &str) -> Response {
    let (fill, ink, line) = if selected {
        (color::accent_soft(), color::text(), color::accent())
    } else {
        (color::canvas(), color::secondary(), color::hairline())
    };
    let button =
        Button::new(RichText::new(name).color(ink)).fill(fill).stroke(Stroke::new(1.0, line)).corner_radius(16);
    let r = ui.add(button);
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, name));
    r
}

/// Highlights a selected row: soft violet fill and a violet bar on the left.
pub fn selected_row(ui: &Ui, rect: egui::Rect) {
    let bar = egui::Rect::from_min_size(rect.min, vec2(2.0, rect.height()));
    let rounding = CornerRadius { nw: radius::CONTROL, sw: radius::CONTROL, ne: 0, se: 0 };
    ui.painter().rect_filled(bar, rounding, color::accent());
}
