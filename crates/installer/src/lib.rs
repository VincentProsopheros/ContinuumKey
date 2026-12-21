//! The installer: turns a whole USB drive into a ContinuumKey.

pub mod disks;
pub mod install;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use ck_core::drive::Drive;
use ck_core::vault::Vault;
use ck_core::{Progress, human_size};
use ck_ui::{Task, card, color, column, danger, error, finished, muted, note, primary, right, subtitle, title};
use eframe::egui::{
    self, Button, CentralPanel, CursorIcon, Frame, RichText, Sense, Stroke, StrokeKind, TextEdit, TextureHandle, Ui,
    vec2,
};

use disks::{Disk, MIN_SIZE};
use install::{Payload, app_path};

/// What the user must type before a drive is erased.
const CONFIRMATION: &str = "ERASE";

pub struct Installer {
    logo: TextureHandle,
    payload: Result<Payload, String>,
    disks: Vec<Disk>,
    listing: Option<Task<Vec<Disk>>>,
    listed: Option<Instant>,
    step: Step,
    error: String,
}

enum Step {
    Choose,
    /// A drive that is already a ContinuumKey: update it, check it or start over.
    Existing(Disk, PathBuf, Option<Task<Vec<String>>>, Option<Vec<String>>),
    Confirm(Disk, String),
    Working(&'static str, Option<Task<PathBuf>>),
    Done(PathBuf),
}

impl Installer {
    pub fn new(ctx: &egui::Context, payload: Result<Payload, String>) -> Self {
        Self {
            logo: ck_ui::logo(ctx),
            payload,
            disks: Vec::new(),
            listing: None,
            listed: None,
            step: Step::Choose,
            error: String::new(),
        }
    }

    /// Shows these drives instead of looking for real ones.
    pub fn with_disks(mut self, disks: Vec<Disk>) -> Self {
        self.disks = disks;
        self.listed = Some(Instant::now() + Duration::from_secs(3600));
        self
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        match finished(&mut self.listing) {
            Some(Ok(disks)) => {
                self.disks = disks;
                self.listed = Some(Instant::now());
            }
            Some(Err(e)) => {
                self.error = e;
                self.listed = Some(Instant::now());
            }
            None => {}
        }
        // Keep looking, so that a drive appears soon after it is plugged in.
        let due = self.listed.is_none_or(|t| t.elapsed() > Duration::from_secs(3));
        if matches!(self.step, Step::Choose) && due && self.listing.is_none() {
            self.listing = Some(Task::spawn(ctx, |_: &Progress| disks::list()));
        }
        ctx.request_repaint_after(Duration::from_secs(1));
    }

    fn start(&mut self, ctx: &egui::Context, what: &'static str, target: Target) {
        let Ok(payload) = self.payload.clone() else { return };
        self.error.clear();
        self.step = Step::Working(
            what,
            Some(Task::spawn(ctx, move |p: &Progress| {
                let root = match target {
                    Target::Erase(disk) => disks::erase(&disk)?,
                    Target::Update(root) => root,
                };
                payload.install(&root, p).map(|()| root)
            })),
        );
    }

    fn show(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.image((self.logo.id(), vec2(64.0, 64.0)));
            ui.vertical(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new("ContinuumKey Setup").size(26.0).family(ck_ui::bold()));
                muted(ui, "Turns a USB drive into an encrypted store for the records you'd need in an emergency.");
            });
        });
        ui.add_space(12.0);
        error(ui, &self.error);
        if let Err(e) = &self.payload {
            return error(ui, e);
        }
        match std::mem::replace(&mut self.step, Step::Choose) {
            Step::Choose => self.choose(ui),
            Step::Existing(disk, root, check, result) => self.existing(ui, disk, root, check, result),
            Step::Confirm(disk, typed) => self.confirm(ui, disk, typed),
            Step::Working(what, mut task) => match finished(&mut task) {
                Some(Ok(root)) => self.step = Step::Done(root),
                Some(Err(e)) => {
                    self.error = e;
                    self.listed = None;
                }
                None => {
                    title(ui, what);
                    let progress = task.as_ref().map_or(0.0, |t| t.progress.fraction());
                    ui.add(ck_ui::progress(progress).show_percentage());
                    muted(
                        ui,
                        "Don't unplug the drive. If the system asks for permission, that is this installer wanting to format it.",
                    );
                    self.step = Step::Working(what, task);
                }
            },
            Step::Done(root) => self.done(ui, root),
        }
    }

    fn choose(&mut self, ui: &mut Ui) {
        title(ui, "Choose a USB drive");
        ui.label("The whole drive will be used for ContinuumKey, and everything on it now will be erased. Use a new drive from a brand you know.");
        muted(
            ui,
            "Any size from 1 GB works for records. For Wikipedia, allow 64 GB for text only, or 256 GB for the full edition with pictures.",
        );
        if self.listed.is_none() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Looking for USB drives…");
            });
        } else if self.disks.is_empty() {
            note(ui, color::warning(), "No USB drive found. Plug one in; it will appear here.");
        }
        let mut chosen = None;
        for disk in &self.disks {
            let usable = !disk.read_only && disk.size >= MIN_SIZE;
            if disk_row(ui, disk, usable).clicked() && usable {
                chosen = Some(disk.clone());
            }
        }
        if let Some(disk) = chosen {
            self.error.clear();
            let prepared = disk.volumes.iter().filter_map(|v| v.path.clone()).find(|p| Drive::new(p).is_prepared());
            self.step = match prepared {
                Some(root) => Step::Existing(disk, root, None, None),
                None => Step::Confirm(disk, String::new()),
            };
        }
        if let Ok(payload) = &self.payload {
            let missing: Vec<&str> = [("windows", "Windows"), ("macos", "Mac"), ("linux", "Linux")]
                .iter()
                .filter(|(id, _)| !payload.supports(id))
                .map(|(_, name)| *name)
                .collect();
            if !missing.is_empty() {
                ui.add_space(8.0);
                note(
                    ui,
                    color::warning(),
                    &format!(
                        "This copy of the installer has no program for {}. The drive won't open on those computers. Use the complete installer if you can.",
                        missing.join(" or ")
                    ),
                );
            }
        }
    }

    fn existing(
        &mut self,
        ui: &mut Ui,
        disk: Disk,
        root: PathBuf,
        mut check: Option<Task<Vec<String>>>,
        mut result: Option<Vec<String>>,
    ) {
        match finished(&mut check) {
            Some(Ok(bad)) => result = Some(bad),
            Some(Err(e)) => self.error = e,
            None => {}
        }
        title(ui, "This is already a ContinuumKey drive");
        let drive = Drive::new(&root);
        let version = drive.info().map(|i| i.app_version).unwrap_or_default();
        muted(ui, format!("{} ({}), version {version}", disk.name, human_size(disk.size)));
        let new = self.payload.as_ref().map(|p| p.version.clone()).unwrap_or_default();
        let mut next = None;
        let idle = check.is_none();
        card(ui, |ui| {
            subtitle(ui, "Update the programs");
            ui.label(format!("Installs version {new}. Records and downloaded encyclopedias are kept."));
            if primary(ui, idle, "Update").clicked() {
                next = Some(true);
            }
        });
        card(ui, |ui| {
            subtitle(ui, "Check the programs");
            ui.label("Do this if the drive has been out of your hands, before typing your passphrase into it.");
            if ui.add_enabled(idle, Button::new("Check")).clicked() {
                // Compare with this installer, not with a list on the drive that
                // whoever changed the programs could have changed as well.
                let (payload, root) = (self.payload.clone(), root.clone());
                check = Some(Task::spawn(ui.ctx(), move |p: &Progress| payload?.compare(&root, p)));
            }
            if let Some(task) = &check {
                ui.add(ck_ui::progress(task.progress.fraction()));
            }
            match &result {
                Some(bad) if bad.is_empty() => {
                    note(ui, color::success(), "The programs are exactly those of this installer.")
                }
                Some(bad) => note(
                    ui,
                    color::danger(),
                    &format!(
                        "Different from this installer's: {}. If you didn't install another version, choose Update to replace them.",
                        bad.join(", ")
                    ),
                ),
                None => {}
            }
        });
        card(ui, |ui| {
            subtitle(ui, "Erase and start over");
            if Vault::exists(&drive.vault_dir()) {
                ui.colored_label(color::danger(), "There is a vault on this drive. Erasing destroys it.");
            }
            if ui.add_enabled(idle, Button::new("Erase…")).clicked() {
                next = Some(false);
            }
        });
        if ui.button("Back").clicked() {
            return;
        }
        match next {
            Some(true) => self.start(ui.ctx(), "Updating", Target::Update(root)),
            Some(false) => self.step = Step::Confirm(disk, String::new()),
            None => self.step = Step::Existing(disk, root, check, result),
        }
    }

    fn confirm(&mut self, ui: &mut Ui, disk: Disk, mut typed: String) {
        title(ui, "Erase this drive?");
        disk_row(ui, &disk, false);
        if disk.used() > 50_000_000 {
            note(
                ui,
                color::danger(),
                &format!("It holds {} of files. They will be gone for good.", human_size(disk.used())),
            );
        } else {
            note(ui, color::warning(), "Everything on it will be gone for good.");
        }
        let label = ui.label(format!("Type {CONFIRMATION} to continue"));
        ui.add(TextEdit::singleline(&mut typed).desired_width(160.0)).labelled_by(label.id);
        ui.add_space(8.0);
        let ready = typed.trim().eq_ignore_ascii_case(CONFIRMATION);
        let (erase, back) =
            ui.horizontal(|ui| (danger(ui, ready, "Erase and install").clicked(), ui.button("Back").clicked())).inner;
        if erase {
            self.start(ui.ctx(), "Preparing the drive", Target::Erase(disk));
        } else if !back {
            self.step = Step::Confirm(disk, typed);
        }
    }

    fn done(&mut self, ui: &mut Ui, root: PathBuf) {
        title(ui, "The drive is ready");
        note(ui, color::success(), "Every file was written and checked.");
        ui.label(
            "Next, start ContinuumKey from the drive to choose a passphrase and make your key card. Have a pen ready.",
        );
        muted(ui, "Consider preparing a second drive as well, to keep a backup somewhere else.");
        let app = app_path(&root);
        let mut again = false;
        ui.horizontal(|ui| {
            if primary(ui, app.exists(), "Start ContinuumKey").clicked() {
                match start_app(&app) {
                    Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(e) => self.error = e,
                }
            }
            again = ui.button("Prepare another drive").clicked();
        });
        if again {
            self.listed = None;
        } else {
            self.step = Step::Done(root);
        }
    }
}

enum Target {
    Erase(Disk),
    Update(PathBuf),
}

fn start_app(app: &Path) -> Result<(), String> {
    Command::new(app).spawn().map(|_| ()).map_err(|e| format!("ContinuumKey couldn't be started: {e}"))
}

fn disk_row(ui: &mut Ui, disk: &Disk, enabled: bool) -> egui::Response {
    let frame = Frame::new()
        .fill(color::canvas())
        .stroke(Stroke::new(1.0, color::hairline()))
        .corner_radius(ck_ui::radius::CARD)
        .inner_margin(16);
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.vertical(|ui| {
            let name = if disk.name.is_empty() { "USB drive" } else { &disk.name };
            ui.horizontal(|ui| {
                ui.label(RichText::new(name).size(16.0).family(ck_ui::bold()));
                right(ui, |ui| ui.label(RichText::new(human_size(disk.size)).size(15.0)));
            });
            let volumes: Vec<String> = disk
                .volumes
                .iter()
                .map(|v| {
                    let at = v.path.as_ref().map(|p| format!("{} ", p.display())).unwrap_or_default();
                    format!("{at}{}", v.label).trim().to_owned()
                })
                .filter(|v| !v.is_empty())
                .collect();
            let contents = if volumes.is_empty() { "empty or unreadable".into() } else { volumes.join(", ") };
            muted(ui, format!("{contents}  ·  {} in use", human_size(disk.used())));
            if disk.read_only {
                ui.colored_label(color::warning(), "Write-protected: look for a small switch on the drive.");
            } else if disk.size < MIN_SIZE {
                ui.colored_label(color::warning(), "Too small.");
            }
        });
    });
    let r = shown.response.interact(if enabled { Sense::click() } else { Sense::hover() });
    if enabled {
        let name = format!("Choose {}", disk.name);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if r.hovered() || r.has_focus() {
            ui.painter().rect_stroke(
                r.rect,
                ck_ui::radius::CARD,
                Stroke::new(1.0, color::strong()),
                StrokeKind::Inside,
            );
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
    }
    r
}

impl eframe::App for Installer {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ck_ui::begin_frame(&ctx);
        self.refresh(&ctx);
        // Closing now would leave a half-prepared drive.
        if matches!(self.step, Step::Working(..)) && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        CentralPanel::default().frame(Frame::new().fill(ck_ui::color::canvas())).show(ui, |ui| {
            column(ui, 640.0, |ui| self.show(ui));
        });
        ck_ui::focus_ring(&ctx);
    }
}
