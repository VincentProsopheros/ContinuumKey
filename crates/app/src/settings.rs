//! Auto-lock, how the vault is unlocked, and privacy.

use ck_core::drive::Drive;
use ck_core::model::HardwareKey;
use ck_core::vault::{NewCredentials, SecondFactor, Vault, VaultError};
use ck_core::{Progress, date, files};
use ck_ui::{Task, card, color, error, muted, note, primary, subtitle, title};
use eframe::egui::{self, ComboBox, ScrollArea, TextEdit, Ui};
use zeroize::Zeroizing;

use crate::credentials::{Credentials, Existing, Outcome};
use crate::secret_edit;

/// The form for adding a security key.
#[derive(Default)]
struct NewKey {
    name: String,
    passphrase: Zeroizing<String>,
    pin: Zeroizing<String>,
}

#[derive(Default)]
pub struct SettingsPage {
    credentials: Option<Box<Credentials>>,
    new_key: Option<NewKey>,
    /// Works out new keys on another thread, with what to say once they're in effect.
    changing: Option<(Task<NewCredentials>, String)>,
    message: String,
    error: String,
}

const LOCK_CHOICES: [u32; 5] = [1, 5, 15, 30, 60];

impl SettingsPage {
    pub fn busy(&self) -> bool {
        self.changing.is_some()
    }

    /// In the middle of making a key card or adding a key, when people aren't looking at
    /// the screen.
    pub fn in_wizard(&self) -> bool {
        self.credentials.is_some() || self.new_key.is_some()
    }

    /// Going to another page abandons unfinished forms. (Finished ones carry on.)
    pub fn leave(&mut self) {
        self.credentials = None;
        self.new_key = None;
        self.message.clear();
        self.error.clear();
    }

    pub fn poll(&mut self, vault: &mut Vault) {
        let Some((task, message)) = &self.changing else { return };
        let Some(result) = task.poll() else { return };
        let message = message.clone();
        self.changing = None;
        match result.and_then(|new| vault.apply(new).map_err(|e| e.to_string())) {
            Ok(()) => self.message = message,
            Err(e) => self.error = e,
        }
    }

    pub fn show(&mut self, ui: &mut Ui, vault: &mut Vault, drive: &Drive) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.set_max_width(640.0);
            if self.changing.is_some() {
                title(ui, "Changing how the vault opens");
                ui.spinner();
                muted(ui, "This is slow on purpose, to hinder guessing. If you're adding a security key, touch it when it blinks.");
                return;
            }
            if let Some(credentials) = &mut self.credentials {
                match credentials.show(ui, drive) {
                    Outcome::Working => {}
                    Outcome::Back => self.credentials = None,
                    Outcome::Done(c) => {
                        self.credentials = None;
                        self.change(ui.ctx(), vault, move |change| {
                            change.run(&c.current, &c.passphrase, &c.card, c.totp.as_ref()).map_err(|e| match e {
                                VaultError::BadCredentials => "The current passphrase was wrong. Nothing was changed, and any new key card you wrote down is not valid.".into(),
                                e => e.to_string(),
                            })
                        }, "Changed. Backups made before today still open with the old passphrase and card, so make a new backup and destroy the old ones.");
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
            self.lock_card(ui, vault);
            self.passphrase_card(ui, vault);
            self.keys_card(ui, vault);
            self.privacy_card(ui, vault);
            self.reminder_card(ui);
            card(ui, |ui| {
                subtitle(ui, "About");
                ui.label(format!("ContinuumKey {}", ck_core::VERSION));
                muted(ui, "Works offline. It only uses the internet when you ask it to list or download something for the library.");
            });
        });
    }

    fn change(
        &mut self,
        ctx: &egui::Context,
        vault: &Vault,
        work: impl FnOnce(ck_core::vault::CredentialChange) -> Result<NewCredentials, String> + Send + 'static,
        message: &str,
    ) {
        self.message.clear();
        self.error.clear();
        match vault.credential_change() {
            Ok(change) => {
                self.changing = Some((Task::spawn(ctx, move |_: &Progress| work(change)), message.to_owned()));
            }
            Err(e) => self.error = e.to_string(),
        }
    }

    fn lock_card(&mut self, ui: &mut Ui, vault: &mut Vault) {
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
    }

    fn passphrase_card(&mut self, ui: &mut Ui, vault: &Vault) {
        card(ui, |ui| {
            subtitle(ui, "Passphrase and second factor");
            let uses = if vault.uses_authenticator() { "a key card or an authenticator app" } else { "a key card" };
            ui.label(format!("This vault opens with your passphrase and {uses}."));
            if ui.button("Change…").clicked() {
                self.leave();
                match vault.card() {
                    Ok(card) => {
                        let existing = Existing { card, totp: vault.totp() };
                        self.credentials = Some(Box::new(Credentials::new(Some(existing))));
                    }
                    Err(e) => self.error = e.to_string(),
                }
            }
        });
    }

    fn keys_card(&mut self, ui: &mut Ui, vault: &Vault) {
        card(ui, |ui| {
            subtitle(ui, "Security keys");
            ui.label("A FIDO2 security key, such as a YubiKey 5, can stand in for the key card: quicker to use, and just as strong. The card keeps working, in case you lose the key.");
            if let Err(why) = ck_hardware::available() {
                muted(ui, why);
                return;
            }
            let mut remove = None;
            for key in &vault.index().hardware {
                ui.horizontal(|ui| {
                    ui.label(&key.name);
                    if ui.small_button("Remove").clicked() {
                        remove = Some(key.credential.clone());
                    }
                });
            }
            if let Some(credential) = remove {
                let done = "Removed. That key no longer opens this vault; backups made before today still accept it.";
                self.change(ui.ctx(), vault, move |c| Ok(c.remove_hardware(&credential)), done);
                return;
            }
            let Some(form) = &mut self.new_key else {
                if ui.button("Add a security key…").clicked() {
                    self.leave();
                    self.new_key = Some(NewKey { name: "Security key".into(), ..NewKey::default() });
                }
                return;
            };
            let label = ui.label("Name for this key");
            ui.add(TextEdit::singleline(&mut form.name).char_limit(60).desired_width(260.0)).labelled_by(label.id);
            let label = ui.label("Your passphrase");
            secret_edit(ui, &mut form.passphrase, "").labelled_by(label.id);
            if ck_hardware::ASKS_FOR_PIN {
                let label = ui.label("The key's PIN");
                secret_edit(ui, &mut form.pin, "").labelled_by(label.id);
            }
            muted(
                ui,
                "The key needs a PIN of its own. You'll be asked to touch it three times: once to add it, and twice to make sure that it works.",
            );
            let ready = !form.name.trim().is_empty()
                && !form.passphrase.is_empty()
                && (!ck_hardware::ASKS_FOR_PIN || !form.pin.is_empty());
            let (go, cancel) =
                ui.horizontal(|ui| (primary(ui, ready, "Add this key").clicked(), ui.button("Cancel").clicked())).inner;
            if cancel {
                self.new_key = None;
            } else if go && let Some(form) = self.new_key.take() {
                let (salt, check, code) = (vault.hardware_salt(), vault.credential_check(), vault.card());
                self.change(
                    ui.ctx(),
                    vault,
                    move |change| {
                        // Before bothering anyone with touching keys.
                        let code = SecondFactor::Card(code.map_err(|e| e.to_string())?);
                        check
                            .run(&form.passphrase, &code, 0)
                            .map_err(|_| "The passphrase was wrong. The key wasn't added.")?;
                        let answer = ck_hardware::register(&salt, &form.pin)?;
                        let key = HardwareKey {
                            name: form.name.trim().to_owned(),
                            credential: files::hex(&answer.credential),
                            secret: files::hex(&answer.secret[..]),
                        };
                        change.add_hardware(&form.passphrase, key).map_err(|e| e.to_string())
                    },
                    "Added. Lock the vault now and try the key, while you still have your card at hand.",
                );
            }
        });
    }

    fn privacy_card(&mut self, ui: &mut Ui, vault: &mut Vault) {
        card(ui, |ui| {
            subtitle(ui, "Screenshots");
            let mut allow = vault.index().settings.allow_capture;
            if ck_ui::checkbox(ui, &mut allow, "Let screenshots and screen sharing show this window").changed()
                && let Err(e) = vault.update(|i| i.settings.allow_capture = allow)
            {
                self.error = e.to_string();
            }
            muted(
                ui,
                if cfg!(target_os = "linux") {
                    "Hiding the window has no effect on Linux, which offers no way to do it."
                } else {
                    "Normally they show a blank area instead. That stops accidents and simple spyware, not a determined attacker."
                },
            );
        });
    }

    fn reminder_card(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            subtitle(ui, "Reminder");
            ui.label(
                "A drive in a drawer can't remind you of anything. Put a twice-yearly check in your own calendar.",
            );
            if ui.button("Save a calendar reminder…").clicked() {
                self.message.clear();
                self.error.clear();
                let dialog = rfd::FileDialog::new().set_file_name("emergency-drive-reminder.ics");
                if let Some(path) = dialog.add_filter("Calendar", &["ics"]).save_file() {
                    let calendar = ck_core::report::reminder_calendar(date::unix_now());
                    match files::write_atomic(&path, calendar.as_bytes(), false) {
                        Ok(()) => self.message =
                            "Saved. Open the file to add it to your calendar. It doesn't mention what is on the drive."
                                .into(),
                        Err(e) => self.error = e.to_string(),
                    }
                }
            }
        });
    }
}
