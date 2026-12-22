// No console window behind the app on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;

/// `--root PATH` points at the drive when the program was started from elsewhere, for
/// example on a Linux system that refuses to run programs from USB drives.
fn root() -> Option<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    args.by_ref().find(|a| a == "--root").and_then(|_| args.next()).map(PathBuf::from)
}

fn main() {
    ck_core::crypto::disable_crash_dumps();
    ck_ui::run("ContinuumKey", [1120.0, 760.0], |cc| Box::new(continuumkey::App::new(&cc.egui_ctx, root().as_deref())));
}
