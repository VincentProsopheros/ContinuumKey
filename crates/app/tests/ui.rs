//! Drives the real interface through its accessibility tree, as a screen reader would.
//! Set `CK_SHOTS` to a folder to keep screenshots.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ck_core::crypto::{CardSecret, KdfParams, totp_code};
use ck_core::drive::{Drive, DriveInfo};
use ck_core::model::{Category, Entry};
use ck_core::vault::{SecondFactor, Vault};
use ck_core::{Progress, date, files};
use continuumkey::App;
use eframe::egui::{self, accesskit::Role};
use egui_kittest::Harness;
use egui_kittest::kittest::NodeT;
use zeroize::Zeroizing;

const PASS: &str = "mossy turbine lantern fjord walnut";
const FAST: KdfParams = KdfParams { memory_kib: 64, passes: 1, lanes: 1 };

struct Ui(Harness<'static, App>);

#[derive(Debug)]
struct Dropped(PathBuf);
impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        fs::read(&self.0).map_err(|e| e.to_string())
    }
}

impl Ui {
    fn start(root: &Path) -> Self {
        Self::start_with(Harness::builder(), root)
    }
    fn start_with(builder: egui_kittest::HarnessBuilder<App>, root: &Path) -> Self {
        let root = root.to_owned();
        let mut ui = Self(builder.with_size([1120.0, 760.0]).wgpu().build_eframe(move |cc| {
            ck_ui::apply_theme(&cc.egui_ctx);
            App::with_kdf(&cc.egui_ctx, Some(&root), FAST)
        }));
        ui.settle();
        ui
    }
    fn settle(&mut self) {
        self.0.run_steps(4);
    }
    /// Everything on screen, as text.
    fn texts(&self) -> Vec<String> {
        let nodes = self.0.root().children_recursive();
        nodes.flat_map(|n| [n.accesskit_node().label(), n.accesskit_node().value()]).flatten().fold(
            Vec::new(),
            |mut all, t| {
                if all.last() != Some(&t) {
                    all.push(t);
                }
                all
            },
        )
    }
    fn sees(&self, text: &str) -> bool {
        self.texts().iter().any(|t| t.contains(text))
    }
    #[track_caller]
    fn wait(&mut self, text: &str) {
        let start = Instant::now();
        while !self.sees(text) {
            assert!(start.elapsed() < Duration::from_secs(20), "never saw “{text}” in {:#?}", self.texts());
            std::thread::sleep(Duration::from_millis(15));
            self.settle();
        }
    }
    #[track_caller]
    fn widget(&self, label: &str) -> egui_kittest::Node<'_> {
        self.0
            .root()
            .children_recursive()
            .find(|n| {
                let node = n.accesskit_node();
                node.role() != Role::Label && node.label().as_deref() == Some(label)
            })
            .unwrap_or_else(|| panic!("no widget “{label}” in {:#?}", self.texts()))
    }
    #[track_caller]
    fn click(&mut self, label: &str) {
        self.wait(label);
        let node = self.widget(label);
        assert!(!node.accesskit_node().is_disabled(), "“{label}” is disabled in {:#?}", self.texts());
        node.click();
        self.settle();
    }
    #[track_caller]
    fn fill(&mut self, label: &str, text: &str) {
        self.wait(label);
        self.widget(label).focus();
        self.settle();
        self.0.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
        self.0.event(egui::Event::Text(text.into()));
        self.settle();
    }
    fn shot(&mut self, name: &str) {
        self.settle();
        if let Some(dir) = std::env::var_os("CK_SHOTS") {
            fs::create_dir_all(&dir).unwrap();
            self.0.render().unwrap().save(PathBuf::from(dir).join(format!("{name}.png"))).unwrap();
        }
    }
}

fn card() -> CardSecret {
    CardSecret(Zeroizing::new([42; 20]))
}

/// A prepared drive, like the installer leaves behind.
fn prepare(root: &Path) -> Drive {
    let drive = Drive::new(root);
    fs::write(root.join("ContinuumKey.exe"), "program").unwrap();
    let hash = files::sha256_file(&root.join("ContinuumKey.exe"), &Progress::default()).unwrap();
    let files = [("ContinuumKey.exe".to_owned(), hash)].into();
    drive.write_info(&DriveInfo { format: 1, app_version: "1".into(), installed: 0, files }).unwrap();
    drive
}

fn entry(category: Category, title: &str, person: &str) -> Entry {
    let mut e = Entry::new(category);
    e.title = title.into();
    e.person = person.into();
    e
}

fn filled(root: &Path) -> Drive {
    let drive = prepare(root);
    let mut v = Vault::create(&drive.vault_dir(), PASS, &card(), None, FAST).unwrap();
    let mut bank = entry(Category::Bank, "Joint checking", "Alex & Sam");
    for (i, value) in ["First Example Bank", "Checking", "000123456789", "021000021"].into_iter().enumerate() {
        bank.fields[i].value = value.into();
    }
    bank.notes = "Branch manager knows us. Bring two forms of ID.".into();
    v.put_entry(bank).unwrap();
    let mut plan = entry(Category::Plan, "If phones are down", "");
    plan.fields[0].value = "Library steps, noon and 6 pm".into();
    v.put_entry(plan).unwrap();
    let mut passport = entry(Category::Identity, "Passport", "Alex");
    passport.expires = date::format_date(date::unix_now() + 20 * 86_400);
    v.put_entry(passport).unwrap();
    v.put_entry(entry(Category::Medical, "Insulin prescription", "Sam")).unwrap();
    drive
}

fn unlocked(root: &Path) -> Ui {
    unlock(Ui::start(root))
}

fn unlock(mut ui: Ui) -> Ui {
    ui.fill("Passphrase", PASS);
    ui.fill("Key-card code", &card().to_code());
    ui.click("Unlock");
    ui.wait("First things first");
    ui
}

fn open(drive: &Drive) -> Vault {
    Vault::open(&drive.vault_dir(), PASS, &SecondFactor::Card(card()), date::unix_now(), false).unwrap()
}

/// A one-page PDF with a line of text.
fn small_pdf() -> Vec<u8> {
    let text = "BT /F1 36 Tf 60 700 Td (Deed of Ownership) Tj ET";
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>".to_owned(),
        format!("<</Length {}>>stream\n{text}\nendstream", text.len()),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_owned(),
    ];
    let mut out = "%PDF-1.4\n".to_owned();
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(out.len());
        out += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
    }
    let xref = out.len();
    out += "xref\n0 6\n0000000000 65535 f \n";
    for o in offsets {
        out += &format!("{o:010} 00000 n \n");
    }
    out += &format!("trailer<</Size 6/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF");
    out.into_bytes()
}

#[test]
fn first_start() {
    let tmp = tempfile::tempdir().unwrap();
    let drive = prepare(tmp.path());
    let mut ui = Ui::start(tmp.path());
    ui.shot("setup-1-welcome");
    ui.click("Set up a new vault");
    ui.fill("New passphrase", "password1234");
    ui.wait("Too easy to guess");
    ui.fill("New passphrase", PASS);
    ui.wait("Strong enough");
    ui.fill("New passphrase again", PASS);
    ui.shot("setup-2-passphrase");
    ui.click("Continue");
    ui.click("Key card, or a code from an authenticator app");
    ui.shot("setup-3-method");
    ui.click("Continue");

    let code: String = {
        let is_code =
            |t: &String| t.len() >= 14 && t.chars().all(|c| c == '-' || c.is_ascii_digit() || c.is_ascii_uppercase());
        ui.texts().into_iter().filter(is_code).collect::<Vec<_>>().join("-")
    };
    let written_down = CardSecret::from_code(&code).unwrap_or_else(|e| panic!("{e}: {code}"));
    ui.shot("setup-4-card");
    ui.fill("To confirm, type the last two groups from your card", &code[code.len() - 9..]);
    ui.click("I've written it down");

    let key: String = {
        let is_key =
            |t: &String| t.len() == 16 && t.chars().all(|c| c.is_ascii_uppercase() || ('2'..='7').contains(&c));
        ui.texts().into_iter().filter(is_key).collect()
    };
    const BASE32: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let bits = key.chars().fold(String::new(), |b, c| b + &format!("{:05b}", BASE32.find(c).unwrap()));
    let totp: [u8; 20] = std::array::from_fn(|i| u8::from_str_radix(&bits[i * 8..i * 8 + 8], 2).unwrap());
    ui.shot("setup-5-app");
    ui.fill("Code from the app", "000000");
    ui.click("Continue");
    ui.wait("doesn't match");
    ui.fill("Code from the app", &totp_code(&Zeroizing::new(totp), date::unix_now()));
    ui.click("Continue");
    ui.wait("First things first");
    ui.shot("setup-6-empty-home");

    // Both ways of unlocking work.
    ui.click("Lock now");
    ui.wait("Authenticator code or key-card code");
    ui.fill("Passphrase", PASS);
    ui.fill("Authenticator code or key-card code", &totp_code(&Zeroizing::new(totp), date::unix_now()));
    ui.click("Unlock");
    ui.wait("First things first");
    drop(ui);
    Vault::open(&drive.vault_dir(), PASS, &SecondFactor::Card(written_down), 0, false).unwrap();
}

#[test]
fn records() {
    let tmp = tempfile::tempdir().unwrap();
    let drive = filled(tmp.path());
    let pdf = tempfile::Builder::new().prefix("deed").suffix(".pdf").tempfile().unwrap();
    fs::write(pdf.path(), small_pdf()).unwrap();

    let mut ui = Ui::start(tmp.path());
    ui.fill("Passphrase", "not the passphrase");
    ui.fill("Key-card code", &card().to_code());
    ui.shot("unlock");
    ui.click("Unlock");
    ui.wait("The passphrase or the second factor is wrong.");
    ui.fill("Key-card code", "ABCD");
    ui.click("Unlock");
    ui.wait("has 36 characters");
    drop(ui);

    let mut ui = unlocked(tmp.path());
    ui.wait("“Passport” expires in 20 days.");
    ui.shot("home");
    ui.click("All records");
    ui.click("Open Joint checking");
    assert!(ui.sees("First Example Bank") && !ui.sees("000123456789"));
    ui.click("Show");
    ui.wait("000123456789");
    ui.shot("record");

    ui.click("Home");
    ui.click("Add"); // The first essential still missing: contacts.
    ui.wait("New record");
    ui.fill("Name", "House deed");
    ui.fill("Address value", "1 Example Street");
    ui.0.input_mut().dropped_files.push(Arc::new(Dropped(pdf.path().into())));
    ui.settle();
    ui.wait("Remove");
    ui.wait(".pdf");
    ui.shot("editor");
    ui.click("Home");
    ui.wait("Discard changes?");
    ui.shot("discard");
    ui.click("Cancel");
    // "Cancel" was the dialog's; the edit is still there.
    ui.wait("New record");
    while ui.sees("Discard changes?") {
        ui.click("Cancel");
    }
    ui.click("Save");
    ui.wait("Files");
    ui.click("View");
    ui.wait("Page 1 of 1");
    ui.shot("pdf");
    ui.click("Close");

    // Locking in the middle of an edit keeps it.
    ui.click("Edit");
    ui.fill("Notes text", "half-finished thought");
    ui.click("Lock now");
    ui.wait("Key-card code");
    drop(ui);
    let v = open(&drive);
    let deed = v.index().entries.iter().find(|e| e.title == "House deed").expect("saved");
    assert_eq!(deed.notes, "half-finished thought");
    assert_eq!(deed.attachments.len(), 1);
}

#[test]
fn upkeep_and_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let drive = filled(tmp.path());
    let mut ui = unlocked(tmp.path());
    ui.click("Backup & checks");
    ui.click("Check now");
    ui.wait("Everything on the drive is intact.");
    fs::write(tmp.path().join("ContinuumKey.exe"), "tampered").unwrap();
    fs::write(tmp.path().join("holiday.jpg"), "").unwrap();
    ui.click("Check now");
    ui.wait("Damaged or altered programs: ContinuumKey.exe");
    ui.wait("Not part of ContinuumKey: holiday.jpg");
    ui.shot("checks");

    ui.click("Settings");
    ui.shot("settings");
    ui.click("Change…");
    let new = "quartz pelican drizzle anthem copper";
    ui.fill("Current passphrase", PASS);
    ui.fill("New passphrase", new);
    ui.fill("New passphrase again", new);
    ui.click("Continue");
    ui.click("Continue"); // keeps the card
    ui.wait("Changed.");
    drop(ui);
    let second = SecondFactor::Card(card());
    assert!(Vault::open(&drive.vault_dir(), PASS, &second, 0, false).is_err());
    assert_eq!(Vault::open(&drive.vault_dir(), new, &second, 0, false).unwrap().index().entries.len(), 4);
}

#[test]
fn locks_when_the_drive_disappears() {
    let tmp = tempfile::tempdir().unwrap();
    let drive = filled(tmp.path());
    let mut ui = unlocked(tmp.path());
    // Keep the lock file, which Windows won't let us delete while it's in use.
    for f in ["vault.hdr", "vault.hdr.bak"] {
        fs::remove_file(drive.vault_dir().join(f)).unwrap();
    }
    fs::remove_file(drive.system_dir().join("drive.json")).unwrap();
    ui.wait("This isn't a ContinuumKey drive");
    assert!(!ui.sees("Joint checking"));
}

#[test]
fn wikipedia() {
    let Some(archive) = std::env::var_os("CK_TEST_ZIM") else {
        eprintln!("SKIPPED: CK_TEST_ZIM is not set");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let drive = filled(tmp.path());
    fs::create_dir_all(drive.library_dir()).unwrap();
    fs::copy(archive, drive.library_dir().join("test.zim")).unwrap();
    // Articles may use characters no font has; the app then shows a box.
    let mut ui = unlock(Ui::start_with(Harness::builder().allow_missing_glyphs(), tmp.path()));
    ui.click("Wikipedia");
    ui.wait("Read");
    ui.shot("library");
    ui.click("Read");
    ui.wait("Main page");
    ui.wait("America the Beautiful");
    std::thread::sleep(Duration::from_millis(800));
    ui.shot("wiki-main");
    // Pictures on the main page lead to articles.
    let caption =
        ui.0.root()
            .children_recursive()
            .find(|n| n.accesskit_node().value().as_deref() == Some("America the Beautiful"));
    caption.expect("caption").click();
    ui.wait("Contents");
    ui.click("Back");
    ui.wait("America the Beautiful");
    let search = ui.texts().into_iter().find(|t| t.starts_with("Search ") && t != "Search records").unwrap();
    ui.fill(&search, "ray charles");
    ui.wait("Ray Charles discography");
    ui.shot("wiki-search");
    ui.click("Ray Charles");
    ui.wait("Contents");
    std::thread::sleep(Duration::from_millis(800));
    ui.settle();
    std::thread::sleep(Duration::from_millis(800));
    ui.shot("wiki-article");
    ui.0.hover_at(egui::pos2(600.0, 400.0));
    for i in 0..3 {
        ui.0.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            source: egui::MouseWheelSource::Unknown,
            delta: egui::vec2(0.0, -2500.0),
            phase: egui::TouchPhase::Move,
            modifiers: Default::default(),
        });
        ui.0.run_steps(30);
        std::thread::sleep(Duration::from_millis(500));
        ui.shot(&format!("wiki-article-{i}"));
    }
    // Locking closes the article.
    ui.click("Lock now");
    ui.wait("Key-card code");
    assert!(!ui.sees("Contents"));
}
