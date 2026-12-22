//! Backups, integrity checks, practice and paper copies.

use std::path::{Path, PathBuf};

use ck_core::drive::Drive;
use ck_core::model::{BackupRecord, Category, Entry};
use ck_core::vault::{BackupReport, SecondFactor, Vault, copy_library, copy_vault};
use ck_core::{Progress, date, files, library, report};
use ck_ui::{Task, card, color, confirm, error, finished, muted, note, primary, subtitle, title};
use eframe::egui::{self, Button, ComboBox, Label, RichText, ScrollArea, TextEdit, Ui};
use zeroize::Zeroizing;

use crate::{check_not_on_drive, secret_edit};

/// How many earlier backups to remember.
const REMEMBERED: usize = 8;

#[derive(Default)]
struct Findings {
    programs: Vec<String>,
    attachments: Vec<String>,
    foreign: Vec<String>,
}

/// A paper copy waiting for the user to agree that it isn't encrypted.
enum Paper {
    Records,
    Sheet(String),
}

#[derive(Default)]
pub struct Upkeep {
    /// The backup, and a remark if the library couldn't go with it.
    backup: Option<Task<(BackupRecord, String)>>,
    with_library: bool,
    verify: Option<Task<BackupReport>>,
    report: Option<Result<BackupReport, String>>,
    check: Option<Task<Findings>>,
    findings: Option<Findings>,

    passphrase: Zeroizing<String>,
    card: Zeroizing<String>,
    practice: Option<Task<()>>,
    practised: Option<Result<(), String>>,

    print: Vec<Category>,
    /// Whose records to print; `None` for everyone's.
    print_owner: Option<String>,
    print_hidden: bool,
    paper: Option<Paper>,
    message: String,
    error: String,
}

fn when(t: i64) -> String {
    if t == 0 { "never".into() } else { date::format_date(t) }
}

impl Upkeep {
    pub fn busy(&self) -> bool {
        self.backup.is_some() || self.check.is_some() || self.verify.is_some() || self.practice.is_some()
    }

    /// Collects finished work. Called whichever page is open: work left uncollected would
    /// count as busy, and keep the vault from locking.
    pub fn poll(&mut self, vault: &mut Vault) {
        match finished(&mut self.backup) {
            Some(Ok((record, remark))) => {
                let path = &record.path;
                self.message = format!(
                    "Backed up to {path}. It is encrypted, and opens with today's passphrase and card. {remark}"
                );
                let _ = vault.update(|i| {
                    i.settings.last_backup = record.date;
                    i.settings.backups.retain(|b| b.path != record.path);
                    i.settings.backups.insert(0, record);
                    i.settings.backups.truncate(REMEMBERED);
                });
            }
            Some(Err(e)) => self.error = e,
            None => {}
        }
        match finished(&mut self.check) {
            Some(Ok(findings)) => {
                self.findings = Some(findings);
                let _ = vault.update(|i| i.settings.last_verified = date::unix_now());
            }
            Some(Err(e)) => self.error = e,
            None => {}
        }
        if let Some(result) = finished(&mut self.verify) {
            self.report = Some(result);
        }
        if let Some(result) = finished(&mut self.practice) {
            if result.is_ok() {
                self.passphrase = Zeroizing::default();
                self.card = Zeroizing::default();
                let _ = vault.update(|i| i.settings.last_card_use = date::unix_now());
            }
            self.practised = Some(result);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, vault: &mut Vault, drive: &Drive) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            title(ui, "Backup & checks");
            error(ui, &self.error);
            if !self.message.is_empty() {
                note(ui, color::success(), &self.message);
            }
            self.backup_card(ui, vault, drive);
            self.check_card(ui, vault, drive);
            self.practice_card(ui, vault);
            self.sheet_card(ui, vault);
            self.print_card(ui, vault);
        });
        self.confirm_paper(ui, vault, drive);
    }

    fn start(&mut self) {
        self.message.clear();
        self.error.clear();
        self.report = None;
    }

    fn back_up(&mut self, ctx: &egui::Context, folder: &Path, drive: &Drive) {
        self.start();
        if let Err(e) = check_not_on_drive(folder, drive) {
            self.error = format!("{e} A backup on the same drive would be lost with it.");
            return;
        }
        let name = format!("ContinuumKey-Backup-{}", date::format_date(date::unix_now()));
        let (from, to) = (drive.vault_dir(), files::unused_path(&folder.join(name)));
        let library = self.with_library.then(|| drive.library_dir()).filter(|l| l.is_dir());
        self.backup = Some(Task::spawn(ctx, move |p: &Progress| {
            copy_vault(&from, &to, p).map_err(|e| e.to_string())?;
            // The records are safe by now, so trouble with the library is only a remark.
            let copied = library.map(|l| copy_library(&l, &to.join("library"), p));
            let remark = match &copied {
                Some(Err(e)) => format!("The library wasn't copied: {e}"),
                _ => String::new(),
            };
            let path = to.to_string_lossy().into_owned();
            let library = matches!(copied, Some(Ok(())));
            Ok((BackupRecord { path, date: date::unix_now(), library }, remark))
        }));
    }

    fn verify(&mut self, ctx: &egui::Context, vault: &Vault, path: PathBuf) {
        self.start();
        let check = vault.backup_check();
        self.verify = Some(Task::spawn(ctx, move |p: &Progress| check.run(&path, p).map_err(|e| e.to_string())));
    }

    fn backup_card(&mut self, ui: &mut Ui, vault: &Vault, drive: &Drive) {
        card(ui, |ui| {
            subtitle(ui, "Backup");
            ui.label("USB drives fail, and get lost. Keep an encrypted copy on another drive, in another building if you can. To use it, prepare a new drive with the installer and choose Restore.");
            muted(ui, format!("Last backup: {}", when(vault.index().settings.last_backup)));
            let running = self.backup.as_ref().map(|t| &t.progress).or(self.verify.as_ref().map(|t| &t.progress));
            if let Some(progress) = running {
                ck_ui::progress(ui, progress.fraction());
                if ui.button("Cancel").clicked() {
                    progress.cancel();
                }
                return;
            }
            let backups = &vault.index().settings.backups;
            ck_ui::checkbox(ui, &mut self.with_library, "Include the library (encyclopedias, guides and maps)");
            ui.horizontal_wrapped(|ui| {
                if primary(ui, true, "Back up to…").clicked()
                    && let Some(folder) = rfd::FileDialog::new().set_title("Where should the backup go?").pick_folder()
                {
                    self.back_up(ui.ctx(), &folder, drive);
                }
                let last = backups.first().and_then(|b| Path::new(&b.path).parent());
                if let Some(folder) = last
                    && ui.button(format!("Back up to {} again", folder.display())).clicked()
                {
                    if folder.is_dir() {
                        self.back_up(ui.ctx(), folder, drive);
                    } else {
                        self.start();
                        let folder = folder.display();
                        self.error =
                            format!("{folder} isn't available. Plug in the drive it is on, or choose another place.");
                    }
                }
            });

            ui.add_space(4.0);
            ui.label(ck_ui::caption("Earlier backups"));
            let mut check = None;
            for b in backups {
                ui.horizontal(|ui| {
                    if ui.small_button("Check").clicked() {
                        check = Some(PathBuf::from(&b.path));
                    }
                    let library = if b.library { ", with library" } else { "" };
                    ui.label(format!("{}{library}", date::format_date(b.date)));
                    ui.add(Label::new(RichText::new(&b.path).color(color::muted())).truncate());
                });
            }
            if ui.button("Check another backup…").clicked() {
                check = rfd::FileDialog::new().set_title("Choose the backup folder").pick_folder();
            }
            if let Some(path) = check {
                self.verify(ui.ctx(), vault, path);
            }
            match &self.report {
                Some(Ok(r)) => show_report(ui, r),
                Some(Err(e)) => error(ui, e),
                None => {}
            }
        });
    }

    fn check_card(&mut self, ui: &mut Ui, vault: &Vault, drive: &Drive) {
        card(ui, |ui| {
            subtitle(ui, "Check this drive");
            ui.label("Reads every record, file and program to catch damage early. Do this twice a year: flash memory slowly fades when it isn't plugged in.");
            muted(ui, format!("Last check: {}", when(vault.index().settings.last_verified)));
            if let Some(free) = library::free_space(&drive.root) {
                muted(ui, format!("Free space: {}", ck_core::human_size(free)));
            }
            if let Some(task) = &self.check {
                ck_ui::progress(ui, task.progress.fraction());
                if ui.button("Cancel").clicked() {
                    task.progress.cancel();
                }
            } else if ui.button("Check now").clicked() {
                self.start();
                self.findings = None;
                let (blobs, attachments, drive) = (vault.blobs(), vault.attachments(), drive.clone());
                self.check = Some(Task::spawn(ui.ctx(), move |p: &Progress| {
                    let programs = drive.verify_programs(p).map_err(|e| e.to_string())?;
                    p.set(0);
                    let attachments = blobs.verify(&attachments, p).map_err(|e| e.to_string())?;
                    Ok(Findings { programs, attachments, foreign: drive.foreign_files() })
                }));
            }
            let Some(f) = &self.findings else { return };
            if f.programs.is_empty() && f.attachments.is_empty() {
                note(ui, color::success(), "Everything on the drive is intact.");
            }
            if !f.attachments.is_empty() {
                let text = format!(
                    "Damaged files: {}. Restore them from a backup, and replace this drive.",
                    f.attachments.join(", ")
                );
                note(ui, color::danger(), &text);
            }
            if !f.programs.is_empty() {
                let text = format!(
                    "Damaged or altered programs: {}. If someone else had this drive, don't trust it: run the installer's Update from a computer you trust before entering your passphrase again.",
                    f.programs.join(", ")
                );
                note(ui, color::danger(), &text);
            }
            if !f.foreign.is_empty() {
                let text = format!(
                    "Not part of ContinuumKey: {}. This drive should hold nothing else. Don't open files you don't recognise.",
                    f.foreign.join(", ")
                );
                note(ui, color::warning(), &text);
            }
        });
    }

    fn practice_card(&mut self, ui: &mut Ui, vault: &Vault) {
        card(ui, |ui| {
            subtitle(ui, "Practise unlocking");
            ui.label("Fetch your key card from where you keep it, and type both. Better to find out now that a card is lost or a passphrase forgotten: a backup or a new card can still be made while the vault is open.");
            muted(ui, format!("Key card last used: {}", when(vault.index().settings.last_card_use)));
            if self.practice.is_some() {
                ui.spinner();
                return;
            }
            let label = ui.label("Your passphrase");
            secret_edit(ui, &mut self.passphrase, "").labelled_by(label.id);
            let label = ui.label("Code on your key card");
            let edit = TextEdit::singleline(&mut *self.card).hint_text("XXXX-XXXX-…").desired_width(420.0);
            ui.add(edit).labelled_by(label.id);
            let ready = !self.passphrase.is_empty() && !self.card.trim().is_empty();
            if ui.add_enabled(ready, Button::new("Try them")).clicked() {
                self.practised = None;
                match SecondFactor::parse(&self.card) {
                    Ok(second @ SecondFactor::Card(_)) => {
                        let (check, passphrase) = (vault.credential_check(), self.passphrase.clone());
                        self.practice = Some(Task::spawn(ui.ctx(), move |_: &Progress| {
                            check.run(&passphrase, &second, date::unix_now()).map_err(|e| e.to_string())
                        }));
                    }
                    Ok(_) => self.practised = Some(Err("Use the code on the card, not one from the app.".into())),
                    Err(e) => self.practised = Some(Err(e.to_string())),
                }
            }
            match &self.practised {
                Some(Ok(())) => note(ui, color::success(), "Both are right. Put the card back."),
                Some(Err(e)) => error(ui, e),
                None => {}
            }
        });
    }

    fn sheet_card(&mut self, ui: &mut Ui, vault: &Vault) {
        let owners = vault.index().owners();
        card(ui, |ui| {
            subtitle(ui, "Emergency sheet");
            ui.label("One page per person for a wallet, a fridge door or a paramedic: allergies, medication, whom to call and where to meet. It leaves out hidden details, bank accounts and documents.");
            if owners.is_empty() {
                muted(ui, "Name the owner of your medical records first.");
            }
            ui.horizontal_wrapped(|ui| {
                for owner in owners {
                    if ui.button(format!("{owner}…")).clicked() {
                        self.start();
                        self.paper = Some(Paper::Sheet(owner));
                    }
                }
            });
        });
    }

    fn selected<'a>(&self, vault: &'a Vault) -> Vec<&'a Entry> {
        let theirs = |e: &Entry| self.print_owner.as_ref().is_none_or(|o| e.is_owned_by(o));
        vault.index().entries.iter().filter(|e| self.print.contains(&e.category) && theirs(e)).collect()
    }

    fn print_card(&mut self, ui: &mut Ui, vault: &Vault) {
        card(ui, |ui| {
            subtitle(ui, "Paper copy");
            ui.label("Paper needs no power. Choose what to include, save the page, and print it from any browser.");
            let owners = vault.index().owners();
            if !owners.is_empty() {
                ui.horizontal(|ui| {
                    ui.label("Records of");
                    let shown = self.print_owner.clone().unwrap_or_else(|| "everyone".into());
                    ComboBox::from_id_salt("print-owner").selected_text(shown).width(180.0).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.print_owner, None, "everyone");
                        for owner in owners {
                            ui.selectable_value(&mut self.print_owner, Some(owner.clone()), owner);
                        }
                    });
                });
            }
            ui.horizontal_wrapped(|ui| {
                for c in Category::ALL {
                    if vault.index().entries.iter().any(|e| e.category == c) {
                        let mut on = self.print.contains(&c);
                        if ck_ui::checkbox(ui, &mut on, c.name()).changed() {
                            if on { self.print.push(c) } else { self.print.retain(|p| *p != c) }
                        }
                    }
                }
            });
            ck_ui::checkbox(ui, &mut self.print_hidden, "Include hidden details such as account numbers and passwords");
            let any = !self.selected(vault).is_empty();
            if ui.add_enabled(any, Button::new("Save a page to print…")).clicked() {
                self.start();
                self.paper = Some(Paper::Records);
            }
        });
    }

    fn confirm_paper(&mut self, ui: &Ui, vault: &Vault, drive: &Drive) {
        let Some(paper) = &self.paper else { return };
        let text = "The page is not encrypted. Anyone who can read the file can read what is on it. Delete it after printing, and don't do this on a computer you don't trust.";
        let Some(yes) = confirm(ui.ctx(), "Save an unencrypted page?", text, "Save it") else { return };
        let (html, name) = match paper {
            Paper::Records => {
                let html = report::printable_html(&self.selected(vault), self.print_hidden, date::unix_now());
                (html, "records.html".to_owned())
            }
            Paper::Sheet(owner) => (
                report::emergency_sheet(&vault.index().entries, owner, date::unix_now()),
                files::safe_name(&format!("Emergency sheet {owner}.html")),
            ),
        };
        self.paper = None;
        let dialog = || rfd::FileDialog::new().set_file_name(&name).add_filter("Web page", &["html"]).save_file();
        if let Some(path) = yes.then(dialog).flatten() {
            let saved = check_not_on_drive(&path, drive)
                .and_then(|()| files::write_atomic(&path, html.as_bytes(), false).map_err(|e| e.to_string()));
            match saved {
                Ok(()) => self.message = format!("Saved {}. Delete it after printing.", path.display()),
                Err(e) => self.error = e,
            }
        }
    }
}

fn show_report(ui: &mut Ui, r: &BackupReport) {
    if !r.damaged.is_empty() {
        let damaged = r.damaged.join(", ");
        note(
            ui,
            color::danger(),
            &format!("Parts of this backup are damaged: {damaged}. Make a new one on another drive."),
        );
        return;
    }
    let behind = match r.saves_behind {
        0 => "It is up to date.".to_owned(),
        // Checking and backing up are themselves noted in the vault.
        1..=3 => "It is up to date, or nearly.".to_owned(),
        n => format!("The vault has been saved {n} times since."),
    };
    note(ui, color::success(), &format!("This backup is intact, with {} records. {behind}", r.records));
    if r.old_credentials {
        let text =
            "It opens with your earlier passphrase or card, not today's. Make a new backup, then destroy this one.";
        note(ui, color::warning(), text);
    }
}
