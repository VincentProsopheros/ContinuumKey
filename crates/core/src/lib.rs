//! Everything ContinuumKey does that isn't user interface: the encrypted vault,
//! the layout of the USB drive, and the offline encyclopedia.

pub mod article;
pub mod crypto;
pub mod date;
pub mod drive;
pub mod files;
pub mod fulltext;
pub mod import;
pub mod library;
pub mod map;
pub mod model;
pub mod report;
pub mod vault;
pub mod zim;

pub const APP_NAME: &str = "ContinuumKey";
/// Release builds are given the number of the release; others use the one in Cargo.toml.
pub const VERSION: &str = match option_env!("CK_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// Progress of a long operation, shared between a worker thread and the UI.
#[derive(Default)]
pub struct Progress {
    done: AtomicU64,
    total: AtomicU64,
    cancel: AtomicBool,
}

impl Progress {
    pub fn set_total(&self, total: u64) {
        self.total.store(total, Relaxed);
    }
    pub fn set(&self, done: u64) {
        self.done.store(done, Relaxed);
    }
    pub fn add(&self, n: u64) {
        self.done.fetch_add(n, Relaxed);
    }
    pub fn get(&self) -> (u64, u64) {
        (self.done.load(Relaxed), self.total.load(Relaxed))
    }
    pub fn fraction(&self) -> f32 {
        let (done, total) = self.get();
        if total == 0 { 0.0 } else { (done as f64 / total as f64).min(1.0) as f32 }
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
}

/// `1536` becomes `1.5 KB`. Uses decimal units, as printed on drive packaging.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} bytes") } else { format!("{value:.1} {}", UNITS[unit]) }
}
