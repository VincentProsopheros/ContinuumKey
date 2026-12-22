//! The library: choosing, downloading and opening encyclopedias, guides and maps.

use std::path::{Path, PathBuf};

use ck_core::library::{self, DownloadProgress, Installed, LANGUAGES, Offer, RESERVE, Topic};
use ck_core::map::is_map;
use ck_core::zim::Zim;
use ck_core::{Progress, human_size};
use ck_ui::{Task, card, color, confirm, error, finished, muted, note, primary, right, subtitle, title};
use eframe::egui::{self, Button, RichText, ScrollArea, TextEdit, Ui};

use crate::mapview::MapView;
use crate::reader::Reader;

type Scan = (Vec<Installed>, Vec<String>);

/// Whatever is open for reading.
enum Open {
    Articles(Box<Reader>),
    Map(Box<MapView>),
}

pub struct Encyclopedia {
    dir: PathBuf,
    installed: Vec<Installed>,
    damaged: Vec<String>,
    scan: Option<Task<Scan>>,
    scanned: bool,
    free: Option<u64>,

    topic: Topic,
    language: usize,
    filter: String,
    offers: Vec<Offer>,
    listing: Option<Task<Vec<Offer>>>,
    download: Option<(Offer, Option<Task<PathBuf, DownloadProgress>>)>,
    importing: Option<Task<PathBuf>>,

    reader: Option<Open>,
    deleting: Option<PathBuf>,
    error: String,
    message: String,
}

impl Encyclopedia {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            installed: Vec::new(),
            damaged: Vec::new(),
            scan: None,
            scanned: false,
            free: None,
            topic: Topic::Wikipedia,
            language: 0,
            filter: String::new(),
            offers: Vec::new(),
            listing: None,
            download: None,
            importing: None,
            reader: None,
            deleting: None,
            error: String::new(),
            message: String::new(),
        }
    }

    /// What was being read is nobody else's business once locked.
    pub fn close_reader(&mut self) {
        self.reader = None;
        self.filter.clear();
    }

    /// Fraction received, while a download is running.
    pub fn downloading(&self) -> Option<f32> {
        let (_, task) = self.download.as_ref()?;
        Some(task.as_ref()?.progress.receive.fraction())
    }

    fn rescan(&mut self, ctx: &egui::Context) {
        let dir = self.dir.clone();
        self.free = library::free_space(&dir);
        self.scan = Some(Task::spawn(ctx, move |_: &Progress| Ok(library::installed(&dir))));
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(Ok((installed, damaged))) = finished(&mut self.scan) {
            (self.installed, self.damaged) = (installed, damaged);
        }
        match finished(&mut self.listing) {
            Some(Ok(offers)) => self.offers = offers,
            Some(Err(e)) => self.error = e,
            None => {}
        }
        if let Some((offer, task)) = &mut self.download {
            match finished(task) {
                Some(Ok(_)) => {
                    self.message = format!("{} was downloaded and checked.", offer.title);
                    self.download = None;
                    self.rescan(ctx);
                }
                Some(Err(e)) => {
                    self.error = e;
                    self.download = None;
                }
                None => ctx.request_repaint_after(std::time::Duration::from_millis(500)),
            }
        }
        match finished(&mut self.importing) {
            Some(Ok(_)) => {
                self.message = "Added.".into();
                self.rescan(ctx);
            }
            Some(Err(e)) => self.error = e,
            None => {}
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        if !std::mem::replace(&mut self.scanned, true) {
            self.rescan(ui.ctx());
        }
        if let Some(reader) = &mut self.reader {
            let done = match reader {
                Open::Articles(reader) => reader.show(ui),
                Open::Map(map) => map.show(ui),
            };
            if done {
                self.reader = None;
            }
            return;
        }
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            title(ui, "Library");
            ui.label("Wikipedia, medical and practical guides, and maps, to use without internet. They open inside this app, so nothing is left behind on the computer.");
            error(ui, &self.error);
            if !self.message.is_empty() {
                note(ui, color::success(), &self.message);
            }
            self.on_drive(ui);
            self.transfers(ui);
            self.available(ui);
        });
        if let Some(path) = &self.deleting {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let text = format!("{name} will be deleted from the drive. You'd need internet to get it again.");
            if let Some(yes) = confirm(ui.ctx(), "Delete this from the library?", &text, "Delete") {
                if yes && let Err(e) = std::fs::remove_file(path) {
                    self.error = e.to_string();
                }
                self.deleting = None;
                self.rescan(ui.ctx());
            }
        }
    }

    fn on_drive(&mut self, ui: &mut Ui) {
        subtitle(ui, "On this drive");
        if self.scan.is_some() {
            ui.spinner();
        } else if self.installed.is_empty() {
            muted(ui, "None yet.");
        }
        let mut open = None;
        for item in &self.installed {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&item.title).size(16.0).family(ck_ui::bold()));
                        let articles = group_digits(item.articles.into());
                        muted(ui, format!("{}  ·  {articles} titles  ·  {}", item.date, human_size(item.size)));
                    });
                    right(ui, |ui| {
                        if primary(ui, true, "Read").clicked() {
                            open = Some(item.path.clone());
                        }
                        if ui.button("Delete").clicked() {
                            self.deleting = Some(item.path.clone());
                        }
                    });
                });
            });
        }
        for name in &self.damaged {
            note(
                ui,
                color::warning(),
                &format!(
                    "{name} can't be opened; it may be damaged. Delete it from the drive's .continuumkey/library folder and download it again."
                ),
            );
        }
        if let Some(path) = open {
            self.open(ui.ctx(), &path);
        }
    }

    fn open(&mut self, ctx: &egui::Context, path: &Path) {
        self.error.clear();
        self.message.clear();
        let opened = if Zim::open(path).is_ok_and(|z| is_map(&z)) {
            MapView::open(path).map(|m| Open::Map(Box::new(m)))
        } else {
            Reader::open(ctx, path).map(|r| Open::Articles(Box::new(r)))
        };
        match opened {
            Ok(open) => self.reader = Some(open),
            Err(e) => self.error = e,
        }
    }

    fn transfers(&mut self, ui: &mut Ui) {
        if let Some((offer, Some(task))) = &self.download {
            card(ui, |ui| {
                ui.label(format!("Downloading {} ({})", offer.title, offer.contents()));
                let (done, total) = task.progress.receive.get();
                let checking = total > 0 && done >= total;
                if checking {
                    ck_ui::progress(ui, task.progress.verify.fraction());
                    muted(ui, "Reading it back from the drive to be sure every byte arrived…");
                } else {
                    ck_ui::progress(ui, task.progress.receive.fraction());
                    muted(ui, format!("{} of {}", human_size(done), human_size(total.max(offer.size))));
                }
                ui.horizontal(|ui| {
                    if ui.button(if checking { "Stop" } else { "Pause" }).clicked() {
                        task.progress.cancel();
                    }
                    muted(ui, "This continues while the vault is locked. Keep the drive plugged in.");
                });
            });
        }
        if let Some(task) = &self.importing {
            card(ui, |ui| {
                ui.label("Copying to the drive");
                ck_ui::progress(ui, task.progress.fraction());
                if ui.button("Cancel").clicked() {
                    task.progress.cancel();
                }
            });
        }
    }

    fn available(&mut self, ui: &mut Ui) {
        subtitle(ui, "Get more");
        ui.horizontal_wrapped(|ui| {
            for topic in Topic::ALL {
                if ck_ui::tab(ui, self.topic == topic, topic.name()).clicked() {
                    self.topic = topic;
                    self.filter.clear();
                }
            }
        });
        ui.label(self.topic.about());
        if let Some(free) = self.free {
            muted(ui, format!("Free space on the drive: {}", human_size(free)));
        }
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("language").selected_text(LANGUAGES[self.language].1).show_ui(ui, |ui| {
                for (i, (_, name)) in LANGUAGES.iter().enumerate() {
                    if ui.selectable_value(&mut self.language, i, *name).clicked() {
                        self.offers.clear();
                    }
                }
            });
            let idle = self.listing.is_none();
            if ui.add_enabled(idle, Button::new("Show what's available")).clicked() {
                self.error.clear();
                let code = LANGUAGES[self.language].0;
                self.listing = Some(Task::spawn(ui.ctx(), move |_: &Progress| library::fetch_offers(code)));
            }
            if ui.add_enabled(self.importing.is_none(), Button::new("Add a .zim file…")).clicked()
                && let Some(path) = rfd::FileDialog::new().add_filter("ZIM archive", &["zim"]).pick_file()
            {
                self.error.clear();
                let dir = self.dir.clone();
                self.importing = Some(Task::spawn(ui.ctx(), move |p: &Progress| {
                    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                    library::import(&path, &dir, p)
                }));
            }
            if !idle {
                ui.spinner();
            }
        });
        muted(
            ui,
            "Uses the internet to contact Kiwix, the non-profit that packages all of this for offline use. Nothing about you or your records is sent.",
        );
        if self.offers.is_empty() {
            return;
        }
        let hint = match self.topic {
            Topic::Maps => "Filter, e.g. a country",
            _ => "Filter, e.g. chemistry",
        };
        ui.add(TextEdit::singleline(&mut self.filter).hint_text(hint).desired_width(260.0));

        let filter = self.filter.to_lowercase();
        let have: Vec<_> = self.installed.iter().filter_map(|i| i.path.file_name()).collect();
        let fits = |o: &Offer| self.free.is_none_or(|free| free > o.size + RESERVE);
        // Offers are sorted by size, so this is the most complete one that fits.
        let best = self
            .offers
            .iter()
            .filter(|o| self.topic == Topic::Wikipedia && o.topic() == Some(Topic::Wikipedia))
            .find(|o| fits(o) && (o.name.ends_with("_all") || o.name.contains("simple")))
            .map(|o| o.url.clone());
        let mut start = None;
        let mut any = false;
        for offer in self.offers.iter().filter(|o| o.topic() == Some(self.topic)) {
            any = true;
            let text = format!("{} {} {}", offer.title, offer.summary, offer.name).to_lowercase();
            if !filter.split_whitespace().all(|w| text.contains(w)) {
                continue;
            }
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    right(ui, |ui| {
                        let partial = library::already_received(offer, &self.dir) > 0;
                        let label = if partial { "Continue" } else { "Download" };
                        if have.contains(&std::ffi::OsStr::new(offer.file_name())) {
                            ui.colored_label(color::success(), "On this drive");
                        } else if !partial && !fits(offer) {
                            ui.colored_label(color::muted(), "Doesn't fit");
                        } else if ui.add_enabled(self.download.is_none(), Button::new(label)).clicked() {
                            start = Some(offer.clone());
                        }
                        ui.label(RichText::new(human_size(offer.size)).family(ck_ui::bold()));
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(edition_name(offer)).family(ck_ui::bold()));
                                if best.as_ref() == Some(&offer.url) {
                                    ui.colored_label(color::warning(), "Most complete that fits");
                                }
                            });
                            let articles = group_digits(offer.articles);
                            let size = if self.topic == Topic::Maps {
                                String::new()
                            } else {
                                format!("  ·  {articles} entries")
                            };
                            muted(ui, format!("{}{size}  ·  {}", offer.contents(), offer.date));
                        });
                    });
                });
            });
        }
        if !any {
            muted(ui, "Nothing on this subject in this language. Try English.");
        }
        if let Some(offer) = start {
            self.error.clear();
            self.message.clear();
            let (dir, job) = (self.dir.clone(), offer.clone());
            let task = Task::spawn(ui.ctx(), move |p: &DownloadProgress| library::download(&job, &dir, p));
            self.download = Some((offer, Some(task)));
        }
    }
}

/// Many editions are just titled "Wikipedia", so add the topic from the file name:
/// `wikipedia_en_top-mini` is about "top mini".
fn edition_name(offer: &Offer) -> String {
    if offer.topic() != Some(Topic::Wikipedia) {
        return offer.title.clone();
    }
    let topic = offer.name.splitn(3, '_').nth(2).unwrap_or("").replace(['_', '-'], " ");
    match topic.as_str() {
        "" => offer.title.clone(),
        "all" => format!("{} (complete)", offer.title),
        topic => format!("{} ({topic})", offer.title),
    }
}

fn group_digits(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn digits() {
        assert_eq!(super::group_digits(0), "0");
        assert_eq!(super::group_digits(1234567), "1,234,567");
    }
}
