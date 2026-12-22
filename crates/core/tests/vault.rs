use std::fs;
use std::path::Path;

use ck_core::Progress;
use ck_core::crypto::{CardSecret, KdfParams, TotpSecret, totp_code};
use ck_core::drive::Drive;
use ck_core::model::{Category, Entry, HardwareKey};
use ck_core::vault::{
    SecondFactor, Vault, VaultError, copy_library, copy_vault, find_vault, library_beside, restore_vault,
};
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

fn key(n: u8) -> HardwareKey {
    HardwareKey {
        name: format!("Key {n}"),
        credential: format!("{n:02x}").repeat(16),
        secret: format!("{n:02x}").repeat(32),
    }
}
fn answer(n: u8) -> SecondFactor {
    SecondFactor::Hardware { credential: vec![n; 16], secret: Zeroizing::new([n; 32]) }
}
fn open_with(dir: &Path, pass: &str, second: SecondFactor) -> Result<Vault, VaultError> {
    Vault::open(dir, pass, &second, NOW, false)
}

#[test]
fn security_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let mut v = create(tmp.path());
    v.put_entry(bank()).unwrap();
    assert!(Vault::hardware_request(tmp.path()).is_none());
    assert!(v.credential_change().unwrap().add_hardware("wrong", key(1)).is_err());
    for n in [1, 2] {
        let new = v.credential_change().unwrap().add_hardware(PASS, key(n)).unwrap();
        v.apply(new).unwrap();
    }
    let request = Vault::hardware_request(tmp.path()).unwrap();
    assert_eq!(request.credentials, [vec![1; 16], vec![2; 16]]);
    assert_eq!(request.salt, v.hardware_salt());
    drop(v);

    assert_eq!(open_with(tmp.path(), PASS, answer(1)).unwrap().index().entries.len(), 1);
    drop(open_with(tmp.path(), PASS, answer(2)).unwrap());
    drop(open(tmp.path(), PASS, 1).unwrap());
    // Both the passphrase and the right key are needed.
    assert!(matches!(open_with(tmp.path(), "wrong", answer(1)), Err(VaultError::BadCredentials)));
    let forged = SecondFactor::Hardware { credential: vec![1; 16], secret: Zeroizing::new([9; 32]) };
    assert!(matches!(open_with(tmp.path(), PASS, forged), Err(VaultError::BadCredentials)));
    assert!(matches!(open_with(tmp.path(), PASS, answer(3)), Err(VaultError::BadCredentials)));

    // Keys survive a new passphrase, and stop working once removed.
    let mut v = open(tmp.path(), PASS, 1).unwrap();
    v.change_credentials(PASS, NEW_PASS, &card(1), None).unwrap();
    let new = v.credential_change().unwrap().remove_hardware(&key(2).credential);
    v.apply(new).unwrap();
    drop(v);
    assert!(open_with(tmp.path(), PASS, answer(1)).is_err());
    drop(open_with(tmp.path(), NEW_PASS, answer(1)).unwrap());
    assert!(open_with(tmp.path(), NEW_PASS, answer(2)).is_err());
}

/// Version 1.0 didn't know about security keys. It must still open such a vault with the
/// card, which it does as long as they are an extra field that it ignores.
#[test]
fn security_keys_are_an_addition_to_the_header() {
    let tmp = tempfile::tempdir().unwrap();
    let mut v = create(tmp.path());
    let plain = fs::read_to_string(tmp.path().join("vault.hdr")).unwrap();
    assert!(!plain.contains("hardware"), "nothing changes for vaults without keys");
    let new = v.credential_change().unwrap().add_hardware(PASS, key(1)).unwrap();
    v.apply(new).unwrap();
    drop(v);
    let mut header: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(tmp.path().join("vault.hdr")).unwrap()).unwrap();
    assert_eq!(header["version"], 1);
    header.as_object_mut().unwrap().remove("hardware");
    fs::write(tmp.path().join("vault.hdr"), header.to_string()).unwrap();
    open(tmp.path(), PASS, 1).unwrap();
}

#[test]
fn practising_checks_both_factors() {
    let tmp = tempfile::tempdir().unwrap();
    let check = create(tmp.path()).credential_check();
    check.run(PASS, &SecondFactor::Card(card(1)), NOW).unwrap();
    assert!(check.run("x", &SecondFactor::Card(card(1)), NOW).is_err());
    assert!(check.run(PASS, &SecondFactor::Card(card(2)), NOW).is_err());
}

#[test]
fn checking_backups() {
    let tmp = tempfile::tempdir().unwrap();
    let p = Progress::default();
    let (live, backup) = (tmp.path().join("live"), tmp.path().join("bk"));
    let mut v = create(&live);
    let mut e = bank();
    e.attachments.push(v.blobs().write("deed.pdf", &b"hello"[..], &p).unwrap());
    v.put_entry(e).unwrap();
    copy_vault(&live, &backup, &p).unwrap();
    let report = v.backup_check().run(&backup, &p).unwrap();
    assert_eq!((report.records, report.damaged.len(), report.old_credentials, report.saves_behind), (1, 0, false, 0));

    v.put_entry(bank()).unwrap();
    v.change_credentials(PASS, NEW_PASS, &card(1), None).unwrap();
    let report = v.backup_check().run(&backup, &p).unwrap();
    assert!(report.old_credentials && report.saves_behind == 2);

    let blob = fs::read_dir(backup.join("blobs")).unwrap().next().unwrap().unwrap().path();
    fs::write(blob, "rot").unwrap();
    assert_eq!(v.backup_check().run(&backup, &p).unwrap().damaged, ["deed.pdf"]);

    let other = tmp.path().join("other");
    drop(create(&other));
    assert!(v.backup_check().run(&other, &p).unwrap_err().to_string().contains("different vault"));
    assert!(v.backup_check().run(tmp.path(), &p).is_err());
}

/// An interrupted setup leaves files behind that used to block restoring for good.
#[test]
fn restoring_after_an_interrupted_setup() {
    let tmp = tempfile::tempdir().unwrap();
    let p = Progress::default();
    let (backup, target) = (tmp.path().join("bk"), tmp.path().join("drive/vault"));
    drop(create(&backup));
    fs::create_dir_all(target.join("blobs")).unwrap();
    fs::write(target.join("index.ck"), "half").unwrap();
    restore_vault(&backup, &target, &p).unwrap();
    drop(open(&target, PASS, 1).unwrap());
    let aside = tmp.path().join("drive/vault-unfinished/index.ck");
    assert_eq!(fs::read_to_string(aside).unwrap(), "half", "kept, not deleted");
    assert!(matches!(restore_vault(&backup, &target, &p), Err(VaultError::Occupied)), "never over a real vault");
}

#[test]
fn backups_can_include_the_library() {
    let tmp = tempfile::tempdir().unwrap();
    let p = Progress::default();
    let drive = Drive::new(tmp.path().join("drive"));
    drop(create(&drive.vault_dir()));
    fs::create_dir_all(drive.library_dir()).unwrap();
    fs::write(drive.library_dir().join("a.zim"), vec![7; 3000]).unwrap();
    fs::write(drive.library_dir().join("b.zim.part"), "unfinished").unwrap();

    let backup = tmp.path().join("bk");
    copy_vault(&drive.vault_dir(), &backup, &p).unwrap();
    assert!(library_beside(&backup).is_none());
    let from = library_beside(&drive.vault_dir()).unwrap();
    copy_library(&from, &backup.join("library"), &p).unwrap();
    let copied = library_beside(&backup).unwrap();
    assert_eq!(fs::read(copied.join("a.zim")).unwrap(), vec![7; 3000]);
    assert!(!copied.join("b.zim.part").exists());
    copy_library(&from, &copied, &p).unwrap(); // nothing left to do
    assert_eq!(find_vault(&backup).unwrap(), backup);
}
