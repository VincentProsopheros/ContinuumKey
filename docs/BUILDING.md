# Building

You need [Rust](https://rustup.rs) 1.92 or later, and on Windows the Visual Studio C++ build tools.

```
cargo xtask dist
```

This builds the programs for the computer you're on and assembles
`dist/ContinuumKey-Setup/`: the installer plus a `payload` folder. Keep them together.

## All platforms

A drive only works on the systems whose programs were in the kit when it was prepared, and the
installer warns when one is missing. The workflow in `.github/workflows/build.yml` produces a
complete kit; see [Releases](#releases). By hand, run `cargo xtask part` on each system, collect the `dist/parts/*` folders on one of
them, and run `cargo xtask kit` there.

Linux programs can be built from any system with
[cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild):

```
rustup target add x86_64-unknown-linux-gnu
cargo xtask part x86_64-unknown-linux-gnu
cargo xtask kit
```

macOS programs must be built on a Mac, because Apple's SDK is required.

## Releases

Every push to `main` runs the tests, builds Windows, macOS (Intel and Apple Silicon) and Linux
(x86-64 and ARM), then tags the commit and publishes the installer as a GitHub release. Pull requests are
built but not published. Other branches are not built until they have a pull request, unless you start
the *Build* workflow by hand.

Windows and Linux must pass their tests and build. macOS is optional, because GitHub sometimes has
no Mac machines to spare: if its tests or build fail or never start, the release still goes out. A release
without macOS says so in its title and notes, and drives prepared with it won't open on Macs. The next
push tries again.

- The first release of a series uses the version in `Cargo.toml`. After that the last number goes up
  by one each time: 1.0.0, 1.0.1, 1.0.2. For a new series, change the version in `Cargo.toml` to, say,
  1.1.0 and run `cargo check` so that `Cargo.lock` follows.
- The programs show the number of their release. It is passed to the build as `CK_VERSION`.
- To push without making a release, put `[skip ci]` in the commit message.

## Dependencies

Dependabot proposes updates every week, and the *Security audit* workflow looks for known
vulnerabilities. For Dependabot's own alerts, turn them on in the repository's settings, under *Advanced
Security*. The licence texts that go onto each drive are collected by `cargo xtask kit`.

## Signing

The programs are unsigned unless you arrange it. For macOS set `CK_CODESIGN_ID` to a Developer ID and
notarise the result. For Windows, sign the `.exe` files in `dist/parts` before running
`cargo xtask kit`, which records their checksums.

## Tests

```
cargo test -p ck-core -p ck-hardware -p continuumkey-setup -p continuumkey-text
cargo test -p continuumkey -- --test-threads=1
```

The interface tests render on the graphics card. Several at once in one process can crash some
drivers, hence `--test-threads=1`.

| Variable | Effect |
|---|---|
| `CK_TEST_ZIM` | Path of a Wikipedia archive for the reader tests. Use a `wikipedia_en_ray-charles_maxi_*.zim` (3 to 30 MB) from <https://download.kiwix.org/zim/wikipedia/>. Without it those tests skip themselves. |
| `CK_TEST_MAP` | Path of a small map, such as `maps_en_andorra_*.zim` (130 MB) from <https://download.kiwix.org/zim/maps/> |
| `CK_TEST_GUIDE` | Path of `zimgit-water_en_*.zim` (21 MB) from <https://download.kiwix.org/zim/other/> |
| `CK_TEST_HEIC` | Path of any HEIC photo |
| `CK_SHOTS` | Folder for screenshots of every screen, such as those in `docs/screenshots`. The installer's may show paths from your computer. |
| `CK_RENDERER=glow` | Makes the app try OpenGL first |
| `CK_THEME=light` or `dark` | Overrides the system's light or dark setting, in the programs and in screenshots |

`cargo test -p ck-core --test archive -- --ignored` also tests a real download.

No test erases a drive or uses a real security key. Before a release, try the installer with a spare USB
stick, and a security key if you have one, on each system.

## Layout

| Crate | Contents |
|---|---|
| `crates/core` | Vault, cryptography, drive layout, ZIM reader, downloads |
| `crates/hardware` | FIDO2 security keys |
| `crates/ui` | Theme and widgets shared by both windows |
| `crates/app` | The app on the drive |
| `crates/cli` | Text-mode reader |
| `crates/installer` | Drive selection, erasing, copying |
| `crates/xtask` | Icons and packaging |
