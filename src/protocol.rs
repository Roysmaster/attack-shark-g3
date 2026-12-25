//! Packet codecs for the Attack Shark "X3/M600 dialect" used by the 1d57:fa60
//! receiver family (G3, X3, X6, R1 ...).
//!
//! Every report is validated (ID, declared length, checksum/complement)
//! before it is trusted, and writes are built from a validated readback so
//! bytes whose meaning is unknown are preserved verbatim.
//!
//! Protocol sources: community reverse-engineering of the shared Attack Shark
//! receiver protocol (see README "Credits").

use anyhow::{Result, bail, ensure};

pub const MAX_PROFILES: u8 = 5;
pub const MAX_DPI_STAGES: usize = 8;
pub const DPI_MIN: u32 = 50;
pub const DPI_MAX: u32 = 26_000;

pub fn sum16(bytes: &[u8]) -> u16 {
    bytes
        .iter()
        .fold(0_u16, |acc, b| acc.wrapping_add(u16::from(*b)))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse_hex(text: &str) -> Result<Vec<u8>> {
    let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    ensure!(
        clean.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid hex digit"
    );
    ensure!(clean.len().is_multiple_of(2), "odd number of hex digits");
    (0..clean.len())
        .step_by(2)
        .map(|i| Ok(u8::from_str_radix(&clean[i..i + 2], 16)?))
        .collect()
}

// ---------------------------------------------------------------------------
// Sections and the 0xa0 read selector
// ---------------------------------------------------------------------------

/// A readable configuration section.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Section {
    Version,
    ProfileMeta,
    Polling,
    Dpi,
    Preferences,
    Buttons,
}

impl Section {
    pub const fn report_id(self) -> u8 {
        match self {
            Self::Version => 0x0b,
            Self::ProfileMeta => 0x0c,
            Self::Polling => 0x06,
            Self::Dpi => 0x04,
            Self::Preferences => 0x05,
            Self::Buttons => 0x08,
        }
    }

    /// Canonical declared length; also the HID length of the readback.
    pub const fn length(self) -> u8 {
        match self {
            Self::Version => 0x08,
            Self::ProfileMeta => 0x0a,
            Self::Polling => 0x09,
            Self::Dpi => 0x38,
            Self::Preferences => 0x0f,
            Self::Buttons => 0x3b,
        }
    }

    /// Whether selector byte 4 names a target profile (which the firmware
    /// loads as its working profile!).
    pub const fn is_profile_targeted(self) -> bool {
        matches!(
            self,
            Self::Polling | Self::Dpi | Self::Preferences | Self::Buttons
        )
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Version => "version",
            Self::ProfileMeta => "profile-metadata",
            Self::Polling => "polling-rate",
            Self::Dpi => "dpi",
            Self::Preferences => "preferences",
            Self::Buttons => "buttons",
        }
    }
}

/// Eight-byte selector that arms one read: `a0 RR LL 00 PP 00 00 00`.
pub fn read_selector(section: Section, profile: u8) -> [u8; 8] {
    let param = if section.is_profile_targeted() {
        profile
    } else {
        0x01
    };
    [
        0xa0,
        section.report_id(),
        section.length(),
        0,
        param,
        0,
        0,
        0,
    ]
}

/// Readiness mailbox: `a0 01 ...` ready, `a0 00 ...` not yet.
pub fn readiness(status: &[u8]) -> Result<bool> {
    ensure!(
        status.len() >= 2 && status[0] == 0xa0,
        "bad 0xa0 status {}",
        hex(status)
    );
    match status[1] {
        0 => Ok(false),
        1 => Ok(true),
        v => bail!("unexpected readiness value 0x{v:02x}"),
    }
}

fn check_header(packet: &[u8], id: u8, declared: &[u8], min_len: usize) -> Result<()> {
    ensure!(
        packet.len() >= min_len,
        "report 0x{id:02x}: {} bytes, need {min_len}",
        packet.len()
    );
    ensure!(
        packet[0] == id,
        "expected report 0x{id:02x}, got 0x{:02x}",
        packet[0]
    );
    ensure!(
        declared.contains(&packet[1]),
        "report 0x{id:02x}: unexpected declared length 0x{:02x}",
        packet[1]
    );
    Ok(())
}

fn check_profile(profile: u8) -> Result<()> {
    ensure!(
        (1..=MAX_PROFILES).contains(&profile),
        "profile {profile} out of range 1..={MAX_PROFILES}"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 0x0c profile metadata
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProfileMeta {
    pub current: u8,
    pub maximum: u8,
}

impl ProfileMeta {
    /// Readback: `0c 0a|0c 01 PP ~PP AA ~AA 00 00 00`.
    pub fn decode(packet: &[u8]) -> Result<Self> {
        check_header(packet, 0x0c, &[0x0a, 0x0c], 7)?;
        let (pp, npp, aa, naa) = (packet[3], packet[4], packet[5], packet[6]);
        ensure!(
            pp ^ npp == 0xff && aa ^ naa == 0xff,
            "profile metadata complements invalid"
        );
        check_profile(pp)?;
        check_profile(aa)?;
        ensure!(pp <= aa, "current profile {pp} > maximum {aa}");
        Ok(Self {
            current: pp,
            maximum: aa,
        })
    }

    /// Write: `0c 0a PP ~PP AA ~AA 00 00 00 00`.
    pub fn encode(self) -> Result<Vec<u8>> {
        check_profile(self.current)?;
        check_profile(self.maximum)?;
        ensure!(
            self.current <= self.maximum,
            "profile {} > maximum {}",
            self.current,
            self.maximum
        );
        let mut out = vec![0_u8; 10];
        out[..6].copy_from_slice(&[
            0x0c,
            0x0a,
            self.current,
            !self.current,
            self.maximum,
            !self.maximum,
        ]);
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// 0x06 polling rate
// ---------------------------------------------------------------------------

pub const POLLING_RATES: &[u32] = &[125, 250, 500, 1000];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Polling {
    pub profile: u8,
    pub code: u8,
}

impl Polling {
    pub fn decode(packet: &[u8]) -> Result<Self> {
        check_header(packet, 0x06, &[0x09, 0x0b], 5)?;
        ensure!(
            packet[3] ^ packet[4] == 0xff,
            "polling-rate complement invalid"
        );
        Ok(Self {
            profile: packet[2],
            code: packet[3],
        })
    }

    pub fn from_hz(profile: u8, hz: u32) -> Result<Self> {
        check_profile(profile)?;
        ensure!(
            POLLING_RATES.contains(&hz),
            "supported polling rates: {POLLING_RATES:?}"
        );
        Ok(Self {
            profile,
            code: (1000 / hz) as u8,
        })
    }

    pub fn hz(self) -> Option<u32> {
        (self.code != 0 && 1000 % u32::from(self.code) == 0).then(|| 1000 / u32::from(self.code))
    }

    pub fn encode(self) -> Vec<u8> {
        vec![0x06, 0x09, self.profile, self.code, !self.code, 0, 0, 0, 0]
    }
}

// ---------------------------------------------------------------------------
// 0x04 DPI + sensor
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Dpi {
    pub bytes: [u8; 56],
}

impl Dpi {
    pub fn decode(packet: &[u8]) -> Result<Self> {
        check_header(packet, 0x04, &[0x38, 0x3a], 52)?;
        let stored = u16::from_be_bytes([packet[50], packet[51]]);
        let computed = sum16(&packet[3..=49]);
        ensure!(
            stored == computed,
            "DPI report checksum mismatch (stored {stored:04x}, computed {computed:04x}); \
             this mouse may use a different protocol dialect"
        );
        let mut bytes = [0_u8; 56];
        bytes[..packet.len().min(56)].copy_from_slice(&packet[..packet.len().min(56)]);
        Ok(Self { bytes })
    }

    pub fn profile(&self) -> u8 {
        self.bytes[2]
    }
    pub fn lod_mm(&self) -> u16 {
        u16::from(self.bytes[3]) + 1
    }
    pub fn set_lod_mm(&mut self, mm: u8) -> Result<()> {
        ensure!(mm == 1 || mm == 2, "lift-off distance must be 1 or 2 mm");
        self.bytes[3] = mm - 1;
        Ok(())
    }
    pub fn ripple(&self) -> bool {
        self.bytes[4] != 0
    }
    pub fn set_ripple(&mut self, on: bool) {
        self.bytes[4] = u8::from(on);
    }
    pub fn angle_snap(&self) -> bool {
        self.bytes[6] != 0
    }
    pub fn set_angle_snap(&mut self, on: bool) {
        self.bytes[6] = u8::from(on);
    }
    pub fn motion_sync(&self) -> bool {
        self.bytes[7] != 0
    }
    pub fn set_motion_sync(&mut self, on: bool) {
        self.bytes[7] = u8::from(on);
    }

    pub fn stage_mask(&self) -> u8 {
        self.bytes[5]
    }

    /// Number of enabled stages (mask is `(1 << n) - 1`).
    pub fn stage_count(&self) -> usize {
        self.bytes[5].trailing_ones() as usize
    }

    pub fn stage_dpi(&self, index: usize) -> u32 {
        let raw = u32::from(self.bytes[8 + index]) | (u32::from(self.bytes[16 + index]) << 8);
        (raw + 1) * 50
    }

    pub fn stages(&self) -> Vec<u32> {
        (0..self.stage_count().min(MAX_DPI_STAGES))
            .map(|i| self.stage_dpi(i))
            .collect()
    }

    pub fn set_stages(&mut self, dpis: &[u32]) -> Result<()> {
        ensure!(
            (1..=MAX_DPI_STAGES).contains(&dpis.len()),
            "between 1 and {MAX_DPI_STAGES} DPI stages are supported"
        );
        for &dpi in dpis {
            ensure!(
                (DPI_MIN..=DPI_MAX).contains(&dpi) && dpi % 50 == 0,
                "DPI {dpi} invalid: must be a multiple of 50 in {DPI_MIN}..={DPI_MAX}"
            );
        }
        for (i, dpi) in dpis.iter().enumerate() {
            let raw = dpi / 50 - 1;
            self.bytes[8 + i] = (raw & 0xff) as u8;
            self.bytes[16 + i] = (raw >> 8) as u8;
        }
        self.bytes[5] = if dpis.len() == 8 {
            0xff
        } else {
            (1_u8 << dpis.len()) - 1
        };
        if self.active_stage() == 0 || usize::from(self.active_stage()) > dpis.len() {
            self.bytes[24] = 1;
        }
        Ok(())
    }

    /// One-based active stage.
    pub fn active_stage(&self) -> u8 {
        self.bytes[24]
    }

    pub fn set_active_stage(&mut self, stage: u8) -> Result<()> {
        ensure!(
            stage >= 1 && usize::from(stage) <= self.stage_count(),
            "stage {stage} is not enabled (1..={})",
            self.stage_count()
        );
        self.bytes[24] = stage;
        Ok(())
    }

    /// Per-stage indicator colour (host-defined; may be ignored by firmware).
    pub fn stage_color(&self, index: usize) -> [u8; 3] {
        let o = 25 + index * 3;
        [self.bytes[o], self.bytes[o + 1], self.bytes[o + 2]]
    }

    pub fn set_stage_color(&mut self, index: usize, rgb: [u8; 3]) -> Result<()> {
        ensure!(index < MAX_DPI_STAGES, "stage index out of range");
        let o = 25 + index * 3;
        self.bytes[o..o + 3].copy_from_slice(&rgb);
        Ok(())
    }

    /// 52-byte compact write with canonical declared length and fresh checksum.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.bytes[..52].to_vec();
        out[1] = 0x38;
        let sum = sum16(&out[3..=49]);
        out[50..52].copy_from_slice(&sum.to_be_bytes());
        out
    }
}

// ---------------------------------------------------------------------------
// 0x05 preferences: lighting, sleep, debounce
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LightMode {
    Off,
    Static,
    Breathing,
    Neon,
    ColorBreathing,
    StaticDpi,
    BreathingDpi,
}

impl LightMode {
    pub const ALL: [Self; 7] = [
        Self::Off,
        Self::Static,
        Self::Breathing,
        Self::Neon,
        Self::ColorBreathing,
        Self::StaticDpi,
        Self::BreathingDpi,
    ];

    pub const fn raw(self) -> u8 {
        match self {
            Self::Off => 0x00,
            Self::Static => 0x10,
            Self::Breathing => 0x20,
            Self::Neon => 0x30,
            Self::ColorBreathing => 0x40,
            Self::StaticDpi => 0x50,
            Self::BreathingDpi => 0x60,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Static => "static",
            Self::Breathing => "breathing",
            Self::Neon => "neon",
            Self::ColorBreathing => "color-breathing",
            Self::StaticDpi => "static-dpi",
            Self::BreathingDpi => "breathing-dpi",
        }
    }

    pub fn from_raw(raw: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.raw() == raw)
    }

    pub fn parse(text: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|m| m.name() == text)
            .ok_or_else(|| {
                let names: Vec<_> = Self::ALL.iter().map(|m| m.name()).collect();
                anyhow::anyhow!(
                    "unknown light mode {text:?}; choose one of {}",
                    names.join(", ")
                )
            })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Preferences {
    pub bytes: [u8; 15],
}

impl Preferences {
    pub fn decode(packet: &[u8]) -> Result<Self> {
        check_header(packet, 0x05, &[0x0f, 0x11], 13)?;
        let stored = u16::from_be_bytes([packet[11], packet[12]]);
        let computed = sum16(&packet[3..=10]);
        ensure!(
            stored == computed,
            "preferences checksum mismatch (stored {stored:04x}, computed {computed:04x})"
        );
        let mut bytes = [0_u8; 15];
        bytes[..packet.len().min(15)].copy_from_slice(&packet[..packet.len().min(15)]);
        Ok(Self { bytes })
    }

    pub fn light_mode_raw(&self) -> u8 {
        self.bytes[3]
    }
    pub fn set_light_mode(&mut self, mode: LightMode) {
        self.bytes[3] = mode.raw();
    }

    /// LED animation speed 1 (slow) ..= 5 (fast); wire value is `6 - speed`.
    pub fn led_speed(&self) -> u8 {
        6_u8.saturating_sub(self.bytes[4] & 0x0f)
    }
    pub fn set_led_speed(&mut self, speed: u8) -> Result<()> {
        ensure!((1..=5).contains(&speed), "LED speed must be 1..=5");
        self.bytes[4] = (self.bytes[4] & 0xf0) | (6 - speed);
        Ok(())
    }

    pub fn color(&self) -> [u8; 3] {
        [self.bytes[6], self.bytes[7], self.bytes[8]]
    }
    pub fn set_color(&mut self, rgb: [u8; 3]) {
        self.bytes[6..9].copy_from_slice(&rgb);
    }

    /// Deep-sleep minutes (1..=60), split across byte 4 high nibble and byte 5.
    pub fn deep_sleep_minutes(&self) -> Option<u8> {
        let bucket = self.bytes[4] >> 4;
        let b5 = self.bytes[5];
        if b5 & 0x0f != 0x08 || bucket > 3 {
            return None;
        }
        let minutes = bucket * 16 + (b5 >> 4);
        (1..=60).contains(&minutes).then_some(minutes)
    }
    pub fn set_deep_sleep_minutes(&mut self, minutes: u8) -> Result<()> {
        ensure!(
            (1..=60).contains(&minutes),
            "deep sleep must be 1..=60 minutes"
        );
        self.bytes[4] = ((minutes / 16) << 4) | (self.bytes[4] & 0x0f);
        self.bytes[5] = 0x08 | ((minutes % 16) << 4);
        Ok(())
    }

    /// Sleep (standby) timer in half-minute units.
    pub fn sleep_half_minutes(&self) -> u8 {
        self.bytes[9]
    }
    pub fn set_sleep_minutes(&mut self, minutes: f32) -> Result<()> {
        let half = (minutes * 2.0).round();
        ensure!(
            (1.0..=60.0).contains(&half) && (minutes * 2.0 - half).abs() < 1e-3,
            "sleep must be 0.5..=30 minutes in 0.5-minute steps"
        );
        self.bytes[9] = half as u8;
        Ok(())
    }

    /// Debounce / key response time in ms (X3 encoding `((ms-4)/2)+2`).
    pub fn debounce_ms(&self) -> Option<u32> {
        let raw = u32::from(self.bytes[10]);
        (raw >= 2).then(|| (raw - 2) * 2 + 4)
    }
    pub fn debounce_raw(&self) -> u8 {
        self.bytes[10]
    }
    pub fn set_debounce_ms(&mut self, ms: u32) -> Result<()> {
        ensure!(
            (4..=50).contains(&ms) && ms.is_multiple_of(2),
            "debounce must be an even value in 4..=50 ms"
        );
        self.bytes[10] = ((ms - 4) / 2 + 2) as u8;
        Ok(())
    }

    /// 13-byte compact write with canonical declared length and fresh checksum.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.bytes[..13].to_vec();
        out[1] = 0x0f;
        let sum = sum16(&out[3..=10]);
        out[11..13].copy_from_slice(&sum.to_be_bytes());
        out
    }
}

// ---------------------------------------------------------------------------
// 0x08 button table
// ---------------------------------------------------------------------------

pub const BUTTON_SLOTS: usize = 18;

/// Physical buttons and their slots in the 18-entry table.
pub const BUTTON_NAMES: &[(&str, usize)] = &[
    ("left", 0),
    ("right", 1),
    ("middle", 2),
    ("back", 3),
    ("forward", 4),
    ("dpi", 5),
    ("wheel-up", 17),
    ("wheel-down", 16),
];

/// Older X3-family slot order used by the original CLI.
pub const LEGACY_BUTTON_NAMES: &[(&str, usize)] = &[
    ("left", 0),
    ("right", 1),
    ("middle", 2),
    ("dpi", 3),
    ("wheel-up", 4),
    ("wheel-down", 5),
    ("forward", 6),
    ("back", 7),
];

/// Wheel slots: remapping them can make actions repeat until replug.
pub const WHEEL_SLOTS: &[usize] = &[6, 16, 17];
pub const LEGACY_WHEEL_SLOTS: &[usize] = &[4, 5, 16, 17];

pub fn button_slot(name: &str) -> Result<usize> {
    button_slot_in(name, BUTTON_NAMES)
}

pub fn button_slot_in(name: &str, names: &[(&str, usize)]) -> Result<usize> {
    if let Some(n) = name.strip_prefix("slot") {
        let slot: usize = n.trim_start_matches([':', '-']).parse()?;
        ensure!(slot < BUTTON_SLOTS, "slot must be 0..{BUTTON_SLOTS}");
        return Ok(slot);
    }
    names
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, s)| *s)
        .ok_or_else(|| {
            let names: Vec<_> = names.iter().map(|(n, _)| *n).collect();
            anyhow::anyhow!("unknown button {name:?}; use {} or slotN", names.join(", "))
        })
}

pub fn slot_name(slot: usize) -> String {
    BUTTON_NAMES
        .iter()
        .find(|(_, s)| *s == slot)
        .map_or_else(|| format!("slot{slot}"), |(n, _)| (*n).to_owned())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Buttons {
    pub bytes: [u8; 59],
}

impl Buttons {
    pub fn decode(packet: &[u8]) -> Result<Self> {
        check_header(packet, 0x08, &[0x3b, 0x3d], 59)?;
        let stored = u16::from_be_bytes([packet[57], packet[58]]);
        let computed = sum16(&packet[3..=56]);
        ensure!(
            stored == computed,
            "button table checksum mismatch (stored {stored:04x}, computed {computed:04x})"
        );
        let mut bytes = [0_u8; 59];
        bytes.copy_from_slice(&packet[..59]);
        Ok(Self { bytes })
    }

    pub fn profile(&self) -> u8 {
        self.bytes[2]
    }

    pub fn slot(&self, slot: usize) -> [u8; 3] {
        let o = 3 + slot * 3;
        [self.bytes[o], self.bytes[o + 1], self.bytes[o + 2]]
    }

    pub fn set_slot(&mut self, slot: usize, action: [u8; 3]) -> Result<()> {
        ensure!(slot < BUTTON_SLOTS, "slot out of range");
        let o = 3 + slot * 3;
        self.bytes[o..o + 3].copy_from_slice(&action);
        Ok(())
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.bytes.to_vec();
        out[1] = 0x3b;
        let sum = sum16(&out[3..=56]);
        out[57..59].copy_from_slice(&sum.to_be_bytes());
        out
    }
}

// ---------------------------------------------------------------------------
// Button actions
// ---------------------------------------------------------------------------

/// Named parameterless firmware actions (`<code> 00 00`).
pub const ACTIONS: &[(&str, u8)] = &[
    ("disable", 0x01),
    ("left-click", 0x02),
    ("right-click", 0x03),
    ("middle-click", 0x04),
    ("back", 0x05),
    ("forward", 0x06),
    ("double-click", 0x07),
    ("fire", 0x08),
    ("scroll-up", 0x09),
    ("scroll-down", 0x0a),
    ("dpi-cycle", 0x0d),
    ("dpi-up", 0x0e),
    ("dpi-down", 0x0f),
    ("media-player", 0x15),
    ("prev-track", 0x16),
    ("next-track", 0x17),
    ("play-pause", 0x18),
    ("media-stop", 0x19),
    ("mute", 0x1a),
    ("volume-up", 0x1b),
    ("volume-down", 0x1c),
    ("calculator", 0x1d),
    ("email", 0x1e),
    ("browser-forward", 0x20),
    ("browser-back", 0x21),
    ("browser-stop", 0x22),
    ("my-computer", 0x23),
    ("browser-refresh", 0x24),
    ("browser-home", 0x25),
    ("browser-search", 0x26),
    ("profile-cycle", 0x34),
    ("profile-up", 0x35),
    ("profile-down", 0x36),
];

pub const ACTION_SHORTCUT: u8 = 0x11;
pub const ACTION_MACRO: u8 = 0x12;

pub const MOD_CTRL: u8 = 0x01;
pub const MOD_SHIFT: u8 = 0x02;
pub const MOD_ALT: u8 = 0x04;
pub const MOD_SUPER: u8 = 0x08;

/// Parses `left-click`, `key:ctrl+shift+a`, `raw:11:01:06`.
pub fn parse_action(text: &str) -> Result<[u8; 3]> {
    if let Some(combo) = text.strip_prefix("key:") {
        let mut mods = 0_u8;
        let mut key = None;
        for part in combo.split('+') {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods |= MOD_CTRL,
                "shift" => mods |= MOD_SHIFT,
                "alt" => mods |= MOD_ALT,
                "super" | "win" | "meta" | "gui" => mods |= MOD_SUPER,
                other => {
                    ensure!(
                        key.is_none(),
                        "shortcut {combo:?} has more than one non-modifier key"
                    );
                    key = Some(key_usage(other)?);
                }
            }
        }
        let key = key.ok_or_else(|| anyhow::anyhow!("shortcut {combo:?} has no key"))?;
        return Ok([ACTION_SHORTCUT, mods, key]);
    }
    if let Some(raw) = text.strip_prefix("raw:") {
        let bytes = parse_hex(&raw.replace(':', ""))?;
        ensure!(
            bytes.len() == 3,
            "raw action needs exactly 3 bytes, e.g. raw:02:00:00"
        );
        return Ok([bytes[0], bytes[1], bytes[2]]);
    }
    ACTIONS
        .iter()
        .find(|(n, _)| *n == text)
        .map(|(_, code)| [*code, 0, 0])
        .ok_or_else(|| anyhow::anyhow!("unknown action {text:?}; run `g3ctl button actions`"))
}

pub fn describe_action(action: [u8; 3]) -> String {
    match action {
        [ACTION_SHORTCUT, mods, key] => {
            let mut parts = Vec::new();
            for (bit, name) in [
                (MOD_CTRL, "ctrl"),
                (MOD_SHIFT, "shift"),
                (MOD_ALT, "alt"),
                (MOD_SUPER, "super"),
            ] {
                if mods & bit != 0 {
                    parts.push(name.to_owned());
                }
            }
            parts.push(key_name(key).map_or_else(|| format!("0x{key:02x}"), str::to_owned));
            format!("key:{}", parts.join("+"))
        }
        [ACTION_MACRO, 0, id] => format!("macro #{id}"),
        [0x3c, 0, 0] => "wheel (factory)".to_owned(),
        [code, 0, 0] => ACTIONS.iter().find(|(_, c)| *c == code).map_or_else(
            || format!("raw:{:02x}:00:00", code),
            |(n, _)| (*n).to_owned(),
        ),
        [a, b, c] => format!("raw:{a:02x}:{b:02x}:{c:02x}"),
    }
}

// ---------------------------------------------------------------------------
// Keyboard usages (HID usage page 0x07)
// ---------------------------------------------------------------------------

const NAMED_KEYS: &[(&str, u8)] = &[
    ("enter", 0x28),
    ("esc", 0x29),
    ("escape", 0x29),
    ("backspace", 0x2a),
    ("tab", 0x2b),
    ("space", 0x2c),
    ("minus", 0x2d),
    ("equal", 0x2e),
    ("leftbracket", 0x2f),
    ("rightbracket", 0x30),
    ("backslash", 0x31),
    ("semicolon", 0x33),
    ("quote", 0x34),
    ("grave", 0x35),
    ("comma", 0x36),
    ("period", 0x37),
    ("slash", 0x38),
    ("capslock", 0x39),
    ("printscreen", 0x46),
    ("scrolllock", 0x47),
    ("pause", 0x48),
    ("insert", 0x49),
    ("home", 0x4a),
    ("pageup", 0x4b),
    ("delete", 0x4c),
    ("end", 0x4d),
    ("pagedown", 0x4e),
    ("right", 0x4f),
    ("left", 0x50),
    ("down", 0x51),
    ("up", 0x52),
    ("menu", 0x65),
    ("lctrl", 0xe0),
    ("lshift", 0xe1),
    ("lalt", 0xe2),
    ("lsuper", 0xe3),
    ("rctrl", 0xe4),
    ("rshift", 0xe5),
    ("ralt", 0xe6),
    ("rsuper", 0xe7),
    // Mouse buttons, valid inside macros only.
    ("mouse-left", 0xf1),
    ("mouse-right", 0xf2),
    ("mouse-middle", 0xf3),
    ("mouse-back", 0xf4),
    ("mouse-forward", 0xf5),
];

pub fn key_usage(name: &str) -> Result<u8> {
    let lower = name.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    if bytes.len() == 1 {
        let c = bytes[0];
        if c.is_ascii_lowercase() {
            return Ok(0x04 + (c - b'a'));
        }
        if (b'1'..=b'9').contains(&c) {
            return Ok(0x1e + (c - b'1'));
        }
        if c == b'0' {
            return Ok(0x27);
        }
    }
    if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
        ensure!((1..=12).contains(&n), "function keys F1..F12 are supported");
        return Ok(0x3a + n - 1);
    }
    NAMED_KEYS
        .iter()
        .find(|(n, _)| *n == lower)
        .map(|(_, u)| *u)
        .ok_or_else(|| anyhow::anyhow!("unknown key {name:?}"))
}

pub fn key_name(usage: u8) -> Option<&'static str> {
    const LETTERS: [&str; 26] = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r",
        "s", "t", "u", "v", "w", "x", "y", "z",
    ];
    const DIGITS: [&str; 10] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
    const FKEYS: [&str; 12] = [
        "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12",
    ];
    match usage {
        0x04..=0x1d => Some(LETTERS[usize::from(usage - 0x04)]),
        0x1e..=0x27 => Some(DIGITS[usize::from(usage - 0x1e)]),
        0x3a..=0x45 => Some(FKEYS[usize::from(usage - 0x3a)]),
        _ => NAMED_KEYS
            .iter()
            .find(|(_, u)| *u == usage)
            .map(|(n, _)| *n),
    }
}

/// Maps a printable ASCII character to (usage, needs_shift) on a US layout.
pub fn char_usage(c: char) -> Option<(u8, bool)> {
    let plain = "abcdefghijklmnopqrstuvwxyz1234567890";
    if let Some(i) = plain.find(c) {
        let usage = if i < 26 {
            0x04 + i as u8
        } else if c == '0' {
            0x27
        } else {
            0x1e + (i as u8 - 26)
        };
        return Some((usage, false));
    }
    if c.is_ascii_uppercase() {
        return Some((0x04 + (c as u8 - b'A'), true));
    }
    let table: &[(char, u8, bool)] = &[
        (' ', 0x2c, false),
        ('\n', 0x28, false),
        ('\t', 0x2b, false),
        ('-', 0x2d, false),
        ('_', 0x2d, true),
        ('=', 0x2e, false),
        ('+', 0x2e, true),
        ('[', 0x2f, false),
        ('{', 0x2f, true),
        (']', 0x30, false),
        ('}', 0x30, true),
        ('\\', 0x31, false),
        ('|', 0x31, true),
        (';', 0x33, false),
        (':', 0x33, true),
        ('\'', 0x34, false),
        ('"', 0x34, true),
        ('`', 0x35, false),
        ('~', 0x35, true),
        (',', 0x36, false),
        ('<', 0x36, true),
        ('.', 0x37, false),
        ('>', 0x37, true),
        ('/', 0x38, false),
        ('?', 0x38, true),
        ('!', 0x1e, true),
        ('@', 0x1f, true),
        ('#', 0x20, true),
        ('$', 0x21, true),
        ('%', 0x22, true),
        ('^', 0x23, true),
        ('&', 0x24, true),
        ('*', 0x25, true),
        ('(', 0x26, true),
        (')', 0x27, true),
    ];
    table
        .iter()
        .find(|(ch, _, _)| *ch == c)
        .map(|(_, u, s)| (*u, *s))
}

// ---------------------------------------------------------------------------
// 0x09 macros
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MacroEvent {
    pub release: bool,
    pub key: u8,
    /// Delay associated with this event in ms.
    pub delay_ms: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlayMode {
    /// Play N times (1..=255) per press.
    Times(u8),
    /// Start on press, stop on the next press.
    Toggle,
    /// Repeat while the button is held.
    Hold,
}

pub const MACRO_MAX_ENTRIES: usize = 17 + 30;

fn delay_byte(ms: u32) -> u8 {
    (2 * ((ms + 5) / 20) + 1).min(0x7f) as u8
}

/// Encodes events into 2-byte wire entries (long delays use an extra entry).
pub fn encode_macro_events(events: &[MacroEvent]) -> Result<Vec<[u8; 2]>> {
    let mut out = Vec::new();
    for ev in events {
        let flag = if ev.release { 0x80 } else { 0 };
        if ev.delay_ms > 1070 {
            let extra = ev.delay_ms / 200;
            ensure!(extra <= 0xff, "macro delay {} ms too long", ev.delay_ms);
            out.push([flag | delay_byte(ev.delay_ms % 200), ev.key]);
            out.push([extra as u8, 0x03]);
        } else {
            out.push([flag | delay_byte(ev.delay_ms), ev.key]);
        }
    }
    ensure!(
        out.len() <= MACRO_MAX_ENTRIES,
        "macro too long: {} entries, maximum {MACRO_MAX_ENTRIES}",
        out.len()
    );
    Ok(out)
}

/// Builds the three 64-byte `0x09` pages for the macro bound to `button_id`
/// (button id = slot index + 1).
pub fn build_macro_pages(
    button_id: u8,
    mode: PlayMode,
    events: &[MacroEvent],
) -> Result<[[u8; 64]; 3]> {
    let entries = encode_macro_events(events)?;
    ensure!(!entries.is_empty(), "macro has no events");
    let mut pages = [[0_u8; 64]; 3];
    for (i, page) in pages.iter_mut().enumerate() {
        page[..4].copy_from_slice(&[0x09, 0x40, button_id, i as u8]);
    }
    let (mode_byte, repeat) = match mode {
        PlayMode::Times(n) => {
            ensure!(n >= 1, "repeat count must be at least 1");
            (0x00, n)
        }
        PlayMode::Toggle => (0x01, 1),
        PlayMode::Hold => (0x02, 1),
    };
    pages[0][4] = mode_byte;
    pages[0][8] = repeat;
    pages[0][29] = entries.len() as u8;
    for (i, e) in entries.iter().enumerate() {
        let (page, offset) = if i < 17 {
            (0, 30 + i * 2)
        } else {
            (1, 4 + (i - 17) * 2)
        };
        pages[page][offset..offset + 2].copy_from_slice(e);
    }
    let checksum = sum16(&pages[0][8..64]).wrapping_add(sum16(&pages[1][4..64]));
    pages[2][10..12].copy_from_slice(&checksum.to_be_bytes());
    Ok(pages)
}

/// Parses a macro script: whitespace/comma separated tokens
/// `down:KEY[:ms]`, `up:KEY[:ms]`, `tap:KEY[:ms]`, `wait:ms`.
/// `wait` adds its delay to the previous event.
pub fn parse_macro_script(script: &str, default_delay: u32) -> Result<Vec<MacroEvent>> {
    let mut events: Vec<MacroEvent> = Vec::new();
    for token in script
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|t| !t.is_empty())
    {
        let mut parts = token.split(':');
        let verb = parts.next().unwrap_or_default();
        if verb == "wait" {
            let ms: u32 = parts
                .next()
                .ok_or_else(|| anyhow::anyhow!("wait needs ms"))?
                .parse()?;
            let last = events
                .last_mut()
                .ok_or_else(|| anyhow::anyhow!("wait cannot be first"))?;
            ensure!(parts.next().is_none(), "unexpected fields in {token:?}");
            last.delay_ms = last
                .delay_ms
                .checked_add(ms)
                .ok_or_else(|| anyhow::anyhow!("macro delay is too long"))?;
            continue;
        }
        let key = key_usage(
            parts
                .next()
                .ok_or_else(|| anyhow::anyhow!("{token:?} needs a key"))?,
        )?;
        let delay = parts
            .next()
            .map(str::parse)
            .transpose()?
            .unwrap_or(default_delay);
        ensure!(parts.next().is_none(), "unexpected fields in {token:?}");
        match verb {
            "down" => events.push(MacroEvent {
                release: false,
                key,
                delay_ms: delay,
            }),
            "up" => events.push(MacroEvent {
                release: true,
                key,
                delay_ms: delay,
            }),
            "tap" => {
                events.push(MacroEvent {
                    release: false,
                    key,
                    delay_ms: delay,
                });
                events.push(MacroEvent {
                    release: true,
                    key,
                    delay_ms: delay,
                });
            }
            other => bail!("unknown macro verb {other:?} (use down, up, tap, wait)"),
        }
    }
    Ok(events)
}

/// Builds events that type `text` on a US layout.
pub fn text_to_events(text: &str, delay: u32) -> Result<Vec<MacroEvent>> {
    let mut events = Vec::new();
    for c in text.chars() {
        let (usage, shift) = char_usage(c).ok_or_else(|| anyhow::anyhow!("cannot type {c:?}"))?;
        if shift {
            events.push(MacroEvent {
                release: false,
                key: 0xe1,
                delay_ms: delay,
            });
        }
        events.push(MacroEvent {
            release: false,
            key: usage,
            delay_ms: delay,
        });
        events.push(MacroEvent {
            release: true,
            key: usage,
            delay_ms: delay,
        });
        if shift {
            events.push(MacroEvent {
                release: true,
                key: 0xe1,
                delay_ms: delay,
            });
        }
    }
    Ok(events)
}

// ---------------------------------------------------------------------------
// 0x03 input events (battery, DPI button, profile switches, ACKs)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputEvent {
    DpiStage(u8),
    Profile(u8),
    /// Battery percentage.
    Battery(u8),
    Ack {
        status: u8,
        report: u8,
    },
    DpiIndex(u8),
    LedMode(u8),
    Unknown([u8; 5]),
}

pub fn decode_input(report: &[u8]) -> Option<InputEvent> {
    if report.len() < 5 || report[0] != 0x03 {
        return None;
    }
    let raw = [report[0], report[1], report[2], report[3], report[4]];
    let kind = u16::from_le_bytes([report[1], report[2]]);
    Some(match kind {
        0x1000 => InputEvent::DpiStage(report[3]),
        // The G3 includes its model byte in the DPI event, as it does for battery.
        0x100e if (1..=MAX_DPI_STAGES as u8).contains(&report[3]) => {
            InputEvent::DpiStage(report[3])
        }
        0x2000 => InputEvent::Profile(report[3]),
        0x4010 if report[4] <= 10 => InputEvent::Battery(report[4] * 10),
        // The G3 broadcasts the percentage directly as 03 0e 40 state level.
        // State: 1 on battery, 2 full, 3 charging.
        0x400e if matches!(report[3], 0x01..=0x03) && report[4] <= 100 => {
            InputEvent::Battery(report[4])
        }
        0x4055 if report[4] <= 100 => InputEvent::Battery(report[4]),
        0x5010 => InputEvent::Ack {
            status: report[3],
            report: report[4],
        },
        0x6000 => InputEvent::DpiIndex(report[3]),
        0x7000 => InputEvent::LedMode(report[3]),
        0x8000 if report[3] < MAX_PROFILES => InputEvent::Profile(report[3] + 1),
        _ => InputEvent::Unknown(raw),
    })
}

pub fn parse_rgb(text: &str) -> Result<[u8; 3]> {
    let bytes = parse_hex(text.trim_start_matches('#'))?;
    ensure!(bytes.len() == 3, "colour must be RRGGBB");
    Ok([bytes[0], bytes[1], bytes[2]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selector_bytes() {
        assert_eq!(
            read_selector(Section::Dpi, 1),
            [0xa0, 0x04, 0x38, 0, 1, 0, 0, 0]
        );
        assert_eq!(
            read_selector(Section::ProfileMeta, 3),
            [0xa0, 0x0c, 0x0a, 0, 1, 0, 0, 0]
        );
    }

    #[test]
    fn polling_matches_capture() {
        let p = Polling::from_hz(1, 1000).unwrap();
        assert_eq!(p.encode(), parse_hex("06090101fe00000000").unwrap());
        let p = Polling::from_hz(2, 125).unwrap();
        assert_eq!(p.encode(), parse_hex("06090208f700000000").unwrap());
        let back = Polling::decode(&parse_hex("060b0102fd00000000").unwrap()).unwrap();
        assert_eq!(back.hz(), Some(500));
    }

    #[test]
    fn preferences_checksum_matches_capture() {
        let pkt = parse_hex("050f015003a800ff00010401ff").unwrap();
        let prefs = Preferences::decode(&pkt).unwrap();
        assert_eq!(prefs.encode(), pkt);
        assert_eq!(
            LightMode::from_raw(prefs.light_mode_raw()),
            Some(LightMode::StaticDpi)
        );
        assert_eq!(prefs.sleep_half_minutes(), 1);
    }

    #[test]
    fn deep_sleep_split_encoding() {
        let mut prefs =
            Preferences::decode(&parse_hex("050f015003a800ff00010401ff").unwrap()).unwrap();
        for (min, cfg_hi, b5) in [
            (15, 0x0, 0xf8),
            (16, 0x1, 0x08),
            (17, 0x1, 0x18),
            (48, 0x3, 0x08),
        ] {
            prefs.set_deep_sleep_minutes(min).unwrap();
            assert_eq!(prefs.bytes[4] >> 4, cfg_hi);
            assert_eq!(prefs.bytes[5], b5);
            assert_eq!(prefs.deep_sleep_minutes(), Some(min));
        }
    }

    #[test]
    fn button_table_matches_capture() {
        let pkt = parse_hex(
            "083b010200000300000400000d00003c00000f00001200070500003c00\
             000100000100000100000100000100000100000100000a000009000000d5",
        )
        .unwrap();
        let b = Buttons::decode(&pkt).unwrap();
        assert_eq!(b.encode(), pkt);
        assert_eq!(describe_action(b.slot(0)), "left-click");
        assert_eq!(describe_action(b.slot(6)), "macro #7");
    }

    #[test]
    fn dpi_roundtrip() {
        let mut bytes = vec![0_u8; 56];
        bytes[0] = 0x04;
        bytes[1] = 0x3a;
        bytes[2] = 0x01;
        bytes[49] = 0x01;
        let sum = sum16(&bytes[3..=49]);
        bytes[50..52].copy_from_slice(&sum.to_be_bytes());
        let mut dpi = Dpi::decode(&bytes).unwrap();
        dpi.set_stages(&[800, 1600, 3200, 26000]).unwrap();
        dpi.set_active_stage(2).unwrap();
        let out = dpi.encode();
        assert_eq!(out.len(), 52);
        assert_eq!(out[1], 0x38);
        let again = Dpi::decode(&out).unwrap();
        assert_eq!(again.stages(), vec![800, 1600, 3200, 26000]);
        assert_eq!(again.stage_mask(), 0x0f);
        assert_eq!(again.bytes[8 + 3], 0x07); // 26000/50-1 = 519 = 0x0207
        assert_eq!(again.bytes[16 + 3], 0x02);
        assert!(dpi.set_stages(&[825]).is_err());
    }

    #[test]
    fn macro_pages_match_capture() {
        let events = parse_macro_script("tap:a:10", 10).unwrap();
        let pages = build_macro_pages(0x07, PlayMode::Times(1), &events).unwrap();
        assert_eq!(&pages[0][..4], &[0x09, 0x40, 0x07, 0x00]);
        assert_eq!(pages[0][8], 1);
        assert_eq!(pages[0][29], 2);
        assert_eq!(&pages[0][30..34], &[0x01, 0x04, 0x81, 0x04]);
        assert_eq!(&pages[2][..4], &[0x09, 0x40, 0x07, 0x02]);
        assert_eq!(&pages[2][10..12], &[0x00, 0x8d]);
    }

    #[test]
    fn actions_parse() {
        assert_eq!(parse_action("key:ctrl+c").unwrap(), [0x11, 0x01, 0x06]);
        assert_eq!(
            parse_action("key:super+shift+s").unwrap(),
            [0x11, 0x0a, 0x16]
        );
        assert_eq!(parse_action("dpi-cycle").unwrap(), [0x0d, 0, 0]);
        assert_eq!(describe_action([0x11, 0x04, 0x3d]), "key:alt+f4");
    }

    #[test]
    fn input_events() {
        assert_eq!(
            decode_input(&[3, 0x10, 0x40, 1, 0x0a]),
            Some(InputEvent::Battery(100))
        );
        assert_eq!(
            decode_input(&[3, 0x00, 0x10, 2, 0]),
            Some(InputEvent::DpiStage(2))
        );
        assert_eq!(
            decode_input(&[3, 0x00, 0x80, 0, 0]),
            Some(InputEvent::Profile(1))
        );
        let bad = [3, 0, 0x80, 255, 0];
        assert_eq!(decode_input(&bad), Some(InputEvent::Unknown(bad)));
    }

    #[test]
    fn decodes_g3_battery_reports() {
        assert_eq!(
            decode_input(&[0x03, 0x0e, 0x40, 0x01, 0x64]),
            Some(InputEvent::Battery(100))
        );
        assert_eq!(
            decode_input(&[0x03, 0x0e, 0x40, 0x02, 0x64]),
            Some(InputEvent::Battery(100)),
            "a fully charged mouse still reports its level"
        );
        assert_eq!(
            decode_input(&[0x03, 0x0e, 0x40, 0x03, 0x09]),
            Some(InputEvent::Battery(9))
        );
        for invalid in [
            [0x03, 0x0e, 0x01, 0x00, 0x00],
            [0x03, 0x0e, 0x40, 0x00, 0x00],
            [0x03, 0x0e, 0x40, 0x04, 0x01],
            [0x03, 0x0e, 0x40, 0x01, 0x65],
        ] {
            assert_eq!(decode_input(&invalid), Some(InputEvent::Unknown(invalid)));
        }
    }

    #[test]
    fn decodes_g3_dpi_button() {
        assert_eq!(
            decode_input(&[0x03, 0x0e, 0x10, 0x02, 0x00]),
            Some(InputEvent::DpiStage(2))
        );
    }

    #[test]
    fn rejects_invalid_text_without_panicking() {
        assert!(parse_hex("fあ").is_err());
        assert!(parse_macro_script("tap:a wait:4294967295", 10).is_err());
        assert!(parse_macro_script("tap:a:10:extra", 10).is_err());
        assert_eq!(parse_macro_script("tap:a\ttap:b", 10).unwrap().len(), 4);
    }

    #[test]
    fn profile_meta() {
        let m = ProfileMeta::decode(&parse_hex("0c0c0102fd05fa000000").unwrap()).unwrap();
        assert_eq!(
            m,
            ProfileMeta {
                current: 2,
                maximum: 5
            }
        );
        assert_eq!(
            m.encode().unwrap(),
            parse_hex("0c0a02fd05fa00000000").unwrap()
        );
    }
}
