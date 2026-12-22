//! Listing, reading and editing records.

use std::collections::HashSet;
use std::fs::File;
use std::path::PathBuf;

use ck_core::drive::Drive;
use ck_core::model::{Attachment, Category, Entry, Field};
use ck_core::vault::Vault;
use ck_core::{Progress, date, files, human_size, import};
use ck_ui::{Task, card, color, confirm, danger, error, finished, muted, note, primary, right, subtitle, title};
use eframe::egui::{self, Panel, RichText, ScrollArea, TextEdit, Ui};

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

/// Contacts or passwords read from a file, waiting for the user's go-ahead.
struct Import {
    entries: Vec<Entry>,
    /// How many were left out because the vault already has them.
    known: usize,
    owner: String,
}

/// What the list was made from. Searching and sorting again is only needed when one of
/// these changes, not each time the screen is drawn.
#[derive(PartialEq)]
struct ListKey {
    generation: u64,
    category: Option<Category>,
    search: String,
    owner: Option<String>,
}

struct List {
    key: ListKey,
    /// Positions in the vault's list of records.
    shown: Vec<usize>,
    owners: Vec<String>,
}

#[derive(Default)]
pub struct Records {
    list: Option<List>,
    reading: Option<Task<Vec<Entry>>>,
    import: Option<Import>,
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

    /// Files on their way into the record being edited.
    pub fn adding(&self) -> usize {
        self.editor.as_ref().map_or(0, |e| e.adding.len())
    }

    pub fn adding_fraction(&self) -> f32 {
        let tasks = self.editor.iter().flat_map(|e| &e.adding).map(|(_, t)| t.progress.get());
        let (done, total) = tasks.fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        if total == 0 { 1.0 } else { done as f32 / total as f32 }
    }

    pub fn stop_adding(&mut self) {
        for (_, task) in self.editor.iter_mut().flat_map(|e| e.adding.drain(..)) {
            task.progress.cancel();
        }
    }

    /// Collects the results of background work, whichever page is open.
    pub fn poll(&mut self) {
        match finished(&mut self.exporting) {
            Some(Ok(path)) => {
                self.message = format!("Saved an unencrypted copy to {}. Delete it when you're done.", path.display());
            }
            Some(Err(e)) => self.error = e,
            None => {}
        }
        if let Some(editor) = &mut self.editor {
            editor.collect_attachments();
        }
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
        *self = Self { owner: self.owner.take(), exporting: self.exporting.take(), ..Self::default() };
    }

    pub fn save_draft(&mut self, vault: &mut Vault) {
        if self.unsaved()
            && let Some(mut editor) = self.editor.take()
        {
            // Some may have arrived since the last frame.
            editor.collect_attachments();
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
        if let Some(viewer) = &mut self.viewer {
            if viewer.show(ui) {
                self.viewer = None;
            }
            return;
        }
        if self.editor.is_some() {
            return self.show_editor(ui, vault);
        }
        self.watch_import(ui, vault);
        if self.import.is_some() {
            return self.show_import(ui, vault);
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
            if matches!(category, None | Some(Category::Contact | Category::Account)) {
                let about = "Contacts from a phone (.vcf), or a spreadsheet of contacts or passwords (.csv). You can also drop the file here.";
                let button = ui.add_enabled(self.reading.is_none(), egui::Button::new("Import…"));
                if button.on_hover_text(about).clicked()
                    && let Some(path) =
                        rfd::FileDialog::new().add_filter("Contacts or passwords", &["vcf", "csv", "txt"]).pick_file()
                {
                    self.read_import(ui.ctx(), path);
                }
            }
        }
        self.owner_filter(ui, vault);
        self.refresh_list(vault, category, search);
        let all = &vault.index().entries;
        let entries: Vec<&Entry> = self.list.iter().flat_map(|l| &l.shown).filter_map(|i| all.get(*i)).collect();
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
        // Rows are all the same height, so only those in sight need drawing.
        let row = 66.0;
        ScrollArea::vertical().auto_shrink(false).show_rows(ui, row, entries.len(), |ui, range| {
            for e in &entries[range] {
                if entry_row_selected(ui, e, self.selected.as_ref() == Some(&e.id)).clicked() {
                    open = Some(e.id.clone());
                }
            }
        });
        if let Some(id) = open {
            self.select(id);
        }
    }

    fn refresh_list(&mut self, vault: &Vault, category: Option<Category>, search: &str) {
        let generation = vault.index().generation;
        let key = ListKey { generation, category, search: search.to_owned(), owner: self.owner.clone() };
        if self.list.as_ref().is_some_and(|l| l.key == key) {
            return;
        }
        let entries = &vault.index().entries;
        let mut shown: Vec<usize> = (0..entries.len())
            .filter(|i| {
                let e = &entries[*i];
                category.is_none_or(|c| e.category == c)
                    && self.owner.as_ref().is_none_or(|o| e.is_owned_by(o))
                    && e.matches(search)
            })
            .collect();
        shown.sort_by_cached_key(|i| (!entries[*i].pinned, entries[*i].title.to_lowercase()));
        self.list = Some(List { key, shown, owners: vault.index().owners() });
    }

    fn read_import(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.error.clear();
        self.message.clear();
        self.reading = Some(Task::spawn(ctx, move |_: &Progress| import::read(&path)));
    }

    fn watch_import(&mut self, ui: &Ui, vault: &Vault) {
        if !vault.read_only()
            && let Some(file) = ui.ctx().input(|i| i.raw.dropped_files.first().cloned())
        {
            self.read_import(ui.ctx(), file.path().to_owned());
        }
        match finished(&mut self.reading) {
            Some(Ok(entries)) => {
                let found = entries.len();
                let entries = import::without_duplicates(entries, &vault.index().entries);
                let known = found - entries.len();
                self.import = Some(Import { entries, known, owner: self.owner.clone().unwrap_or_default() });
            }
            Some(Err(e)) => self.error = e,
            None => {}
        }
    }

    fn show_import(&mut self, ui: &mut Ui, vault: &mut Vault) {
        let Some(import) = &mut self.import else { return };
        title(ui, "Import");
        let kind = |c: Category| import.entries.iter().filter(|e| e.category == c).count();
        ui.label(format!("New: {} contacts and {} accounts.", kind(Category::Contact), kind(Category::Account)));
        if import.known > 0 {
            muted(ui, format!("{} more are in the vault already, and will be left out.", import.known));
        }
        ui.horizontal(|ui| {
            let label = ui.label("Owner of these records");
            let edit = TextEdit::singleline(&mut import.owner).hint_text("Whose are they?").desired_width(200.0);
            ui.add(edit).labelled_by(label.id);
        });
        let (go, cancel) = ui
            .horizontal(|ui| {
                (primary(ui, !import.entries.is_empty(), "Import").clicked(), ui.button("Cancel").clicked())
            })
            .inner;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for e in import.entries.iter().take(200) {
                ui.label(&e.title);
            }
            if import.entries.len() > 200 {
                muted(ui, format!("…and {} more", import.entries.len() - 200));
            }
        });
        if cancel {
            self.import = None;
        } else if go && let Some(mut import) = self.import.take() {
            for e in &mut import.entries {
                e.person = import.owner.trim().to_owned();
            }
            let count = import.entries.len();
            match vault.update(|index| index.entries.append(&mut import.entries)) {
                Ok(()) => {
                    self.message = format!(
                        "Imported {count} records. The file they came from isn't encrypted: delete it, and empty the recycle bin."
                    );
                }
                Err(e) => self.error = e.to_string(),
            }
        }
    }

    fn owner_filter(&mut self, ui: &mut Ui, vault: &Vault) {
        let owners = match &self.list {
            Some(list) if list.key.generation == vault.index().generation => list.owners.clone(),
            _ => vault.index().owners(),
        };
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
        let Some(e) = self.selected.as_ref().and_then(|id| vault.entry(id)).cloned() else {
            error(ui, &self.error);
            if !self.message.is_empty() {
                note(ui, color::success(), &self.message);
            }
            if self.reading.is_some() {
                ui.spinner();
            }
            return;
        };
        title(ui, &e.title);
        let (owner, color) = owner_text(&e);
        ui.label(RichText::new(owner).size(15.0).family(ck_ui::medium()).color(color));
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
            note(ui, color::warning(), &self.message);
        }

        let filled: Vec<(usize, &Field)> = e.fields.iter().enumerate().filter(|(_, f)| !f.value.is_empty()).collect();
        if !filled.is_empty() || !e.expires.is_empty() {
            card(ui, |ui| {
                for (i, f) in filled {
                    ui.horizontal(|ui| {
                        ui.label(ck_ui::caption(&f.label));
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
                    ui.label(RichText::new(if hide { "••••••••" } else { &f.value }).size(15.0));
                    ui.add_space(4.0);
                }
                if !e.expires.is_empty() {
                    ui.label(ck_ui::caption("Expires / review"));
                    ui.label(RichText::new(&e.expires).size(15.0));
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
            ck_ui::progress(ui, task.progress.fraction());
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
            ck_ui::checkbox(ui, &mut e.pinned, "Show on Home");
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
                        ck_ui::checkbox(ui, &mut f.hidden, "Hidden");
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
            ui.colored_label(color::warning(), "Write the date as year-month-day, like 2030-06-30.");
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
                ck_ui::progress(ui, task.progress.fraction());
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
