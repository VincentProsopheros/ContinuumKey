# ContinuumKey

An encrypted USB drive that holds the records you'd need if the internet, banks or phone
networks were down: bank details, proof of ownership, medical information, identity documents,
contacts and plans. It can also carry Wikipedia. It runs from the drive on Windows, macOS and Linux
without installing anything on the computer.

## Using it

1. **Prepare a drive.** Run `ContinuumKey-Setup` and choose a USB drive. The **whole drive is
   erased** and used only for ContinuumKey. Only USB drives are listed.
2. **Set it up.** Start ContinuumKey from the drive. Choose a passphrase and write down your key
   card. You need both to unlock.
3. **Add records.** The Home screen lists the essentials that are still missing. Attach scans as
   PDF, JPEG or PNG: those can be viewed inside the app on any computer.
4. **Get Wikipedia** (optional). Open *Wikipedia*, then *Show available editions*. Text only is
   about 53 GB for English, the full edition with pictures about 127 GB, and small topic
   collections such as medicine start at a few hundred MB.
5. **Back up.** Under *Backup & checks*, save an encrypted copy to another drive. To restore,
   prepare a new drive and choose *Restore* when it first starts.

### Keep apart

| Item | Where |
|---|---|
| The drive | With you, or in your emergency bag |
| Key card | Wallet; a second copy with someone you trust or in a safe-deposit box |
| Passphrase | Your memory; a sealed copy away from both of the above |
| Backup drive | Another building |

If you lose the passphrase, nobody can recover the records.

Twice a year: open the drive, run *Check now*, update what has changed and make a new backup.

## Second factor

- **Key card** (recommended): a 36-character code, on paper or as a key file on your phone. It is
  part of the encryption.
- **Authenticator app** (optional, in addition): convenient, but an offline drive can't truly
  enforce it. [docs/SECURITY.md](docs/SECURITY.md) explains why, and what else this design does
  and doesn't protect against.

## If the app won't start

- **macOS** may say the app can't be checked: System Settings > Privacy & Security > Open Anyway.
- **Linux** may refuse to run programs from USB drives. `START-HERE.txt` on the drive has the commands.
- **No window**: use the program in the drive's `text-mode` folder, which runs in a terminal and opens
  the vault read-only.
- **Work or library computers** may block unknown programs. Try yours on the kinds of computers you
  expect to have access to, before you need it.

## Limits

- Wikipedia search matches the beginning of article titles, not the text inside articles.
- Formulas are shown as LaTeX source, and SVG drawings are left out.
- Right-to-left scripts and some Asian scripts display poorly.
- HEIC photos (the iPhone default) can be stored but not shown. Convert them to JPEG first.

## Building

See [docs/BUILDING.md](docs/BUILDING.md).
