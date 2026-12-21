//! Backups, integrity checks and the printed copy.

use std::path::PathBuf;

use ck_core::drive::Drive;
use ck_core::model::{Category, Entry};
use ck_core::vault::{Vault, copy_vault};
use ck_core::{Progress, date, files, library, report};
use ck_ui::{Task, card, color, confirm, error, finished, muted, note, primary, subtitle, title};
use eframe::egui::{ScrollArea, Ui};

use crate::check_not_on_drive;

#[derive(Default)]
struct Findings {
    programs: Vec<String>,
    attachments: Vec<String>,
    foreign: Vec<String>,
}

#[derive(Default)]
pub struct Upkeep {
    backup: Option<Task<PathBuf>>,
    check: Option<Task<Findings>>,
    findings: Option<Findings>,
    print: Vec<Category>,
    print_hidden: bool,
    confirm_print: bool,
    message: String,
    error: String,
}

impl Upkeep {
    pub fn busy(&self) -> bool {
        self.backup.is_some() || self.check.is_some()
    }

    fn poll(&mut self, vault: &mut Vault) {
        match finished(&mut self.backup) {
            Some(Ok(path)) => {
                self.message = format!(
                    "Backed up to {}. It is encrypted, and opens with today's passphrase and card.",
                    path.display()
                );
                let _ = vault.update(|i| i.settings.last_backup = date::unix_now());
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
    }

    pub fn show(&mut self, ui: &mut Ui, vault: &mut Vault, drive: &Drive) {
        self.poll(vault);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            title(ui, "Backup & checks");
            error(ui, &self.error);
            if !self.message.is_empty() {
                note(ui, color::success(), &self.message);
            }
            self.backup_card(ui, vault, drive);
            self.check_card(ui, vault, drive);
            self.print_card(ui, vault, drive);
        });
    }

    fn start(&mut self) {
        self.message.clear();
        self.error.clear();
    }

    fn backup_card(&mut self, ui: &mut Ui, vault: &Vault, drive: &Drive) {
        let when = |t: i64| if t == 0 { "never".to_owned() } else { date::format_date(t) };
        card(ui, |ui| {
            subtitle(ui, "Backup");
            ui.label("USB drives fail, and get lost. Keep an encrypted copy on another drive, in another building if you can. To use it, prepare a new drive with the installer and choose Restore.");
            muted(ui, format!("Last backup: {}", when(vault.index().settings.last_backup)));
            if let Some(task) = &self.backup {
                ui.add(ck_ui::progress(task.progress.fraction()).show_percentage());
                if ui.button("Cancel").clicked() {
                    task.progress.cancel();
                }
            } else if primary(ui, true, "Back up to…").clicked()
                && let Some(folder) = rfd::FileDialog::new().set_title("Where should the backup go?").pick_folder()
            {
                self.start();
                if let Err(e) = check_not_on_drive(&folder, drive) {
                    self.error = format!("{e} A backup on the same drive would be lost with it.");
                    return;
                }
                let name = format!("ContinuumKey-Backup-{}", date::format_date(date::unix_now()));
                let (from, to) = (drive.vault_dir(), files::unused_path(&folder.join(name)));
                self.backup = Some(Task::spawn(ui.ctx(), move |p: &Progress| {
                    copy_vault(&from, &to, p).map(|()| to).map_err(|e| e.to_string())
                }));
            }
        });
    }

    fn check_card(&mut self, ui: &mut Ui, vault: &Vault, drive: &Drive) {
        let when = |t: i64| if t == 0 { "never".to_owned() } else { date::format_date(t) };
        card(ui, |ui| {
            subtitle(ui, "Check this drive");
            ui.label("Reads every record, file and program to catch damage early. Do this twice a year: flash memory slowly fades when it isn't plugged in.");
            muted(ui, format!("Last check: {}", when(vault.index().settings.last_verified)));
            if let Some(free) = library::free_space(&drive.root) {
                muted(ui, format!("Free space: {}", ck_core::human_size(free)));
            }
            if let Some(task) = &self.check {
                ui.add(ck_ui::progress(task.progress.fraction()).show_percentage());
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
                note(
                    ui,
                    color::danger(),
                    &format!(
                        "Damaged files: {}. Restore them from a backup, and replace this drive.",
                        f.attachments.join(", ")
                    ),
                );
            }
            if !f.programs.is_empty() {
                note(
                    ui,
                    color::danger(),
                    &format!(
                        "Damaged or altered programs: {}. If someone else had this drive, don't trust it: run the installer's Update from a computer you trust before entering your passphrase again.",
                        f.programs.join(", ")
                    ),
                );
            }
            if !f.foreign.is_empty() {
                note(
                    ui,
                    color::warning(),
                    &format!(
                        "Not part of ContinuumKey: {}. This drive should hold nothing else. Don't open files you don't recognise.",
                        f.foreign.join(", ")
                    ),
                );
            }
        });
    }

    fn print_card(&mut self, ui: &mut Ui, vault: &Vault, drive: &Drive) {
        let selected = |print: &[Category]| -> Vec<Entry> {
            vault.index().entries.iter().filter(|e| print.contains(&e.category)).cloned().collect()
        };
        card(ui, |ui| {
            subtitle(ui, "Paper copy");
            ui.label("Paper needs no power. Choose what to include, save the page, and print it from any browser.");
            ui.horizontal_wrapped(|ui| {
                for c in Category::ALL {
                    if vault.index().entries.iter().any(|e| e.category == c) {
                        let mut on = self.print.contains(&c);
                        if ui.checkbox(&mut on, c.name()).changed() {
                            if on { self.print.push(c) } else { self.print.retain(|p| *p != c) }
                        }
                    }
                }
            });
            ui.checkbox(&mut self.print_hidden, "Include hidden details such as account numbers and passwords");
            let any = !selected(&self.print).is_empty();
            if ui.add_enabled(any, eframe::egui::Button::new("Save a page to print…")).clicked() {
                self.start();
                self.confirm_print = true;
            }
        });
        if !self.confirm_print {
            return;
        }
        let text = "The page is not encrypted. Anyone who can read the file can read these records. Delete it after printing, and don't do this on a computer you don't trust.";
        if let Some(yes) = confirm(ui.ctx(), "Save an unencrypted page?", text, "Save it") {
            self.confirm_print = false;
            let picked = yes
                .then(|| {
                    rfd::FileDialog::new().set_file_name("records.html").add_filter("Web page", &["html"]).save_file()
                })
                .flatten();
            if let Some(path) = picked {
                let entries = selected(&self.print);
                let refs: Vec<&Entry> = entries.iter().collect();
                let html = report::printable_html(&refs, self.print_hidden, date::unix_now());
                let saved = check_not_on_drive(&path, drive)
                    .and_then(|()| files::write_atomic(&path, html.as_bytes(), false).map_err(|e| e.to_string()));
                match saved {
                    Ok(()) => self.message = format!("Saved {}. Delete it after printing.", path.display()),
                    Err(e) => self.error = e,
                }
            }
        }
    }
}
