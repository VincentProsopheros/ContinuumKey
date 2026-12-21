//! Runs the real program against a vault with full-strength key stretching.

use std::io::Write;
use std::process::{Command, Stdio};

use ck_core::Progress;
use ck_core::crypto::{CardSecret, KdfParams};
use ck_core::drive::Drive;
use ck_core::model::{Category, Entry};
use ck_core::vault::Vault;

#[test]
fn unlock_show_and_save() {
    let tmp = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let drive = Drive::new(tmp.path());
    let card = CardSecret::generate();
    let mut vault = Vault::create(&drive.vault_dir(), "correct passphrase", &card, None, KdfParams::default()).unwrap();
    let mut e = Entry::new(Category::Bank);
    e.title = "Savings \x1b[31m".into();
    e.fields[2].value = "11223344".into();
    e.attachments.push(vault.blobs().write("a/b.txt", &b"statement"[..], &Progress::default()).unwrap());
    vault.put_entry(e).unwrap();
    drop(vault);

    let mut child = Command::new(env!("CARGO_BIN_EXE_continuumkey-text"))
        .arg("--root")
        .arg(tmp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let script = format!(
        "wrong\n{code}\ncorrect passphrase\n{code}\nlist\nfind nothing-like-it\nshow 1\nshow 0\nsave 1 {}\nquit\n",
        out.path().display(),
        code = *card.to_code()
    );
    child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
    let result = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&result.stdout);
    assert!(result.status.success(), "{text}");
    for expected in ["is wrong", "Unlocked. 1 records.", "Savings", "Account number: 11223344", "Which one?"] {
        assert!(text.contains(expected), "no “{expected}” in {text}");
    }
    assert!(!text.contains('\x1b'), "control characters must not reach the terminal");
    assert_eq!(std::fs::read_to_string(out.path().join("a_b.txt")).unwrap(), "statement");
}
