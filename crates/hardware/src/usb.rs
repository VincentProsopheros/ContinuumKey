//! Finding a security key among the USB devices, on Linux and macOS.

use crate::ctap::{SecurityKey, Transport};

const NONE_FOUND: &str = "No security key found. Plug it in and try again.";
const SEVERAL: &str = "More than one security key is plugged in. Leave only the one you want to use.";

pub fn with_key<R>(run: impl FnOnce(&mut SecurityKey<Device>) -> Result<R, String>) -> Result<R, String> {
    let mut found = Device::find()?;
    match (found.pop(), found.is_empty()) {
        (Some(device), true) => run(&mut SecurityKey::open(device)?),
        (Some(_), false) => Err(SEVERAL.into()),
        (None, _) => Err(NONE_FOUND.into()),
    }
}

/// How long to wait for the next report. While waiting for a touch, keys report every
/// tenth of a second, and give up by themselves after about thirty seconds.
const TIMEOUT_MS: i32 = 5_000;

#[cfg(target_os = "linux")]
pub struct Device(std::fs::File);

#[cfg(target_os = "linux")]
impl Device {
    /// Security keys announce themselves with "usage page F1D0" in their descriptor.
    fn find() -> Result<Vec<Self>, String> {
        let mut found = Vec::new();
        for item in std::fs::read_dir("/sys/class/hidraw").into_iter().flatten().flatten() {
            let descriptor = std::fs::read(item.path().join("device/report_descriptor")).unwrap_or_default();
            if !descriptor.windows(3).any(|w| w == [0x06, 0xd0, 0xf1]) {
                continue;
            }
            let path = std::path::Path::new("/dev").join(item.file_name());
            match std::fs::File::options().read(true).write(true).open(&path) {
                Ok(file) => found.push(Self(file)),
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    return Err("This system doesn't let you use the security key. Use your key card instead, or \
                                install the package “libfido2-udev” or “libu2f-udev” and plug the key in again."
                        .into());
                }
                Err(_) => {}
            }
        }
        Ok(found)
    }
}

#[cfg(target_os = "linux")]
impl Transport for Device {
    fn send(&mut self, report: &[u8; 64]) -> Result<(), String> {
        use std::io::Write;
        // The first byte is the report number, always zero for security keys.
        let mut numbered = [0u8; 65];
        numbered[1..].copy_from_slice(report);
        self.0.write_all(&numbered).map_err(|_| "The security key was unplugged.".into())
    }

    fn receive(&mut self) -> Result<[u8; 64], String> {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        let mut wait = libc::pollfd { fd: self.0.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd, and the descriptor stays open during the call.
        if unsafe { libc::poll(&mut wait, 1, TIMEOUT_MS) } <= 0 {
            return Err("The security key doesn't respond. Unplug it, plug it in again and retry.".into());
        }
        let mut report = [0u8; 64];
        self.0.read_exact(&mut report).map_err(|_| "The security key was unplugged.")?;
        Ok(report)
    }
}

#[cfg(not(target_os = "linux"))]
pub struct Device(hidapi::HidDevice);

#[cfg(not(target_os = "linux"))]
impl Device {
    fn find() -> Result<Vec<Self>, String> {
        let api = hidapi::HidApi::new().map_err(|e| e.to_string())?;
        let keys = api.device_list().filter(|d| d.usage_page() == 0xf1d0 && d.usage() == 1);
        Ok(keys.filter_map(|d| d.open_device(&api).ok()).map(Self).collect())
    }
}

#[cfg(not(target_os = "linux"))]
impl Transport for Device {
    fn send(&mut self, report: &[u8; 64]) -> Result<(), String> {
        let mut numbered = [0u8; 65];
        numbered[1..].copy_from_slice(report);
        self.0.write(&numbered).map(|_| ()).map_err(|_| "The security key was unplugged.".into())
    }

    fn receive(&mut self) -> Result<[u8; 64], String> {
        let mut report = [0u8; 64];
        match self.0.read_timeout(&mut report, TIMEOUT_MS) {
            Ok(0) => Err("The security key doesn't respond. Unplug it, plug it in again and retry.".into()),
            Ok(_) => Ok(report),
            Err(_) => Err("The security key was unplugged.".into()),
        }
    }
}
