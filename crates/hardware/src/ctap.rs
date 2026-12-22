//! The part of the CTAP2 protocol needed to get an `hmac-secret` from a key.
//! <https://fidoalliance.org/specs/fido-v2.1-ps-20210615/fido-client-to-authenticator-protocol-v2.1-ps-20210615.html>

use aes::Aes256;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use ciborium::Value;
use hmac::{Hmac, Mac};
use p256::elliptic_curve::sec1::{FromSec1Point, ToSec1Point};
use p256::{PublicKey, Sec1Point, SecretKey};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::{Answer, NAME, RELYING_PARTY};

const PACKET: usize = 64;
const BROADCAST: u32 = 0xffff_ffff;
const INIT: u8 = 0x86;
const CBOR: u8 = 0x90;
const KEEPALIVE: u8 = 0xbb;
const ERROR: u8 = 0xbf;
const MAX_MESSAGE: usize = 7609;

const MAKE_CREDENTIAL: u8 = 1;
const GET_ASSERTION: u8 = 2;
const GET_INFO: u8 = 4;
const CLIENT_PIN: u8 = 6;

/// Sends and receives raw 64-byte reports.
pub trait Transport {
    fn send(&mut self, report: &[u8; PACKET]) -> Result<(), String>;
    /// Waits for the next report; an error if none comes for a while.
    fn receive(&mut self) -> Result<[u8; PACKET], String>;
}

pub struct SecurityKey<T> {
    transport: T,
    channel: u32,
}

fn garbled() -> String {
    "The security key sent something unexpected. Unplug it, plug it in again and retry.".into()
}

fn explain(status: u8) -> String {
    match status {
        0x2e => "This key hasn't been added to this vault. Try another key, or use your key card.".into(),
        0x31 => "Wrong PIN. After several wrong tries the key locks itself.".into(),
        0x32 => "The key is locked after too many wrong PINs. It has to be reset with its maker's software.".into(),
        0x34 => "Too many wrong PINs. Unplug the key, plug it in again and retry.".into(),
        0x35 => {
            "This key has no PIN yet. Set one first, in your system's settings or with the key maker's software.".into()
        }
        0x27 | 0x2f | 0x3a => "The key wasn't touched in time.".into(),
        code => format!("The security key refused (code {code:#04x})."),
    }
}

fn random<const N: usize>() -> [u8; N] {
    let mut out = [0; N];
    getrandom::fill(&mut out).expect("operating system random number generator failed");
    out
}

// Protocol one always uses a zero initialisation vector, and whole blocks.
fn encrypt(key: &[u8; 32], data: &[u8]) -> Vec<u8> {
    let cipher = Aes256::new(key.into());
    let mut previous = [0u8; 16];
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.as_chunks::<16>().0 {
        let mut block: [u8; 16] = std::array::from_fn(|i| chunk[i] ^ previous[i]);
        cipher.encrypt_block((&mut block).into());
        out.extend_from_slice(&block);
        previous = block;
    }
    out
}

fn decrypt(key: &[u8; 32], data: &[u8]) -> Zeroizing<Vec<u8>> {
    let cipher = Aes256::new(key.into());
    let mut previous = [0u8; 16];
    let mut out = Zeroizing::new(Vec::with_capacity(data.len()));
    for chunk in data.as_chunks::<16>().0 {
        let mut block = *chunk;
        cipher.decrypt_block((&mut block).into());
        out.extend((0..16).map(|i| block[i] ^ previous[i]));
        previous = *chunk;
    }
    out
}

fn authenticate(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(data);
    mac.finalize().into_bytes()[..16].to_vec()
}

fn int(n: i64) -> Value {
    Value::Integer(n.into())
}
fn map(entries: impl IntoIterator<Item = (i64, Value)>) -> Value {
    Value::Map(entries.into_iter().map(|(k, v)| (int(k), v)).collect())
}
fn named(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Map(entries.into_iter().map(|(k, v)| (Value::Text(k.into()), v)).collect())
}
fn get(value: &Value, key: i64) -> Option<&Value> {
    value.as_map()?.iter().find(|(k, _)| *k == int(key)).map(|(_, v)| v)
}
fn get_named<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_map()?.iter().find(|(k, _)| k.as_text() == Some(key)).map(|(_, v)| v)
}

/// A one-time secret shared with the key, to protect the PIN and the salt on the cable.
struct Session {
    shared: Zeroizing<[u8; 32]>,
    our_key: Value,
}

impl Session {
    fn new(their_key: &Value) -> Option<Self> {
        let part = |n| get(their_key, n).and_then(Value::as_bytes).filter(|b| b.len() == 32);
        let (x, y) = (part(-2)?, part(-3)?);
        let point = Sec1Point::from_bytes([&[4], &x[..], &y[..]].concat()).ok()?;
        let theirs = Option::<PublicKey>::from(PublicKey::from_sec1_point(&point))?;
        let ours = loop {
            if let Ok(key) = SecretKey::from_slice(&*Zeroizing::new(random::<32>())) {
                break key;
            }
        };
        let agreed = p256::ecdh::diffie_hellman(ours.to_nonzero_scalar(), theirs.as_affine());
        let shared = Zeroizing::new(Sha256::digest(agreed.raw_secret_bytes()).into());
        let point = ours.public_key().to_sec1_point(false);
        let our_key = map([
            (1, int(2)),
            (3, int(-25)),
            (-1, int(1)),
            (-2, Value::Bytes(point.x()?.to_vec())),
            (-3, Value::Bytes(point.y()?.to_vec())),
        ]);
        Some(Self { shared, our_key })
    }
}

impl<T: Transport> SecurityKey<T> {
    pub fn open(transport: T) -> Result<Self, String> {
        let mut key = Self { transport, channel: BROADCAST };
        let nonce = random::<8>();
        key.send(INIT, &nonce)?;
        for _ in 0..20 {
            // Another program may be talking to the key too; wait for our own answer.
            let reply = key.receive(INIT)?;
            if reply.len() >= 17 && reply[..8] == nonce {
                key.channel = u32::from_be_bytes(reply[8..12].try_into().expect("four bytes"));
                return Ok(key);
            }
        }
        Err(garbled())
    }

    fn send(&mut self, command: u8, data: &[u8]) -> Result<(), String> {
        let mut report = [0u8; PACKET];
        report[..4].copy_from_slice(&self.channel.to_be_bytes());
        report[4] = command;
        report[5..7].copy_from_slice(&(data.len() as u16).to_be_bytes());
        let (head, rest) = data.split_at(data.len().min(PACKET - 7));
        report[7..7 + head.len()].copy_from_slice(head);
        self.transport.send(&report)?;
        for (i, chunk) in rest.chunks(PACKET - 5).enumerate() {
            let mut report = [0u8; PACKET];
            report[..4].copy_from_slice(&self.channel.to_be_bytes());
            report[4] = i as u8;
            report[5..5 + chunk.len()].copy_from_slice(chunk);
            self.transport.send(&report)?;
        }
        Ok(())
    }

    fn receive(&mut self, command: u8) -> Result<Vec<u8>, String> {
        let ours = self.channel.to_be_bytes();
        loop {
            let report = self.transport.receive()?;
            if report[..4] != ours || report[4] == KEEPALIVE {
                continue; // for another program, or "still waiting for a touch"
            }
            if report[4] == ERROR {
                return Err("The security key is busy. Close other programs using it and retry.".into());
            }
            if report[4] != command {
                continue;
            }
            let length = usize::from(u16::from_be_bytes([report[5], report[6]]));
            if length > MAX_MESSAGE {
                return Err(garbled());
            }
            let mut data = report[7..].to_vec();
            let mut sequence = 0;
            while data.len() < length {
                let report = self.transport.receive()?;
                if report[..4] != ours {
                    continue;
                }
                if report[4] != sequence {
                    return Err(garbled());
                }
                sequence += 1;
                data.extend_from_slice(&report[5..]);
            }
            data.truncate(length);
            return Ok(data);
        }
    }

    fn call(&mut self, command: u8, parameters: Option<Value>) -> Result<Value, String> {
        let mut message = Zeroizing::new(vec![command]);
        if let Some(p) = parameters {
            ciborium::into_writer(&p, &mut *message).map_err(|_| garbled())?;
        }
        self.send(CBOR, &message)?;
        let reply = self.receive(CBOR)?;
        match reply.split_first() {
            Some((0, [])) => Ok(Value::Null),
            Some((0, body)) => ciborium::from_reader(body).map_err(|_| garbled()),
            Some((status, _)) => Err(explain(*status)),
            None => Err(garbled()),
        }
    }

    /// Fails early, with an explanation, if the key can't do what we need.
    fn check(&mut self) -> Result<(), String> {
        let info = self.call(GET_INFO, None)?;
        let extensions = get(&info, 2).and_then(Value::as_array);
        if !extensions.is_some_and(|e| e.iter().any(|x| x.as_text() == Some("hmac-secret"))) {
            return Err("This key is too old or too simple: it lacks the “hmac-secret” feature.".into());
        }
        let has_pin = get(&info, 4).and_then(|o| get_named(o, "clientPin")).and_then(Value::as_bool);
        if has_pin == Some(true) { Ok(()) } else { Err(explain(0x35)) }
    }

    fn session(&mut self) -> Result<Session, String> {
        let reply = self.call(CLIENT_PIN, Some(map([(1, int(1)), (2, int(2))])))?;
        get(&reply, 1).and_then(Session::new).ok_or_else(garbled)
    }

    /// Proves to the key that we know the PIN, for one request.
    fn pin_proof(&mut self, session: &Session, pin: &str, client_data: &[u8; 32]) -> Result<Value, String> {
        let hash = Zeroizing::new(<[u8; 32]>::from(Sha256::digest(pin.as_bytes())));
        let reply = self.call(
            CLIENT_PIN,
            Some(map([
                (1, int(1)),
                (2, int(5)),
                (3, session.our_key.clone()),
                (6, Value::Bytes(encrypt(&session.shared, &hash[..16]))),
            ])),
        )?;
        let token = get(&reply, 2).and_then(Value::as_bytes).ok_or_else(garbled)?;
        Ok(Value::Bytes(authenticate(&decrypt(&session.shared, token), client_data)))
    }

    pub fn make_credential(&mut self, pin: &str) -> Result<Vec<u8>, String> {
        self.check()?;
        let session = self.session()?;
        let client_data = random::<32>();
        let proof = self.pin_proof(&session, pin, &client_data)?;
        let text = |s: &str| Value::Text(s.into());
        let reply = self.call(
            MAKE_CREDENTIAL,
            Some(map([
                (1, Value::Bytes(client_data.to_vec())),
                (2, named([("id", text(RELYING_PARTY)), ("name", text(NAME))])),
                (
                    3,
                    named([
                        ("id", Value::Bytes(random::<16>().to_vec())),
                        ("name", text(NAME)),
                        ("displayName", text(NAME)),
                    ]),
                ),
                (4, Value::Array(vec![named([("alg", int(-7)), ("type", text("public-key"))])])),
                (6, named([("hmac-secret", Value::Bool(true))])),
                (8, proof),
                (9, int(1)),
            ])),
        )?;
        let data = get(&reply, 2).and_then(Value::as_bytes).ok_or_else(garbled)?;
        // rpIdHash 32, flags 1, counter 4, aaguid 16, length 2, credential id
        let length = data.get(53..55).ok_or_else(garbled)?;
        let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
        Ok(data.get(55..55 + length).ok_or_else(garbled)?.to_vec())
    }

    pub fn get_secret(&mut self, salt: &[u8; 32], credentials: &[Vec<u8>], pin: &str) -> Result<Answer, String> {
        self.check()?;
        let session = self.session()?;
        let client_data = random::<32>();
        let proof = self.pin_proof(&session, pin, &client_data)?;
        let salt = encrypt(&session.shared, salt);
        let salt_proof = authenticate(&session.shared[..], &salt);
        let request = map([(1, session.our_key.clone()), (2, Value::Bytes(salt)), (3, Value::Bytes(salt_proof))]);
        let allowed = credentials
            .iter()
            .map(|id| named([("id", Value::Bytes(id.clone())), ("type", Value::Text("public-key".into()))]));
        let reply = self.call(
            GET_ASSERTION,
            Some(map([
                (1, Value::Text(RELYING_PARTY.into())),
                (2, Value::Bytes(client_data.to_vec())),
                (3, Value::Array(allowed.collect())),
                (4, named([("hmac-secret", request)])),
                (6, proof),
                (7, int(1)),
            ])),
        )?;
        // Keys may leave out which credential they used if there was only one to choose.
        let used = get(&reply, 1).and_then(|c| get_named(c, "id")).and_then(Value::as_bytes);
        let credential = match (used, credentials) {
            (Some(id), _) => id.clone(),
            (None, [only]) => only.clone(),
            _ => return Err(garbled()),
        };
        let data = get(&reply, 2).and_then(Value::as_bytes).ok_or_else(garbled)?;
        // rpIdHash 32, flags 1, counter 4, extensions
        let (flags, extensions) = (data.get(32).ok_or_else(garbled)?, data.get(37..).ok_or_else(garbled)?);
        if flags & 0x04 == 0 {
            return Err("The key didn't check your PIN.".into());
        }
        let extensions: Value = ciborium::from_reader(extensions).map_err(|_| garbled())?;
        let sealed = get_named(&extensions, "hmac-secret").and_then(Value::as_bytes).ok_or_else(garbled)?;
        let secret = decrypt(&session.shared, sealed);
        let secret: [u8; 32] = secret[..].try_into().map_err(|_| garbled())?;
        Ok(Answer { credential, secret: Zeroizing::new(secret) })
    }
}

/// A pretend security key that follows the specification from the other side.
#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    struct FakeKey {
        private: SecretKey,
        pin: &'static str,
        token: [u8; 32],
        /// Secrets by credential, as a real key derives them for verified users.
        credentials: Vec<(Vec<u8>, [u8; 32])>,
        incoming: Vec<u8>,
        expected: usize,
        replies: VecDeque<[u8; PACKET]>,
    }

    impl FakeKey {
        fn new() -> Self {
            Self {
                private: SecretKey::from_slice(&[7; 32]).unwrap(),
                pin: "1234",
                token: [9; 32],
                credentials: Vec::new(),
                incoming: Vec::new(),
                expected: 0,
                replies: VecDeque::new(),
            }
        }

        fn shared(&self, theirs: &Value) -> [u8; 32] {
            let part = |n| get(theirs, n).unwrap().as_bytes().unwrap().clone();
            let point = Sec1Point::from_bytes([vec![4], part(-2), part(-3)].concat()).unwrap();
            let theirs = Option::<PublicKey>::from(PublicKey::from_sec1_point(&point)).unwrap();
            let agreed = p256::ecdh::diffie_hellman(self.private.to_nonzero_scalar(), theirs.as_affine());
            Sha256::digest(agreed.raw_secret_bytes()).into()
        }

        fn reply(&mut self, channel: [u8; 4], command: u8, data: &[u8]) {
            // A keep-alive and somebody else's packet first: both must be ignored.
            for (channel, command) in [(channel, KEEPALIVE), ([1, 2, 3, 4], command)] {
                let mut noise = [0; PACKET];
                noise[..4].copy_from_slice(&channel);
                noise[4] = command;
                self.replies.push_back(noise);
            }
            let mut sequence = 0;
            let mut rest = data;
            let mut first = true;
            while first || !rest.is_empty() {
                let mut report = [0; PACKET];
                report[..4].copy_from_slice(&channel);
                let header = if first { 7 } else { 5 };
                if first {
                    report[4] = command;
                    report[5..7].copy_from_slice(&(data.len() as u16).to_be_bytes());
                } else {
                    report[4] = sequence;
                    sequence += 1;
                }
                let n = rest.len().min(PACKET - header);
                report[header..header + n].copy_from_slice(&rest[..n]);
                rest = &rest[n..];
                first = false;
                self.replies.push_back(report);
            }
        }

        fn handle(&mut self, message: &[u8]) -> Result<Value, u8> {
            let p: Value = if message.len() > 1 { ciborium::from_reader(&message[1..]).unwrap() } else { Value::Null };
            let bytes = |v: &Value, k| get(v, k).unwrap().as_bytes().unwrap().clone();
            match message[0] {
                GET_INFO => Ok(map([
                    (2, Value::Array(vec![Value::Text("credProtect".into()), Value::Text("hmac-secret".into())])),
                    (4, named([("clientPin", Value::Bool(true))])),
                ])),
                CLIENT_PIN if get(&p, 2) == Some(&int(2)) => {
                    let point = self.private.public_key().to_sec1_point(false);
                    let key = map([
                        (1, int(2)),
                        (-2, Value::Bytes(point.x().unwrap().to_vec())),
                        (-3, Value::Bytes(point.y().unwrap().to_vec())),
                    ]);
                    Ok(map([(1, key)]))
                }
                CLIENT_PIN => {
                    let shared = self.shared(get(&p, 3).unwrap());
                    let hash = decrypt(&shared, &bytes(&p, 6));
                    if hash[..] != Sha256::digest(self.pin)[..16] {
                        return Err(0x31);
                    }
                    Ok(map([(2, Value::Bytes(encrypt(&shared, &self.token)))]))
                }
                MAKE_CREDENTIAL => {
                    assert_eq!(bytes(&p, 8), authenticate(&self.token, &bytes(&p, 1)));
                    let id: Vec<u8> = (0..80).map(|i| i + self.credentials.len() as u8).collect();
                    self.credentials.push((id.clone(), random()));
                    let mut data = vec![0; 53];
                    data.extend_from_slice(&80u16.to_be_bytes());
                    data.extend_from_slice(&id);
                    data.extend_from_slice(&[0xa0; 90]);
                    Ok(map([(1, Value::Text("none".into())), (2, Value::Bytes(data))]))
                }
                GET_ASSERTION => {
                    assert_eq!(bytes(&p, 6), authenticate(&self.token, &bytes(&p, 2)));
                    let request = get_named(get(&p, 4).unwrap(), "hmac-secret").unwrap();
                    let shared = self.shared(get(request, 1).unwrap());
                    let sealed = bytes(request, 2);
                    assert_eq!(bytes(request, 3), authenticate(&shared, &sealed));
                    let salt = decrypt(&shared, &sealed);
                    let allowed = get(&p, 3).unwrap().as_array().unwrap();
                    let ours = allowed.iter().find_map(|c| {
                        let id = get_named(c, "id")?.as_bytes()?;
                        self.credentials.iter().find(|(own, _)| own == id)
                    });
                    let (id, secret) = ours.ok_or(0x2eu8)?;
                    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret).unwrap();
                    mac.update(&salt);
                    let output = encrypt(&shared, &mac.finalize().into_bytes());
                    let mut data = vec![0; 37];
                    data[32] = 0x85;
                    ciborium::into_writer(&named([("hmac-secret", Value::Bytes(output))]), &mut data).unwrap();
                    Ok(map([(1, named([("id", Value::Bytes(id.clone()))])), (2, Value::Bytes(data))]))
                }
                other => panic!("command {other}"),
            }
        }
    }

    impl Transport for FakeKey {
        fn send(&mut self, report: &[u8; PACKET]) -> Result<(), String> {
            let channel: [u8; 4] = report[..4].try_into().unwrap();
            if report[4] == INIT {
                let mut data = report[7..15].to_vec();
                data.extend_from_slice(&[5, 5, 5, 5, 2, 0, 0, 0, 4]);
                self.reply(channel, INIT, &data);
                return Ok(());
            }
            if report[4] == CBOR {
                self.expected = usize::from(u16::from_be_bytes([report[5], report[6]]));
                self.incoming = report[7..].to_vec();
            } else {
                self.incoming.extend_from_slice(&report[5..]);
            }
            if self.incoming.len() >= self.expected {
                let mut message = std::mem::take(&mut self.incoming);
                message.truncate(self.expected);
                let mut out = vec![0];
                match self.handle(&message) {
                    Ok(value) => ciborium::into_writer(&value, &mut out).unwrap(),
                    Err(status) => out[0] = status,
                }
                self.reply(channel, CBOR, &out);
            }
            Ok(())
        }
        fn receive(&mut self) -> Result<[u8; PACKET], String> {
            self.replies.pop_front().ok_or_else(|| "timed out".into())
        }
    }

    #[test]
    fn register_and_answer() {
        let mut key = SecurityKey::open(FakeKey::new()).unwrap();
        assert!(key.make_credential("0000").unwrap_err().contains("Wrong PIN"));
        let first = key.make_credential("1234").unwrap();
        let second = key.make_credential("1234").unwrap();
        let all = [first.clone(), second.clone()];
        let a = key.get_secret(&[1; 32], &all, "1234").unwrap();
        let again = key.get_secret(&[1; 32], &all, "1234").unwrap();
        assert_eq!(a.credential, first);
        assert_eq!(a.secret, again.secret, "same salt, same secret");
        assert_ne!(a.secret, key.get_secret(&[2; 32], &all, "1234").unwrap().secret);
        assert_ne!(a.secret, key.get_secret(&[1; 32], &[second], "1234").unwrap().secret);
        // What the specification says the answer is, worked out without the protocol.
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&key.transport.credentials[0].1).unwrap();
        mac.update(&[1; 32]);
        assert_eq!(a.secret[..], mac.finalize().into_bytes()[..]);
        assert!(key.get_secret(&[1; 32], &[vec![1, 2, 3]], "1234").err().unwrap().contains("hasn't been added"));
    }

    #[test]
    fn aes_known_answer() {
        // NIST SP 800-38A F.2.5, first block, with its IV folded into the plaintext.
        let key = [
            0x60, 0x3d, 0xeb, 0x10, 0x15, 0xca, 0x71, 0xbe, 0x2b, 0x73, 0xae, 0xf0, 0x85, 0x7d, 0x77, 0x81, 0x1f, 0x35,
            0x2c, 0x07, 0x3b, 0x61, 0x08, 0xd7, 0x2d, 0x98, 0x10, 0xa3, 0x09, 0x14, 0xdf, 0xf4,
        ];
        let plain = [0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93, 0x17, 0x2a];
        let mixed: Vec<u8> = plain.iter().enumerate().map(|(i, b)| b ^ i as u8).collect();
        let sealed = encrypt(&key, &mixed);
        assert_eq!(sealed[..4], [0xf5, 0x8c, 0x4c, 0x04]);
        assert_eq!(decrypt(&key, &sealed)[..], mixed[..]);
    }
}
