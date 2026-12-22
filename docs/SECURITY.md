# Security design

What ContinuumKey protects, how, and where the protection ends.

## What is encrypted

| On the drive | Encrypted? |
|---|---|
| Records, notes, file names, attachments, settings | Yes |
| The programs themselves | No |
| Downloaded Wikipedia archives | No, they are public data |
| `vault.hdr` (random salt, key-stretching settings, wrapped keys) | Public by design |

A computer can only start a program it can read, so some program on the drive has to be
unencrypted. Ours contains nothing about you. Everything you put in is encrypted, and
nothing in the app is reachable without both factors.

Someone holding the drive can still see that it is a ContinuumKey, roughly how much is
stored, the number and approximate size of attachments, and which encyclopedias are on it.

## Unlocking

The vault is encrypted with a random 256-bit master key. The header stores that key wrapped
("slots"), once per way of unlocking:

- **Card slot**: `HKDF-SHA256(Argon2id(passphrase) , card secret)`. The card secret is 160
  random bits. Both factors are part of the key, so neither can be skipped by modified software.
- **Security key slots** (optional, one per key): `HKDF-SHA256(Argon2id(passphrase), key's answer)`. The
  answer is the FIDO2 `hmac-secret` output for a salt that is fixed per vault. Only the physical key can
  compute it, after its PIN and a touch. As strong as the card. Removing a key deletes its slot; backups
  made before that still have it.
- **Authenticator slot** (optional): `HKDF-SHA256(Argon2id(passphrase))`. The slot also
  contains the TOTP secret, and the app refuses to continue without a valid code.

**The authenticator option is weaker, and that can't be fixed.** With no server involved, the
data needed to check a code has to be on the drive. An attacker with the drive, the passphrase
and custom software can skip the check. Turning this option on means your encryption is as
strong as your passphrase. With the key card only, a stolen passphrase is not enough.

Argon2id runs with 256 MiB of memory and 3 passes. Passphrases must reach the top score (4 of 4)
of the zxcvbn strength estimator.

There is no recovery path and no back door. Losing the passphrase, or the card (with no
authenticator set up), means losing the data.

## Storage

- Index and attachments use XChaCha20-Poly1305. The index has a random nonce per save and is
  padded to multiples of 16 KiB.
- Each attachment has its own random key and is split into 1 MiB chunks, each authenticated
  with its position and an end marker. Reordering, cutting short and swapping are detected.
- Saves go to a new file, are flushed, then renamed into place. The previous index and a second
  copy of the header are kept, in case the drive is pulled out mid-save.

## On the computer you borrow

- Attachments are decrypted in memory only. Nothing is written to the host unless you choose to
  save a copy.
- The window is hidden from screenshots and screen sharing on Windows and macOS, unless allowed in
  Settings. This stops accidents and simple spyware, not a determined attacker.
- The master key is pinned in memory where the system allows, so that it isn't written to a swap file.
  On Linux and macOS, crash dumps are switched off.
- The clipboard is cleared after 30 seconds and marked to stay out of clipboard history.
- The vault locks when idle, when the drive is removed, and on request.
- Articles and maps are drawn by the app: no browser, no scripts, no browsing history.
- The network is used only when you ask to list or download something for the library. Downloads are checked
  against a SHA-256 fetched over HTTPS from Kiwix.

## What it does not protect against

- **A compromised computer.** Malware can record keystrokes, the screen and memory, and could copy
  the vault once it is open.
- **Traces in memory.** Keys and records are wiped on a best-effort basis. Only the
  master key is kept out of swap files; records on screen may be swapped to disk, everything is saved if
  the computer hibernates, and the graphics system keeps copies of what it draws.
- **Altered programs.** Someone who had the drive could replace the app with one that steals your
  passphrase. If the drive has been out of your hands, use *Check the programs* in an installer you
  kept elsewhere before unlocking. The app's own check can't be relied on for this.
- **Rolling back.** Someone with write access can put back an older copy of the whole vault.
- **Old backups.** After changing the passphrase, earlier backups still open with the old one, and
  the master key stays the same. Destroy old backups if the old passphrase or card was exposed.
- **Files you import.** Exports of contacts and passwords aren't encrypted. Delete them afterwards.
- **Traces on flash memory.** USB drives can't reliably overwrite data. Deleted records stay
  encrypted, but files that were on the drive *before* installation may be recoverable.
- **Being forced to unlock it.**

## Releases

Releases are built by GitHub from the tagged commit, with the steps of the build pinned to exact
versions. Each carries a signed statement of where it came from, which `gh attestation verify` checks.
Libraries are compared with the database of known vulnerabilities every week.

The security-key code follows the CTAP2 specification and is tested against a simulated key, but has
seen little use with real ones. The app checks a new key twice before relying on it, and the card always
remains.

The design uses well-known primitives from the RustCrypto project, but this application has not
had an independent security audit.
