//! The layout of a prepared USB drive.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::{Progress, files};

/// Everything except the programs themselves lives here.
pub const SYSTEM_DIR: &str = ".continuumkey";
/// exFAT allows 11 characters.
pub const VOLUME_LABEL: &str = "CONTINUUM";
const MARKER: &str = "drive.json";

/// Written by the installer. Its presence says "this whole drive is ContinuumKey's".
#[derive(Clone, Serialize, Deserialize)]
pub struct DriveInfo {
    pub format: u32,
    pub app_version: String,
    pub installed: i64,
    /// SHA-256 of each installed program file, by path relative to the drive.
    pub files: BTreeMap<String, String>,
}

#[derive(Clone)]
pub struct Drive {
    pub root: PathBuf,
}

/// True for paths like `a/b.exe` that stay inside the folder they're joined to.
pub fn is_inside(relative: &Path) -> bool {
    relative.components().all(|c| matches!(c, Component::Normal(_)))
}

impl Drive {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The prepared drive this program was started from. Looks upwards because on
    /// macOS the executable sits deep inside an application bundle.
    pub fn find() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        exe.ancestors().skip(1).take(6).map(Self::new).find(Self::is_prepared)
    }

    pub fn is_prepared(&self) -> bool {
        self.system_dir().join(MARKER).is_file()
    }
    pub fn system_dir(&self) -> PathBuf {
        self.root.join(SYSTEM_DIR)
    }
    pub fn vault_dir(&self) -> PathBuf {
        self.system_dir().join("vault")
    }
    pub fn library_dir(&self) -> PathBuf {
        self.system_dir().join("library")
    }

    pub fn info(&self) -> io::Result<DriveInfo> {
        serde_json::from_slice(&fs::read(self.system_dir().join(MARKER))?).map_err(io::Error::other)
    }

    pub fn write_info(&self, info: &DriveInfo) -> io::Result<()> {
        fs::create_dir_all(self.system_dir())?;
        let json = serde_json::to_vec_pretty(info).expect("drive info serialises");
        files::write_atomic(&self.system_dir().join(MARKER), &json, false)
    }

    /// Re-hashes the installed programs; returns those missing or changed.
    pub fn verify_programs(&self, progress: &Progress) -> io::Result<Vec<String>> {
        let info = self.info()?;
        let size = |f: &String| fs::metadata(self.root.join(f)).map_or(0, |m| m.len());
        progress.set_total(info.files.keys().map(size).sum());
        let mut bad = Vec::new();
        for (file, expected) in &info.files {
            let relative = Path::new(file);
            let ok = is_inside(relative)
                && files::sha256_file(&self.root.join(relative), progress).is_ok_and(|h| h == *expected);
            if progress.cancelled() {
                return Err(io::Error::other("cancelled"));
            }
            if !ok {
                bad.push(file.clone());
            }
        }
        Ok(bad)
    }

    /// Items in the top folder that we didn't put there. The drive is meant to hold
    /// nothing but ContinuumKey: other files are clutter at best and malware at worst.
    pub fn foreign_files(&self) -> Vec<String> {
        const SYSTEM: &[&str] = &[
            SYSTEM_DIR,
            "System Volume Information",
            "$RECYCLE.BIN",
            "RECYCLER",
            ".Spotlight-V100",
            ".fseventsd",
            ".Trashes",
            ".TemporaryItems",
            ".DS_Store",
            ".metadata_never_index",
            "lost+found",
        ];
        let Ok(info) = self.info() else { return Vec::new() };
        let ours: Vec<&str> = info.files.keys().filter_map(|f| f.split('/').next()).collect();
        let mut out: Vec<String> = fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|f| f.file_name().to_string_lossy().into_owned())
            .filter(|n| !ours.contains(&&**n) && !n.starts_with("._") && !n.starts_with(".Trash-"))
            .filter(|n| !SYSTEM.iter().any(|s| s.eq_ignore_ascii_case(n)))
            .collect();
        out.sort();
        out
    }
}

/// The one document readable without unlocking. It must not say anything about whose
/// drive this is or what is on it.
pub const START_HERE: &str = include_str!("../../../assets/START-HERE.txt");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_changed_and_foreign_files() {
        let tmp = tempfile::tempdir().unwrap();
        let d = Drive::new(tmp.path());
        assert!(!d.is_prepared());
        fs::write(tmp.path().join("app.exe"), "v1").unwrap();
        let hash = files::sha256_file(&tmp.path().join("app.exe"), &Progress::default()).unwrap();
        let mut info =
            DriveInfo { format: 1, app_version: "1".into(), installed: 0, files: [("app.exe".into(), hash)].into() };
        d.write_info(&info).unwrap();
        assert!(d.is_prepared());
        assert!(d.verify_programs(&Progress::default()).unwrap().is_empty());
        assert!(d.foreign_files().is_empty());

        fs::write(tmp.path().join("app.exe"), "evil").unwrap();
        fs::write(tmp.path().join("holiday.jpg"), "").unwrap();
        fs::write(tmp.path().join("._app.exe"), "").unwrap();
        assert_eq!(d.verify_programs(&Progress::default()).unwrap(), ["app.exe"]);
        assert_eq!(d.foreign_files(), ["holiday.jpg"]);

        info.files = [("../outside".into(), String::new())].into();
        d.write_info(&info).unwrap();
        assert_eq!(d.verify_programs(&Progress::default()).unwrap(), ["../outside"]);
    }
}
