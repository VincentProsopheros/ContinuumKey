//! Auto-lock and changing how the vault is unlocked.

use ck_core::drive::Drive;
use ck_core::vault::Vault;
use ck_ui::{card, color, error, muted, note, subtitle, title};
use eframe::egui::{ComboBox, ScrollArea, Ui};

use crate::credentials::{Credentials, Existing, Outcome};

#[derive(Default)]
pub struct SettingsPage {
    credentials: Option<Box<Credentials>>,
    message: String,
    error: String,
}

const LOCK_CHOICES: [u32; 5] = [1, 5, 15, 30, 60];

impl SettingsPage {
    /// Someone copying a new key card onto paper isn't touching the mouse.
    pub fn busy(&self) -> bool {
        self.credentials.is_some()
    }

    pub fn show(&mut self, ui: &mut Ui, vault: &mut Vault, drive: &Drive) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.set_max_width(640.0);
            if let Some(credentials) = &mut self.credentials {
                match credentials.show(ui, drive) {
                    Outcome::Working => {}
                    Outcome::Back => self.credentials = None,
                    Outcome::Done(c) => {
                        self.credentials = None;
                        match vault.change_credentials(&c.current, &c.passphrase, &c.card, c.totp.as_ref()) {
                            Ok(()) => {
                                self.message = "Changed. Backups made before today still open with the old passphrase and card, so make a new backup and destroy the old ones.".into();
                            }
                            Err(ck_core::vault::VaultError::BadCredentials) => {
                                self.error = "The current passphrase was wrong. Nothing was changed, and any new key card you wrote down is not valid.".into();
                            }
                            Err(e) => self.error = e.to_string(),
                        }
                    }
                }
                return;
            }

            title(ui, "Settings");
            error(ui, &self.error);
            if !self.message.is_empty() {
                note(ui, color::success(), &self.message);
            }
            if vault.read_only() {
                note(ui, color::warning(), "Settings can't be changed while the vault is open read-only.");
                return;
            }
            card(ui, |ui| {
                subtitle(ui, "Lock automatically");
                let mut minutes = vault.index().settings.auto_lock_minutes;
                let before = minutes;
                let name = |m: u32| if m == 1 { "After 1 minute".to_owned() } else { format!("After {m} minutes") };
                ComboBox::from_id_salt("lock").selected_text(name(minutes)).width(180.0).show_ui(ui, |ui| {
                    for m in LOCK_CHOICES {
                        ui.selectable_value(&mut minutes, m, name(m));
                    }
                });
                if minutes != before
                    && let Err(e) = vault.update(|i| i.settings.auto_lock_minutes = minutes)
                {
                    self.error = e.to_string();
                }
                muted(ui, "The vault also locks when the drive is unplugged.");
            });
            card(ui, |ui| {
                subtitle(ui, "Passphrase and second factor");
                let uses = if vault.uses_authenticator() { "a key card or an authenticator app" } else { "a key card" };
                ui.label(format!("This vault opens with your passphrase and {uses}."));
                if ui.button("Change…").clicked() {
                    self.message.clear();
                    self.error.clear();
                    match vault.card() {
                        Ok(card) => {
                            let existing = Existing { card, totp: vault.totp() };
                            self.credentials = Some(Box::new(Credentials::new(Some(existing))));
                        }
                        Err(e) => self.error = e.to_string(),
                    }
                }
            });
            card(ui, |ui| {
                subtitle(ui, "About");
                ui.label(format!("ContinuumKey {}", ck_core::VERSION));
                muted(ui, "Works offline. It only uses the internet when you ask it to list or download Wikipedia.");
            });
        });
    }
}
