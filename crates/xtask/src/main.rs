//! Project automation, run as `cargo xtask <command>`. See docs/BUILDING.md.
//!
//! * `icons`: regenerate `assets/icon.*` from `ContinuumKeyIcon.jpeg`
//! * `part [TARGET]`: build the programs for one platform into `dist/parts/`
//! * `kit`: combine whatever is in `dist/parts/` into an installer folder
//! * `dist`: `part` for this computer, then `kit`

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;

use ck_core::{Progress, VERSION, drive, files};
use image::imageops::FilterType;
use image::{ImageFormat, RgbaImage};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::env::set_current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).expect("workspace root");
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["icons"] => icons(),
        ["part"] => part(None),
        ["part", target] => part(Some(target)),
        ["kit"] => kit(),
        ["dist"] => part(None).and_then(|()| kit()),
        _ => Err("usage: cargo xtask icons | part [TARGET] | kit | dist".into()),
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------------------

fn icons() -> Result {
    let source = image::open("ContinuumKeyIcon.jpeg")?.to_rgba8();
    let full = cut_corners(source);
    let sized = |n: u32| image::imageops::resize(&full, n, n, FilterType::Lanczos3);
    let png = |n: u32| -> Result<Vec<u8>> {
        let mut out = Cursor::new(Vec::new());
        sized(n).write_to(&mut out, ImageFormat::Png)?;
        Ok(out.into_inner())
    };
    fs::write("assets/icon.png", png(256)?)?;

    let mut frames = Vec::new();
    for n in [16, 24, 32, 48, 64, 128, 256] {
        let data = png(n)?;
        frames.push(image::codecs::ico::IcoFrame::with_encoded(data, n, n, image::ExtendedColorType::Rgba8)?);
    }
    image::codecs::ico::IcoEncoder::new(fs::File::create("assets/icon.ico")?).encode_images(&frames)?;

    // An icns file is a header followed by tagged PNGs.
    let mut body = Vec::new();
    for (tag, n) in [(b"ic11", 32), (b"ic12", 64), (b"ic07", 128), (b"ic08", 256), (b"ic09", 512), (b"ic10", 1024)] {
        let data = png(n)?;
        body.extend_from_slice(tag);
        body.extend_from_slice(&(data.len() as u32 + 8).to_be_bytes());
        body.extend_from_slice(&data);
    }
    let mut icns = b"icns".to_vec();
    icns.extend_from_slice(&(body.len() as u32 + 8).to_be_bytes());
    icns.extend_from_slice(&body);
    fs::write("assets/icon.icns", icns)?;
    println!("wrote assets/icon.png, icon.ico and icon.icns");
    Ok(())
}

/// JPEG has no transparency, so the picture's rounded corners are white. Make them
/// see-through, with an anti-aliased edge.
fn cut_corners(mut img: RgbaImage) -> RgbaImage {
    let size = img.width() as f32;
    let radius = size * 0.215;
    for (x, y, p) in img.enumerate_pixels_mut() {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        let dx = (radius - x).max(x - (size - radius)).max(0.0);
        let dy = (radius - y).max(y - (size - radius)).max(0.0);
        let outside = dx.hypot(dy) - (radius - 2.0);
        if outside > -1.5 {
            // The edge pixels are blended with white; repaint them in the background colour.
            p.0[..3].copy_from_slice(&[0x1a, 0x27, 0x3c]);
        }
        p.0[3] = ((0.5 - outside).clamp(0.0, 1.0) * 255.0) as u8;
    }
    img
}

// ---------------------------------------------------------------------------

/// Where a platform's programs go on the drive, and what its installer is called.
struct Platform {
    name: &'static str,
    targets: &'static [&'static str],
    app: &'static str,
    text: &'static str,
    setup: &'static str,
}

const PLATFORMS: &[Platform] = &[
    Platform {
        name: "windows-x86_64",
        targets: &["x86_64-pc-windows-msvc"],
        app: "ContinuumKey.exe",
        text: "text-mode/continuumkey-text.exe",
        setup: "ContinuumKey-Setup.exe",
    },
    Platform {
        name: "linux-x86_64",
        targets: &["x86_64-unknown-linux-gnu"],
        app: "ContinuumKey-Linux",
        text: "text-mode/continuumkey-text-linux",
        setup: "ContinuumKey-Setup-Linux",
    },
    Platform {
        name: "linux-aarch64",
        targets: &["aarch64-unknown-linux-gnu"],
        app: "ContinuumKey-Linux-ARM",
        text: "text-mode/continuumkey-text-linux-arm",
        setup: "ContinuumKey-Setup-Linux-ARM",
    },
    Platform {
        name: "macos",
        // Combined into one universal program with `lipo`.
        targets: &["aarch64-apple-darwin", "x86_64-apple-darwin"],
        app: "ContinuumKey.app/Contents/MacOS/ContinuumKey",
        text: "text-mode/continuumkey-text-mac",
        setup: "ContinuumKey-Setup.app/Contents/MacOS/ContinuumKey-Setup",
    },
];

/// Oldest glibc to support when building Linux programs with cargo-zigbuild.
const GLIBC: &str = "2.28";

fn run(command: &mut Command) -> Result {
    println!("> {command:?}");
    let status = command.status().map_err(|e| format!("{:?}: {e}", command.get_program()))?;
    if status.success() { Ok(()) } else { Err(format!("{:?} failed", command.get_program()).into()) }
}

fn part(target: Option<&str>) -> Result {
    let host = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", _) => "x86_64-pc-windows-msvc",
        ("macos", _) => "aarch64-apple-darwin",
        (_, "aarch64") => "aarch64-unknown-linux-gnu",
        _ => "x86_64-unknown-linux-gnu",
    };
    let target = target.unwrap_or(host);
    let platform =
        PLATFORMS.iter().find(|p| p.targets.contains(&target)).ok_or_else(|| format!("unknown target {target}"))?;
    // zig supplies a cross-linker, and lets us support older Linux systems.
    let zig = target.contains("linux") && has_zigbuild();
    for target in platform.targets {
        let mut cargo = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()));
        let triple = if zig { format!("{target}.{GLIBC}") } else { (*target).into() };
        cargo.arg(if zig { "zigbuild" } else { "build" });
        cargo.args(["--release", "--locked", "--target", &triple]);
        for package in ["continuumkey", "continuumkey-text", "continuumkey-setup"] {
            cargo.args(["-p", package]);
        }
        run(&mut cargo)?;
    }
    let dir = Path::new("dist/parts").join(platform.name);
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    place(platform, "continuumkey", &dir.join("drive").join(platform.app))?;
    place(platform, "continuumkey-text", &dir.join("drive").join(platform.text))?;
    place(platform, "continuumkey-setup", &dir.join("setup").join(platform.setup))?;
    if platform.name == "macos" {
        bundle(&dir.join("drive/ContinuumKey.app"), "ContinuumKey", "app.continuumkey")?;
        bundle(&dir.join("setup/ContinuumKey-Setup.app"), "ContinuumKey-Setup", "app.continuumkey.setup")?;
    }
    println!("built {}", dir.display());
    Ok(())
}

fn has_zigbuild() -> bool {
    Command::new("cargo-zigbuild").arg("--version").output().is_ok_and(|o| o.status.success())
}

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or("target".into(), PathBuf::from)
}

fn place(platform: &Platform, program: &str, to: &Path) -> Result {
    fs::create_dir_all(to.parent().expect("has a parent"))?;
    let suffix = if platform.name.starts_with("windows") { ".exe" } else { "" };
    let built: Vec<PathBuf> = platform
        .targets
        .iter()
        .map(|t| target_dir().join(t).join("release").join(format!("{program}{suffix}")))
        .collect();
    if let [only] = &built[..] {
        fs::copy(only, to)?;
        Ok(())
    } else {
        run(Command::new("lipo").arg("-create").args(&built).arg("-output").arg(to))
    }
}

fn bundle(app: &Path, name: &str, id: &str) -> Result {
    let contents = app.join("Contents");
    fs::create_dir_all(contents.join("Resources"))?;
    fs::copy("assets/icon.icns", contents.join("Resources/icon.icns"))?;
    fs::write(
        contents.join("Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>{name}</string>
<key>CFBundleIdentifier</key><string>{id}</string>
<key>CFBundleExecutable</key><string>{name}</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>{VERSION}</string>
<key>CFBundleVersion</key><string>{VERSION}</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
"#
        ),
    )?;
    // An ad-hoc signature is the minimum Apple Silicon requires. Set CK_CODESIGN_ID to
    // a Developer ID to avoid warnings on other people's Macs.
    let identity = std::env::var("CK_CODESIGN_ID").unwrap_or("-".into());
    run(Command::new("codesign").args(["--force", "--options", "runtime", "--sign", &identity]).arg(app))
}

// ---------------------------------------------------------------------------

fn kit() -> Result {
    let kit = PathBuf::from("dist/ContinuumKey-Setup");
    if kit.exists() {
        fs::remove_dir_all(&kit)?;
    }
    let payload = kit.join("payload");
    fs::create_dir_all(&payload)?;
    let mut included = Vec::new();
    for platform in PLATFORMS {
        let part = Path::new("dist/parts").join(platform.name);
        if part.is_dir() {
            copy_tree(&part.join("drive"), &payload)?;
            copy_tree(&part.join("setup"), &kit)?;
            included.push(platform.name);
        }
    }
    if included.is_empty() {
        return Err("dist/parts is empty; run `cargo xtask part` first".into());
    }
    // Old versions of Notepad need Windows line endings.
    let text = drive::START_HERE.replace("\r\n", "\n").replace('\n', "\r\n");
    fs::write(payload.join("START-HERE.txt"), text)?;
    let icon = format!("{}/icon.ico", drive::SYSTEM_DIR);
    let autorun = format!("[autorun]\r\nicon={}\r\nlabel=ContinuumKey\r\n", icon.replace('/', "\\"));
    fs::write(payload.join("autorun.inf"), autorun)?;
    fs::create_dir_all(payload.join(drive::SYSTEM_DIR))?;
    fs::copy("assets/icon.ico", payload.join(&icon))?;
    fs::create_dir_all(payload.join("licenses"))?;
    for licence in ["Inter-OFL.txt", "JetBrainsMono-OFL.txt"] {
        fs::copy(Path::new("assets/fonts").join(licence), payload.join("licenses").join(licence))?;
    }
    for licence in ["LICENSE-MIT", "LICENSE-APACHE"] {
        fs::copy(licence, payload.join("licenses").join(licence))?;
    }
    fs::write(payload.join("licenses/THIRD-PARTY.txt"), third_party_licences()?)?;

    let mut hashes = BTreeMap::new();
    for file in walk(&payload)? {
        let hash = files::sha256_file(&payload.join(&file), &Progress::default())?;
        hashes.insert(file.to_string_lossy().replace('\\', "/"), hash);
    }
    let manifest = serde_json::json!({ "version": VERSION, "platforms": included, "files": hashes });
    fs::write(kit.join("payload.json"), serde_json::to_vec_pretty(&manifest)?)?;
    println!("{} is ready, for: {}", kit.display(), included.join(", "));
    for platform in PLATFORMS.iter().filter(|p| !included.contains(&p.name)) {
        println!("  not included: {} (no build in dist/parts)", platform.name);
    }
    Ok(())
}

/// The licence texts of every library that is compiled in, as most of them require.
fn third_party_licences() -> Result<String> {
    let cargo = || Command::new(std::env::var("CARGO").unwrap_or("cargo".into()));
    let output = |c: &mut Command| -> Result<String> {
        let out = c.output()?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
        }
        Ok(String::from_utf8(out.stdout)?)
    };
    // Which are really used: not those only needed for building and testing.
    let mut tree = cargo();
    tree.args(["tree", "--locked", "-e", "normal", "--target", "all", "--prefix", "none", "-f", "{p}"]);
    for package in ["continuumkey", "continuumkey-text", "continuumkey-setup"] {
        tree.args(["-p", package]);
    }
    let tree = output(&mut tree)?;
    let used: std::collections::BTreeSet<(&str, &str)> = tree
        .lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            Some((words.next()?, words.next()?.trim_start_matches('v')))
        })
        .collect();
    let metadata: serde_json::Value =
        serde_json::from_str(&output(cargo().args(["metadata", "--locked", "--format-version", "1"]))?)?;

    let mut out = String::from(
        "ContinuumKey is built from the open-source libraries below. Their licences follow the list.\n\n\
         It also contains the EFF large word list (Electronic Frontier Foundation, CC BY 3.0) and the fonts Inter \
         and JetBrains Mono (SIL Open Font License, in files of their own).\n\
         Maps and encyclopedias are downloaded separately and have licences of their own.\n\n",
    );
    // Many libraries share one text word for word.
    let mut texts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut without = Vec::new();
    for package in metadata["packages"].as_array().into_iter().flatten() {
        let (name, version) = (package["name"].as_str().unwrap_or(""), package["version"].as_str().unwrap_or(""));
        if package["source"].is_null() || !used.contains(&(name, version)) {
            continue;
        }
        let label = format!("{name} {version}");
        let licence = package["license"].as_str().unwrap_or("see its own text");
        out.push_str(&format!("{label}: {licence}\n"));
        let dir = Path::new(package["manifest_path"].as_str().unwrap_or("")).parent().map(Path::to_owned);
        let mut found = false;
        for file in dir.iter().flat_map(fs::read_dir).flatten().flatten() {
            let file_name = file.file_name().to_string_lossy().to_uppercase();
            let is_licence = ["LICEN", "COPYING", "NOTICE", "COPYRIGHT"].iter().any(|w| file_name.starts_with(w));
            if is_licence && let Ok(text) = fs::read_to_string(file.path()) {
                found = true;
                texts.entry(text.replace("\r\n", "\n").trim().to_owned()).or_default().push(label.clone());
            }
        }
        if !found {
            without.push(label);
        }
    }
    if !without.is_empty() {
        out.push_str(&format!(
            "\nThese come without a text of their own; the standard one for the licence named above applies: {}.\n",
            without.join(", ")
        ));
    }
    for (text, packages) in texts {
        out.push_str(&format!("\n{}\n{}\n\n{text}\n", "=".repeat(78), packages.join(", ")));
    }
    Ok(out)
}

fn copy_tree(from: &Path, to: &Path) -> Result {
    for file in walk(from)? {
        let target = to.join(&file);
        fs::create_dir_all(target.parent().expect("has a parent"))?;
        fs::copy(from.join(&file), target)?;
    }
    Ok(())
}

/// All files below `dir`, relative to it.
fn walk(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(sub) = todo.pop() {
        for item in fs::read_dir(dir.join(&sub))? {
            let item = item?;
            let path = sub.join(item.file_name());
            if item.file_type()?.is_dir() { todo.push(path) } else { out.push(path) }
        }
    }
    out.sort();
    Ok(out)
}
