//! First start on a freshly prepared drive.

use std::path::PathBuf;

use ck_core::Progress;
use ck_core::crypto::KdfParams;
use ck_core::drive::Drive;
use ck_core::vault::{Vault, copy_vault, find_vault};
use ck_ui::{Task, card, error, finished, muted, primary, subtitle, title};
use eframe::egui::{ProgressBar, Ui};

use crate::Next;
use crate::credentials::{Credentials, Outcome};

pub struct Setup {
    dir: PathBuf,
    kdf: KdfParams,
    credentials: Option<Credentials>,
    creating: Option<Task<Vault>>,
    restoring: Option<Task<()>>,
    error: String,
}

impl Setup {
    pub fn new(dir: PathBuf, kdf: KdfParams) -> Self {
        Self { dir, kdf, credentials: None, creating: None, restoring: None, error: String::new() }
    }

    pub fn show(&mut self, ui: &mut Ui, drive: &Drive) -> Next {
        match finished(&mut self.creating) {
            Some(Ok(vault)) => return Next::Open(vault),
            Some(Err(e)) => self.error = e,
            None => {}
        }
        match finished(&mut self.restoring) {
            Some(Ok(())) => {
                return Next::Lock("Backup restored. Unlock it with the passphrase and card it was made with.".into());
            }
            Some(Err(e)) => self.error = e,
            None => {}
        }
        if self.creating.is_some() {
            title(ui, "Creating your vault");
            ui.spinner();
            return Next::Stay;
        }
        if let Some(task) = &self.restoring {
            title(ui, "Restoring");
            ui.add(ProgressBar::new(task.progress.fraction()).show_percentage());
            if ui.button("Cancel").clicked() {
                task.progress.cancel();
            }
            return Next::Stay;
        }
        if let Some(credentials) = &mut self.credentials {
            match credentials.show(ui, drive) {
                Outcome::Working => {}
                Outcome::Back => self.credentials = None,
                Outcome::Done(c) => {
                    self.credentials = None;
                    let (dir, kdf) = (self.dir.clone(), self.kdf);
                    self.creating = Some(Task::spawn(ui.ctx(), move |_: &Progress| {
                        Vault::create(&dir, &c.passphrase, &c.card, c.totp.as_ref(), kdf).map_err(|e| e.to_string())
                    }));
                }
            }
            return Next::Stay;
        }

        title(ui, "Welcome to ContinuumKey");
        ui.label("This drive will keep the records you'd need if the internet, banks or phone networks were down: encrypted, and readable on almost any computer.");
        card(ui, |ui| {
            subtitle(ui, "New vault");
            muted(ui, "Takes about five minutes. Have a pen and a wallet-sized card ready.");
            if primary(ui, true, "Set up a new vault").clicked() {
                self.error.clear();
                self.credentials = Some(Credentials::new(None));
            }
        });
        card(ui, |ui| {
            subtitle(ui, "Restore");
            muted(ui, "Copy a vault from a backup folder or another ContinuumKey drive.");
            if ui.button("Restore from a backup…").clicked()
                && let Some(folder) = rfd::FileDialog::new().set_title("Choose the backup folder").pick_folder()
            {
                match find_vault(&folder) {
                    Some(from) => {
                        self.error.clear();
                        let to = self.dir.clone();
                        self.restoring = Some(Task::spawn(ui.ctx(), move |p: &Progress| {
                            copy_vault(&from, &to, p).map_err(|e| e.to_string())
                        }));
                    }
                    None => self.error = "There's no ContinuumKey backup in that folder.".into(),
                }
            }
        });
        error(ui, &self.error);
        Next::Stay
    }
}
