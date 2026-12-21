//! The ContinuumKey application that runs from the USB drive.

mod clip;
mod credentials;
mod encyclopedia;
mod reader;
mod records;
mod session;
mod settings;
mod setup;
mod upkeep;
mod viewer;

use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use ck_core::crypto::KdfParams;
use ck_core::drive::Drive;
use ck_core::vault::{SecondFactor, Vault};
use ck_core::{Progress, date, files};
use ck_ui::{Task, color, column, error, finished, muted, note, primary, title};
use eframe::egui::{self, Align2, CentralPanel, Frame, Key, Margin, RichText, TextEdit, TextureHandle, Ui, vec2};
use zeroize::{Zeroize, Zeroizing};

use clip::Clip;
use encyclopedia::Encyclopedia;
use session::Session;
use setup::Setup;

pub struct App {
    drive: Drive,
    logo: TextureHandle,
    screen: Screen,
    clip: Clip,
    /// Lives outside the session so that downloads continue while locked. It holds
    /// nothing secret.
    encyclopedia: Encyclopedia,
    last_activity: Activity,
    last_drive_check: Instant,
    kdf: KdfParams,
}

/// Measured on two clocks: one can't be set back, the other keeps running while the
/// computer sleeps.
struct Activity(Instant, SystemTime);

impl Activity {
    fn now() -> Self {
        Self(Instant::now(), SystemTime::now())
    }
    fn idle(&self) -> Duration {
        self.0.elapsed().max(self.1.elapsed().unwrap_or_default())
    }
}

enum Screen {
    NotPrepared,
    Setup(Box<Setup>),
    Unlock(Unlock),
    Open(Box<Session>),
}

#[derive(Default)]
struct Unlock {
    passphrase: Zeroizing<String>,
    second: Zeroizing<String>,
    read_only: bool,
    authenticator: bool,
    error: String,
    /// Why the vault was locked, if it wasn't the user's doing.
    notice: String,
    task: Option<Task<Vault>>,
    focused: bool,
}

/// What a screen wants the app to do next.
#[allow(clippy::large_enum_variant)] // short-lived; never stored
enum Next {
    Stay,
    Open(Vault),
    Lock(String),
}

impl App {
    /// `root` overrides where to look for the prepared drive.
    pub fn new(ctx: &egui::Context, root: Option<&Path>) -> Self {
        Self::with_kdf(ctx, root, KdfParams::default())
    }

    /// Lets tests use cheap key stretching.
    pub fn with_kdf(ctx: &egui::Context, root: Option<&Path>, kdf: KdfParams) -> Self {
        let drive = root.map(Drive::new).or_else(Drive::find).unwrap_or_else(|| Drive::new(""));
        let mut app = Self {
            encyclopedia: Encyclopedia::new(drive.library_dir()),
            drive,
            logo: ck_ui::logo(ctx),
            screen: Screen::NotPrepared,
            clip: Clip::default(),
            last_activity: Activity::now(),
            last_drive_check: Instant::now(),
            kdf,
        };
        app.screen = app.closed_screen(String::new());
        app
    }

    fn closed_screen(&self, notice: String) -> Screen {
        let vault = self.drive.vault_dir();
        if self.drive.root.as_os_str().is_empty() || !self.drive.is_prepared() {
            Screen::NotPrepared
        } else if Vault::exists(&vault) {
            let authenticator = Vault::has_authenticator(&vault);
            Screen::Unlock(Unlock { authenticator, notice, ..Unlock::default() })
        } else {
            Screen::Setup(Box::new(Setup::new(vault, self.kdf)))
        }
    }

    fn lock(&mut self, ctx: &egui::Context, notice: String) {
        if let Screen::Open(session) = &mut self.screen {
            session.save_draft();
        }
        self.clip.clear();
        self.encyclopedia.close_reader();
        // Dropping the session wipes the key and the records.
        self.screen = self.closed_screen(notice);
        // Text boxes keep an undo history; that must go too.
        ctx.data_mut(|d| d.clear());
        ctx.request_repaint();
    }

    fn watch(&mut self, ctx: &egui::Context) {
        // Before noticing the key press that woke the computer up.
        let idle = self.last_activity.idle();
        let active = ctx.input(|i| !i.events.is_empty() || i.pointer.is_moving());
        if active {
            self.last_activity = Activity::now();
        }
        self.clip.tick(ctx);
        if self.last_drive_check.elapsed() > Duration::from_secs(2) {
            self.last_drive_check = Instant::now();
            match &self.screen {
                Screen::Open(_) if !Vault::exists(&self.drive.vault_dir()) => {
                    return self.lock(ctx, "Locked because the drive was removed.".into());
                }
                Screen::NotPrepared => self.screen = self.closed_screen(String::new()),
                Screen::Unlock(_) | Screen::Setup(_) if !self.drive.is_prepared() => {
                    self.screen = Screen::NotPrepared;
                }
                _ => {}
            }
        }
        if let Screen::Open(session) = &self.screen {
            let limit = session.vault.index().settings.auto_lock_minutes;
            if limit > 0 && idle > Duration::from_secs(u64::from(limit) * 60) && !session.busy() {
                self.lock(ctx, format!("Locked after {limit} minutes without use."));
            }
        }
        ctx.request_repaint_after(Duration::from_secs(2));
    }

    fn not_prepared(&self, ui: &mut Ui) {
        column(ui, 560.0, |ui| {
            self.header(ui);
            title(ui, "This isn't a ContinuumKey drive");
            ui.label("ContinuumKey runs from a USB drive that was prepared by its installer, and stores nothing anywhere else.");
            note(
                ui,
                ck_ui::color::warning(),
                "If you just unplugged the drive, plug it back in. Otherwise run ContinuumKey-Setup to prepare one.",
            );
            muted(ui, "If you copied this program off the drive, start it with:  --root <path of the drive>");
        });
    }

    fn header(&self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.image((self.logo.id(), vec2(112.0, 112.0)));
            ui.label(RichText::new("ContinuumKey").size(28.0).family(ck_ui::bold()).extra_letter_spacing(-0.7));
        });
        ui.add_space(12.0);
    }
}

impl Unlock {
    fn show(&mut self, ui: &mut Ui, drive: &Drive) -> Next {
        if let Some(result) = finished(&mut self.task) {
            match result {
                Ok(vault) => return Next::Open(vault),
                Err(e) => self.error = e,
            }
        }
        let busy = self.task.is_some();
        if !self.notice.is_empty() {
            note(ui, ck_ui::color::warning(), &self.notice);
        }
        let mut submit = false;
        ui.add_enabled_ui(!busy, |ui| {
            let label = ui.label("Passphrase");
            let r = secret_edit(ui, &mut self.passphrase, "").labelled_by(label.id);
            if !std::mem::replace(&mut self.focused, true) {
                r.request_focus();
            }
            submit |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(4.0);

            let name = if self.authenticator { "Authenticator code or key-card code" } else { "Key-card code" };
            let label = ui.label(name);
            let hint = if self.authenticator { "123456  or  XXXX-XXXX-…" } else { "XXXX-XXXX-XXXX-…" };
            let r = ui
                .add(TextEdit::singleline(&mut *self.second).hint_text(hint).desired_width(f32::INFINITY))
                .labelled_by(label.id);
            submit |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.button("Use a key file…").clicked()
                && let Some(path) = rfd::FileDialog::new().add_filter("Key file", &["ckkey", "txt"]).pick_file()
            {
                match read_key_file(&path) {
                    Ok(code) => {
                        self.second = code;
                        self.error.clear();
                    }
                    Err(e) => self.error = e,
                }
            }
            ui.add_space(4.0);
            ui.checkbox(&mut self.read_only, "Read-only: change nothing on the drive");
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let ready = !self.passphrase.is_empty() && !self.second.trim().is_empty();
            submit |= primary(ui, ready && !busy, "Unlock").clicked();
            submit &= ready && !busy;
            if busy {
                ui.spinner();
                muted(ui, "Checking. This is slow on purpose, to hinder guessing.");
            }
        });
        error(ui, &self.error);
        if self.authenticator {
            ui.add_space(8.0);
            muted(
                ui,
                format!(
                    "This computer's clock says {}. Authenticator codes only work if that is right.",
                    date::format_datetime(date::unix_now())
                ),
            );
        }
        ui.add_space(8.0);
        muted(ui, "On a computer you don't trust, someone may record what you type. Prefer your own when you can.");

        if submit {
            self.error.clear();
            self.notice.clear();
            let (dir, passphrase, read_only) = (drive.vault_dir(), self.passphrase.clone(), self.read_only);
            match SecondFactor::parse(&self.second) {
                Ok(second) => {
                    self.task = Some(Task::spawn(ui.ctx(), move |_: &Progress| {
                        Vault::open(&dir, &passphrase, &second, date::unix_now(), read_only).map_err(|e| e.to_string())
                    }));
                }
                Err(e) => self.error = e.to_string(),
            }
        }
        Next::Stay
    }
}

fn read_key_file(path: &Path) -> Result<Zeroizing<String>, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > 4096 {
        return Err("That isn't a ContinuumKey key file.".into());
    }
    let text = Zeroizing::new(std::fs::read_to_string(path).map_err(|e| e.to_string())?);
    Ok(ck_core::crypto::CardSecret::from_key_file(&text).map_err(|e| e.to_string())?.to_code())
}

fn secret_edit(ui: &mut Ui, text: &mut String, hint: &str) -> egui::Response {
    // Reserve room so that typing doesn't leave copies behind as the text grows.
    if text.capacity() < 256 {
        let mut bigger = String::with_capacity(512);
        bigger.push_str(text);
        std::mem::replace(text, bigger).zeroize();
    }
    let show_id = ui.scope_id().with(("reveal", ui.next_auto_id()));
    let mut shown = ui.data(|d| d.get_temp(show_id)).unwrap_or(false);
    ui.horizontal(|ui| {
        let width = ui.available_width() - 76.0;
        let edit = TextEdit::singleline(text).password(!shown).hint_text(hint).desired_width(width);
        let r = ui.add(edit);
        if ui.add_sized([60.0, 30.0], egui::Button::new(if shown { "Hide" } else { "Show" })).clicked() {
            shown = !shown;
            ui.data_mut(|d| d.insert_temp(show_id, shown));
        }
        r
    })
    .inner
}

/// Refuses to put decrypted data or keys on the drive they came from.
fn check_not_on_drive(path: &Path, drive: &Drive) -> Result<(), String> {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.into());
    let folder = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
    if real(folder).starts_with(real(&drive.root)) {
        Err("Choose a place that isn't on the ContinuumKey drive.".into())
    } else {
        Ok(())
    }
}

/// Saves a key file next to nothing: anywhere but this drive.
fn save_key_file(card: &ck_core::crypto::CardSecret, drive: &Drive) -> Option<Result<(), String>> {
    let path = rfd::FileDialog::new().set_file_name("continuumkey.ckkey").save_file()?;
    Some(
        check_not_on_drive(&path, drive)
            .and_then(|()| files::write_atomic(&path, card.to_key_file().as_bytes(), false).map_err(|e| e.to_string())),
    )
}

impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        ck_ui::color::canvas().to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ck_ui::begin_frame(&ctx);
        self.watch(&ctx);
        self.encyclopedia.poll(&ctx);
        let frame = Frame::new().fill(ck_ui::color::canvas()).inner_margin(Margin::same(0));
        let next = CentralPanel::default().frame(frame).show(ui, |ui| match &mut self.screen {
            Screen::NotPrepared => {
                self.not_prepared(ui);
                Next::Stay
            }
            Screen::Setup(setup) => column(ui, 600.0, |ui| {
                ui.vertical_centered(|ui| ui.image((self.logo.id(), vec2(88.0, 88.0))));
                setup.show(ui, &self.drive)
            }),
            Screen::Unlock(_) => column(ui, 460.0, |ui| {
                self.header(ui);
                let Screen::Unlock(unlock) = &mut self.screen else { unreachable!() };
                unlock.show(ui, &self.drive)
            }),
            Screen::Open(session) => session.show(ui, &self.drive, &self.logo, &mut self.clip, &mut self.encyclopedia),
        });
        match next.inner {
            Next::Stay => {}
            Next::Open(vault) => {
                self.last_activity = Activity::now();
                ctx.data_mut(|d| d.clear());
                self.screen = Screen::Open(Box::new(Session::new(vault)));
                ctx.request_repaint();
            }
            Next::Lock(why) => self.lock(&ctx, why),
        }
        let version = format!("v{}", ck_core::VERSION);
        if !matches!(self.screen, Screen::Open(_)) {
            let at = ctx.content_rect().right_bottom() - vec2(10.0, 8.0);
            let small = egui::FontId::proportional(12.0);
            ui.painter().text(at, Align2::RIGHT_BOTTOM, version, small, color::muted());
        }
        ck_ui::focus_ring(&ctx);
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Screen::Open(session) = &mut self.screen {
            session.save_draft();
        }
        self.clip.clear();
    }
}
