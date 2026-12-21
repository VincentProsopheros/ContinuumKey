//! File writes that survive a drive being pulled out half way.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::Progress;

pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// Asks the OS to flush the directory entry too. Windows can't open directories
/// this way and doesn't need it, so failure is ignored.
fn sync_dir(path: &Path) {
    if let Some(dir) = path.parent()
        && let Ok(d) = File::open(dir)
    {
        let _ = d.sync_all();
    }
}

/// Writes `data` beside `path`, flushes it, then swaps it in. With `keep_previous`
/// the old contents stay available as `<name>.prev`.
pub fn write_atomic(path: &Path, data: &[u8], keep_previous: bool) -> io::Result<()> {
    let tmp = with_suffix(path, ".tmp");
    let mut f = File::create(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    if keep_previous && path.exists() {
        fs::rename(path, with_suffix(path, ".prev"))?;
    }
    fs::rename(&tmp, path)?;
    sync_dir(path);
    Ok(())
}

/// Copies `src` to `dst` and returns the SHA-256 of what was read. Deliberately
/// not `fs::copy`: on macOS that would carry the quarantine attribute along and
/// Gatekeeper would then refuse to start the copied program.
pub fn copy_hashed(src: &Path, dst: &Path, progress: &Progress) -> io::Result<String> {
    if let Some(dir) = dst.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut from = File::open(src)?;
    let mut to = File::create(dst)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if progress.cancelled() {
            return Err(io::Error::other("cancelled"));
        }
        let n = from.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        to.write_all(&buf[..n])?;
        progress.add(n as u64);
    }
    to.sync_all()?;
    Ok(hex(&hash.finalize()))
}

pub fn sha256_file(path: &Path, progress: &Progress) -> io::Result<String> {
    let mut from = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if progress.cancelled() {
            return Err(io::Error::other("cancelled"));
        }
        let n = from.read(&mut buf)?;
        if n == 0 {
            return Ok(hex(&hash.finalize()));
        }
        hash.update(&buf[..n]);
        progress.add(n as u64);
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// Whether we can create files in `dir` (false for write-protected drives).
pub fn is_writable(dir: &Path) -> bool {
    let probe = dir.join(".write-test");
    let ok = OpenOptions::new().write(true).create(true).truncate(true).open(&probe).is_ok();
    let _ = fs::remove_file(&probe);
    ok
}

/// A file name that is legal on every OS and can't escape its directory.
pub fn safe_name(name: &str) -> String {
    let cleaned: String =
        name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).take(120).collect();
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let stem = cleaned.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    match (cleaned.is_empty(), reserved) {
        (true, _) => "file".into(),
        (_, true) => format!("_{cleaned}"),
        _ => cleaned.into(),
    }
}

/// `path`, or `path` with " (2)" etc. inserted if something is already there.
pub fn unused_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.into();
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..).map(|n| path.with_file_name(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).expect("unbounded range")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_escape() {
        assert_eq!(safe_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_name("deed: 12?.pdf"), "deed_ 12_.pdf");
        assert_eq!(safe_name("nul.txt"), "_nul.txt");
        assert_eq!(safe_name(" .. "), "file");
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(unhex(&hex(&[0, 255, 16])), Some(vec![0, 255, 16]));
        assert_eq!(unhex("zz"), None);
        assert_eq!(unhex("€a"), None);
    }
}
