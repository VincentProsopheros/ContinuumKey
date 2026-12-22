# ContinuumKey

An encrypted USB drive that holds the records you'd need if the internet, banks or phone
networks were down: bank details, proof of ownership, medical information, identity documents,
contacts and plans. It can also carry Wikipedia. It runs from the drive on Windows, macOS and Linux
without installing anything on the computer.

![The Home screen, with reminders, pinned records and a checklist of essentials](docs/screenshots/home.png)

## Download

Get `ContinuumKey-Setup-v[version].zip` from the
[latest release](https://github.com/VincentProsopheros/ContinuumKey/releases/latest) and unpack all of
it. Run the installer for your system:

| System | Run |
|---|---|
| Windows | `ContinuumKey-Setup.exe` |
| macOS | First, in Terminal, `xattr -dr com.apple.quarantine` followed by the path of the unpacked folder. Then open `ContinuumKey-Setup`. |
| Linux | `./ContinuumKey-Setup-Linux`, or `./ContinuumKey-Setup-Linux-ARM` on ARM |

The programs aren't signed, so your system may warn about them. To make sure that a download really
was built from this source code, use the [GitHub command line tool](https://cli.github.com):

```
gh attestation verify ContinuumKey-Setup-v[version].zip --repo VincentProsopheros/ContinuumKey
```
Occasionally a release lacks macOS, when GitHub had no Mac to build it on; its title then says
"Windows and Linux only".

## Screenshots

| | |
|---|---|
| ![Unlocking with a passphrase and key card](docs/screenshots/unlock.png)<br>Unlocking takes a passphrase and a second factor | ![A bank record, showing its owner](docs/screenshots/record.png)<br>Every record shows its owner |
| ![Editing a record](docs/screenshots/editor.png)<br>Each category suggests what to write down | ![A Wikipedia article](docs/screenshots/wikipedia.png)<br>Wikipedia, without internet |
| ![A street map with pharmacies, police and drinking water marked](docs/screenshots/map.png)<br>Maps show where help, water and shelter are | ![The library, with subjects to choose from](docs/screenshots/library.png)<br>Guides and encyclopedias to download |
| ![The installer, with a drive that is already prepared](docs/screenshots/installer.png)<br>The installer can also update or check a drive | ![The records screen in dark mode](docs/screenshots/dark.png)<br>Dark mode follows your system setting |

The names and numbers are made up. The map is © OpenStreetMap contributors. The Wikipedia text shown is from
[Ray Charles](https://en.wikipedia.org/wiki/Ray_Charles), available under
[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/).

## Using it

1. **Prepare a drive.** Run `ContinuumKey-Setup` and choose a USB drive. The **whole drive is
   erased** and used only for ContinuumKey. Only USB drives are listed.
2. **Set it up.** Start ContinuumKey from the drive. Choose a passphrase and write down your key
   card. You need both to unlock.
3. **Add records.** The Home screen lists the essentials that are still missing. Attach scans as
   PDF, JPEG, PNG or HEIC (iPhone photos): those can be viewed inside the app on any computer. Name
   the **owner** of each record, so it's clear whose it is; lists can then show just one person's
   records. *Import* brings in contacts from a phone (`.vcf`), and contacts or passwords from a
   browser or password manager (`.csv`).
4. **Fill the library** (optional). Open *Library*, pick a subject, then *Show what's available*:

   | | Size |
   |---|---|
   | Wikipedia in English | 53 GB for text only, 127 GB with pictures, far less for single subjects |
   | Medical guides | 15 MB for the NHS list of medicines, 2 GB for the medical part of Wikipedia |
   | Maps, by country | 130 MB for a small country, a few GB for a large one |
   | Water, food & shelter; repair; travel | 20 MB to 4 GB |
5. **Back up.** Under *Backup & checks*, save an encrypted copy to another drive, with the library if
   you like. *Check* tells you whether an earlier backup is still intact. To restore, prepare a new
   drive and choose *Restore* when it first starts.
6. **Print an emergency sheet** for each person, also under *Backup & checks*: allergies, medication,
   whom to call and where to meet, on one page.

### Keep apart

| Item | Where |
|---|---|
| The drive | With you, or in your emergency bag |
| Key card | Wallet; a second copy with someone you trust or in a safe-deposit box |
| Passphrase | Your memory; a sealed copy away from both of the above |
| Backup drive | Another building |

If you lose the passphrase, nobody can recover the records.

Twice a year: open the drive with the key card, run *Check now*, update what has changed and make a
new backup. *Settings* can save a reminder for your calendar.

## Second factor

- **Key card** (recommended): a 36-character code, on paper or as a key file on your phone. It is
  part of the encryption.
- **Security key** (optional, in addition): a FIDO2 key such as a YubiKey 5, added under *Settings*. As
  strong as the card, and quicker. On Windows it needs Windows 11, up to date; on older versions, use
  the card.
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

- Search looks inside articles only where an archive has an index, as nearly all do, and shows the 20
  best matches.
- Maps show where things are, but don't plan routes, and don't know where you are.
- Formulas are shown as LaTeX source, and SVG drawings are left out.
- Right-to-left scripts and some Asian scripts display poorly.
- Videos in guides aren't shown.
- The window is hidden from screenshots on Windows and macOS (*Settings* can change that). Linux offers
  no way to do it.
- The text-mode program opens vaults with the key card or an authenticator code, not a security key.

## Building

See [docs/BUILDING.md](docs/BUILDING.md).

## Licence

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), whichever you prefer. The licences of the libraries
inside are in the `licenses` folder of every drive. Maps are © OpenStreetMap contributors.
