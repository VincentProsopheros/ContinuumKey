//! The unlocked app: navigation and the home screen.

use ck_core::date;
use ck_core::drive::Drive;
use ck_core::model::{Category, ESSENTIALS, Entry};
use ck_core::vault::Vault;
use ck_ui::{card, color, confirm, error, muted, note, right, subtitle, title};
use eframe::egui::{
    self, Button, CentralPanel, Frame, Label, Margin, Panel, RichText, ScrollArea, Sense, Stroke, TextEdit,
    TextureHandle, Ui, vec2,
};

use crate::Next;
use crate::clip::Clip;
use crate::encyclopedia::Encyclopedia;
use crate::records::{Action, Records};
use crate::settings::SettingsPage;
use crate::upkeep::Upkeep;

#[derive(Clone, Copy, PartialEq)]
enum View {
    Home,
    All,
    Category(Category),
    Encyclopedia,
    Upkeep,
    Settings,
}

pub struct Session {
    pub vault: Vault,
    view: View,
    /// Where the user wants to go, while we ask about unsaved changes.
    leaving: Option<View>,
    search: String,
    records: Records,
    upkeep: Upkeep,
    settings: SettingsPage,
    error: String,
    /// The user asked to lock; it happens once files being added are in.
    pub locking: bool,
}

/// Expiry within this many days is worth mentioning.
const SOON: i64 = 60;
const BACKUP_DAYS: i64 = 90;
const PRACTICE_DAYS: i64 = 180;
/// Copying a new key card onto paper takes a while without touching the computer.
const WIZARD_MINUTES: u32 = 15;

impl Session {
    pub fn new(mut vault: Vault, used_card: bool) -> Self {
        let now = date::unix_now();
        // Once a day is precise enough, and spares the drive.
        if used_card && !vault.read_only() && now - vault.index().settings.last_card_use > 86_400 {
            let _ = vault.update(|i| i.settings.last_card_use = now);
        }
        Self {
            vault,
            view: View::Home,
            leaving: None,
            search: String::new(),
            records: Records::default(),
            upkeep: Upkeep::default(),
            settings: SettingsPage::default(),
            error: String::new(),
            locking: false,
        }
    }

    /// Collects the results of background work, whichever page is open.
    pub fn poll(&mut self) {
        self.records.poll();
        self.upkeep.poll(&mut self.vault);
        self.settings.poll(&mut self.vault);
    }

    /// True while something is running that locking would interrupt.
    pub fn busy(&self) -> bool {
        self.upkeep.busy() || self.records.busy() || self.settings.busy()
    }

    pub fn auto_lock_minutes(&self) -> u32 {
        let limit = self.vault.index().settings.auto_lock_minutes;
        if limit > 0 && self.settings.in_wizard() { limit.max(WIZARD_MINUTES) } else { limit }
    }

    pub fn adding_files(&self) -> usize {
        self.records.adding()
    }

    pub fn ready_to_lock(&self) -> bool {
        self.locking && self.records.adding() == 0
    }

    /// Shown in place of everything else while waiting to lock.
    pub fn show_locking(&mut self, ui: &mut Ui) -> Next {
        title(ui, "Locking");
        ui.label("Files are still being added to your record. The vault locks as soon as they are in.");
        ck_ui::progress(ui, self.records.adding_fraction());
        if ui.button("Lock now, without these files").clicked() {
            self.records.stop_adding();
            return Next::Lock("Locked. The files that were being added weren't saved.".into());
        }
        Next::Stay
    }

    /// Keeps half-finished edits when the vault locks by itself.
    pub fn save_draft(&mut self) {
        self.records.save_draft(&mut self.vault);
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        drive: &Drive,
        logo: &TextureHandle,
        clip: &mut Clip,
        encyclopedia: &mut Encyclopedia,
    ) -> Next {
        let mut next = Next::Stay;
        let nav = Frame::new().fill(color::subtle()).inner_margin(Margin::same(12));
        Panel::left("nav").exact_size(240.0).resizable(false).frame(nav).show(ui, |ui| {
            // White inputs stand out on the grey panel.
            ui.visuals_mut().text_edit_bg_color = Some(color::canvas());
            self.navigation(ui, logo, encyclopedia, &mut next);
        });
        let status = Frame::new().fill(color::subtle()).inner_margin(Margin::symmetric(16, 8));
        let copied = clip.seconds_left();
        if self.vault.read_only() || copied.is_some() {
            Panel::bottom("status").frame(status).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if self.vault.read_only() {
                        ui.colored_label(color::warning(), "Read-only: nothing on the drive will be changed.");
                    }
                    if let Some(seconds) = copied {
                        ui.colored_label(color::success(), format!("Copied. The clipboard is cleared in {seconds} s."));
                    }
                });
            });
        }

        let page = Frame::new().inner_margin(Margin::same(24));
        CentralPanel::default().frame(page).show(ui, |ui| {
            error(ui, &self.error);
            match self.view {
                View::Home => self.home(ui),
                View::All | View::Category(_) => {
                    let category = if let View::Category(c) = self.view { Some(c) } else { None };
                    self.records.show(ui, &mut self.vault, category, &self.search, drive, clip);
                }
                View::Encyclopedia => encyclopedia.show(ui),
                View::Upkeep => self.upkeep.show(ui, &mut self.vault, drive),
                View::Settings => self.settings.show(ui, &mut self.vault, drive),
            }
        });

        if self.leaving.is_some() {
            let answer =
                confirm(ui.ctx(), "Discard changes?", "This record has changes that haven't been saved.", "Discard");
            if let Some(discard) = answer {
                let to = self.leaving.take();
                if discard && let Some(to) = to {
                    self.records.discard(&self.vault);
                    self.settings.leave();
                    self.view = to;
                }
            }
        }
        next
    }

    fn go(&mut self, view: View) {
        self.error.clear();
        if self.records.unsaved() {
            self.leaving = Some(view);
        } else {
            self.records.discard(&self.vault);
            self.settings.leave();
            self.view = view;
        }
    }

    fn navigation(&mut self, ui: &mut Ui, logo: &TextureHandle, encyclopedia: &Encyclopedia, next: &mut Next) {
        ui.horizontal(|ui| {
            ui.image((logo.id(), vec2(34.0, 34.0)));
            ui.label(RichText::new("ContinuumKey").size(18.0).family(ck_ui::bold()));
        });
        let label = "Search records";
        let search = TextEdit::singleline(&mut self.search).hint_text(label).desired_width(f32::INFINITY);
        let r = ui.add(search);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, label));
        if r.changed() && !self.search.is_empty() && self.view != View::All {
            self.go(View::All);
        }
        if ui.add_sized([ui.available_width(), 34.0], Button::new("Lock now")).clicked() {
            // Asking to lock must always work at once, so unsaved edits become a draft.
            *next = Next::Lock(String::new());
        }
        ui.separator();
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            self.nav_item(ui, View::Home, "Home", None);
            self.nav_item(ui, View::All, "All records", Some(self.vault.index().entries.len()));
            for c in Category::ALL {
                let count = self.vault.index().entries.iter().filter(|e| e.category == c).count();
                self.nav_item(ui, View::Category(c), c.name(), Some(count));
            }
            ui.separator();
            let busy = encyclopedia.downloading().map(|f| format!("Library ({:.0}%)", f * 100.0));
            self.nav_item(ui, View::Encyclopedia, busy.as_deref().unwrap_or("Library"), None);
            self.nav_item(ui, View::Upkeep, "Backup & checks", None);
            self.nav_item(ui, View::Settings, "Settings", None);
        });
    }

    fn nav_item(&mut self, ui: &mut Ui, view: View, name: &str, count: Option<usize>) {
        let count = count.filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default();
        let r = ck_ui::nav_item(ui, self.view == view, name, &count);
        if r.clicked() && self.view != view {
            if view != View::All {
                self.search.clear();
            }
            self.go(view);
        }
    }

    fn home(&mut self, ui: &mut Ui) {
        let mut action = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            title(ui, "Home");
            if self.vault.recovered() {
                note(ui, color::danger(), "The newest copy of your records was damaged, probably because the drive was unplugged while saving. An earlier copy has been loaded: check your latest changes, then make a backup.");
            }
            self.reminders(ui, &mut action);

            let pinned: Vec<&Entry> = self.vault.index().entries.iter().filter(|e| e.pinned).collect();
            subtitle(ui, "First things first");
            if pinned.is_empty() {
                muted(ui, "Pin the records you'd reach for in the first hour, and they'll appear here.");
            }
            for e in pinned {
                if entry_row(ui, e).clicked() {
                    action = Some((View::Category(e.category), Action::Open(e.id.clone())));
                }
            }

            subtitle(ui, "Essentials");
            card(ui, |ui| {
                for (category, what) in ESSENTIALS {
                    let done = self.vault.index().entries.iter().any(|e| e.category == *category);
                    ui.horizontal(|ui| {
                        ck_ui::tick(ui, done);
                        ui.label(*what);
                        right(ui, |ui| {
                            if done {
                                if ui.button("View").clicked() {
                                    action = Some((View::Category(*category), Action::None));
                                }
                            } else if !self.vault.read_only() && ui.button("Add").clicked() {
                                action = Some((View::Category(*category), Action::New(*category)));
                            }
                        });
                    });
                }
            });
        });
        if let Some((view, then)) = action {
            self.go(view);
            self.records.perform(then, &self.vault);
        }
    }

    fn reminders(&self, ui: &mut Ui, action: &mut Option<(View, Action)>) {
        let now = date::unix_now();
        let index = self.vault.index();
        let age = (now - index.settings.last_backup) / 86_400;
        if !index.entries.is_empty() && age > BACKUP_DAYS {
            let text = if index.settings.last_backup == 0 {
                "There's no backup yet. USB drives fail and get lost.".to_owned()
            } else {
                format!("The last backup was {age} days ago.")
            };
            ui.horizontal(|ui| {
                note(ui, color::warning(), &text);
                if ui.button("Back up").clicked() {
                    *action = Some((View::Upkeep, Action::None));
                }
            });
        }
        // Records first: there is no point in practising with an empty vault.
        let idle = (now - index.settings.last_card_use) / 86_400;
        if !index.entries.is_empty() && idle > PRACTICE_DAYS && !self.vault.read_only() {
            ui.horizontal(|ui| {
                note(ui, color::warning(), "You haven't used your key card in a long time. Make sure you still can.");
                if ui.button("Practise").clicked() {
                    *action = Some((View::Upkeep, Action::None));
                }
            });
        }
        let mut due: Vec<(i64, &Entry)> = index
            .entries
            .iter()
            .filter_map(|e| Some((date::days_until(&e.expires, now)?, e)))
            .filter(|(days, _)| *days <= SOON)
            .collect();
        due.sort_by_key(|(days, _)| *days);
        for (days, e) in due {
            let (color, mut text) = match days {
                ..0 => (color::danger(), format!("“{}” expired on {}.", e.title, e.expires)),
                0 => (color::danger(), format!("“{}” expires today.", e.title)),
                _ => (color::warning(), format!("“{}” expires in {days} days.", e.title)),
            };
            if !e.person.is_empty() {
                text += &format!(" Owner: {}", e.person);
            }
            ui.horizontal(|ui| {
                note(ui, color, &text);
                if ui.button("Open").clicked() {
                    *action = Some((View::Category(e.category), Action::Open(e.id.clone())));
                }
            });
        }
    }
}

/// Says whose record it is, standing out if nobody has been named.
pub fn owner_text(e: &Entry) -> (String, egui::Color32) {
    if e.person.is_empty() {
        ("No owner set".into(), color::warning())
    } else {
        (format!("Owner: {}", e.person), color::text())
    }
}

/// A clickable summary of a record.
pub fn entry_row(ui: &mut Ui, e: &Entry) -> egui::Response {
    entry_row_selected(ui, e, false)
}

pub fn entry_row_selected(ui: &mut Ui, e: &Entry, selected: bool) -> egui::Response {
    let fill = if selected { color::accent_soft() } else { color::canvas() };
    let frame = Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, color::hairline()))
        .corner_radius(ck_ui::radius::CONTROL)
        .inner_margin(Margin { left: 14, right: 12, top: 10, bottom: 10 });
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 2.0;
        let name = if e.title.is_empty() { "Untitled" } else { &e.title };
        ui.add(Label::new(RichText::new(name).family(ck_ui::bold())).truncate().selectable(false));
        let mut detail = e.category.name().to_owned();
        if !e.attachments.is_empty() {
            detail += &format!("  ·  {} file{}", e.attachments.len(), if e.attachments.len() == 1 { "" } else { "s" });
        }
        let (owner, color) = owner_text(e);
        ui.add(Label::new(RichText::new(owner).small().color(color)).truncate().selectable(false));
        ui.add(Label::new(RichText::new(detail).small().color(color::muted())).truncate().selectable(false));
    });
    let r = shown.response.interact(Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let name = format!("Open {}", e.title);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    if selected {
        ck_ui::selected_row(ui, r.rect);
    } else if r.hovered() {
        let radius = ck_ui::radius::CONTROL;
        ui.painter().rect_stroke(r.rect, radius, Stroke::new(1.0, color::strong()), egui::StrokeKind::Inside);
    }
    r
}
