//! Thin, dependency-free access to Linux `/dev/hidraw*` nodes.
//!
//! The kernel's generic HID driver already handles pointer movement and
//! buttons. Configuration happens through vendor feature reports on the
//! mouse's (or receiver's) interface 2, which we reach through hidraw ioctls.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

/// Vendor ID used by Attack Shark receivers and wired mice.
pub const VENDOR_ID: u16 = 0x1d57;

/// Known product IDs (receiver 0xfa60 is shared by many Attack Shark models).
pub const KNOWN_PRODUCTS: &[(u16, &str)] = &[
    (0xfa60, "2.4G receiver"),
    (0xfa61, "wired (X3 family)"),
    (0xfa55, "wired (X11 family)"),
];

/// A hidraw node that exposes the vendor configuration collection.
#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub node: PathBuf,
    pub vendor: u16,
    pub product: u16,
    pub name: String,
}

impl DeviceInfo {
    pub fn product_label(&self) -> &'static str {
        KNOWN_PRODUCTS
            .iter()
            .find(|(pid, _)| *pid == self.product)
            .map_or("unknown Attack Shark device", |(_, label)| label)
    }
}

/// Finds every hidraw node that looks like an Attack Shark configuration
/// interface: VID 0x1d57 and a report descriptor declaring feature reports
/// 0x04 (DPI) and 0xa0 (read selector).
pub fn discover() -> Result<Vec<DeviceInfo>> {
    let mut found = Vec::new();
    let entries = match fs::read_dir("/sys/class/hidraw") {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(found),
        Err(err) => return Err(err).context("reading /sys/class/hidraw"),
    };
    for entry in entries.flatten() {
        let sys = entry.path();
        let Ok(uevent) = fs::read_to_string(sys.join("device/uevent")) else {
            continue;
        };
        let Some((vendor, product)) = parse_hid_id(&uevent) else {
            continue;
        };
        if vendor != VENDOR_ID {
            continue;
        }
        let Ok(descriptor) = fs::read(sys.join("device/report_descriptor")) else {
            continue;
        };
        if !declares_config_features(&descriptor) {
            continue;
        }
        let name = uevent
            .lines()
            .find_map(|line| line.strip_prefix("HID_NAME="))
            .unwrap_or("?")
            .to_owned();
        found.push(DeviceInfo {
            node: Path::new("/dev").join(entry.file_name()),
            vendor,
            product,
            name,
        });
    }
    found.sort_by(|a, b| a.node.cmp(&b.node));
    Ok(found)
}

fn parse_hid_id(uevent: &str) -> Option<(u16, u16)> {
    // HID_ID=0003:00001D57:0000FA60
    let id = uevent.lines().find_map(|l| l.strip_prefix("HID_ID="))?;
    let mut parts = id.split(':');
    let _bus = parts.next()?;
    let vendor = u32::from_str_radix(parts.next()?, 16).ok()?;
    let product = u32::from_str_radix(parts.next()?, 16).ok()?;
    Some((u16::try_from(vendor).ok()?, u16::try_from(product).ok()?))
}

/// Finds the configuration report IDs on Feature items, tracking HID global scope.
fn declares_config_features(descriptor: &[u8]) -> bool {
    let mut i = 0;
    let mut id = 0;
    let mut stack = Vec::new();
    let (mut dpi, mut selector) = (false, false);
    while i < descriptor.len() {
        let prefix = descriptor[i];
        if prefix == 0xfe {
            // Long item: 0xfe, size, tag, data...
            let size = descriptor.get(i + 1).copied().unwrap_or(0) as usize;
            i += 3 + size;
            continue;
        }
        let size = match prefix & 0x03 {
            3 => 4,
            n => n as usize,
        };
        let Some(data) = descriptor.get(i + 1..i + 1 + size) else {
            return false;
        };
        match prefix & 0xfc {
            0x84 if data.len() == 1 => id = data[0],
            0xa4 => stack.push(id),
            0xb4 => id = stack.pop().unwrap_or(0),
            0xb0 => {
                dpi |= id == 0x04;
                selector |= id == 0xa0;
            }
            _ => {}
        }
        i += 1 + size;
    }
    dpi && selector
}

// ioctl request numbers from <linux/hidraw.h>.
const fn ioc(dir: u64, ty: u64, nr: u64, size: u64) -> u64 {
    (dir << 30) | (size << 16) | (ty << 8) | nr
}
const IOC_READ_WRITE: u64 = 3;
fn hidioc_sfeature(len: usize) -> u64 {
    ioc(IOC_READ_WRITE, b'H' as u64, 0x06, len as u64)
}
fn hidioc_gfeature(len: usize) -> u64 {
    ioc(IOC_READ_WRITE, b'H' as u64, 0x07, len as u64)
}

/// An open hidraw node.
pub struct HidRaw {
    file: File,
    path: PathBuf,
}

impl HidRaw {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_access(path, true)
    }

    pub(crate) fn open_events(path: &Path) -> Result<Self> {
        Self::open_with_access(path, false)
    }

    fn open_with_access(path: &Path, write: bool) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(write)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .map_err(|err| {
                if err.kind() == io::ErrorKind::PermissionDenied {
                    anyhow::anyhow!(
                        "permission denied opening {}: install the udev rule \
                         (see README, udev/70-attack-shark-g3.rules) or run as root",
                        path.display()
                    )
                } else {
                    anyhow::Error::new(err).context(format!("opening {}", path.display()))
                }
            })?;
        Ok(Self {
            file,
            path: path.to_owned(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn lock_config(&self) -> Result<()> {
        // SAFETY: the file owns this descriptor for the lifetime of the lock.
        let rc = unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::WouldBlock {
                bail!(
                    "another configuration command is using {}; try again shortly",
                    self.path.display()
                );
            }
            return Err(err).context("locking the configuration interface");
        }
        Ok(())
    }

    /// Sends a feature report. `data[0]` must be the report ID.
    pub fn set_feature(&self, data: &[u8]) -> Result<()> {
        ensure!(
            (1..=0x3fff).contains(&data.len()),
            "invalid HID feature report length"
        );
        let mut buf = data.to_vec();
        // SAFETY: buf is a valid, writable buffer of the length encoded in the request.
        let rc = unsafe {
            libc::ioctl(
                self.file.as_raw_fd(),
                hidioc_sfeature(buf.len()) as _,
                buf.as_mut_ptr(),
            )
        };
        if rc < 0 {
            return Err(io::Error::last_os_error()).with_context(|| {
                format!("SET_FEATURE 0x{:02x} on {}", data[0], self.path.display())
            });
        }
        Ok(())
    }

    /// Reads a feature report into a buffer of `len` bytes (including the ID).
    pub fn get_feature(&self, report_id: u8, len: usize) -> Result<Vec<u8>> {
        ensure!(
            (1..=0x3fff).contains(&len),
            "invalid HID feature report length"
        );
        let mut buf = vec![0_u8; len];
        buf[0] = report_id;
        // SAFETY: buf is a valid, writable buffer of the length encoded in the request.
        let rc = unsafe {
            libc::ioctl(
                self.file.as_raw_fd(),
                hidioc_gfeature(buf.len()) as _,
                buf.as_mut_ptr(),
            )
        };
        if rc < 0 {
            return Err(io::Error::last_os_error()).with_context(|| {
                format!("GET_FEATURE 0x{report_id:02x} on {}", self.path.display())
            });
        }
        buf.truncate(rc as usize);
        Ok(buf)
    }

    /// Waits up to `timeout` for the next input report on this interface.
    pub fn read_input(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let mut pfd = libc::pollfd {
                fd: self.file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ms = remaining.as_millis().min(i32::MAX as u128) as i32;
            // SAFETY: pfd is a single valid pollfd.
            let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err).context("poll on hidraw");
            }
            if rc == 0 {
                return Ok(None);
            }
            if pfd.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
                bail!("device {} disconnected", self.path.display());
            }
            let mut buf = [0_u8; 64];
            match self.file.read(&mut buf) {
                Ok(n) => return Ok(Some(buf[..n].to_vec())),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    if remaining.is_zero() {
                        return Ok(None);
                    }
                }
                Err(err) => return Err(err).context("reading hidraw input report"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Report descriptor captured from a real G3 receiver (interface 2).
    const G3_IF2: &str = "05010980a101850105011981298315002501950375018106950175058101c0050c0901a1018502150026800319002a8003751095018100c0050a0900a101850319a029a015002500750895048102c0050b0900a1018504190129019537b102850519022902950eb1028506190329039508b1028507190429049507b102850819052905953ab102850919062906953fb102850a190729079507b102850b190829089507b102850c190929099509b1028510190a290a9507b10285a0190b290b9507b1028522190c290c953fb102c0";

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn finds_config_reports_in_real_descriptor() {
        let d = hex(G3_IF2);
        assert!(declares_config_features(&d));
        assert!(!declares_config_features(&[
            0x85, 0x04, 0x81, 0x02, 0x85, 0xa0, 0x81, 0x02
        ]));
    }

    #[test]
    fn parses_hid_id() {
        let ue = "DRIVER=hid-generic\nHID_ID=0003:00001D57:0000FA60\nHID_NAME=x\n";
        assert_eq!(parse_hid_id(ue), Some((0x1d57, 0xfa60)));
    }

    #[test]
    fn ioctl_numbers_match_kernel() {
        // HIDIOCSFEATURE(1) / HIDIOCGFEATURE(1) as computed by the C macros.
        assert_eq!(hidioc_sfeature(1), 0xc001_4806);
        assert_eq!(hidioc_gfeature(1), 0xc001_4807);
    }
}
