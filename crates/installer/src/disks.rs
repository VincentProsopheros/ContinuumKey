//! Finding USB drives and erasing them.
//!
//! Erasing the wrong disk would be a catastrophe, so the rules are strict: only disks
//! the system reports as removable USB devices are ever listed, and immediately before
//! erasing, the disk is looked up again and must still have the same number, size and
//! identity, still be USB, and not hold the running system.

use std::path::PathBuf;
use std::process::{Command, Output};

use ck_core::drive::VOLUME_LABEL;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    /// Where its files can be reached, if it's mounted.
    pub path: Option<PathBuf>,
    pub label: String,
    pub used: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Disk {
    /// Windows: disk number. macOS: `disk4`. Linux: `/dev/sdb`.
    pub id: String,
    pub name: String,
    pub size: u64,
    /// Serial number or similar, to recognise the disk again. May be empty.
    pub identity: String,
    pub read_only: bool,
    pub volumes: Vec<Volume>,
}

impl Disk {
    pub fn used(&self) -> u64 {
        self.volumes.iter().map(|v| v.used).sum()
    }
    /// Same physical device, regardless of what is on it.
    pub fn same_device(&self, other: &Self) -> bool {
        (&self.id, self.size, &self.identity) == (&other.id, other.size, &other.identity)
    }
}

/// The smallest drive worth using, and the size above which Wikipedia with pictures fits.
pub const MIN_SIZE: u64 = 900_000_000;

fn command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // no console window
    }
    c
}

fn output(c: &mut Command) -> Result<Output, String> {
    let name = c.get_program().to_string_lossy().into_owned();
    c.output().map_err(|e| format!("{name} couldn't be started: {e}"))
}

fn text(c: &mut Command) -> Result<String, String> {
    let out = output(c)?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// USB drives that may be offered to the user.
pub fn list() -> Result<Vec<Disk>, String> {
    #[cfg(windows)]
    let all = windows::list();
    #[cfg(target_os = "macos")]
    let all = macos::list();
    #[cfg(all(unix, not(target_os = "macos")))]
    let all = linux::list();
    all
}

/// Erases the whole disk, creates one exFAT volume and returns where it is mounted.
pub fn erase(disk: &Disk) -> Result<PathBuf, String> {
    let current = list()?;
    if !current.iter().any(|d| d.same_device(disk)) {
        return Err("That drive has been unplugged or swapped. Nothing was erased.".into());
    }
    #[cfg(windows)]
    windows::erase(disk)?;
    #[cfg(target_os = "macos")]
    macos::erase(disk)?;
    #[cfg(all(unix, not(target_os = "macos")))]
    linux::erase(disk)?;
    // Mounting can take a moment.
    for _ in 0..40 {
        let found = list()?.into_iter().find(|d| d.same_device(disk));
        let volume = found.and_then(|d| d.volumes.into_iter().find(|v| v.label == VOLUME_LABEL));
        if let Some(path) = volume.and_then(|v| v.path) {
            return Ok(path);
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Err("The drive was erased but didn't come back. Unplug it, plug it in again and start over.".into())
}

fn string(v: &Value) -> String {
    v.as_str().unwrap_or("").trim().to_owned()
}

/// PowerShell and lsblk write numbers as numbers or strings depending on version.
fn number(v: &Value) -> u64 {
    v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()).unwrap_or(0)
}

fn truthy(v: &Value) -> bool {
    v.as_bool().unwrap_or_else(|| number(v) == 1 || string(v).eq_ignore_ascii_case("true"))
}

fn array(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::Null => Vec::new(),
        other => vec![other.clone()],
    }
}

// ---------------------------------------------------------------------------

#[cfg_attr(not(windows), allow(dead_code))]
pub mod windows {
    use super::*;
    use ck_core::files::{hex, unhex};

    /// Exit codes of the elevated helper.
    const CHANGED: i32 = 20;
    const PROTECTED: i32 = 21;
    const FAILED: i32 = 22;

    const LIST: &str = r"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$out = @(Get-Disk | Where-Object { $_.BusType -eq 'USB' -and -not $_.IsBoot -and -not $_.IsSystem -and $_.Size -gt 0 } | ForEach-Object {
    $vols = @(Get-Partition -DiskNumber $_.Number -ErrorAction SilentlyContinue | ForEach-Object {
        $v = $_ | Get-Volume -ErrorAction SilentlyContinue
        if ($v) { @{ letter = [string]$_.DriveLetter; label = [string]$v.FileSystemLabel; used = [uint64]($v.Size - $v.SizeRemaining) } }
    })
    @{ number = $_.Number; name = [string]$_.FriendlyName; size = [uint64]$_.Size; id = [string]$_.UniqueId; ro = [bool]$_.IsReadOnly; volumes = $vols }
})
ConvertTo-Json -InputObject $out -Depth 5 -Compress
";

    /// Runs elevated. The checks are repeated here because this is the last moment
    /// before anything is lost. Placeholders are only ever filled with digits and hex.
    const ERASE: &str = r"
$ErrorActionPreference = 'Stop'
$n = __NUMBER__
try {
    $d = Get-Disk -Number $n
    $id = -join ([Text.Encoding]::UTF8.GetBytes(([string]$d.UniqueId).Trim()) | ForEach-Object { $_.ToString('x2') })
    if ($d.BusType -ne 'USB' -or $d.IsBoot -or $d.IsSystem -or $d.Size -ne __SIZE__ -or $id -ne '__ID__') { exit 20 }
    if ($d.IsReadOnly) { exit 21 }
    if ($d.PartitionStyle -ne 'RAW') { Clear-Disk -Number $n -RemoveData -RemoveOEM -Confirm:$false }
    $style = if ($d.Size -gt 2TB) { 'GPT' } else { 'MBR' }
    if ((Get-Disk -Number $n).PartitionStyle -eq 'RAW') { Initialize-Disk -Number $n -PartitionStyle $style }
    $new = @{ DiskNumber = $n; UseMaximumSize = $true; AssignDriveLetter = $true }
    if ((Get-Disk -Number $n).PartitionStyle -eq 'MBR') { $new.MbrType = 'IFS' }
    $p = New-Partition @new
    $p | Format-Volume -FileSystem exFAT -NewFileSystemLabel '__LABEL__' -Confirm:$false | Out-Null
    exit 0
} catch {
    exit 22
}
";

    fn powershell() -> Command {
        // By full path, so that a planted powershell.exe elsewhere isn't picked up.
        let root = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into());
        let mut c = command(&format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe"));
        c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command"]);
        c
    }

    pub fn list() -> Result<Vec<Disk>, String> {
        parse(&text(powershell().arg(LIST))?)
    }

    pub fn parse(json: &str) -> Result<Vec<Disk>, String> {
        let json: Value = serde_json::from_str(json.trim()).map_err(|_| "The list of drives couldn't be read.")?;
        Ok(array(&json)
            .iter()
            .map(|d| Disk {
                id: number(&d["number"]).to_string(),
                name: string(&d["name"]),
                size: number(&d["size"]),
                identity: string(&d["id"]),
                read_only: truthy(&d["ro"]),
                volumes: array(&d["volumes"])
                    .iter()
                    .map(|v| {
                        let letter = string(&v["letter"]).chars().next().filter(char::is_ascii_alphabetic);
                        Volume {
                            path: letter.map(|l| PathBuf::from(format!("{l}:\\"))),
                            label: string(&v["label"]),
                            used: number(&v["used"]),
                        }
                    })
                    .collect(),
            })
            .collect())
    }

    pub fn erase_script(number: u32, size: u64, identity_hex: &str) -> Option<String> {
        unhex(identity_hex)?;
        Some(
            ERASE
                .replace("__NUMBER__", &number.to_string())
                .replace("__SIZE__", &size.to_string())
                .replace("__ID__", &identity_hex.to_ascii_lowercase())
                .replace("__LABEL__", VOLUME_LABEL),
        )
    }

    /// Restarts this installer with administrator rights, only for the erasing itself.
    /// Windows asks the user for permission.
    pub fn erase(disk: &Disk) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe = exe.to_string_lossy().replace('\'', "''");
        let id = hex(disk.identity.as_bytes());
        // An empty argument would be dropped on the way, hence the prefix.
        let script = format!(
            "$ErrorActionPreference='Stop'; try {{ $p = Start-Process -FilePath '{exe}' -ArgumentList \
             '--erase-disk','{}','{}','id{id}' -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode }} \
             catch {{ exit 23 }}",
            disk.id, disk.size
        );
        match output(powershell().arg(script))?.status.code() {
            Some(0) => Ok(()),
            Some(CHANGED) => Err("The drive changed while waiting for permission. Nothing was erased.".into()),
            Some(PROTECTED) => Err("The drive is write-protected. Look for a small switch on it.".into()),
            Some(FAILED) => Err("Windows couldn't format the drive. Close any windows showing its files, unplug it, plug it in again and retry. If it keeps failing, the drive may be faulty.".into()),
            _ => Err("Permission to erase the drive wasn't given. Nothing was erased.".into()),
        }
    }

    /// The elevated side: `--erase-disk NUMBER SIZE idHEX`. Returns the exit code.
    pub fn erase_elevated(args: &[String]) -> i32 {
        let script = match args {
            [number, size, id] => number.parse().ok().zip(size.parse().ok()).zip(id.strip_prefix("id")),
            _ => None,
        }
        .and_then(|((number, size), id)| erase_script(number, size, id));
        let Some(script) = script else { return FAILED };
        output(powershell().arg(script)).ok().and_then(|o| o.status.code()).unwrap_or(FAILED)
    }
}

// ---------------------------------------------------------------------------

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod macos {
    use super::*;
    use plist::{Dictionary, Value as Plist};

    pub fn list() -> Result<Vec<Disk>, String> {
        let all = text(command("/usr/sbin/diskutil").args(["list", "-plist", "external", "physical"]))?;
        let mut disks = Vec::new();
        for (id, parts) in parse_list(&all)? {
            let info = |id: &str| text(command("/usr/sbin/diskutil").args(["info", "-plist", id]));
            let volumes = parts.iter().filter_map(|p| parse_volume(&info(p).ok()?)).collect();
            disks.extend(parse_disk(&id, &info(&id)?, volumes));
        }
        Ok(disks)
    }

    fn dictionary(xml: &str) -> Option<Dictionary> {
        Plist::from_reader_xml(xml.as_bytes()).ok()?.into_dictionary()
    }
    fn get_str(d: &Dictionary, key: &str) -> String {
        d.get(key).and_then(Plist::as_string).unwrap_or("").trim().to_owned()
    }
    fn get_num(d: &Dictionary, key: &str) -> u64 {
        d.get(key).and_then(Plist::as_unsigned_integer).unwrap_or(0)
    }
    fn get_bool(d: &Dictionary, key: &str) -> bool {
        d.get(key).and_then(Plist::as_boolean).unwrap_or(false)
    }

    /// Disks, each with the identifiers of its partitions.
    pub fn parse_list(xml: &str) -> Result<Vec<(String, Vec<String>)>, String> {
        let d = dictionary(xml).ok_or("The list of drives couldn't be read.")?;
        let disks = d.get("AllDisksAndPartitions").and_then(Plist::as_array).cloned().unwrap_or_default();
        let id = |p: &Plist| Some(get_str(p.as_dictionary()?, "DeviceIdentifier"));
        Ok(disks
            .iter()
            .filter_map(|disk| {
                let parts = disk.as_dictionary()?.get("Partitions").and_then(Plist::as_array);
                Some((id(disk)?, parts.into_iter().flatten().filter_map(id).collect()))
            })
            .collect())
    }

    pub fn parse_disk(id: &str, xml: &str, volumes: Vec<Volume>) -> Option<Disk> {
        let d = dictionary(xml)?;
        if get_str(&d, "BusProtocol") != "USB" || get_bool(&d, "Internal") || !get_bool(&d, "WholeDisk") {
            return None;
        }
        Some(Disk {
            id: id.into(),
            name: get_str(&d, "MediaName"),
            size: get_num(&d, "TotalSize"),
            identity: get_str(&d, "IORegistryEntryName"),
            read_only: !get_bool(&d, "WritableMedia"),
            volumes,
        })
    }

    pub fn parse_volume(xml: &str) -> Option<Volume> {
        let d = dictionary(xml)?;
        let label = get_str(&d, "VolumeName");
        let mount = get_str(&d, "MountPoint");
        // The hidden EFI partition isn't of interest to anyone.
        if get_str(&d, "Content") == "EFI" {
            return None;
        }
        let used = get_num(&d, "TotalSize").saturating_sub(get_num(&d, "FreeSpace"));
        Some(Volume { path: (!mount.is_empty()).then(|| mount.into()), label, used })
    }

    pub fn erase(disk: &Disk) -> Result<(), String> {
        let scheme = if disk.size > 2_000_000_000_000 { "GPT" } else { "MBR" };
        text(command("/usr/sbin/diskutil").args(["eraseDisk", "ExFAT", VOLUME_LABEL, scheme, &disk.id]))
            .map(|_| ())
            .map_err(|e| format!("macOS couldn't format the drive. {e}"))
    }
}

// ---------------------------------------------------------------------------

#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
pub mod linux {
    use super::*;

    const COLUMNS: &str = "NAME,PATH,SIZE,VENDOR,MODEL,SERIAL,TRAN,RO,TYPE,MOUNTPOINT,LABEL,FSUSED";

    /// Runs as root, with the device and expected size as arguments. `lsblk` is asked
    /// again whether it is a USB disk of the right size with no system mount points.
    const ERASE: &str = r#"
set -eu
dev=$1; size=$2; label=$3
[ "$(lsblk -dnbo TRAN "$dev" | tr -d ' ')" = usb ] || exit 20
[ "$(lsblk -dnbo SIZE "$dev" | tr -d ' ')" = "$size" ] || exit 20
[ "$(lsblk -dno TYPE "$dev" | tr -d ' ')" = disk ] || exit 20
if lsblk -nro MOUNTPOINT "$dev" | grep -qxE '/|/boot.*|/usr|/home|/var|\[SWAP\]'; then exit 20; fi
[ "$(lsblk -dno RO "$dev" | tr -d ' ')" = 0 ] || exit 21
command -v mkfs.exfat >/dev/null || exit 24
lsblk -nrpo NAME,MOUNTPOINT "$dev" | while read -r part mount; do
    [ -z "$mount" ] || umount "$part" || exit 25
done
wipefs -aq "$dev"
if [ "$size" -gt 2000000000000 ]; then
    printf 'label: gpt\ntype=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7\n' | sfdisk -q "$dev"
else
    printf 'label: dos\ntype=7\n' | sfdisk -q "$dev"
fi
udevadm settle || sleep 2
part=$(lsblk -nrpo NAME,TYPE "$dev" | awk '$2 == "part" { print $1; exit }')
[ -n "$part" ] || exit 22
mkfs.exfat -L "$label" "$part" >/dev/null 2>&1 || mkfs.exfat -n "$label" "$part" >/dev/null
udevadm trigger "$part" || true
udevadm settle || sleep 2
"#;

    pub fn list() -> Result<Vec<Disk>, String> {
        parse(&text(command("lsblk").args(["-Jbo", COLUMNS]))?)
    }

    fn mounts(v: &Value, out: &mut Vec<Value>) {
        for child in array(&v["children"]) {
            mounts(&child, out);
            out.push(child);
        }
    }

    pub fn parse(json: &str) -> Result<Vec<Disk>, String> {
        let json: Value = serde_json::from_str(json).map_err(|_| "The list of drives couldn't be read.")?;
        let mut disks = Vec::new();
        for d in array(&json["blockdevices"]) {
            // A drive formatted without partitions is mounted itself.
            let mut parts = vec![d.clone()];
            mounts(&d, &mut parts);
            let system = |p: &Value| {
                let at = string(&p["mountpoint"]);
                matches!(at.as_str(), "/" | "/usr" | "/home" | "/var" | "[SWAP]") || at.starts_with("/boot")
            };
            if string(&d["type"]) != "disk" || string(&d["tran"]) != "usb" || number(&d["size"]) == 0 {
                continue;
            }
            if parts.iter().any(system) {
                continue;
            }
            let volumes =
                parts.iter().filter(|p| !string(&p["label"]).is_empty() || !string(&p["mountpoint"]).is_empty());
            disks.push(Disk {
                id: string(&d["path"]),
                name: format!("{} {}", string(&d["vendor"]), string(&d["model"])).trim().into(),
                size: number(&d["size"]),
                identity: string(&d["serial"]),
                read_only: truthy(&d["ro"]),
                volumes: volumes
                    .map(|p| {
                        let at = string(&p["mountpoint"]);
                        Volume {
                            path: (!at.is_empty()).then(|| at.into()),
                            label: string(&p["label"]),
                            used: number(&p["fsused"]),
                        }
                    })
                    .collect(),
            });
        }
        Ok(disks)
    }

    pub fn erase(disk: &Disk) -> Result<(), String> {
        let size = disk.size.to_string();
        let args = ["sh", "-c", ERASE, "sh", &disk.id, &size, VOLUME_LABEL];
        let out = output(command("pkexec").args(args))
            .map_err(|_| "Erasing needs administrator rights through “pkexec”. Install polkit and try again.")?;
        match out.status.code() {
            Some(0) => {}
            Some(20) => return Err("The drive changed while waiting for permission. Nothing was erased.".into()),
            Some(21) => return Err("The drive is write-protected. Look for a small switch on it.".into()),
            Some(24) => return Err("This computer can't create exFAT drives. Install the package “exfatprogs” and try again. Nothing was erased.".into()),
            Some(25) => return Err("The drive is in use. Close any program showing its files and try again. Nothing was erased.".into()),
            Some(126 | 127) => return Err("Permission to erase the drive wasn't given. Nothing was erased.".into()),
            _ => return Err(format!("Formatting failed. {}", String::from_utf8_lossy(&out.stderr).trim())),
        }
        // Desktops usually mount new volumes by themselves; make sure of it.
        let parts = text(command("lsblk").args(["-nrpo", "NAME,TYPE,MOUNTPOINT", &disk.id]))?;
        for line in parts.lines() {
            if let [name, "part"] = line.split_whitespace().collect::<Vec<_>>()[..] {
                let _ = output(command("udisksctl").args(["mount", "-b", name]));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_list() {
        let json = r#"[{"ro":false,"name":"SanDisk Ultra ","id":"USBSTOR\\DISK&VEN_X","number":3,"size":62008590336,
            "volumes":[{"letter":"E","label":"PHOTOS","used":1234},{"letter":"\u0000","label":"","used":0}]}]"#;
        let disks = windows::parse(json).unwrap();
        assert_eq!(disks.len(), 1);
        assert_eq!((disks[0].id.as_str(), disks[0].name.as_str(), disks[0].used()), ("3", "SanDisk Ultra", 1234));
        assert_eq!(disks[0].volumes[0].path, Some(PathBuf::from("E:\\")));
        assert_eq!(disks[0].volumes[1].path, None);
        assert!(windows::parse("[]").unwrap().is_empty());
        assert!(windows::parse("oops").is_err());
    }

    #[test]
    fn erase_script_cannot_be_injected() {
        let s = windows::erase_script(3, 1000, &ck_core::files::hex(b"USB'; Remove-Item C:\\ #")).unwrap();
        assert!(s.contains("$n = 3\n") && s.contains("$d.Size -ne 1000 ") && !s.contains("Remove-Item"));
        assert!(!s.contains("__"));
        assert!(windows::erase_script(3, 1000, "'; evil").is_none());
        assert!(windows::erase_script(3, 1000, "").is_some(), "some sticks have no identity");
        for bad in [vec![], vec!["1".into()], vec!["x".into(), "1".into(), "id".into()]] {
            assert_ne!(windows::erase_elevated(&bad), 0);
        }
    }

    #[test]
    fn linux_list_offers_only_usb_disks_without_the_system() {
        let json = r#"{"blockdevices":[
          {"name":"sda","path":"/dev/sda","size":500107862016,"vendor":"ATA","model":"WDC","serial":"1","tran":"sata","ro":false,"type":"disk","mountpoint":null,"label":null,
            "children":[{"name":"sda1","path":"/dev/sda1","size":1,"tran":null,"ro":false,"type":"part","mountpoint":"/","label":null,"fsused":"5"}]},
          {"name":"sdb","path":"/dev/sdb","size":"62008590336","vendor":"SanDisk ","model":"Ultra","serial":"AA01","tran":"usb","ro":"0","type":"disk","mountpoint":null,"label":null,
            "children":[{"name":"sdb1","path":"/dev/sdb1","size":1,"tran":null,"ro":false,"type":"part","mountpoint":"/media/me/PHOTOS","label":"PHOTOS","fsused":"77"}]},
          {"name":"sdc","path":"/dev/sdc","size":99,"vendor":"Live","model":"USB system","serial":"2","tran":"usb","ro":false,"type":"disk","mountpoint":null,"label":null,
            "children":[{"name":"sdc1","path":"/dev/sdc1","type":"part","mountpoint":null,
              "children":[{"name":"crypt","path":"/dev/mapper/c","type":"crypt","mountpoint":"/home"}]}]}]}"#;
        let disks = linux::parse(json).unwrap();
        assert_eq!(disks.len(), 1, "{disks:?}");
        assert_eq!((disks[0].id.as_str(), disks[0].name.as_str()), ("/dev/sdb", "SanDisk Ultra"));
        assert_eq!((disks[0].used(), disks[0].read_only, disks[0].size), (77, false, 62008590336));
    }

    #[test]
    fn macos_list() {
        let plist = |body: &str| {
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>{body}</dict></plist>")
        };
        let list = plist(
            "<key>AllDisksAndPartitions</key><array><dict><key>DeviceIdentifier</key><string>disk4</string>\
             <key>Partitions</key><array><dict><key>DeviceIdentifier</key><string>disk4s1</string></dict></array></dict></array>",
        );
        assert_eq!(macos::parse_list(&list).unwrap(), [("disk4".to_owned(), vec!["disk4s1".to_owned()])]);
        let volume = macos::parse_volume(&plist(
            "<key>VolumeName</key><string>PHOTOS</string><key>MountPoint</key><string>/Volumes/PHOTOS</string>\
             <key>TotalSize</key><integer>100</integer><key>FreeSpace</key><integer>40</integer>",
        ))
        .unwrap();
        assert_eq!((volume.used, volume.path.clone()), (60, Some("/Volumes/PHOTOS".into())));
        let disk = |bus: &str, internal: bool| {
            let xml = plist(&format!(
                "<key>BusProtocol</key><string>{bus}</string><key>Internal</key><{internal}/><key>WholeDisk</key><true/>\
                 <key>WritableMedia</key><true/><key>MediaName</key><string>Ultra</string><key>TotalSize</key><integer>100</integer>"
            ));
            macos::parse_disk("disk4", &xml, vec![volume.clone()])
        };
        assert!(disk("USB", false).is_some_and(|d| d.name == "Ultra" && !d.read_only));
        assert!(disk("USB", true).is_none() && disk("PCI-Express", false).is_none());
    }

    /// Runs the real listing on this computer. It must work, and never offer the
    /// system disk.
    #[test]
    #[cfg(windows)]
    fn windows_list_for_real() {
        let system = std::env::var("SystemDrive").unwrap() + "\\";
        for disk in list().unwrap() {
            assert!(disk.volumes.iter().all(|v| v.path != Some(PathBuf::from(&system))), "{disk:?}");
        }
    }
}
