//! Listing, reading and editing records.

use std::collections::HashSet;
use std::fs::File;
use std::path::PathBuf;

use ck_core::drive::Drive;
use ck_core::model::{Attachment, Category, Entry, Field};
use ck_core::vault::Vault;
use ck_core::{Progress, date, files, human_size};
use ck_ui::{AMBER, MUTED, Task, card, confirm, danger, error, finished, muted, note, primary, right, subtitle, title};
use eframe::egui::{self, Panel, ProgressBar, RichText, ScrollArea, TextEdit, Ui};

use crate::check_not_on_drive;
use crate::clip::Clip;
use crate::session::{entry_row_selected, owner_text};
use crate::viewer::Viewer;

/// Something another screen asks this one to do.
pub enum Action {
    None,
    Open(String),
    New(Category),
}

struct Editor {
    entry: Entry,
    original: Entry,
    is_new: bool,
    new_label: String,
    adding: Vec<(String, Task<Attachment>)>,
    error: String,
}

#[derive(Default)]
pub struct Records {
    selected: Option<String>,
    /// Show only this person's records; an empty name means those without an owner.
    owner: Option<String>,
    editor: Option<Editor>,
    revealed: HashSet<usize>,
    viewer: Option<Viewer>,
    exporting: Option<Task<PathBuf>>,
    confirm_delete: bool,
    confirm_discard: bool,
    message: String,
    error: String,
}

impl Records {
    pub fn busy(&self) -> bool {
        self.exporting.is_some() || self.editor.as_ref().is_some_and(|e| !e.adding.is_empty())
    }

    pub fn unsaved(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| !e.adding.is_empty() || e.entry != e.original)
    }

    /// Forgets the current selection and any edits.
    pub fn discard(&mut self, vault: &Vault) {
        let had_editor = self.editor.is_some();
        self.reset();
        if had_editor {
            vault.remove_orphans();
        }
    }

    /// Clears everything but the owner filter, which stays while moving around.
    fn reset(&mut self) {
        *self = Self { owner: self.owner.take(), ..Self::default() };
    }

    pub fn save_draft(&mut self, vault: &mut Vault) {
        if self.unsaved()
            && let Some(mut editor) = self.editor.take()
        {
            for (_, task) in &editor.adding {
                task.progress.cancel();
            }
            if editor.entry.title.trim().is_empty() {
                editor.entry.title = "Unfinished record".into();
            }
            // If the drive is gone there is nowhere to save to, and nobody to tell.
            let _ = vault.put_entry(editor.entry);
        }
    }

    pub fn perform(&mut self, action: Action, vault: &Vault) {
        match action {
            Action::None => {}
            Action::Open(id) => {
                // The record asked for must not be hidden by the filter.
                self.owner = None;
                self.select(id);
            }
            Action::New(category) => self.new_entry(category, vault),
        }
    }

    fn select(&mut self, id: String) {
        self.reset();
        self.selected = Some(id);
    }

    /// While looking at one person's records, new ones are most likely theirs too.
    fn new_entry(&mut self, category: Category, vault: &Vault) {
        let mut entry = Entry::new(category);
        entry.person = self.owner.clone().unwrap_or_default();
        self.edit(entry, true, vault);
    }

    fn edit(&mut self, entry: Entry, is_new: bool, vault: &Vault) {
        if vault.read_only() {
            return;
        }
        self.viewer = None;
        self.message.clear();
        self.editor = Some(Editor {
            original: entry.clone(),
            entry,
            is_new,
            new_label: String::new(),
            adding: Vec::new(),
            error: String::new(),
        });
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        vault: &mut Vault,
        category: Option<Category>,
        search: &str,
        drive: &Drive,
        clip: &mut Clip,
    ) {
        match finished(&mut self.exporting) {
            Some(Ok(path)) => {
                self.message = format!("Saved an unencrypted copy to {}. Delete it when you're done.", path.display());
            }
            Some(Err(e)) => self.error = e,
            None => {}
        }
        if let Some(viewer) = &mut self.viewer {
            if viewer.show(ui) {
                self.viewer = None;
            }
            return;
        }
        if self.editor.is_some() {
            return self.show_editor(ui, vault);
        }

        Panel::left("records")
            .default_size(300.0)
            .min_size(220.0)
            .resizable(true)
            .frame(egui::Frame::new())
            .show(ui, |ui| self.list(ui, vault, category, search));
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin { left: 16, ..Default::default() }).show(ui, |ui| {
                self.detail(ui, vault, drive, clip);
            });
        });
    }

    fn list(&mut self, ui: &mut Ui, vault: &Vault, category: Option<Category>, search: &str) {
        title(ui, category.map_or("All records", Category::name));
        if !vault.read_only() {
            let mut new = None;
            match category {
                Some(c) => {
                    if primary(ui, true, "New record").clicked() {
                        new = Some(c);
                    }
                }
                None => {
                    ui.menu_button("New record…", |ui| {
                        for c in Category::ALL {
                            if ui.button(c.name()).clicked() {
                                new = Some(c);
                                ui.close();
                            }
                        }
                    });
                }
            }
            if let Some(c) = new {
                self.new_entry(c, vault);
            }
        }
        self.owner_filter(ui, vault);
        let mut entries: Vec<&Entry> = vault
            .index()
            .entries
            .iter()
            .filter(|e| category.is_none_or(|c| e.category == c) && e.matches(search))
            .filter(|e| self.owner.as_ref().is_none_or(|o| e.is_owned_by(o)))
            .collect();
        entries.sort_by_cached_key(|e| (!e.pinned, e.title.to_lowercase()));
        if entries.is_empty() {
            ui.add_space(8.0);
            muted(
                ui,
                if self.owner.is_some() {
                    "Nothing matches for this owner."
                } else if search.is_empty() {
                    category.map_or("Nothing here yet.", Category::hint)
                } else {
                    "Nothing matches."
                },
            );
        }
        let mut open = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for e in entries {
                if entry_row_selected(ui, e, self.selected.as_ref() == Some(&e.id)).clicked() {
                    open = Some(e.id.clone());
                }
            }
        });
        if let Some(id) = open {
            self.select(id);
        }
    }

    fn owner_filter(&mut self, ui: &mut Ui, vault: &Vault) {
        let owners = vault.index().owners();
        // The last record of the chosen owner may have been changed or deleted.
        self.owner.take_if(|o| !o.is_empty() && !owners.iter().any(|p| p.to_lowercase() == o.to_lowercase()));
        if owners.is_empty() {
            return;
        }
        let name = |o: &Option<String>| match o.as_deref() {
            None => "Everyone".to_owned(),
            Some("") => "No owner set".to_owned(),
            Some(o) => o.to_owned(),
        };
        ui.horizontal(|ui| {
            ui.label("Owner");
            let shown = name(&self.owner);
            egui::ComboBox::from_id_salt("owner-filter").width(190.0).selected_text(shown).show_ui(ui, |ui| {
                let choices = [None, Some(String::new())].into_iter().chain(owners.into_iter().map(Some));
                for choice in choices {
                    let label = name(&choice);
                    ui.selectable_value(&mut self.owner, choice, label);
                }
            });
        });
    }

    fn detail(&mut self, ui: &mut Ui, vault: &mut Vault, drive: &Drive, clip: &mut Clip) {
        let Some(e) = self.selected.as_ref().and_then(|id| vault.entry(id)).cloned() else { return };
        title(ui, &e.title);
        let (owner, color) = owner_text(&e);
        ui.label(RichText::new(owner).size(17.0).family(ck_ui::bold()).color(color));
        muted(ui, format!("{}  ·  updated {}", e.category.name(), date::format_date(e.updated)));
        if !vault.read_only() {
            ui.horizontal(|ui| {
                if ui.button("Edit").clicked() {
                    self.edit(e.clone(), false, vault);
                }
                if ui.button(if e.pinned { "Unpin from Home" } else { "Pin to Home" }).clicked() {
                    let mut changed = e.clone();
                    changed.pinned = !changed.pinned;
                    if let Err(err) = vault.put_entry(changed) {
                        self.error = err.to_string();
                    }
                }
                if ui.button("Delete").clicked() {
                    self.confirm_delete = true;
                }
            });
        }
        error(ui, &self.error);
        if !self.message.is_empty() {
            note(ui, AMBER, &self.message);
        }

        let filled: Vec<(usize, &Field)> = e.fields.iter().enumerate().filter(|(_, f)| !f.value.is_empty()).collect();
        if !filled.is_empty() || !e.expires.is_empty() {
            card(ui, |ui| {
                for (i, f) in filled {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&f.label).small().color(MUTED));
                        right(ui, |ui| {
                            if ui.small_button("Copy").clicked() {
                                clip.copy(&f.value);
                            }
                            if f.hidden {
                                let shown = self.revealed.contains(&i);
                                if ui.small_button(if shown { "Hide" } else { "Show" }).clicked() {
                                    if shown {
                                        self.revealed.remove(&i)
                                    } else {
                                        self.revealed.insert(i)
                                    };
                                }
                            }
                        });
                    });
                    let hide = f.hidden && !self.revealed.contains(&i);
                    // A fixed number of dots, so as not to give away the length.
                    ui.label(RichText::new(if hide { "••••••••" } else { &f.value }).size(17.0));
                    ui.add_space(4.0);
                }
                if !e.expires.is_empty() {
                    ui.label(RichText::new("Expires / review").small().color(MUTED));
                    ui.label(RichText::new(&e.expires).size(17.0));
                }
            });
        }
        if !e.notes.is_empty() {
            subtitle(ui, "Notes");
            ui.label(&e.notes);
        }
        if !e.attachments.is_empty() {
            subtitle(ui, "Files");
        }
        for att in &e.attachments {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(&att.name);
                        muted(ui, human_size(att.size));
                    });
                    right(ui, |ui| {
                        if ui.add_enabled(self.exporting.is_none(), egui::Button::new("Save a copy…")).clicked() {
                            self.export(ui.ctx(), vault, att, drive);
                        }
                        if ui.button("View").clicked() {
                            self.viewer = Some(Viewer::new(ui.ctx(), vault.blobs(), att.clone()));
                        }
                    });
                });
            });
        }
        if let Some(task) = &self.exporting {
            ui.add(ProgressBar::new(task.progress.fraction()));
        }

        if self.confirm_delete {
            let text = format!(
                "“{}” and its files will be deleted from this drive. Backups you made earlier keep their copy.",
                e.title
            );
            if let Some(yes) = confirm(ui.ctx(), "Delete this record?", &text, "Delete") {
                self.confirm_delete = false;
                if yes {
                    match vault.delete_entry(&e.id) {
                        Ok(()) => self.reset(),
                        Err(err) => self.error = err.to_string(),
                    }
                }
            }
        }
    }

    fn export(&mut self, ctx: &egui::Context, vault: &Vault, att: &Attachment, drive: &Drive) {
        self.message.clear();
        self.error.clear();
        let Some(path) = rfd::FileDialog::new().set_file_name(files::safe_name(&att.name)).save_file() else { return };
        if let Err(e) = check_not_on_drive(&path, drive) {
            self.error = e;
            return;
        }
        let (blobs, att) = (vault.blobs(), att.clone());
        self.exporting = Some(Task::spawn(ctx, move |p: &Progress| {
            p.set_total(att.size);
            let result = File::create(&path)
                .map_err(|e| e.to_string())
                .and_then(|f| blobs.copy_to(&att, f, p).map_err(|e| e.to_string()));
            match result {
                Ok(()) => Ok(path),
                Err(e) => {
                    let _ = std::fs::remove_file(&path);
                    Err(e)
                }
            }
        }));
    }

    // -----------------------------------------------------------------------

    fn show_editor(&mut self, ui: &mut Ui, vault: &mut Vault) {
        let Some(editor) = &mut self.editor else { return };
        for file in ui.ctx().input(|i| i.raw.dropped_files.clone()) {
            editor.attach(ui.ctx(), vault, file.path().to_owned());
        }
        editor.collect_attachments();

        let mut save = false;
        let mut cancel = false;
        title(ui, if editor.is_new { "New record" } else { "Edit record" });
        ui.horizontal(|ui| {
            let ready = !editor.entry.title.trim().is_empty() && editor.adding.is_empty() && editor.expires_ok();
            save = primary(ui, ready, "Save").clicked();
            cancel = ui.button("Cancel").clicked();
            if editor.entry.title.trim().is_empty() {
                muted(ui, "Give it a name to save it.");
            }
        });
        error(ui, &editor.error);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.set_max_width(ui.available_width().min(720.0) - 14.0);
            editor.form(ui, vault);
        });

        if save {
            editor.entry.title = editor.entry.title.trim().into();
            editor.entry.person = editor.entry.person.trim().into();
            let id = editor.entry.id.clone();
            match vault.put_entry(editor.entry.clone()) {
                Ok(()) => self.select(id),
                Err(e) => editor.error = e.to_string(),
            }
        } else if cancel {
            if self.unsaved() { self.confirm_discard = true } else { self.close_editor(vault) }
        }
        if self.confirm_discard {
            let text = "This record has changes that haven't been saved.";
            if let Some(yes) = confirm(ui.ctx(), "Discard changes?", text, "Discard") {
                self.confirm_discard = false;
                if yes {
                    self.close_editor(vault);
                }
            }
        }
    }

    fn close_editor(&mut self, vault: &Vault) {
        let selected = self.selected.take();
        self.discard(vault);
        self.selected = selected;
    }
}

impl Editor {
    fn expires_ok(&self) -> bool {
        self.entry.expires.is_empty() || date::parse_date(&self.entry.expires).is_some()
    }

    fn attach(&mut self, ctx: &egui::Context, vault: &Vault, path: PathBuf) {
        if !path.is_file() {
            self.error = "Only files can be added, not folders.".into();
            return;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let (blobs, stored_name) = (vault.blobs(), name.clone());
        let task = Task::spawn(ctx, move |p: &Progress| {
            let file = File::open(&path).map_err(|e| e.to_string())?;
            p.set_total(file.metadata().map_or(0, |m| m.len()));
            blobs.write(&stored_name, file, p).map_err(|e| e.to_string())
        });
        self.adding.push((name, task));
    }

    fn collect_attachments(&mut self) {
        let mut done = Vec::new();
        self.adding.retain(|(name, task)| match task.poll() {
            None => true,
            Some(result) => {
                done.push((name.clone(), result));
                false
            }
        });
        for (name, result) in done {
            match result {
                Ok(att) => self.entry.attachments.push(att),
                Err(e) => self.error = format!("“{name}” wasn't added. {e}"),
            }
        }
    }

    fn form(&mut self, ui: &mut Ui, vault: &Vault) {
        let e = &mut self.entry;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                let label = ui.label("Name");
                ui.add(TextEdit::singleline(&mut e.title).desired_width(320.0)).labelled_by(label.id);
            });
            ui.vertical(|ui| {
                let label = ui.label("Owner");
                ui.horizontal(|ui| {
                    let edit = TextEdit::singleline(&mut e.person).hint_text("Whose is this?").desired_width(180.0);
                    ui.add(edit).labelled_by(label.id);
                    // Picking keeps names spelled the same everywhere.
                    let owners = vault.index().owners();
                    if !owners.is_empty() {
                        ui.menu_button("Pick…", |ui| {
                            for owner in owners {
                                if ui.button(&owner).clicked() {
                                    e.person = owner;
                                    ui.close();
                                }
                            }
                        });
                    }
                });
            });
        });
        ui.horizontal(|ui| {
            ui.label("Category");
            egui::ComboBox::from_id_salt("category").width(200.0).selected_text(e.category.name()).show_ui(ui, |ui| {
                for c in Category::ALL {
                    ui.selectable_value(&mut e.category, c, c.name());
                }
            });
            ui.checkbox(&mut e.pinned, "Show on Home");
        });

        subtitle(ui, "Details");
        muted(ui, "Leave out what you don't need. Hidden details stay covered until you choose to show them.");
        let mut remove = None;
        for (i, f) in e.fields.iter_mut().enumerate() {
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    let label = ui.label(&f.label);
                    right(ui, |ui| {
                        if ui.small_button("Remove").clicked() {
                            remove = Some(i);
                        }
                        ui.checkbox(&mut f.hidden, "Hidden");
                    });
                    label
                })
                .inner
                .id
            });
            let edit = TextEdit::multiline(&mut f.value).desired_rows(1).desired_width(f32::INFINITY);
            let r = ui.add(edit);
            let name = f.label.clone();
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, format!("{name} value")));
        }
        if let Some(i) = remove {
            e.fields.remove(i);
        }
        ui.horizontal(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.new_label)
                    .hint_text("Another detail, e.g. Branch manager")
                    .desired_width(280.0),
            );
            let label = self.new_label.trim();
            if ui.add_enabled(!label.is_empty(), egui::Button::new("Add detail")).clicked() {
                e.fields.push(Field { label: label.into(), value: String::new(), hidden: false });
                self.new_label.clear();
            }
        });

        let label = ui.label("Expires or needs review on (YYYY-MM-DD, optional)");
        ui.add(TextEdit::singleline(&mut e.expires).hint_text("2030-06-30").desired_width(140.0)).labelled_by(label.id);
        if !e.expires.is_empty() && date::parse_date(&e.expires).is_none() {
            ui.colored_label(AMBER, "Write the date as year-month-day, like 2030-06-30.");
        }

        subtitle(ui, "Notes");
        let r = ui.add(TextEdit::multiline(&mut e.notes).desired_rows(5).desired_width(f32::INFINITY));
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Notes text"));

        subtitle(ui, "Files");
        muted(
            ui,
            "Scans and photos of deeds, statements, prescriptions. PDF, JPEG and PNG can be viewed on any computer without other software.",
        );
        let mut remove = None;
        for (i, att) in e.attachments.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(&att.name);
                muted(ui, human_size(att.size));
                if ui.small_button("Remove").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            e.attachments.remove(i);
        }
        for (name, task) in &self.adding {
            ui.horizontal(|ui| {
                ui.label(name);
                ui.add(ProgressBar::new(task.progress.fraction()).desired_width(200.0));
                if danger(ui, true, "Stop").clicked() {
                    task.progress.cancel();
                }
            });
        }
        if ui.button("Add files…").clicked() {
            for path in rfd::FileDialog::new().pick_files().unwrap_or_default() {
                self.attach(ui.ctx(), vault, path);
            }
        }
        muted(
            ui,
            "You can also drop files onto this window. The originals stay where they are, unencrypted; delete them yourself if they're sensitive.",
        );
    }
}
