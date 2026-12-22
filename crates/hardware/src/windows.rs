//! Windows keeps security keys to itself and offers them through its own dialog.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Networking::WindowsWebServices::*;
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use windows_sys::core::{HRESULT, PCWSTR, w};
use zeroize::Zeroizing;

use crate::{Answer, NAME, RELYING_PARTY};

/// The first version that hands out `hmac-secret` values.
const NEEDED_VERSION: u32 = 4;
const TIMEOUT_MS: u32 = 90_000;
/// Structure versions that go with `NEEDED_VERSION`; newer fields are ignored.
const ASSERTION_OPTIONS_VERSION: u32 = 6;
const ASSERTION_VERSION: u32 = 3;
const CREDENTIAL_OPTIONS_VERSION: u32 = 3;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub fn available() -> Result<(), String> {
    // SAFETY: takes no arguments.
    if unsafe { WebAuthNGetApiVersionNumber() } >= NEEDED_VERSION {
        Ok(())
    } else {
        Err("On Windows this needs Windows 11, up to date. Older versions can't get what we need from a security key; \
             use your key card on them."
            .into())
    }
}

fn explain(result: HRESULT) -> String {
    match result as u32 {
        // NTE_USER_CANCELLED, ERROR_CANCELLED
        0x8009_0036 | 0x8007_04c7 => "Cancelled.".into(),
        // NTE_NOT_FOUND
        0x8009_0011 => "This key hasn't been added to this vault. Try another key, or use your key card.".into(),
        // NTE_NOT_SUPPORTED, ERROR_NOT_SUPPORTED
        0x8009_0029 | 0x8007_0032 => "This key is too old or too simple: it lacks the “hmac-secret” feature.".into(),
        // ERROR_TIMEOUT
        0x8007_05b4 => "The key wasn't touched in time.".into(),
        code => format!("Windows couldn't use the security key (code {code:#010x})."),
    }
}

/// Windows insists on this, though nothing here checks signatures.
fn client_data(json: &mut [u8]) -> WEBAUTHN_CLIENT_DATA {
    WEBAUTHN_CLIENT_DATA {
        dwVersion: WEBAUTHN_CLIENT_DATA_CURRENT_VERSION,
        cbClientDataJSON: json.len() as u32,
        pbClientDataJSON: json.as_mut_ptr(),
        pwszHashAlgId: w!("SHA-256"),
    }
}

const PUBLIC_KEY: PCWSTR = w!("public-key");

pub fn make_credential() -> Result<Vec<u8>, String> {
    let (id, name) = (wide(RELYING_PARTY), wide(NAME));
    let party = WEBAUTHN_RP_ENTITY_INFORMATION {
        dwVersion: WEBAUTHN_RP_ENTITY_INFORMATION_CURRENT_VERSION,
        pwszId: id.as_ptr(),
        pwszName: name.as_ptr(),
        pwszIcon: null(),
    };
    let mut user_id = [0u8; 16];
    getrandom::fill(&mut user_id).map_err(|e| e.to_string())?;
    let user = WEBAUTHN_USER_ENTITY_INFORMATION {
        dwVersion: WEBAUTHN_USER_ENTITY_INFORMATION_CURRENT_VERSION,
        cbId: user_id.len() as u32,
        pbId: user_id.as_mut_ptr(),
        pwszName: name.as_ptr(),
        pwszIcon: null(),
        pwszDisplayName: name.as_ptr(),
    };
    let mut algorithm = WEBAUTHN_COSE_CREDENTIAL_PARAMETER {
        dwVersion: WEBAUTHN_COSE_CREDENTIAL_PARAMETER_CURRENT_VERSION,
        pwszCredentialType: PUBLIC_KEY,
        lAlg: WEBAUTHN_COSE_ALGORITHM_ECDSA_P256_WITH_SHA256,
    };
    let algorithms =
        WEBAUTHN_COSE_CREDENTIAL_PARAMETERS { cCredentialParameters: 1, pCredentialParameters: &mut algorithm };
    let mut json = *b"{}";
    let data = client_data(&mut json);
    let mut wanted: windows_sys::core::BOOL = 1;
    let mut extension = WEBAUTHN_EXTENSION {
        pwszExtensionIdentifier: WEBAUTHN_EXTENSIONS_IDENTIFIER_HMAC_SECRET,
        cbExtension: size_of_val(&wanted) as u32,
        pvExtension: (&raw mut wanted).cast(),
    };
    let options = WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS {
        dwVersion: CREDENTIAL_OPTIONS_VERSION,
        dwTimeoutMilliseconds: TIMEOUT_MS,
        Extensions: WEBAUTHN_EXTENSIONS { cExtensions: 1, pExtensions: &mut extension },
        dwAuthenticatorAttachment: WEBAUTHN_AUTHENTICATOR_ATTACHMENT_CROSS_PLATFORM,
        dwUserVerificationRequirement: WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED,
        ..Default::default()
    };
    let mut made = null_mut();
    // SAFETY: every pointer refers to a local that outlives the call.
    let result = unsafe {
        WebAuthNAuthenticatorMakeCredential(
            GetForegroundWindow(),
            &party,
            &user,
            &algorithms,
            &data,
            &options,
            &mut made,
        )
    };
    if result < 0 || made.is_null() {
        return Err(explain(result));
    }
    // SAFETY: on success Windows returns a valid structure, which we copy from and free.
    unsafe {
        let id = std::slice::from_raw_parts((*made).pbCredentialId, (*made).cbCredentialId as usize).to_vec();
        WebAuthNFreeCredentialAttestation(made);
        Ok(id)
    }
}

pub fn get_secret(salt: &[u8; 32], credentials: &[Vec<u8>]) -> Result<Answer, String> {
    let id = wide(RELYING_PARTY);
    let mut json = *b"{}";
    let data = client_data(&mut json);
    let mut ids = credentials.to_vec();
    let mut list: Vec<WEBAUTHN_CREDENTIAL> = ids
        .iter_mut()
        .map(|id| WEBAUTHN_CREDENTIAL {
            dwVersion: WEBAUTHN_CREDENTIAL_CURRENT_VERSION,
            cbId: id.len() as u32,
            pbId: id.as_mut_ptr(),
            pwszCredentialType: PUBLIC_KEY,
        })
        .collect();
    let mut salt = *salt;
    let mut value =
        WEBAUTHN_HMAC_SECRET_SALT { cbFirst: 32, pbFirst: salt.as_mut_ptr(), cbSecond: 0, pbSecond: null_mut() };
    let mut values = WEBAUTHN_HMAC_SECRET_SALT_VALUES {
        pGlobalHmacSalt: &mut value,
        cCredWithHmacSecretSaltList: 0,
        pCredWithHmacSecretSaltList: null_mut(),
    };
    let options = WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS {
        dwVersion: ASSERTION_OPTIONS_VERSION,
        dwTimeoutMilliseconds: TIMEOUT_MS,
        CredentialList: WEBAUTHN_CREDENTIALS { cCredentials: list.len() as u32, pCredentials: list.as_mut_ptr() },
        dwAuthenticatorAttachment: WEBAUTHN_AUTHENTICATOR_ATTACHMENT_CROSS_PLATFORM,
        dwUserVerificationRequirement: WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED,
        // Pass the salt to the key as it is. Otherwise Windows hashes it first, as browsers
        // do, and the key would give a different answer than on Linux and macOS.
        dwFlags: WEBAUTHN_AUTHENTICATOR_HMAC_SECRET_VALUES_FLAG,
        pHmacSecretSaltValues: &mut values,
        ..Default::default()
    };
    let mut got = null_mut();
    // SAFETY: every pointer refers to a local that outlives the call.
    let result =
        unsafe { WebAuthNAuthenticatorGetAssertion(GetForegroundWindow(), id.as_ptr(), &data, &options, &mut got) };
    if result < 0 || got.is_null() {
        return Err(explain(result));
    }
    // SAFETY: on success Windows returns a valid structure. Its version says which fields
    // exist, and the lengths go with the pointers beside them.
    unsafe {
        let answer = &*got;
        let secret = (answer.dwVersion >= ASSERTION_VERSION && !answer.pHmacSecret.is_null())
            .then(|| &*answer.pHmacSecret)
            .filter(|s| s.cbFirst == 32)
            .map(|s| Zeroizing::new(*s.pbFirst.cast::<[u8; 32]>()));
        let credential = std::slice::from_raw_parts(answer.Credential.pbId, answer.Credential.cbId as usize).to_vec();
        WebAuthNFreeAssertion(got);
        let secret = secret.ok_or("This key is too old or too simple: it lacks the “hmac-secret” feature.")?;
        Ok(Answer { credential, secret })
    }
}
