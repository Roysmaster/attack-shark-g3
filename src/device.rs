//! Safe transactions on top of the raw hidraw node.
//!
//! Rules enforced here (learned from community reverse-engineering):
//! * reads are armed with the `0xa0` selector, one at a time, never back to back;
//! * profile-scoped reads/writes always target the *current* profile, because a
//!   targeted read makes the firmware load that profile as its working image;
//! * every write is built from a fresh, checksum-validated readback;
//! * writes are spaced out so the firmware can persist them;
//! * a full backup of the profile is saved before the first write of a session.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};

use crate::hidraw::{DeviceInfo, HidRaw, discover};
use crate::protocol::{
    Buttons, Dpi, InputEvent, Polling, Preferences, ProfileMeta, Section, decode_input, hex,
    parse_hex, read_selector, readiness,
};

const READ_ATTEMPTS: usize = 4;

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// Wait after arming a selector before polling the mailbox.
    pub arm_delay: Duration,
    /// How long to poll the readiness mailbox.
    pub ready_timeout: Duration,
    pub poll_interval: Duration,
    /// Pause after every configuration write.
    pub write_gap: Duration,
    /// Quiet period before a verification readback after writes.
    pub verify_quiet: Duration,
}

impl Timing {
    pub fn for_product(product: u16) -> Self {
        if product == 0xfa60 {
            // 2.4 GHz receiver: RF round trips are slow.
            Self {
                arm_delay: Duration::from_millis(500),
                ready_timeout: Duration::from_secs(2),
                poll_interval: Duration::from_millis(5),
                write_gap: Duration::from_millis(600),
                verify_quiet: Duration::from_secs(5),
            }
        } else {
            Self {
                arm_delay: Duration::from_millis(5),
                ready_timeout: Duration::from_millis(250),
                poll_interval: Duration::from_millis(1),
                write_gap: Duration::from_millis(500),
                verify_quiet: Duration::from_millis(500),
            }
        }
    }
}

/// Everything readable for one profile.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub meta: ProfileMeta,
    pub dpi: Dpi,
    pub prefs: Preferences,
    pub buttons: Buttons,
    pub polling: Polling,
}

pub struct Mouse {
    hid: HidRaw,
    pub info: DeviceInfo,
    pub timing: Timing,
    pub dry_run: bool,
    pub verbose: bool,
    pub expected_profile: Option<u8>,
    backed_up: bool,
}

impl Mouse {
    /// Opens the given node, or auto-detects the single configuration node.
    pub fn open(node: Option<PathBuf>) -> Result<Self> {
        Self::open_with(node, HidRaw::open)
    }

    /// Opens the input report stream with read-only access.
    pub fn open_events(node: Option<PathBuf>) -> Result<Self> {
        Self::open_with(node, HidRaw::open_events)
    }

    fn open_with(
        node: Option<PathBuf>,
        open: impl FnOnce(&Path) -> Result<HidRaw>,
    ) -> Result<Self> {
        let devices = discover()?;
        let info = match node {
            Some(path) => devices
                .into_iter()
                .find(|d| d.node == path)
                .with_context(|| {
                    format!(
                        "{} is not an Attack Shark configuration interface",
                        path.display()
                    )
                })?,
            None => match devices.len() {
                0 => bail!(
                    "no Attack Shark mouse/receiver found (VID 1d57). \
                     Plug in the receiver or cable and turn the mouse on"
                ),
                1 => devices.into_iter().next().unwrap(),
                _ => {
                    let list: Vec<_> = devices
                        .iter()
                        .map(|d| d.node.display().to_string())
                        .collect();
                    bail!(
                        "several devices found ({}); pick one with --device",
                        list.join(", ")
                    )
                }
            },
        };
        let hid = open(&info.node)?;
        Ok(Self {
            hid,
            timing: Timing::for_product(info.product),
            info,
            dry_run: false,
            verbose: false,
            expected_profile: None,
            backed_up: false,
        })
    }

    fn log(&self, msg: impl AsRef<str>) {
        if self.verbose {
            eprintln!("[g3] {}", msg.as_ref());
        }
    }

    pub fn lock_config(&self) -> Result<()> {
        self.hid.lock_config()
    }

    /// One armed read with validation and bounded retries.
    pub fn read_raw<T>(
        &mut self,
        section: Section,
        profile: u8,
        decode: impl Fn(&[u8]) -> Result<T>,
    ) -> Result<T> {
        let mut last_err = None;
        for attempt in 1..=READ_ATTEMPTS {
            match self.read_attempt(section, profile, &decode) {
                Ok(value) => return Ok(value),
                Err(err) => {
                    self.log(format!(
                        "read {} attempt {attempt} failed: {err:#}",
                        section.name()
                    ));
                    last_err = Some(err);
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
        Err(last_err.unwrap()).with_context(|| {
            format!(
                "could not read {} after {READ_ATTEMPTS} attempts \
                 (is the mouse asleep? move it and try again)",
                section.name()
            )
        })
    }

    fn read_attempt<T>(
        &mut self,
        section: Section,
        profile: u8,
        decode: &impl Fn(&[u8]) -> Result<T>,
    ) -> Result<T> {
        let selector = read_selector(section, profile);
        self.log(format!("arm  {}", hex(&selector)));
        self.hid.set_feature(&selector)?;
        thread::sleep(self.timing.arm_delay);
        let start = Instant::now();
        loop {
            let status = self.hid.get_feature(0xa0, 8)?;
            if readiness(&status)? {
                break;
            }
            ensure!(
                start.elapsed() < self.timing.ready_timeout,
                "mailbox never became ready"
            );
            thread::sleep(self.timing.poll_interval);
        }
        let packet = self
            .hid
            .get_feature(section.report_id(), usize::from(section.length()))?;
        self.log(format!("read {}", hex(&packet)));
        decode(&packet)
    }

    pub fn read_meta(&mut self) -> Result<ProfileMeta> {
        self.read_raw(Section::ProfileMeta, 1, ProfileMeta::decode)
    }

    pub fn active_meta(&mut self) -> Result<ProfileMeta> {
        let meta = self.read_meta()?;
        if let Some(profile) = self.expected_profile {
            Self::check_target(meta.current, profile)
                .context("active profile changed; refresh before applying settings")?;
        }
        Ok(meta)
    }

    pub fn read_version(&mut self) -> Result<Vec<u8>> {
        self.read_raw(Section::Version, 1, |p| {
            ensure!(p.first() == Some(&0x0b), "not a version report");
            Ok(p.to_vec())
        })
    }

    fn check_target(packet_profile: u8, profile: u8) -> Result<()> {
        ensure!(
            packet_profile == profile,
            "readback is for profile {packet_profile}, expected {profile}"
        );
        Ok(())
    }

    pub fn read_dpi(&mut self, profile: u8) -> Result<Dpi> {
        self.read_raw(Section::Dpi, profile, |p| {
            let d = Dpi::decode(p)?;
            Self::check_target(d.profile(), profile)?;
            Ok(d)
        })
    }

    pub fn read_prefs(&mut self, profile: u8) -> Result<Preferences> {
        self.read_raw(Section::Preferences, profile, |p| {
            let d = Preferences::decode(p)?;
            Self::check_target(d.bytes[2], profile)?;
            Ok(d)
        })
    }

    pub fn read_buttons(&mut self, profile: u8) -> Result<Buttons> {
        self.read_raw(Section::Buttons, profile, |p| {
            let d = Buttons::decode(p)?;
            Self::check_target(d.profile(), profile)?;
            Ok(d)
        })
    }

    pub fn read_polling(&mut self, profile: u8) -> Result<Polling> {
        self.read_raw(Section::Polling, profile, Polling::decode)
    }

    /// Reads the complete current profile.
    pub fn snapshot(&mut self) -> Result<Snapshot> {
        let meta = self.active_meta()?;
        let p = meta.current;
        let dpi = self.read_dpi(p)?;
        let prefs = self.read_prefs(p)?;
        let buttons = self.read_buttons(p)?;
        let polling = self.read_polling(p)?;
        Ok(Snapshot {
            meta,
            dpi,
            prefs,
            buttons,
            polling,
        })
    }

    /// Sends one configuration report (or prints it in dry-run mode).
    pub fn write(&mut self, what: &str, report: &[u8]) -> Result<()> {
        if self.dry_run {
            println!("[dry-run] {what}: {}", hex(report));
            return Ok(());
        }
        self.log(format!("write {what}: {}", hex(report)));
        self.hid.set_feature(report)?;
        thread::sleep(self.timing.write_gap);
        Ok(())
    }

    /// Saves a backup of the current profile once per command before writing.
    pub fn ensure_backup(&mut self, snap: &Snapshot) -> Result<()> {
        if self.backed_up || self.dry_run {
            return Ok(());
        }
        let path = save_backup(snap)?;
        eprintln!(
            "backup of profile {} saved to {}",
            snap.meta.current,
            path.display()
        );
        self.backed_up = true;
        Ok(())
    }

    /// Waits for the quiet period, then re-reads to confirm the live state.
    pub fn verify<T: PartialEq>(
        &mut self,
        what: &str,
        expected: &T,
        read: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<()> {
        if self.dry_run {
            return Ok(());
        }
        thread::sleep(self.timing.verify_quiet);
        let actual = read(self)?;
        ensure!(
            &actual == expected,
            "{what}: readback does not match what was written"
        );
        eprintln!("verified {what}");
        Ok(())
    }

    /// Reads input reports and returns decoded `0x03` events until `timeout`.
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<InputEvent>> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            match self.hid.read_input(remaining)? {
                None => return Ok(None),
                Some(report) => {
                    if let Some(ev) = decode_input(&report) {
                        return Ok(Some(ev));
                    }
                }
            }
        }
    }
}

pub fn backup_dir() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .context("neither XDG_DATA_HOME nor HOME is set")?;
    Ok(base.join("attack-shark-g3/backups"))
}

pub fn format_backup(snap: &Snapshot) -> String {
    format!(
        "# Attack Shark G3 profile backup (raw readback reports)\n\
         profile {}\n04 {}\n05 {}\n06 {}\n08 {}\n",
        snap.meta.current,
        hex(&snap.dpi.bytes),
        hex(&snap.prefs.bytes),
        hex(&snap.polling.encode()),
        hex(&snap.buttons.bytes),
    )
}

pub fn save_backup(snap: &Snapshot) -> Result<PathBuf> {
    let dir = backup_dir()?;
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let contents = format_backup(snap);
    for serial in 0.. {
        let path = dir.join(format!(
            "profile{}-{stamp}-{serial}.g3backup",
            snap.meta.current
        ));
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err).with_context(|| format!("creating {}", path.display())),
        };
        if let Err(err) = file
            .write_all(contents.as_bytes())
            .and_then(|()| file.sync_all())
        {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(err).with_context(|| format!("saving {}", path.display()));
        }
        return Ok(path);
    }
    unreachable!()
}

/// A parsed, fully validated backup file.
pub struct Backup {
    pub profile: u8,
    pub dpi: Dpi,
    pub prefs: Preferences,
    pub polling: Polling,
    pub buttons: Buttons,
}

pub fn parse_backup(text: &str) -> Result<Backup> {
    let mut profile = None;
    let (mut dpi, mut prefs, mut polling, mut buttons) = (None, None, None, None);
    for line in text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let (key, rest) = line.split_once(' ').context("malformed backup line")?;
        match key {
            "profile" => profile = Some(rest.trim().parse::<u8>()?),
            "04" => dpi = Some(Dpi::decode(&parse_hex(rest)?)?),
            "05" => prefs = Some(Preferences::decode(&parse_hex(rest)?)?),
            "06" => polling = Some(Polling::decode(&parse_hex(rest)?)?),
            "08" => buttons = Some(Buttons::decode(&parse_hex(rest)?)?),
            other => bail!("unknown backup section {other:?}"),
        }
    }
    let backup = Backup {
        profile: profile.context("backup has no profile line")?,
        dpi: dpi.context("backup has no DPI section")?,
        prefs: prefs.context("backup has no preferences section")?,
        polling: polling.context("backup has no polling section")?,
        buttons: buttons.context("backup has no button section")?,
    };
    ensure!(
        backup.dpi.profile() == backup.profile
            && backup.prefs.bytes[2] == backup.profile
            && backup.buttons.profile() == backup.profile,
        "backup sections disagree about the profile number"
    );
    Ok(backup)
}
