#![cfg_attr(windows, windows_subsystem = "windows")]

use continuumkey_setup::{Installer, disks, install::Payload};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // On Windows the installer starts itself again, elevated, just to format the drive.
    if args.first().is_some_and(|a| a == "--erase-disk") {
        std::process::exit(if cfg!(windows) { disks::windows::erase_elevated(&args[1..]) } else { 1 });
    }
    ck_ui::run("ContinuumKey Setup", [820.0, 680.0], |cc| Box::new(Installer::new(&cc.egui_ctx, Payload::find())));
}
