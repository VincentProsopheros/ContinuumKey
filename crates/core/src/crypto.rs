//! Cryptographic building blocks. Only well-known primitives from the RustCrypto
//! project are used: Argon2id, HKDF-SHA256 and XChaCha20-Poly1305.

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

pub type Key = Zeroizing<[u8; 32]>;
pub const NONCE_LEN: usize = 24;
pub const TAG_LEN: usize = 16;

pub fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    // Without a working system RNG nothing we could do would be safe.
    getrandom::fill(&mut out).expect("operating system random number generator failed");
    out
}

pub fn random_below(n: usize) -> usize {
    assert!(n > 0);
    let n = n as u64;
    // Rejection sampling, so that every value is equally likely.
    let limit = u64::MAX - u64::MAX % n;
    loop {
        let v = u64::from_le_bytes(random());
        if v < limit {
            return (v % n) as usize;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    pub memory_kib: u32,
    pub passes: u32,
    pub lanes: u32,
}

impl Default for KdfParams {
    /// 256 MiB: painful for someone guessing passphrases on GPUs, yet workable on
    /// an old laptop with 2 GB of RAM.
    fn default() -> Self {
        Self { memory_kib: 256 * 1024, passes: 3, lanes: 1 }
    }
}

impl KdfParams {
    /// The header is readable and writable by anyone holding the drive, so refuse
    /// values that would exhaust the computer. (Weakened values merely produce the
    /// wrong key.)
    fn is_sane(&self) -> bool {
        (8..=1024 * 1024).contains(&self.memory_kib) && (1..=16).contains(&self.passes) && (1..=8).contains(&self.lanes)
    }
}

/// Stretches a passphrase. Returns `None` for absurd parameters or lack of memory.
pub fn stretch(passphrase: &str, salt: &[u8; 32], kdf: KdfParams) -> Option<Key> {
    if !kdf.is_sane() {
        return None;
    }
    // The same accented letter can be typed as different bytes on different systems.
    let normal = Zeroizing::new(passphrase.nfkc().collect::<String>());
    let params = Params::new(kdf.memory_kib, kdf.passes, kdf.lanes, Some(32)).ok()?;
    let mut out = Key::default();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(normal.as_bytes(), salt, out.as_mut())
        .ok()?;
    Some(out)
}

/// Derives an independent key for one purpose. `parts` are length-prefixed so that
/// different splits of the same bytes can't collide.
pub fn derive(parts: &[&[u8]], salt: &[u8], purpose: &str) -> Key {
    let mut ikm = Zeroizing::new(Vec::with_capacity(128));
    for part in parts {
        ikm.extend_from_slice(&(part.len() as u64).to_le_bytes());
        ikm.extend_from_slice(part);
    }
    let mut out = Key::default();
    Hkdf::<Sha256>::new(Some(salt), &ikm)
        .expand(purpose.as_bytes(), out.as_mut())
        .expect("32 bytes is a valid HKDF length");
    out
}

/// Encrypts with a caller-chosen nonce, which must never repeat for the same key.
pub fn seal_with(key: &Key, nonce: &[u8; NONCE_LEN], aad: &[u8], msg: &[u8]) -> Vec<u8> {
    XChaCha20Poly1305::new((&**key).into())
        .encrypt(&XNonce::from(*nonce), Payload { msg, aad })
        .expect("message is far below the cipher's size limit")
}

pub fn open_with(key: &Key, nonce: &[u8; NONCE_LEN], aad: &[u8], ct: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    XChaCha20Poly1305::new((&**key).into())
        .decrypt(&XNonce::from(*nonce), Payload { msg: ct, aad })
        .ok()
        .map(Zeroizing::new)
}

/// Encrypts under a fresh random nonce, which is prepended to the result.
pub fn seal(key: &Key, aad: &[u8], msg: &[u8]) -> Vec<u8> {
    let nonce = random();
    let mut out = nonce.to_vec();
    out.extend(seal_with(key, &nonce, aad, msg));
    out
}

pub fn open(key: &Key, aad: &[u8], sealed: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let (nonce, ct) = sealed.split_first_chunk::<NONCE_LEN>()?;
    open_with(key, nonce, aad, ct)
}

/// The master key while a vault is open. It is pinned in memory where the system allows,
/// so that it is never written to a swap file, and wiped when dropped.
pub struct LockedKey {
    // Dropped in this order: unpinned, then given back.
    _pinned: Option<region::LockGuard>,
    /// A page of its own. Pinning works on whole pages, so sharing one would mean that
    /// dropping one key unpins the other.
    page: region::Allocation,
}

// SAFETY: the page belongs to this value alone and is only written on creation and drop.
unsafe impl Send for LockedKey {}
unsafe impl Sync for LockedKey {}

impl LockedKey {
    pub fn new(key: Key) -> Self {
        let mut page = region::alloc(size_of::<Key>(), region::Protection::READ_WRITE).expect("out of memory");
        // Failing (there is a small quota on some systems) is no reason to refuse to work.
        let _pinned = region::lock(page.as_ptr::<u8>(), page.len()).ok();
        // SAFETY: the page is writable, big enough, and aligned for anything.
        unsafe { page.as_mut_ptr::<Key>().write(key) };
        Self { _pinned, page }
    }
}

impl std::ops::Deref for LockedKey {
    type Target = Key;
    fn deref(&self) -> &Key {
        // SAFETY: holds a key from creation until drop.
        unsafe { &*self.page.as_ptr::<Key>() }
    }
}

impl Drop for LockedKey {
    fn drop(&mut self) {
        // SAFETY: as above, and nothing uses it afterwards. This wipes the key.
        unsafe { std::ptr::drop_in_place(self.page.as_mut_ptr::<Key>()) }
    }
}

impl Clone for LockedKey {
    fn clone(&self) -> Self {
        Self::new((**self).clone())
    }
}

/// Keeps a crash from writing memory, with keys and records in it, to disk.
pub fn disable_crash_dumps() {
    #[cfg(unix)]
    // SAFETY: plain system call with a valid pointer to a local struct.
    unsafe {
        libc::setrlimit(libc::RLIMIT_CORE, &libc::rlimit { rlim_cur: 0, rlim_max: 0 });
    }
}

// ---------------------------------------------------------------------------
// Key card

/// Crockford's alphabet: no I, L, O or U, so handwriting is hard to misread.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CARD_CHARS: usize = 36;

/// The 160-bit second-factor secret, kept on paper or on another device.
#[derive(Clone, PartialEq, Eq)]
pub struct CardSecret(pub Zeroizing<[u8; 20]>);

impl CardSecret {
    pub fn generate() -> Self {
        Self(Zeroizing::new(random()))
    }

    fn checksum(&self) -> [u8; 4] {
        let hash = Sha256::new().chain_update(b"ContinuumKey card v1").chain_update(&self.0[..]).finalize();
        std::array::from_fn(|i| hash[i] % 32)
    }

    /// 32 characters of secret and 4 of checksum, as nine groups of four.
    pub fn to_code(&self) -> Zeroizing<String> {
        let mut symbols = Zeroizing::new(Vec::with_capacity(CARD_CHARS));
        for chunk in self.0.chunks(5) {
            let n = chunk.iter().fold(0u64, |n, &b| n << 8 | u64::from(b));
            symbols.extend((0..8).rev().map(|i| (n >> (5 * i) & 31) as u8));
        }
        symbols.extend(self.checksum());
        let mut out = Zeroizing::new(String::with_capacity(44));
        for (i, s) in symbols.iter().enumerate() {
            if i > 0 && i % 4 == 0 {
                out.push('-');
            }
            out.push(ALPHABET[*s as usize] as char);
        }
        out
    }

    /// Accepts any case, spacing and the usual misreadings (O for 0, I or L for 1).
    pub fn from_code(text: &str) -> Result<Self, CardError> {
        let mut symbols = Zeroizing::new(Vec::with_capacity(CARD_CHARS));
        for c in text.chars().filter(|c| !c.is_whitespace() && *c != '-') {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            let symbol = ALPHABET.iter().position(|a| *a as char == c).ok_or(CardError::BadCharacter(c))?;
            symbols.push(symbol as u8);
        }
        if symbols.len() != CARD_CHARS {
            return Err(CardError::WrongLength(symbols.len()));
        }
        let mut secret = Zeroizing::new([0u8; 20]);
        for (out, chunk) in secret.chunks_mut(5).zip(symbols.chunks(8)) {
            let n = chunk.iter().fold(0u64, |n, &s| n << 5 | u64::from(s));
            out.copy_from_slice(&n.to_be_bytes()[3..]);
        }
        let card = Self(secret);
        if card.checksum() != symbols[32..] { Err(CardError::Typo) } else { Ok(card) }
    }

    pub fn to_key_file(&self) -> Zeroizing<String> {
        Zeroizing::new(format!(
            "ContinuumKey key file. Keep this away from the USB drive it unlocks.\r\nCode: {}\r\n",
            *self.to_code()
        ))
    }

    pub fn from_key_file(text: &str) -> Result<Self, CardError> {
        let code = text.lines().find_map(|l| l.trim().strip_prefix("Code:"));
        Self::from_code(code.ok_or(CardError::NotAKeyFile)?)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum CardError {
    BadCharacter(char),
    WrongLength(usize),
    Typo,
    NotAKeyFile,
}

impl std::fmt::Display for CardError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::BadCharacter(c) => write!(f, "“{c}” never appears in a key-card code."),
            Self::WrongLength(n) => write!(f, "A key-card code has {CARD_CHARS} characters; this has {n}."),
            Self::Typo => write!(f, "The key-card code has a typing mistake. Compare it with your card."),
            Self::NotAKeyFile => write!(f, "That isn't a ContinuumKey key file."),
        }
    }
}

// ---------------------------------------------------------------------------
// Authenticator codes (RFC 6238, SHA-1, 6 digits, 30 seconds: what every app supports)

pub type TotpSecret = Zeroizing<[u8; 20]>;
const TOTP_STEP: i64 = 30;

fn totp_at_step(secret: &[u8], step: u64) -> u32 {
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(secret).expect("HMAC takes any key length");
    mac.update(&step.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let at = (h[19] & 15) as usize;
    (u32::from_be_bytes([h[at], h[at + 1], h[at + 2], h[at + 3]]) & 0x7fff_ffff) % 1_000_000
}

pub fn totp_code(secret: &TotpSecret, now: i64) -> String {
    format!("{:06}", totp_at_step(&secret[..], now.div_euclid(TOTP_STEP) as u64))
}

/// Allows one step either way for clock drift.
pub fn totp_matches(secret: &TotpSecret, code: &str, now: i64) -> bool {
    let digits: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.len() != 6 {
        return false;
    }
    let Ok(code) = digits.parse::<u32>() else { return false };
    let step = now.div_euclid(TOTP_STEP);
    (-1..=1).fold(false, |ok, d| ok | (totp_at_step(&secret[..], (step + d) as u64) == code))
}

pub fn totp_base32(secret: &TotpSecret) -> Zeroizing<String> {
    const RFC4648: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = Zeroizing::new(String::with_capacity(32));
    for chunk in secret.chunks(5) {
        let n = chunk.iter().fold(0u64, |n, &b| n << 8 | u64::from(b));
        out.extend((0..8).rev().map(|i| RFC4648[(n >> (5 * i) & 31) as usize] as char));
    }
    out
}

pub fn totp_uri(secret: &TotpSecret) -> Zeroizing<String> {
    Zeroizing::new(format!(
        "otpauth://totp/ContinuumKey:USB%20drive?secret={}&issuer=ContinuumKey",
        *totp_base32(secret)
    ))
}

// ---------------------------------------------------------------------------
// Passphrases

const WORDS: &str = include_str!("../../../assets/eff_large_wordlist.txt");

/// Six words from the EFF list: about 77 bits, and possible to memorise.
pub fn suggest_passphrase() -> Zeroizing<String> {
    let words: Vec<&str> = WORDS.lines().collect();
    let picked: Vec<&str> = (0..6).map(|_| words[random_below(words.len())]).collect();
    Zeroizing::new(picked.join(" "))
}

/// `Ok` if the passphrase is good enough to stand against offline guessing.
pub fn check_passphrase(passphrase: &str) -> Result<(), String> {
    if passphrase.chars().count() < 12 {
        return Err("Use at least 12 characters.".into());
    }
    let estimate = zxcvbn::zxcvbn(passphrase, &["continuumkey", "continuum"]);
    if estimate.score() >= zxcvbn::Score::Four {
        return Ok(());
    }
    let hint = estimate.feedback().and_then(|f| f.warning()).map(|w| w.to_string());
    Err(format!("Too easy to guess. {}", hint.unwrap_or_else(|| "Add a few unrelated words.".into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_round_trip_and_typos() {
        for _ in 0..200 {
            let card = CardSecret::generate();
            let code = card.to_code();
            assert_eq!(code.len(), 44);
            assert!(CardSecret::from_code(&code).is_ok_and(|c| c == card));
            assert!(
                CardSecret::from_code(&code.to_lowercase().replace('-', " ").replace('0', "o").replace('1', "l"))
                    .is_ok_and(|c| c == card)
            );
            assert!(CardSecret::from_key_file(&card.to_key_file()).is_ok_and(|c| c == card));
        }
        let code = CardSecret(Zeroizing::new([7; 20])).to_code();
        let swapped = if code.starts_with('0') { code.replacen('0', "2", 1) } else { format!("0{}", &code[1..]) };
        assert_eq!(CardSecret::from_code(&swapped).err(), Some(CardError::Typo));
        assert_eq!(CardSecret::from_code("ABCD").err(), Some(CardError::WrongLength(4)));
        assert_eq!(CardSecret::from_code("U").err(), Some(CardError::BadCharacter('U')));
    }

    #[test]
    fn totp_rfc6238_vectors() {
        let secret = Zeroizing::new(*b"12345678901234567890");
        for (time, code) in
            [(59, "287082"), (1_111_111_109, "081804"), (1_234_567_890, "005924"), (20_000_000_000, "353130")]
        {
            assert_eq!(totp_code(&secret, time), code);
            assert!(totp_matches(&secret, code, time + 30));
            assert!(!totp_matches(&secret, code, time + 90));
        }
        assert_eq!(*totp_base32(&secret), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert!(!totp_matches(&secret, "", 59));
        assert!(!totp_matches(&secret, "+87082", 59));
    }

    #[test]
    fn stretching_normalises_and_rejects_absurd_costs() {
        let kdf = KdfParams { memory_kib: 64, passes: 3, lanes: 1 };
        let a = stretch("caf\u{e9}", &[1; 32], kdf).unwrap();
        let b = stretch("cafe\u{301}", &[1; 32], kdf).unwrap();
        assert_eq!(a, b, "composed and decomposed accents must be equivalent");
        assert!(stretch("x", &[1; 32], KdfParams { memory_kib: u32::MAX, ..kdf }).is_none());
    }

    #[test]
    fn sealing_detects_tampering() {
        let key = Zeroizing::new([9; 32]);
        let mut sealed = seal(&key, b"ctx", b"secret");
        assert_eq!(&**open(&key, b"ctx", &sealed).unwrap(), b"secret");
        assert!(open(&key, b"other", &sealed).is_none());
        sealed[30] ^= 1;
        assert!(open(&key, b"ctx", &sealed).is_none());
        assert!(open(&key, b"ctx", b"short").is_none());
    }

    #[test]
    fn locked_keys_are_independent() {
        let first = LockedKey::new(Zeroizing::new([1; 32]));
        let second = first.clone();
        drop(first);
        assert_eq!(second[..], [1; 32]);
        std::thread::spawn(move || assert_eq!(second[..], [1; 32])).join().unwrap();
    }

    #[test]
    fn passphrases() {
        assert_eq!(WORDS.lines().count(), 7776);
        for _ in 0..20 {
            assert!(check_passphrase(&suggest_passphrase()).is_ok());
        }
        for weak in ["short", "passwordpassword", "123456789012", "continuumkey1"] {
            assert!(check_passphrase(weak).is_err(), "{weak}");
        }
    }
}
