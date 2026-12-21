//! Clicks through the installer with made-up drives. Nothing real is erased.

use std::fs;
use std::path::{Path, PathBuf};

use ck_core::drive::{Drive, DriveInfo};
use continuumkey_setup::Installer;
use continuumkey_setup::disks::{self, Disk, Volume};
use continuumkey_setup::install::Payload;
use eframe::egui::{self, accesskit::Role};
use egui_kittest::Harness;
use egui_kittest::kittest::NodeT;

fn kit(dir: &Path) -> Payload {
    fs::create_dir_all(dir.join("payload")).unwrap();
    fs::write(dir.join("payload/App.exe"), "x").unwrap();
    let hash = ck_core::files::sha256_file(&dir.join("payload/App.exe"), &Default::default()).unwrap();
    let json =
        format!(r#"{{"version":"9","platforms":["windows-x86_64","linux-x86_64"],"files":{{"App.exe":"{hash}"}}}}"#);
    fs::write(dir.join("payload.json"), json).unwrap();
    Payload::load(dir).unwrap()
}

fn disk(id: &str, name: &str, size: u64, path: &Path, used: u64) -> Disk {
    let volumes = vec![Volume { path: Some(path.into()), label: "STUFF".into(), used }];
    // An id no real system uses, so that even a bug couldn't reach a real drive.
    Disk { id: format!("test-{id}"), name: name.into(), size, identity: String::new(), read_only: false, volumes }
}

struct Ui(Harness<'static, Installer>);

impl Ui {
    #[track_caller]
    fn node(&self, label: &str) -> egui_kittest::Node<'_> {
        let mut all = self.0.root().children_recursive();
        all.find(|n| n.accesskit_node().role() != Role::Label && n.accesskit_node().label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no “{label}” in {:?}", self.texts()))
    }
    #[track_caller]
    fn click(&mut self, label: &str) {
        self.node(label).click();
        self.0.run_steps(4);
    }
    fn texts(&self) -> Vec<String> {
        let nodes = self.0.root().children_recursive();
        nodes.flat_map(|n| [n.accesskit_node().label(), n.accesskit_node().value()]).flatten().collect()
    }
    fn sees(&self, text: &str) -> bool {
        self.texts().iter().any(|t| t.contains(text))
    }
    fn shot(&mut self, name: &str) {
        if let Some(dir) = std::env::var_os("CK_SHOTS") {
            fs::create_dir_all(&dir).unwrap();
            self.0.render().unwrap().save(PathBuf::from(dir).join(format!("{name}.png"))).unwrap();
        }
    }
}

#[test]
fn choosing_and_confirming() {
    let tmp = tempfile::tempdir().unwrap();
    let payload = kit(&tmp.path().join("kit"));
    let (plain, prepared) = (tmp.path().join("plain"), tmp.path().join("prepared"));
    fs::create_dir_all(&plain).unwrap();
    fs::create_dir_all(&prepared).unwrap();
    let info = DriveInfo { format: 1, app_version: "8".into(), installed: 0, files: Default::default() };
    Drive::new(&prepared).write_info(&info).unwrap();
    let disks = vec![
        disk("1", "SanDisk Ultra", 256_000_000_000, &plain, 3_200_000_000),
        disk("2", "Kingston DataTraveler", 64_000_000_000, &prepared, 1_000),
        disk("3", "Tiny", 100_000_000, &plain, 0),
    ];
    let mut ui = Ui(Harness::builder().with_size([820.0, 680.0]).wgpu().build_eframe(move |cc| {
        ck_ui::apply_theme(&cc.egui_ctx);
        Installer::new(&cc.egui_ctx, Ok(payload)).with_disks(disks)
    }));
    ui.0.run_steps(4);
    assert!(ui.sees("no program for Mac") && ui.sees("Too small."));
    ui.shot("installer-1-choose");

    ui.click("Choose SanDisk Ultra");
    assert!(ui.sees("It holds 3.2 GB of files"));
    assert!(ui.node("Erase and install").accesskit_node().is_disabled());
    ui.node("Type ERASE to continue").focus();
    ui.0.run_steps(2);
    ui.0.event(egui::Event::Text("eras".into()));
    ui.0.run_steps(2);
    assert!(ui.node("Erase and install").accesskit_node().is_disabled());
    ui.0.event(egui::Event::Text("e".into()));
    ui.0.run_steps(2);
    assert!(!ui.node("Erase and install").accesskit_node().is_disabled());
    ui.shot("installer-2-confirm");
    ui.click("Back");

    ui.click("Choose Kingston DataTraveler");
    assert!(ui.sees("already a ContinuumKey drive"));
    ui.shot("installer-3-existing");
    ui.click("Update");
    for _ in 0..200 {
        if ui.sees("The drive is ready") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        ui.0.run_steps(2);
    }
    assert!(ui.sees("The drive is ready"), "{:?}", ui.texts());
    ui.shot("installer-4-done");
    assert_eq!(Drive::new(&prepared).info().unwrap().app_version, "9");
}

#[test]
fn erasing_refuses_a_drive_that_is_not_there() {
    let gone = disk("99", "Ghost", 64_000_000_000, Path::new("nowhere"), 0);
    assert!(!disks::erase(&gone).unwrap_err().is_empty());
}
