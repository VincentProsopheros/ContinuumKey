//! Copying the programs onto a drive.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ck_core::drive::{Drive, DriveInfo, SYSTEM_DIR, is_inside};
use ck_core::{Progress, date, files};
use serde::Deserialize;

/// The programs that came with this installer.
#[derive(Clone, Deserialize)]
pub struct Payload {
    #[serde(skip)]
    dir: PathBuf,
    pub version: String,
    pub platforms: Vec<String>,
    files: BTreeMap<String, String>,
}

impl Payload {
    /// Looks next to the installer, and next to its application bundle on macOS.
    pub fn find() -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let found = exe.ancestors().skip(1).take(5).find(|d| d.join("payload.json").is_file());
        Self::load(
            found.ok_or("The “payload” folder is missing. Keep the installer together with the files it came with.")?,
        )
    }

    pub fn load(kit: &Path) -> Result<Self, String> {
        let json = fs::read(kit.join("payload.json")).map_err(|e| e.to_string())?;
        let mut payload: Self = serde_json::from_slice(&json).map_err(|_| "The installer's file list is damaged.")?;
        payload.dir = kit.join("payload");
        if payload.files.is_empty() || !payload.files.keys().all(|f| is_inside(Path::new(f))) {
            return Err("The installer's file list is damaged.".into());
        }
        Ok(payload)
    }

    /// Whether this installer brings its own version of a program found on a drive, or
    /// knows nothing about the system it is for.
    fn replaces(&self, file: &str) -> bool {
        const OWNERS: [(&str, &[&str]); 4] = [
            ("macos", &["ContinuumKey.app/", "text-mode/continuumkey-text-mac"]),
            ("linux-aarch64", &["ContinuumKey-Linux-ARM", "text-mode/continuumkey-text-linux-arm"]),
            ("linux-x86_64", &["ContinuumKey-Linux", "text-mode/continuumkey-text-linux"]),
            ("windows-x86_64", &["ContinuumKey.exe", "text-mode/continuumkey-text.exe"]),
        ];
        let owner = OWNERS
            .iter()
            .find(|(_, files)| files.iter().any(|f| if f.ends_with('/') { file.starts_with(f) } else { file == *f }));
        owner.is_none_or(|(platform, _)| self.platforms.iter().any(|p| p == platform))
    }

    pub fn supports(&self, system: &str) -> bool {
        self.platforms.iter().any(|p| p.starts_with(system))
    }

    /// Names of programs on the drive that differ from this installer's, including
    /// extra ones in the places where ours live.
    pub fn compare(&self, root: &Path, progress: &Progress) -> Result<Vec<String>, String> {
        let size = |f: &String| fs::metadata(root.join(f)).map_or(0, |m| m.len());
        progress.set_total(self.files.keys().map(size).sum());
        let same = |(file, hash): &(&String, &String)| {
            files::sha256_file(&root.join(file), progress).is_ok_and(|h| h == **hash)
        };
        let mut bad: Vec<String> = self.files.iter().filter(|f| !same(f)).map(|(f, _)| f.clone()).collect();
        let ours: Vec<&str> = self.files.keys().filter_map(|f| f.split('/').next()).collect();
        // Not Drive::foreign_files: that trusts a list stored on the drive itself.
        for item in fs::read_dir(root).map_err(|e| e.to_string())?.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            let runnable = [".exe", ".com", ".bat", ".cmd", ".scr", ".lnk", ".app", ".command", ".sh", ".dll"];
            if !ours.contains(&&*name) && runnable.iter().any(|e| name.to_ascii_lowercase().ends_with(e)) {
                bad.push(name);
            }
        }
        Ok(bad)
    }

    /// Copies everything to `root`, checking each file both as it is read and as it
    /// arrived. Never touches the vault or the library, so it also serves for updates.
    pub fn install(&self, root: &Path, progress: &Progress) -> Result<(), String> {
        let size = |f: &String| fs::metadata(self.dir.join(f)).map_or(0, |m| m.len());
        progress.set_total(self.files.keys().map(size).sum::<u64>() * 2);
        let drive = Drive::new(root);
        let previous = drive.info().ok();
        let fail = |file: &str, e: std::io::Error| format!("{file} couldn't be written: {e}");
        for (file, expected) in &self.files {
            let to = root.join(file);
            // Write beside the old version first, so that an interrupted update leaves
            // a working program.
            let part = files::with_suffix(&to, ".new");
            let hash = files::copy_hashed(&self.dir.join(file), &part, progress).map_err(|e| fail(file, e))?;
            if hash != *expected {
                let _ = fs::remove_file(&part);
                return Err(format!("{file} in the installer is damaged. Get a fresh copy of the installer."));
            }
            if files::sha256_file(&part, progress).map_err(|e| fail(file, e))? != hash {
                return Err(format!("{file} didn't arrive intact. The drive may be faulty; try another."));
            }
            fs::rename(&part, &to).map_err(|e| fail(file, e))?;
            make_executable(&to);
        }
        // Remove what this version no longer has. But if this installer lacks a whole system
        // (releases sometimes go out without macOS), keep that system's older program.
        let mut on_drive = self.files.clone();
        for (old, hash) in previous.iter().flat_map(|p| &p.files) {
            if self.files.contains_key(old) || !is_inside(Path::new(old)) {
                continue;
            }
            if self.replaces(old) {
                let file = root.join(old);
                let _ = fs::remove_file(&file);
                // Its folder too, if nothing else is in it.
                if let Some(folder) = file.parent().filter(|f| *f != root) {
                    let _ = fs::remove_dir(folder);
                }
            } else {
                on_drive.insert(old.clone(), hash.clone());
            }
        }
        let installed = previous.map_or_else(date::unix_now, |p| p.installed);
        let info = DriveInfo { format: 1, app_version: self.version.clone(), installed, files: on_drive };
        drive.write_info(&info).map_err(|e| e.to_string())?;
        hide(&root.join(SYSTEM_DIR));
        hide(&root.join("autorun.inf"));
        Ok(())
    }
}

/// exFAT has no permissions, but the target may be something else in tests.
fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Keeps people from deleting the vault by accident. (Names starting with a dot are
/// already hidden on macOS and Linux.)
fn hide(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("attrib").arg("+h").arg(path).creation_flags(0x0800_0000).status();
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// The app for this computer, to start it right after installing.
pub fn app_path(root: &Path) -> PathBuf {
    root.join(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", _) => "ContinuumKey.exe",
        ("macos", _) => "ContinuumKey.app/Contents/MacOS/ContinuumKey",
        (_, "aarch64") => "ContinuumKey-Linux-ARM",
        _ => "ContinuumKey-Linux",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kit(dir: &Path, version: &str, contents: &[(&str, &str)]) -> Payload {
        let mut hashes = BTreeMap::new();
        for (file, text) in contents {
            let path = dir.join("payload").join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            hashes.insert(*file, files::sha256_file(&path, &Progress::default()).unwrap());
        }
        let json = serde_json::json!({ "version": version, "platforms": ["windows-x86_64"], "files": hashes });
        fs::write(dir.join("payload.json"), json.to_string()).unwrap();
        Payload::load(dir).unwrap()
    }

    #[test]
    fn install_then_update_keeps_the_vault() {
        let tmp = tempfile::tempdir().unwrap();
        let (one, two, usb) = (tmp.path().join("1"), tmp.path().join("2"), tmp.path().join("usb"));
        fs::create_dir(&usb).unwrap();
        let p = Progress::default();
        kit(&one, "1", &[("App.exe", "v1"), ("old/tool", "x")]).install(&usb, &p).unwrap();
        let drive = Drive::new(&usb);
        assert!(drive.is_prepared() && drive.foreign_files().is_empty());
        fs::create_dir_all(drive.vault_dir()).unwrap();
        fs::write(drive.vault_dir().join("vault.hdr"), "precious").unwrap();

        kit(&two, "2", &[("App.exe", "v2")]).install(&usb, &p).unwrap();
        assert_eq!(fs::read_to_string(usb.join("App.exe")).unwrap(), "v2");
        assert!(!usb.join("old/tool").exists());
        assert_eq!(fs::read_to_string(drive.vault_dir().join("vault.hdr")).unwrap(), "precious");
        assert_eq!(drive.info().unwrap().app_version, "2");
        assert!(drive.verify_programs(&p).unwrap().is_empty());

        let kit = Payload::load(&two).unwrap();
        assert!(kit.compare(&usb, &p).unwrap().is_empty());
        fs::write(usb.join("App.exe"), "evil").unwrap();
        fs::write(usb.join("Extra.EXE"), "evil").unwrap();
        assert_eq!(kit.compare(&usb, &p).unwrap(), ["App.exe", "Extra.EXE"]);
    }

    /// A release without macOS must not take the Mac program off a drive that has it.
    #[test]
    fn updating_keeps_systems_the_installer_lacks() {
        let tmp = tempfile::tempdir().unwrap();
        let (one, two, usb) = (tmp.path().join("1"), tmp.path().join("2"), tmp.path().join("usb"));
        fs::create_dir(&usb).unwrap();
        let p = Progress::default();
        let mac = "ContinuumKey.app/Contents/MacOS/ContinuumKey";
        let old = [("ContinuumKey.exe", "v1"), (mac, "mac v1"), ("text-mode/continuumkey-text.exe", "t")];
        kit(&one, "1", &old).install(&usb, &p).unwrap();
        // Windows only, and without the text-mode program it used to have.
        kit(&two, "2", &[("ContinuumKey.exe", "v2")]).install(&usb, &p).unwrap();
        assert_eq!(fs::read_to_string(usb.join(mac)).unwrap(), "mac v1");
        assert_eq!(fs::read_to_string(usb.join("ContinuumKey.exe")).unwrap(), "v2");
        assert!(!usb.join("text-mode/continuumkey-text.exe").exists());
        let drive = Drive::new(&usb);
        assert!(drive.verify_programs(&p).unwrap().is_empty() && drive.foreign_files().is_empty());
        assert!(drive.info().unwrap().files.contains_key(mac));
    }

    #[test]
    fn damaged_kits_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let usb = tmp.path().join("usb");
        fs::create_dir(&usb).unwrap();
        let payload = kit(&tmp.path().join("kit"), "1", &[("App.exe", "v1")]);
        fs::write(tmp.path().join("kit/payload/App.exe"), "tampered").unwrap();
        assert!(payload.install(&usb, &Progress::default()).unwrap_err().contains("damaged"));
        assert!(!usb.join("App.exe").exists() && !Drive::new(&usb).is_prepared());

        let json = r#"{"version":"1","platforms":[],"files":{"../evil.exe":"00"}}"#;
        fs::write(tmp.path().join("kit/payload.json"), json).unwrap();
        assert!(Payload::load(&tmp.path().join("kit")).is_err());
    }
}
