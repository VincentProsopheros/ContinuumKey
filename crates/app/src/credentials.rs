//! Choosing a passphrase and second factor, for new vaults and for changing them.

use ck_core::crypto::{self, CardSecret, TotpSecret, check_passphrase, suggest_passphrase, totp_base32, totp_uri};
use ck_core::date;
use ck_core::drive::Drive;
use ck_ui::{card, color, error, muted, note, primary, subtitle, title};
use eframe::egui::{self, Color32, FontId, RichText, Sense, TextEdit, Ui, vec2};
use zeroize::{Zeroize, Zeroizing};

use crate::{save_key_file, secret_edit};

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Passphrase,
    Method,
    Card,
    App,
}

/// Settings of an existing vault that may be kept.
pub struct Existing {
    pub card: CardSecret,
    pub totp: Option<TotpSecret>,
}

pub struct Credentials {
    step: Step,
    existing: Option<Existing>,
    keep_card: bool,
    pub current: Zeroizing<String>,
    passphrase: Zeroizing<String>,
    again: Zeroizing<String>,
    /// Outcome of the strength check for the text it was made for.
    strength: Option<(Zeroizing<String>, Result<(), String>)>,
    card: CardSecret,
    /// The user proves they wrote the code down by typing its last two groups.
    typed_card: String,
    use_app: bool,
    totp: TotpSecret,
    typed_code: String,
    message: Result<String, String>,
}

pub struct Chosen {
    pub current: Zeroizing<String>,
    pub passphrase: Zeroizing<String>,
    pub card: CardSecret,
    pub totp: Option<TotpSecret>,
}

pub enum Outcome {
    Working,
    Back,
    Done(Chosen),
}

impl Credentials {
    pub fn new(existing: Option<Existing>) -> Self {
        let use_app = existing.as_ref().is_some_and(|e| e.totp.is_some());
        Self {
            step: Step::Passphrase,
            keep_card: existing.is_some(),
            existing,
            current: Zeroizing::default(),
            passphrase: Zeroizing::default(),
            again: Zeroizing::default(),
            strength: None,
            card: CardSecret::generate(),
            typed_card: String::new(),
            use_app,
            totp: Zeroizing::new(crypto::random()),
            typed_code: String::new(),
            message: Ok(String::new()),
        }
    }

    fn go(&mut self, step: Step) {
        self.step = step;
        self.message = Ok(String::new());
    }

    fn kept_totp(&self) -> Option<&TotpSecret> {
        self.existing.as_ref()?.totp.as_ref()
    }

    fn finish(&mut self) -> Outcome {
        let kept = self.existing.as_ref().filter(|_| self.keep_card).map(|e| e.card.clone());
        let totp = self.kept_totp().cloned().unwrap_or_else(|| self.totp.clone());
        Outcome::Done(Chosen {
            current: std::mem::take(&mut self.current),
            passphrase: std::mem::take(&mut self.passphrase),
            card: kept.unwrap_or_else(|| self.card.clone()),
            totp: self.use_app.then_some(totp),
        })
    }

    pub fn show(&mut self, ui: &mut Ui, drive: &Drive) -> Outcome {
        let outcome = match self.step {
            Step::Passphrase => self.passphrase_step(ui),
            Step::Method => self.method_step(ui),
            Step::Card => self.card_step(ui, drive),
            Step::App => self.app_step(ui),
        };
        match &self.message {
            Ok(m) if m.is_empty() => {}
            Ok(m) => note(ui, color::success(), m),
            Err(m) => error(ui, m),
        }
        outcome
    }

    fn passphrase_step(&mut self, ui: &mut Ui) -> Outcome {
        title(ui, if self.existing.is_some() { "New passphrase" } else { "Choose a passphrase" });
        ui.label("Everything on this drive is encrypted with it. Several unrelated words are stronger, and easier to remember in a crisis, than one complicated word.");
        note(
            ui,
            color::warning(),
            "If you forget it, nobody can recover your records. Keep a sealed written copy somewhere safe, apart from both the drive and the key card.",
        );
        if self.existing.is_some() {
            let label = ui.label("Current passphrase");
            secret_edit(ui, &mut self.current, "").labelled_by(label.id);
        }
        let label = ui.label("New passphrase");
        secret_edit(ui, &mut self.passphrase, "").labelled_by(label.id);
        let label = ui.label("New passphrase again");
        secret_edit(ui, &mut self.again, "").labelled_by(label.id);
        if ui.button("Suggest one").on_hover_text("Six random words").clicked() {
            self.passphrase = suggest_passphrase();
            self.again.zeroize();
            self.message = Ok(format!("Suggested:  {}", *self.passphrase));
        }

        if self.strength.as_ref().is_none_or(|(text, _)| *text != self.passphrase) {
            self.strength = Some((self.passphrase.clone(), check_passphrase(&self.passphrase)));
        }
        let strong = match &self.strength {
            Some((text, _)) if text.is_empty() => false,
            Some((_, Ok(()))) => {
                ui.colored_label(color::success(), "Strong enough");
                true
            }
            Some((_, Err(why))) => {
                ui.colored_label(color::warning(), why);
                false
            }
            None => false,
        };
        let same = self.passphrase == self.again;
        if !self.again.is_empty() && !same {
            ui.colored_label(color::warning(), "The two don't match yet.");
        }
        let current_ok = self.existing.is_none() || !self.current.is_empty();
        match buttons(ui, strong && same && current_ok, "Continue") {
            Button::Next => {
                if let Ok(suggestion) = &mut self.message {
                    suggestion.zeroize();
                }
                self.go(Step::Method);
                Outcome::Working
            }
            Button::Back => Outcome::Back,
            Button::None => Outcome::Working,
        }
    }

    fn method_step(&mut self, ui: &mut Ui) -> Outcome {
        title(ui, "Second factor");
        ui.label("Unlocking takes two things: the passphrase you know, and something you have.");
        if self.existing.is_some() {
            card(ui, |ui| {
                subtitle(ui, "Key card");
                ck_ui::checkbox(ui, &mut self.keep_card, "Keep my current key card");
                muted(
                    ui,
                    "Clear this if the card may have been lost, seen or copied. You'll get a new one, and the old one will stop working.",
                );
            });
        }
        card(ui, |ui| {
            if ck_ui::radio(ui, !self.use_app, "Key card only (most secure)").clicked() {
                self.use_app = false;
            }
            muted(
                ui,
                "A 36-character code on paper in your wallet, or in a file on your phone. It is part of the encryption: without it, the passphrase is useless to a thief.",
            );
        });
        card(ui, |ui| {
            if ck_ui::radio(ui, self.use_app, "Key card, or a code from an authenticator app").clicked() {
                self.use_app = true;
            }
            muted(
                ui,
                "Quicker for everyday use, and the card still works if your phone dies. But an offline drive can't truly enforce app codes: a skilled thief with special software would only need your passphrase.",
            );
        });
        match buttons(ui, true, "Continue") {
            Button::Next if !self.keep_card => self.go(Step::Card),
            Button::Next if self.use_app && self.kept_totp().is_none() => self.go(Step::App),
            Button::Next => return self.finish(),
            Button::Back => self.go(Step::Passphrase),
            Button::None => {}
        }
        Outcome::Working
    }

    fn card_step(&mut self, ui: &mut Ui, drive: &Drive) -> Outcome {
        title(ui, "Your key card");
        ui.label("Write this code on a card. It never contains the letters I, L, O or U.");
        let code = self.card.to_code();
        card(ui, |ui| {
            ui.vertical_centered(|ui| {
                for line in [&code[..14], &code[15..29], &code[30..]] {
                    ui.label(RichText::new(line).font(FontId::monospace(24.0)).color(color::text()));
                }
            });
        });
        note(
            ui,
            color::warning(),
            "Keep it away from the drive. Make a second copy for someone you trust or a safe-deposit box: without the card, the passphrase alone won't open the vault.",
        );
        if ui.button("Also save as a key file…").on_hover_text("For your phone or another USB drive").clicked() {
            match save_key_file(&self.card, drive) {
                Some(Ok(())) => self.message = Ok("Key file saved. Move it to your phone or another drive.".into()),
                Some(Err(e)) => self.message = Err(e),
                None => {}
            }
        }
        let label = ui.label("To confirm, type the last two groups from your card");
        ui.add(TextEdit::singleline(&mut self.typed_card).hint_text("XXXX-XXXX").desired_width(160.0))
            .labelled_by(label.id);
        let normal = |s: &str| s.to_uppercase().replace(['-', ' '], "").replace('O', "0").replace(['I', 'L'], "1");
        let matches = normal(&self.typed_card) == normal(&code[35..]);
        match buttons(ui, matches, "I've written it down") {
            Button::Next if self.use_app && self.kept_totp().is_none() => self.go(Step::App),
            Button::Next => return self.finish(),
            Button::Back => self.go(Step::Method),
            Button::None => {}
        }
        Outcome::Working
    }

    fn app_step(&mut self, ui: &mut Ui) -> Outcome {
        title(ui, "Authenticator app");
        ui.label(
            "Scan this with an app such as Aegis, Google Authenticator or 1Password, then enter the code it shows.",
        );
        ui.horizontal(|ui| {
            qr_code(ui, &totp_uri(&self.totp), 220.0);
            ui.vertical(|ui| {
                muted(ui, "Can't scan? Enter this key by hand:");
                let key = totp_base32(&self.totp);
                for line in [&key[..16], &key[16..]] {
                    ui.monospace(line);
                }
                ui.add_space(8.0);
                let label = ui.label("Code from the app");
                ui.add(TextEdit::singleline(&mut self.typed_code).hint_text("123456").desired_width(120.0))
                    .labelled_by(label.id);
            });
        });
        match buttons(ui, self.typed_code.trim().len() >= 6, "Continue") {
            Button::Next => {
                if crypto::totp_matches(&self.totp, &self.typed_code, date::unix_now()) {
                    return self.finish();
                }
                self.message = Err(format!(
                    "That code doesn't match. Check that this computer's clock is right; it says {}.",
                    date::format_datetime(date::unix_now())
                ));
            }
            Button::Back => self.go(if self.keep_card { Step::Method } else { Step::Card }),
            Button::None => {}
        }
        Outcome::Working
    }
}

enum Button {
    None,
    Back,
    Next,
}

fn buttons(ui: &mut Ui, enabled: bool, next: &str) -> Button {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let next = primary(ui, enabled, next).clicked();
        let back = ui.button("Back").clicked();
        match (next, back) {
            (true, _) => Button::Next,
            (_, true) => Button::Back,
            _ => Button::None,
        }
    })
    .inner
}

/// Drawn as shapes, so the secret never becomes a texture.
fn qr_code(ui: &mut Ui, text: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let Ok(code) = qrcode::QrCode::new(text) else { return };
    let quiet = 4.0;
    let cell = size / (code.width() as f32 + 2.0 * quiet);
    let paint = ui.painter();
    paint.rect_filled(rect, 4.0, Color32::WHITE);
    for (i, color) in code.to_colors().into_iter().enumerate() {
        if color == qrcode::Color::Dark {
            let at = vec2((i % code.width()) as f32 + quiet, (i / code.width()) as f32 + quiet);
            // Slightly enlarged so that no light seams show between modules.
            let square = egui::Rect::from_min_size(rect.min + at * cell, vec2(cell, cell)).expand(0.2);
            paint.rect_filled(square, 0.0, Color32::BLACK);
        }
    }
}
