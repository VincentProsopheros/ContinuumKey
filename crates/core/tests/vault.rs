use std::fs;
use std::path::Path;

use ck_core::Progress;
use ck_core::crypto::{CardSecret, KdfParams, TotpSecret, totp_code};
use ck_core::model::{Category, Entry};
use ck_core::vault::{SecondFactor, Vault, VaultError, copy_vault, find_vault};
use zeroize::Zeroizing;

const PASS: &str = "correct horse battery staple";
const NEW_PASS: &str = "a whole new passphrase";
const FAST: KdfParams = KdfParams { memory_kib: 64, passes: 1, lanes: 1 };
const NOW: i64 = 1_800_000_000;
const MIB: usize = 1 << 20;

fn card(n: u8) -> CardSecret {
    CardSecret(Zeroizing::new([n; 20]))
}
fn create(dir: &Path) -> Vault {
    Vault::create(dir, PASS, &card(1), None, FAST).unwrap()
}
fn open(dir: &Path, pass: &str, card_no: u8) -> Result<Vault, VaultError> {
    Vault::open(dir, pass, &SecondFactor::Card(card(card_no)), NOW, false)
}
fn bank() -> Entry {
    let mut e = Entry::new(Category::Bank);
    e.title = "PLAINTEXT-MARKER-TITLE".into();
    e.fields[2].value = "PLAINTEXT-MARKER-NUMBER".into();
    e
}

#[test]
fn both_factors_are_required() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("vault");
    let mut v = create(&dir);
    v.put_entry(bank()).unwrap();
    assert!(matches!(open(&dir, PASS, 1), Err(VaultError::AlreadyOpen)));
    drop(v);
    assert!(matches!(open(&dir, "wrong", 1), Err(VaultError::BadCredentials)));
    assert!(matches!(open(&dir, PASS, 2), Err(VaultError::BadCredentials)));
    let code = SecondFactor::parse("123 456").unwrap();
    assert!(matches!(Vault::open(&dir, PASS, &code, NOW, false), Err(VaultError::NoAuthenticator)));
    let v = open(&dir, PASS, 1).unwrap();
    assert_eq!(v.index().entries.len(), 1);
    assert_eq!(v.index().entries[0].fields[2].value, "PLAINTEXT-MARKER-NUMBER");
}

#[test]
fn authenticator_codes() {
    let tmp = tempfile::tempdir().unwrap();
    let totp: TotpSecret = Zeroizing::new([5; 20]);
    drop(Vault::create(tmp.path(), PASS, &card(1), Some(&totp), FAST).unwrap());
    assert!(Vault::has_authenticator(tmp.path()));
    let good = SecondFactor::Code(totp_code(&totp, NOW));
    let stale = SecondFactor::Code(totp_code(&totp, NOW - 300));
    assert!(matches!(Vault::open(tmp.path(), PASS, &stale, NOW, false), Err(VaultError::BadCode)));
    assert!(matches!(Vault::open(tmp.path(), "nope", &good, NOW, false), Err(VaultError::BadCredentials)));
    drop(Vault::open(tmp.path(), PASS, &good, NOW, false).unwrap());
    open(tmp.path(), PASS, 1).unwrap();
}

#[test]
fn nothing_readable_is_written() {
    let tmp = tempfile::tempdir().unwrap();
    let mut v = create(tmp.path());
    let body = b"PLAINTEXT-MARKER-BODY".repeat(100);
    let mut e = bank();
    e.attachments.push(v.blobs().write("PLAINTEXT-MARKER-FILE.pdf", &body[..], &Progress::default()).unwrap());
    v.put_entry(e).unwrap();
    drop(v);
    let card_code = card(1).to_code();
    let mut seen = 0;
    for f in fs::read_dir(tmp.path()).unwrap().chain(fs::read_dir(tmp.path().join("blobs")).unwrap()) {
        let f = f.unwrap();
        assert!(!f.file_name().to_string_lossy().contains("PLAINTEXT"));
        if f.path().is_file() {
            let data = fs::read(f.path()).unwrap();
            assert!(!data.windows(16).any(|w| w == b"PLAINTEXT-MARKER"), "{:?}", f.path());
            assert!(!data.windows(9).any(|w| w == &card_code.as_bytes()[..9]), "{:?}", f.path());
            seen += 1;
        }
    }
    assert!(seen >= 5);
}

#[test]
fn attachments_round_trip_and_detect_damage() {
    let tmp = tempfile::tempdir().unwrap();
    let v = create(tmp.path());
    let blobs = v.blobs();
    let p = Progress::default();
    for size in [0, 1, MIB - 1, MIB, MIB + 1, 2 * MIB, 2 * MIB + 7] {
        let data: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
        let att = blobs.write("x", &data[..], &p).unwrap();
        assert_eq!(att.size, size as u64);
        assert!(*blobs.read(&att, &p).unwrap() == data, "size {size}");
        let path = tmp.path().join("blobs").join(&att.id);
        let good = fs::read(&path).unwrap();

        let mut bad = good.clone();
        *bad.last_mut().unwrap() ^= 1;
        fs::write(&path, &bad).unwrap();
        assert!(matches!(blobs.read(&att, &p), Err(VaultError::Damaged(_))));
        assert_eq!(blobs.verify(std::slice::from_ref(&att), &p).unwrap(), ["x"]);

        if size > MIB {
            // Dropping the final chunk must fail even if the recorded size agreed.
            fs::write(&path, &good[..4 + MIB + 16]).unwrap();
            let mut short = att.clone();
            short.size = MIB as u64;
            assert!(matches!(blobs.read(&short, &p), Err(VaultError::Damaged(_))));
        }
        fs::write(&path, &good).unwrap();
        assert!(blobs.verify(&[att], &p).unwrap().is_empty());
    }
}

#[test]
fn deleting_removes_the_files() {
    let tmp = tempfile::tempdir().unwrap();
    let mut v = create(tmp.path());
    let mut e = bank();
    e.attachments.push(v.blobs().write("a", &b"1"[..], &Progress::default()).unwrap());
    let id = e.id.clone();
    v.put_entry(e).unwrap();
    let count = || fs::read_dir(tmp.path().join("blobs")).unwrap().count();
    assert_eq!(count(), 1);
    v.delete_entry(&id).unwrap();
    assert_eq!((count(), v.index().entries.len()), (0, 0));
}

#[test]
fn recovers_from_interrupted_or_damaged_save() {
    let tmp = tempfile::tempdir().unwrap();
    let file = |name: &str| tmp.path().join(name);
    let mut v = create(tmp.path());
    v.put_entry(bank()).unwrap();
    v.put_entry(bank()).unwrap();
    drop(v);

    fs::write(file("index.ck"), b"garbage").unwrap();
    let mut v = open(tmp.path(), PASS, 1).unwrap();
    assert!(v.recovered());
    assert_eq!(v.index().entries.len(), 1);
    // The next save must not replace the good spare with the garbage.
    v.put_entry(bank()).unwrap();
    assert!(!v.recovered());
    drop(v);
    assert!(fs::read(file("index.ck.prev")).unwrap() != b"garbage");
    assert_eq!(open(tmp.path(), PASS, 1).unwrap().index().entries.len(), 2);

    // Pulled out between the two renames: .tmp is complete, and newer than .prev.
    fs::rename(file("index.ck"), file("index.ck.tmp")).unwrap();
    let v = open(tmp.path(), PASS, 1).unwrap();
    assert!(v.recovered());
    assert_eq!(v.index().entries.len(), 2);
    drop(v);

    // The header has a spare too.
    fs::write(file("vault.hdr"), b"{").unwrap();
    open(tmp.path(), PASS, 1).unwrap();
}

#[test]
fn changing_credentials_revokes_old_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let totp: TotpSecret = Zeroizing::new([5; 20]);
    let mut v = Vault::create(tmp.path(), PASS, &card(1), Some(&totp), FAST).unwrap();
    v.put_entry(bank()).unwrap();
    assert!(matches!(v.change_credentials("x", NEW_PASS, &card(2), None), Err(VaultError::BadCredentials)));
    v.change_credentials(PASS, NEW_PASS, &card(2), None).unwrap();
    drop(v);
    fs::remove_file(tmp.path().join("vault.hdr")).unwrap(); // exercise the spare copy
    assert!(open(tmp.path(), PASS, 1).is_err());
    assert!(open(tmp.path(), PASS, 2).is_err());
    assert!(open(tmp.path(), NEW_PASS, 1).is_err());
    assert_eq!(open(tmp.path(), NEW_PASS, 2).unwrap().index().entries.len(), 1);
    assert!(!Vault::has_authenticator(tmp.path()));
}

#[test]
fn read_only_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    drop(create(tmp.path()));
    let before = fs::read(tmp.path().join("index.ck")).unwrap();
    let mut v = Vault::open(tmp.path(), PASS, &SecondFactor::Card(card(1)), NOW, true).unwrap();
    assert!(matches!(v.put_entry(bank()), Err(VaultError::ReadOnly)));
    assert!(v.index().entries.is_empty());
    assert_eq!(before, fs::read(tmp.path().join("index.ck")).unwrap());
}

#[test]
fn backup_and_restore() {
    let tmp = tempfile::tempdir().unwrap();
    let p = Progress::default();
    let (live, backup, restored) = (tmp.path().join("live"), tmp.path().join("bk"), tmp.path().join("new/vault"));
    let mut v = create(&live);
    let mut e = bank();
    e.attachments.push(v.blobs().write("a", &b"hello"[..], &p).unwrap());
    v.put_entry(e).unwrap();
    // Backups are taken while the vault is open.
    copy_vault(&live, &backup.join("vault"), &p).unwrap();
    assert!(matches!(copy_vault(&live, &backup.join("vault"), &p), Err(VaultError::Occupied)));
    copy_vault(&find_vault(&backup).unwrap(), &restored, &p).unwrap();
    let r = open(&restored, PASS, 1).unwrap();
    assert_eq!(&**r.blobs().read(&r.attachments()[0], &p).unwrap(), b"hello");
}

#[test]
fn backup_never_deletes_other_files() {
    let tmp = tempfile::tempdir().unwrap();
    let live = tmp.path().join("live");
    drop(create(&live));
    let other = tmp.path().join("photos");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("a.jpg"), "x").unwrap();
    assert!(copy_vault(&live, &other, &Progress::default()).is_err());
    assert!(other.join("a.jpg").exists());
}

#[test]
fn hostile_headers_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    drop(create(tmp.path()));
    let path = tmp.path().join("vault.hdr");
    let text = fs::read_to_string(&path).unwrap();
    for (from, to, expect) in [
        ("\"memory_kib\": 64", "\"memory_kib\": 4294967295", "memory"),
        ("\"memory_kib\": 64", "\"memory_kib\": 32", "wrong"),
        ("\"version\": 1", "\"version\": 2", "newer"),
    ] {
        assert!(text.contains(from));
        fs::write(&path, text.replace(from, to)).unwrap();
        let error = open(tmp.path(), PASS, 1).err().expect("must be refused").to_string();
        assert!(error.contains(expect), "{error}");
    }
}

/// Records are saved while a backup is being made; whatever index the backup got, all of
/// its attachments must be there.
#[test]
fn backup_during_edits_is_complete() {
    let tmp = tempfile::tempdir().unwrap();
    let live = tmp.path().join("live");
    let mut v = create(&live);
    let p = Progress::default();
    for round in 0..8 {
        let to = tmp.path().join(format!("backup-{round}"));
        let (from, dest) = (live.clone(), to.clone());
        let backup = std::thread::spawn(move || copy_vault(&from, &dest, &Progress::default()));
        for _ in 0..6 {
            let mut e = bank();
            e.attachments.push(v.blobs().write("a", &b"x"[..], &p).unwrap());
            // On Windows, replacing a file that is being copied can fail; the vault then
            // keeps its previous state.
            let _ = v.put_entry(e);
        }
        if backup.join().unwrap().is_ok() {
            let copy = open(&to, PASS, 1).unwrap();
            assert!(copy.blobs().verify(&copy.attachments(), &p).unwrap().is_empty());
        }
    }
}
