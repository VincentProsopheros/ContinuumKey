//! The encrypted vault.
//!
//! ```text
//! vault/vault.hdr   public header: KDF settings and the wrapped master key
//! vault/index.ck    all records, as one encrypted document
//! vault/blobs/<id>  attachments, each encrypted under its own key
//! ```
//!
//! The master key is random. The header holds it wrapped once per way of unlocking:
//! passphrase + key card, and optionally passphrase + authenticator app. See
//! `docs/SECURITY.md` for what each protects against.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::crypto::{self, CardError, CardSecret, KdfParams, Key, TotpSecret};
use crate::files::{self, hex, unhex, with_suffix};
use crate::model::{Attachment, Entry, Index};
use crate::{Progress, date};

const FORMAT: &str = "continuumkey-vault";
const FORMAT_VERSION: u32 = 1;
const INDEX_MAGIC: &[u8; 4] = b"CKI1";
const BLOB_MAGIC: &[u8; 4] = b"CKB1";
const CHUNK: usize = 1 << 20;
/// The index is padded to a multiple of this, so its size says little.
const PAD: usize = 16 * 1024;

#[derive(Debug)]
pub enum VaultError {
    Io(io::Error),
    Card(CardError),
    /// Wrong passphrase or wrong key card; the maths can't tell which.
    BadCredentials,
    /// The passphrase was right but the authenticator code was not.
    BadCode,
    /// A six-digit code was entered but no authenticator app was ever set up.
    NoAuthenticator,
    AlreadyOpen,
    ReadOnly,
    TooNew,
    LowMemory,
    Cancelled,
    Damaged(String),
    /// The destination of a copy already has something in it.
    Occupied,
}

impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "The drive couldn't be read or written: {e}"),
            Self::Card(e) => e.fmt(f),
            Self::BadCredentials => write!(f, "The passphrase or the second factor is wrong."),
            Self::BadCode => write!(
                f,
                "The authenticator code is wrong or expired. If this computer's clock is wrong, use your key card instead."
            ),
            Self::NoAuthenticator => write!(f, "This drive isn't set up for authenticator codes. Use your key card."),
            Self::AlreadyOpen => write!(f, "The vault is already open in another window."),
            Self::ReadOnly => write!(f, "The vault is open read-only."),
            Self::TooNew => write!(f, "This vault was made by a newer version of ContinuumKey."),
            Self::LowMemory => write!(f, "Not enough free memory to unlock. Close other programs and try again."),
            Self::Cancelled => write!(f, "Cancelled."),
            Self::Damaged(what) => write!(f, "Damaged data: {what}"),
            Self::Occupied => write!(f, "There is already something in that folder. Choose another."),
        }
    }
}

impl std::error::Error for VaultError {}
impl From<io::Error> for VaultError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<CardError> for VaultError {
    fn from(e: CardError) -> Self {
        Self::Card(e)
    }
}

pub type Result<T> = std::result::Result<T, VaultError>;

fn damaged(what: impl Into<String>) -> VaultError {
    VaultError::Damaged(what.into())
}

// ---------------------------------------------------------------------------
// Header

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SlotKind {
    Card,
    Totp,
}

#[derive(Clone, Serialize, Deserialize)]
struct Slot {
    kind: SlotKind,
    sealed: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Header {
    format: String,
    version: u32,
    vault_id: String,
    kdf: KdfParams,
    salt: String,
    slots: Vec<Slot>,
}

/// What the user supplies besides the passphrase.
pub enum SecondFactor {
    Card(CardSecret),
    Code(String),
}

impl SecondFactor {
    /// Six digits are an authenticator code; anything else must be a key card.
    pub fn parse(text: &str) -> Result<Self> {
        let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.len() == 6 && compact.bytes().all(|b| b.is_ascii_digit()) {
            Ok(Self::Code(compact))
        } else {
            Ok(Self::Card(CardSecret::from_code(text)?))
        }
    }
}

impl Header {
    /// Ties each wrapped key to the settings it was made with.
    fn aad(&self, kind: SlotKind) -> Vec<u8> {
        let KdfParams { memory_kib, passes, lanes } = self.kdf;
        let kind = match kind {
            SlotKind::Card => "card",
            SlotKind::Totp => "totp",
        };
        format!("{FORMAT}|{}|{}|{memory_kib}|{passes}|{lanes}|{kind}", self.version, self.vault_id).into_bytes()
    }

    fn slot_key(stretched: &Key, salt: &[u8], card: Option<&CardSecret>) -> Key {
        match card {
            Some(card) => crypto::derive(&[&stretched[..], &card.0[..]], salt, "continuumkey slot card v1"),
            None => crypto::derive(&[&stretched[..]], salt, "continuumkey slot totp v1"),
        }
    }

    fn new(
        vault_id: String,
        kdf: KdfParams,
        master: &Key,
        passphrase: &str,
        card: &CardSecret,
        totp: Option<&TotpSecret>,
    ) -> Result<Self> {
        let salt = crypto::random::<32>();
        let stretched = crypto::stretch(passphrase, &salt, kdf).ok_or(VaultError::LowMemory)?;
        let mut header =
            Self { format: FORMAT.into(), version: FORMAT_VERSION, vault_id, kdf, salt: hex(&salt), slots: Vec::new() };
        let key = Self::slot_key(&stretched, &salt, Some(card));
        let sealed = hex(&crypto::seal(&key, &header.aad(SlotKind::Card), &master[..]));
        header.slots.push(Slot { kind: SlotKind::Card, sealed });
        if let Some(totp) = totp {
            let mut payload = Zeroizing::new(Vec::with_capacity(52));
            payload.extend_from_slice(&master[..]);
            payload.extend_from_slice(&totp[..]);
            let key = Self::slot_key(&stretched, &salt, None);
            let sealed = hex(&crypto::seal(&key, &header.aad(SlotKind::Totp), &payload));
            header.slots.push(Slot { kind: SlotKind::Totp, sealed });
        }
        Ok(header)
    }

    fn unlock(&self, passphrase: &str, second: &SecondFactor, now: i64) -> Result<Key> {
        let (kind, card) = match second {
            SecondFactor::Card(card) => (SlotKind::Card, Some(card)),
            SecondFactor::Code(_) => (SlotKind::Totp, None),
        };
        let slot = self.slots.iter().find(|s| s.kind == kind).ok_or(match kind {
            SlotKind::Totp => VaultError::NoAuthenticator,
            SlotKind::Card => damaged("the vault header has no key-card slot"),
        })?;
        let bad = || damaged("the vault header");
        let salt: [u8; 32] = unhex(&self.salt).and_then(|s| s.try_into().ok()).ok_or_else(bad)?;
        let sealed = unhex(&slot.sealed).ok_or_else(bad)?;
        let stretched = crypto::stretch(passphrase, &salt, self.kdf).ok_or(VaultError::LowMemory)?;
        let key = Self::slot_key(&stretched, &salt, card);
        let payload = crypto::open(&key, &self.aad(kind), &sealed).ok_or(VaultError::BadCredentials)?;
        let (master, rest) = payload.split_first_chunk::<32>().ok_or_else(bad)?;
        if let SecondFactor::Code(code) = second {
            let totp: TotpSecret = Zeroizing::new(rest.try_into().map_err(|_| bad())?);
            if !crypto::totp_matches(&totp, code, now) {
                return Err(VaultError::BadCode);
            }
        }
        Ok(Zeroizing::new(*master))
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        let header: Self = serde_json::from_slice(bytes).map_err(|_| damaged("the vault header"))?;
        if header.format != FORMAT {
            return Err(damaged("the vault header"));
        }
        if header.version > FORMAT_VERSION {
            return Err(VaultError::TooNew);
        }
        Ok(header)
    }

    fn path(dir: &Path) -> PathBuf {
        dir.join("vault.hdr")
    }

    /// Falls back to the second copy if the first is missing or unreadable.
    fn load(dir: &Path) -> Result<Self> {
        let path = Self::path(dir);
        match fs::read(&path).map_err(VaultError::from).and_then(|b| Self::parse(&b)) {
            Err(VaultError::TooNew) => Err(VaultError::TooNew),
            Err(e) => fs::read(with_suffix(&path, ".bak")).ok().and_then(|b| Self::parse(&b).ok()).ok_or(e),
            ok => ok,
        }
    }

    /// Both copies are replaced, so an old passphrase stops working in both.
    fn store(&self, dir: &Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self).expect("header serialises");
        let path = Self::path(dir);
        files::write_atomic(&path, &bytes, false)?;
        files::write_atomic(&with_suffix(&path, ".bak"), &bytes, false)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Attachments

/// Reads and writes encrypted attachments. Cheap to clone and holds no master key,
/// so it can be handed to worker threads.
#[derive(Clone)]
pub struct Blobs {
    dir: PathBuf,
}

impl Blobs {
    fn path(&self, id: &str) -> Result<PathBuf> {
        // Ids come from the authenticated index, but never build a path from
        // anything that isn't plain hex.
        if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(self.dir.join(id))
        } else {
            Err(damaged("attachment id"))
        }
    }

    /// The key is unique to the blob, so a counter is a safe nonce. The last-chunk
    /// flag makes truncation detectable.
    fn nonce(counter: u64, last: bool) -> [u8; crypto::NONCE_LEN] {
        let mut nonce = [0; crypto::NONCE_LEN];
        nonce[..8].copy_from_slice(&counter.to_le_bytes());
        nonce[8] = u8::from(last);
        nonce
    }

    fn key(att: &Attachment) -> Result<Key> {
        let bytes = Zeroizing::new(unhex(&att.key).ok_or_else(|| damaged("attachment key"))?);
        let key: [u8; 32] = bytes[..].try_into().map_err(|_| damaged("attachment key"))?;
        Ok(Zeroizing::new(key))
    }

    pub fn write(&self, name: &str, from: impl Read, progress: &Progress) -> Result<Attachment> {
        let id = hex(&crypto::random::<16>());
        let key: Key = Zeroizing::new(crypto::random());
        let path = self.path(&id)?;
        let tmp = with_suffix(&path, ".tmp");
        fs::create_dir_all(&self.dir)?;
        let written = Self::write_chunks(&tmp, &id, &key, from, progress)
            .and_then(|size| Ok(fs::rename(&tmp, &path).map(|()| size)?));
        let size = written.inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })?;
        Ok(Attachment { id, key: hex(&key[..]), name: name.into(), size, added: date::unix_now() })
    }

    fn write_chunks(path: &Path, id: &str, key: &Key, mut from: impl Read, progress: &Progress) -> Result<u64> {
        let mut to = File::create(path)?;
        to.write_all(BLOB_MAGIC)?;
        let mut size = 0;
        let mut counter = 0;
        let mut current = read_chunk(&mut from)?;
        loop {
            if progress.cancelled() {
                return Err(VaultError::Cancelled);
            }
            let next = if current.len() == CHUNK { read_chunk(&mut from)? } else { Zeroizing::default() };
            let last = next.is_empty();
            to.write_all(&crypto::seal_with(key, &Self::nonce(counter, last), id.as_bytes(), &current))?;
            size += current.len() as u64;
            progress.add(current.len() as u64);
            if last {
                to.sync_all()?;
                return Ok(size);
            }
            counter += 1;
            current = next;
        }
    }

    /// Decrypts to `to`. Every chunk is authenticated before it is written.
    pub fn copy_to(&self, att: &Attachment, mut to: impl Write, progress: &Progress) -> Result<()> {
        let key = Self::key(att)?;
        let bad = || damaged(format!("attachment “{}”", att.name));
        let mut from = File::open(self.path(&att.id)?)?;
        let mut magic = [0; 4];
        from.read_exact(&mut magic).map_err(|_| bad())?;
        if &magic != BLOB_MAGIC {
            return Err(bad());
        }
        let mut left = att.size;
        let mut counter = 0;
        let mut sealed = Vec::with_capacity(CHUNK + crypto::TAG_LEN);
        loop {
            if progress.cancelled() {
                return Err(VaultError::Cancelled);
            }
            let last = left <= CHUNK as u64;
            let n = left.min(CHUNK as u64) as usize;
            sealed.resize(n + crypto::TAG_LEN, 0);
            from.read_exact(&mut sealed).map_err(|_| bad())?;
            let plain =
                crypto::open_with(&key, &Self::nonce(counter, last), att.id.as_bytes(), &sealed).ok_or_else(bad)?;
            to.write_all(&plain)?;
            progress.add(n as u64);
            if last {
                return Ok(());
            }
            left -= n as u64;
            counter += 1;
        }
    }

    pub fn read(&self, att: &Attachment, progress: &Progress) -> Result<Zeroizing<Vec<u8>>> {
        let mut out = Zeroizing::new(Vec::with_capacity(att.size as usize));
        self.copy_to(att, &mut *out, progress)?;
        Ok(out)
    }

    /// Decrypts and discards every attachment; returns the names of unreadable ones.
    pub fn verify(&self, all: &[Attachment], progress: &Progress) -> Result<Vec<String>> {
        progress.set_total(all.iter().map(|a| a.size).sum());
        let mut bad = Vec::new();
        for att in all {
            match self.copy_to(att, io::sink(), progress) {
                Ok(()) => {}
                Err(VaultError::Cancelled) => return Err(VaultError::Cancelled),
                Err(_) => bad.push(att.name.clone()),
            }
        }
        Ok(bad)
    }
}

fn read_chunk(from: &mut impl Read) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut buf = Zeroizing::new(Vec::with_capacity(CHUNK));
    from.take(CHUNK as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

// ---------------------------------------------------------------------------
// Vault

pub struct Vault {
    dir: PathBuf,
    header: Header,
    master: Key,
    index: Index,
    read_only: bool,
    recovered: bool,
    _lock: Option<File>,
}

impl Vault {
    pub fn exists(dir: &Path) -> bool {
        let path = Header::path(dir);
        path.exists() || with_suffix(&path, ".bak").exists()
    }

    pub fn has_authenticator(dir: &Path) -> bool {
        Header::load(dir).is_ok_and(|h| h.slots.iter().any(|s| s.kind == SlotKind::Totp))
    }

    pub fn create(
        dir: &Path,
        passphrase: &str,
        card: &CardSecret,
        totp: Option<&TotpSecret>,
        kdf: KdfParams,
    ) -> Result<Self> {
        if Self::exists(dir) {
            return Err(VaultError::Occupied);
        }
        fs::create_dir_all(dir.join("blobs"))?;
        let lock = take_lock(dir)?;
        let master: Key = Zeroizing::new(crypto::random());
        let header = Header::new(hex(&crypto::random::<16>()), kdf, &master, passphrase, card, totp)?;
        let mut index = Index::default();
        index.card_secret = card.to_code().to_string();
        index.totp_secret = totp.map(|t| hex(&t[..]));
        let mut vault =
            Self { dir: dir.into(), header, master, index, read_only: false, recovered: false, _lock: lock };
        // The header goes last: a vault without one simply doesn't exist yet.
        vault.save()?;
        vault.header.store(dir)?;
        Ok(vault)
    }

    pub fn open(dir: &Path, passphrase: &str, second: &SecondFactor, now: i64, read_only: bool) -> Result<Self> {
        let header = Header::load(dir)?;
        let master = header.unlock(passphrase, second, now)?;
        let read_only = read_only || !files::is_writable(dir);
        let lock = if read_only { None } else { take_lock(dir)? };
        let path = dir.join("index.ck");
        let load = |path: &Path| -> Result<Index> { Self::decrypt_index(&header.vault_id, &master, &fs::read(path)?) };
        // If power failed during a save, an earlier or not-quite-finished copy is
        // still there. Take the newest one that is intact.
        let (index, recovered) = match load(&path) {
            Ok(index) => (index, false),
            Err(first) => {
                let spare = [".tmp", ".prev"].iter().filter_map(|s| load(&with_suffix(&path, s)).ok());
                (spare.max_by_key(|i| i.generation).ok_or(first)?, true)
            }
        };
        Ok(Self { dir: dir.into(), header, master, index, read_only, recovered, _lock: lock })
    }

    fn index_key(master: &Key) -> Key {
        crypto::derive(&[&master[..]], b"", "continuumkey index v1")
    }

    fn decrypt_index(vault_id: &str, master: &Key, bytes: &[u8]) -> Result<Index> {
        let bad = || damaged("the list of records");
        let sealed = bytes.strip_prefix(INDEX_MAGIC).ok_or_else(bad)?;
        let plain = crypto::open(&Self::index_key(master), vault_id.as_bytes(), sealed).ok_or_else(bad)?;
        serde_json::from_slice(&plain).map_err(|_| bad())
    }

    /// Writes the index. If this fails, an intact earlier copy remains on the drive.
    fn save(&mut self) -> Result<()> {
        if self.read_only {
            return Err(VaultError::ReadOnly);
        }
        self.index.generation += 1;
        let mut json = Zeroizing::new(serde_json::to_vec(&self.index).expect("index serialises"));
        // JSON ignores trailing whitespace. Padding into a second buffer avoids
        // leaving an unwiped copy behind when a Vec reallocates.
        let padded_len = json.len().next_multiple_of(PAD);
        let mut padded = Zeroizing::new(Vec::with_capacity(padded_len));
        padded.extend_from_slice(&json);
        padded.resize(padded_len, b' ');
        json.zeroize();
        let mut out = INDEX_MAGIC.to_vec();
        out.extend(crypto::seal(&Self::index_key(&self.master), self.header.vault_id.as_bytes(), &padded));
        let path = self.dir.join("index.ck");
        // After a recovery the main copy is known to be damaged. Don't let it push
        // out the good spare.
        files::write_atomic(&path, &out, !self.recovered)?;
        self.recovered = false;
        Ok(())
    }

    /// Applies a change and saves it; if saving fails the change is undone, so what
    /// is on screen always matches what is on the drive.
    pub fn update<T>(&mut self, change: impl FnOnce(&mut Index) -> T) -> Result<T> {
        if self.read_only {
            return Err(VaultError::ReadOnly);
        }
        let before = self.index.clone();
        let out = change(&mut self.index);
        match self.save() {
            Ok(()) => Ok(out),
            Err(e) => {
                self.index = before;
                Err(e)
            }
        }
    }

    pub fn index(&self) -> &Index {
        &self.index
    }
    pub fn read_only(&self) -> bool {
        self.read_only
    }
    /// The newest copy was damaged and another one was loaded instead.
    pub fn recovered(&self) -> bool {
        self.recovered
    }
    pub fn uses_authenticator(&self) -> bool {
        self.index.totp_secret.is_some()
    }
    pub fn blobs(&self) -> Blobs {
        Blobs { dir: self.dir.join("blobs") }
    }
    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.index.entries.iter().find(|e| e.id == id)
    }
    pub fn attachments(&self) -> Vec<Attachment> {
        self.index.entries.iter().flat_map(|e| e.attachments.iter().cloned()).collect()
    }

    /// Adds or replaces a record, deleting attachments it no longer refers to.
    pub fn put_entry(&mut self, mut entry: Entry) -> Result<()> {
        entry.updated = date::unix_now();
        self.update(|index| match index.entries.iter_mut().find(|e| e.id == entry.id) {
            Some(slot) => *slot = entry,
            None => index.entries.push(entry),
        })?;
        self.remove_orphans();
        Ok(())
    }

    pub fn delete_entry(&mut self, id: &str) -> Result<()> {
        self.update(|index| index.entries.retain(|e| e.id != id))?;
        self.remove_orphans();
        Ok(())
    }

    /// Deletes blobs that no record refers to: removed attachments, and leftovers
    /// from interrupted or abandoned edits.
    pub fn remove_orphans(&self) {
        // While running from a spare index, newer attachments may look like orphans.
        if self.read_only || self.recovered {
            return;
        }
        let keep: HashSet<&str> =
            self.index.entries.iter().flat_map(|e| e.attachments.iter().map(|a| &*a.id)).collect();
        for file in fs::read_dir(self.dir.join("blobs")).into_iter().flatten().flatten() {
            if !keep.contains(&*file.file_name().to_string_lossy()) {
                let _ = fs::remove_file(file.path());
            }
        }
    }

    pub fn card(&self) -> Result<CardSecret> {
        Ok(CardSecret::from_code(&self.index.card_secret)?)
    }

    pub fn totp(&self) -> Option<TotpSecret> {
        let bytes = Zeroizing::new(unhex(self.index.totp_secret.as_ref()?)?);
        Some(Zeroizing::new(bytes[..].try_into().ok()?))
    }

    /// Replaces passphrase, card and authenticator together, after checking the
    /// current passphrase.
    pub fn change_credentials(
        &mut self,
        current: &str,
        passphrase: &str,
        card: &CardSecret,
        totp: Option<&TotpSecret>,
    ) -> Result<()> {
        if self.read_only {
            return Err(VaultError::ReadOnly);
        }
        self.header.unlock(current, &SecondFactor::Card(self.card()?), 0)?;
        let header = Header::new(self.header.vault_id.clone(), self.header.kdf, &self.master, passphrase, card, totp)?;
        let old = (self.index.card_secret.clone(), self.index.totp_secret.clone());
        self.update(|index| {
            index.card_secret = card.to_code().to_string();
            index.totp_secret = totp.map(|t| hex(&t[..]));
        })?;
        if let Err(e) = header.store(&self.dir) {
            // The old passphrase and card remain valid, so the index must agree.
            let _ = self.header.store(&self.dir);
            let _ = self.update(|index| (index.card_secret, index.totp_secret) = old);
            return Err(e);
        }
        self.header = header;
        Ok(())
    }
}

/// Stops two programs from overwriting each other's changes.
fn take_lock(dir: &Path) -> Result<Option<File>> {
    let file = File::options().create(true).truncate(false).write(true).open(dir.join("vault.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Err(VaultError::AlreadyOpen),
        // Some systems can't lock files on exFAT. Working without beats not working.
        Err(fs::TryLockError::Error(_)) => Ok(None),
    }
}

// ---------------------------------------------------------------------------
// Backups

/// The files that make up a vault, relative to its directory.
fn vault_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out: Vec<PathBuf> = ["vault.hdr", "vault.hdr.bak", "index.ck", "index.ck.prev"]
        .iter()
        .map(PathBuf::from)
        .filter(|f| dir.join(f).is_file())
        .collect();
    let blobs = dir.join("blobs");
    if blobs.is_dir() {
        for file in fs::read_dir(blobs)? {
            let name = file?.file_name();
            if !name.to_string_lossy().ends_with(".tmp") {
                out.push(Path::new("blobs").join(name));
            }
        }
    }
    Ok(out)
}

/// Copies a vault, still encrypted, into the new directory `to`, reading every file
/// back to be sure it arrived.
pub fn copy_vault(from: &Path, to: &Path, progress: &Progress) -> Result<()> {
    if to.exists() && fs::read_dir(to)?.next().is_some() {
        return Err(VaultError::Occupied);
    }
    let list = vault_files(from)?;
    let size: u64 = list.iter().map(|f| fs::metadata(from.join(f)).map_or(0, |m| m.len())).sum();
    progress.set_total(size * 2);
    let part = with_suffix(to, ".incomplete");
    if part.exists() {
        fs::remove_dir_all(&part)?;
    }
    fs::create_dir_all(part.join("blobs"))?;
    let copy = |file: &PathBuf| -> Result<()> {
        let hash = files::copy_hashed(&from.join(file), &part.join(file), progress)?;
        if files::sha256_file(&part.join(file), progress)? != hash {
            return Err(damaged(format!("{} was not copied correctly", file.display())));
        }
        Ok(())
    };
    let is_blob = |f: &&PathBuf| f.starts_with("blobs");
    let result = (|| {
        // Attachments are written before the index that mentions them. So by copying the
        // index first and listing the attachments only then, a record saved while the
        // backup runs can't end up in it without its files.
        list.iter().filter(|f| !is_blob(f)).try_for_each(copy)?;
        vault_files(from)?.iter().filter(is_blob).try_for_each(copy)?;
        if to.exists() {
            fs::remove_dir(to)?; // Known to be empty.
        }
        fs::rename(&part, to)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&part);
        if progress.cancelled() {
            return Err(VaultError::Cancelled);
        }
    }
    result
}

/// Finds the vault in a folder chosen by the user: a backup folder, or another
/// ContinuumKey drive.
pub fn find_vault(chosen: &Path) -> Option<PathBuf> {
    [chosen.to_path_buf(), chosen.join("vault"), crate::drive::Drive::new(chosen).vault_dir()]
        .into_iter()
        .find(|p| Vault::exists(p))
}
