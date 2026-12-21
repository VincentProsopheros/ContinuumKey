//! A reader for computers that can't show the graphical app: old machines, servers,
//! recovery consoles. It only ever opens the vault read-only.

use std::fs::OpenOptions;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use ck_core::drive::Drive;
use ck_core::model::Entry;
use ck_core::vault::{SecondFactor, Vault};
use ck_core::{Progress, date, files, human_size};
use zeroize::Zeroizing;

const HELP: &str = "\
Commands:
  list              all records
  find WORDS        records containing these words
  show NUMBER       one record, including hidden details
  save NUMBER DIR   decrypt a record's files into a folder
  help, quit";

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let drive = match args.next() {
        Some(a) if a == "--root" => Drive::new(args.next().ok_or("--root needs a path")?),
        Some(_) => return Err("usage: continuumkey-text [--root PATH_OF_DRIVE]".into()),
        None => Drive::find().ok_or("Not on a ContinuumKey drive. Use --root PATH_OF_DRIVE.")?,
    };
    if !Vault::exists(&drive.vault_dir()) {
        return Err("There is no vault on that drive.".into());
    }
    println!("ContinuumKey {} (text mode, read-only)\n", ck_core::VERSION);
    let vault = unlock(&drive)?;
    println!("\nUnlocked. {} records.\n{HELP}", vault.index().entries.len());

    let mut entries: Vec<&Entry> = vault.index().entries.iter().collect();
    entries.sort_by_cached_key(|e| (e.category.name(), e.title.to_lowercase()));
    let mut line = String::new();
    loop {
        print!("\n> ");
        let _ = io::stdout().flush();
        line.clear();
        if io::stdin().lock().read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return Ok(());
        }
        let (command, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let pick = |n: &str| n.parse::<usize>().ok().and_then(|n| entries.get(n.checked_sub(1)?)).copied();
        match command {
            "" => {}
            "list" | "find" => {
                for (i, e) in entries.iter().enumerate().filter(|(_, e)| e.matches(rest)) {
                    let owner =
                        if e.person.is_empty() { String::new() } else { format!("  [owner: {}]", clean(&e.person)) };
                    println!("{:4}  {:22} {}{owner}", i + 1, e.category.name(), clean(&e.title));
                }
            }
            "show" => match pick(rest.trim()) {
                Some(e) => show(e),
                None => println!("Which one? Use a number from “list”."),
            },
            "save" => {
                let (n, dir) = rest.trim().split_once(' ').unwrap_or((rest, ""));
                match pick(n) {
                    Some(e) if !dir.is_empty() => save(&vault, e, &PathBuf::from(dir.trim())),
                    _ => println!("Usage: save NUMBER FOLDER"),
                }
            }
            "quit" | "exit" => return Ok(()),
            _ => println!("{HELP}"),
        }
    }
}

fn unlock(drive: &Drive) -> Result<Vault, String> {
    let second = if Vault::has_authenticator(&drive.vault_dir()) {
        "Key-card code or authenticator code (hidden): "
    } else {
        "Key-card code (hidden): "
    };
    for _ in 0..5 {
        let ask = |prompt: &str| ask_secret(prompt).map_err(|e| e.to_string());
        let passphrase = ask("Passphrase (hidden): ")?;
        let code = ask(second)?;
        println!("Checking…");
        let opened = SecondFactor::parse(&code)
            .and_then(|s| Vault::open(&drive.vault_dir(), &passphrase, &s, date::unix_now(), true));
        match opened {
            Ok(vault) => return Ok(vault),
            Err(e) => println!("{e}\n"),
        }
    }
    Err("Too many attempts.".into())
}

/// Reads without showing what is typed. Also accepts piped input.
fn ask_secret(prompt: &str) -> io::Result<Zeroizing<String>> {
    if io::stdin().is_terminal() {
        return rpassword::prompt_password(prompt).map(Zeroizing::new);
    }
    let mut line = Zeroizing::new(String::new());
    if io::stdin().lock().read_line(&mut line)? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Zeroizing::new(line.trim_end_matches(['\r', '\n']).to_owned()))
}

/// Records may contain pasted control characters; don't let them drive the terminal.
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

fn show(e: &Entry) {
    println!("\n{}\n{}", clean(&e.title), "=".repeat(e.title.chars().count().min(70)));
    println!("{}", e.category.name());
    println!("  Owner: {}", if e.person.is_empty() { "(not set)".into() } else { clean(&e.person) });
    for f in e.fields.iter().filter(|f| !f.value.is_empty()) {
        println!("  {}: {}", clean(&f.label), clean(&f.value));
    }
    if !e.expires.is_empty() {
        println!("  Expires / review: {}", clean(&e.expires));
    }
    if !e.notes.is_empty() {
        println!("\n{}", clean(&e.notes));
    }
    for a in &e.attachments {
        println!("  [file] {} ({})", clean(&a.name), human_size(a.size));
    }
}

fn save(vault: &Vault, e: &Entry, dir: &Path) {
    if !dir.is_dir() {
        return println!("There is no folder {}.", dir.display());
    }
    if e.attachments.is_empty() {
        println!("This record has no files.");
    }
    for a in &e.attachments {
        let path = files::unused_path(&dir.join(files::safe_name(&a.name)));
        let written = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| e.to_string())
            .and_then(|f| vault.blobs().copy_to(a, f, &Progress::default()).map_err(|e| e.to_string()));
        match written {
            Ok(()) => println!("Saved {} (NOT encrypted; delete it when done)", path.display()),
            Err(why) => {
                let _ = std::fs::remove_file(&path);
                println!("{}: {why}", clean(&a.name));
            }
        }
    }
}
