//! FIDO2 security keys as a second factor.
//!
//! The key's `hmac-secret` extension turns a public salt into a secret that only this
//! key can compute, and only after a PIN (or fingerprint) and a touch. That secret goes
//! into the vault's encryption, so unlike an authenticator app's code it can't be
//! bypassed offline.
//!
//! User verification is always required. Keys give *different* secrets with and without
//! it, so mixing the two would make a key that works on one system fail on another.

#[cfg(any(not(windows), test))]
mod ctap;
#[cfg(not(windows))]
mod usb;
#[cfg(windows)]
mod windows;

use zeroize::Zeroizing;

/// Names this application to the key. Must never change: credentials are bound to it.
const RELYING_PARTY: &str = "continuumkey.local";
const NAME: &str = "ContinuumKey";

/// On Windows the system asks for the PIN; elsewhere the app has to.
pub const ASKS_FOR_PIN: bool = !cfg!(windows);

pub type Secret = Zeroizing<[u8; 32]>;

pub struct Answer {
    pub credential: Vec<u8>,
    pub secret: Secret,
}

/// Whether this computer can use security keys at all, and if not, why.
pub fn available() -> Result<(), String> {
    #[cfg(windows)]
    return windows::available();
    #[cfg(not(windows))]
    Ok(())
}

/// Makes a new credential on the key that is plugged in, and makes sure it works by using
/// it twice. Blocks until the user has touched the key, so call it on another thread.
pub fn register(salt: &[u8; 32], pin: &str) -> Result<Answer, String> {
    available()?;
    #[cfg(windows)]
    let credential = windows::make_credential()?;
    #[cfg(not(windows))]
    let credential = usb::with_key(|key| key.make_credential(pin))?;
    let credentials = [credential];
    let first = answer(salt, &credentials, pin)?;
    let second = answer(salt, &credentials, pin)?;
    if first.secret != second.secret {
        return Err("This key gives different answers each time, so it can't be used.".into());
    }
    Ok(first)
}

/// Asks the key for its secret.
pub fn answer(salt: &[u8; 32], credentials: &[Vec<u8>], pin: &str) -> Result<Answer, String> {
    available()?;
    #[cfg(windows)]
    {
        let _ = pin;
        windows::get_secret(salt, credentials)
    }
    #[cfg(not(windows))]
    usb::with_key(|key| key.get_secret(salt, credentials, pin))
}
