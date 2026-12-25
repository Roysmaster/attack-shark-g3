use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};

use g3::device::{Mouse, Snapshot, format_backup, parse_backup, save_backup};
use g3::hidraw::discover;
use g3::protocol::{
    ACTION_MACRO, ACTIONS, BUTTON_NAMES, BUTTON_SLOTS, Buttons, Dpi, InputEvent,
    LEGACY_BUTTON_NAMES, LEGACY_WHEEL_SLOTS, LightMode, MAX_DPI_STAGES, PlayMode, Polling,
    Preferences, ProfileMeta, WHEEL_SLOTS, build_macro_pages, button_slot_in, describe_action, hex,
    parse_action, parse_macro_script, parse_rgb, text_to_events,
};

#[derive(Parser)]
#[command(
    name = "g3ctl",
    version,
    about = "Configure the Attack Shark G3 gaming mouse on Linux"
)]
struct Cli {
    /// hidraw node to use (auto-detected when omitted)
    #[arg(long, global = true)]
    device: Option<PathBuf>,
    /// Print the reports that would be written instead of sending them
    #[arg(long, global = true)]
    dry_run: bool,
    /// After writing, wait for the firmware to settle and read back to confirm
    #[arg(long, global = true)]
    verify: bool,
    /// Log every HID transaction
    #[arg(short, long, global = true)]
    verbose: bool,
    /// Require this profile to be active before editing
    #[arg(long, global = true)]
    expected_profile: Option<u8>,
    /// Button slot order (use legacy for the earlier X3-family mapping)
    #[arg(long, global = true, value_enum, default_value = "g3")]
    button_layout: ButtonLayout,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List detected Attack Shark devices
    List,
    /// Show the full configuration of the active profile
    Info,
    /// Print settings in a tab-separated format for the desktop app
    Status,
    /// Print the raw configuration reports (for debugging / bug reports)
    Dump,
    /// Save the active profile to a file
    Backup {
        /// Destination file (default: the automatic backup folder)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Restore a profile from a backup file (the same profile must be active)
    Restore { file: PathBuf },
    /// Show or change DPI stages
    Dpi {
        /// Comma-separated DPI stages, e.g. 800,1600,3200 (1-8 stages, multiples of 50)
        #[arg(long, value_delimiter = ',')]
        stages: Option<Vec<u32>>,
        /// Active stage (1-based)
        #[arg(long)]
        active: Option<u8>,
        /// Stage indicator colour (no effect on the G3, which has no lights), e.g. --color 1=ff0000 (repeatable)
        #[arg(long)]
        color: Vec<String>,
    },
    /// Show or change sensor settings
    Sensor {
        /// Lift-off distance in mm (1 or 2)
        #[arg(long)]
        lod: Option<u8>,
        /// Ripple control (smooths jitter at high DPI)
        #[arg(long)]
        ripple: Option<Toggle>,
        /// Angle snapping (straightens near-straight movement)
        #[arg(long)]
        angle_snap: Option<Toggle>,
        /// Motion sync (aligns sensor readings with USB polls)
        #[arg(long)]
        motion_sync: Option<Toggle>,
    },
    /// Show or set the polling rate (125, 250, 500, 1000 Hz)
    Polling { hz: Option<u32> },
    /// Show or change lighting (for related mice; the G3 has no lights)
    Lighting {
        /// off, static, breathing, neon, color-breathing, static-dpi or breathing-dpi
        #[arg(long)]
        mode: Option<String>,
        /// Light colour as RRGGBB
        #[arg(long)]
        color: Option<String>,
        /// Animation speed 1 (slow) - 5 (fast)
        #[arg(long)]
        speed: Option<u8>,
    },
    /// Show or change power-saving timers
    Power {
        /// Minutes before sleep (0.5-30, half-minute steps)
        #[arg(long)]
        sleep: Option<f32>,
        /// Minutes before deep sleep (1-60)
        #[arg(long)]
        deep_sleep: Option<u8>,
    },
    /// Show or set the button debounce time in ms (even, 4-50)
    Debounce { ms: Option<u32> },
    /// Button remapping
    #[command(subcommand)]
    Button(ButtonCmd),
    /// Record a macro onto a button
    Macro {
        /// Button: left, right, middle, dpi, forward, back or slotN
        button: String,
        /// Script such as "down:lctrl tap:c up:lctrl" or "tap:a wait:500 tap:b"
        #[arg(long, conflicts_with = "text")]
        script: Option<String>,
        /// Text to type (US layout)
        #[arg(long)]
        text: Option<String>,
        /// Playback mode
        #[arg(long, value_enum, default_value_t = MacroMode::Once)]
        mode: MacroMode,
        /// Repetitions for --mode once
        #[arg(long, default_value_t = 1)]
        repeat: u8,
        /// Default delay per event in ms
        #[arg(long, default_value_t = 10)]
        delay: u32,
    },
    /// Onboard profiles
    #[command(subcommand)]
    Profile(ProfileCmd),
    /// Wait for the next battery report from the mouse
    Battery {
        /// Seconds to wait
        #[arg(long, default_value_t = 30)]
        timeout: u64,
    },
    /// Print live events (DPI button, profile switches, battery)
    Monitor,
    /// Print a shell completion script
    #[command(hide = true)]
    Completions { shell: clap_complete::Shell },
    /// Print the manual page
    #[command(hide = true)]
    Man,
}

#[derive(Subcommand)]
enum ButtonCmd {
    /// Show the current button assignments
    List {
        /// Also show the hidden/unused slots
        #[arg(long)]
        all: bool,
    },
    /// List the actions that can be assigned
    Actions,
    /// Assign an action, e.g. `button set forward key:ctrl+c`
    Set {
        button: String,
        action: String,
        /// Allow remapping the scroll-wheel slots (can make actions repeat until replug)
        #[arg(long)]
        allow_wheel: bool,
    },
}

#[derive(Subcommand)]
enum ProfileCmd {
    /// Show current and maximum profile
    Show,
    /// Switch to profile N
    Switch { profile: u8 },
    /// Set how many profiles the profile button cycles through
    Max { count: u8 },
}

#[derive(Clone, Copy, ValueEnum)]
enum ButtonLayout {
    G3,
    Legacy,
}

impl ButtonLayout {
    fn names(self) -> &'static [(&'static str, usize)] {
        match self {
            Self::G3 => BUTTON_NAMES,
            Self::Legacy => LEGACY_BUTTON_NAMES,
        }
    }

    fn wheel_slots(self) -> &'static [usize] {
        match self {
            Self::G3 => WHEEL_SLOTS,
            Self::Legacy => LEGACY_WHEEL_SLOTS,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Toggle {
    On,
    Off,
}

impl Toggle {
    fn on(self) -> bool {
        matches!(self, Self::On)
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum MacroMode {
    /// Play --repeat times per press
    Once,
    /// Press to start, press again to stop
    Toggle,
    /// Repeat while held
    Hold,
}

fn on_off(v: bool) -> &'static str {
    if v { "on" } else { "off" }
}

fn main() {
    if let Err(err) = run(Cli::parse()) {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

fn open(cli: &Cli) -> Result<Mouse> {
    let mut mouse = Mouse::open(cli.device.clone())?;
    mouse.dry_run = cli.dry_run;
    mouse.verbose = cli.verbose;
    mouse.expected_profile = cli.expected_profile;
    mouse.lock_config()?;
    Ok(mouse)
}

fn run(cli: Cli) -> Result<()> {
    match &cli.command {
        Command::List => cmd_list(),
        Command::Completions { shell } => {
            clap_complete::generate(*shell, &mut Cli::command(), "g3ctl", &mut std::io::stdout());
            Ok(())
        }
        Command::Man => cmd_man(),
        Command::Info => {
            let mut m = open(&cli)?;
            let version = m.read_version().ok();
            let snap = m.snapshot()?;
            print_info(&m, &snap, version.as_deref(), cli.button_layout);
            Ok(())
        }
        Command::Status => {
            print_status(&open(&cli)?.snapshot()?, cli.button_layout);
            Ok(())
        }
        Command::Dump => {
            let mut m = open(&cli)?;
            let snap = m.snapshot()?;
            if let Ok(v) = m.read_version() {
                println!("0b {}", hex(&v));
            }
            println!("0c {}", hex(&snap.meta.encode()?));
            print!("{}", format_backup(&snap));
            Ok(())
        }
        Command::Backup { output } => {
            let mut m = open(&cli)?;
            let snap = m.snapshot()?;
            let path = if let Some(path) = output {
                fs::write(path, format_backup(&snap))
                    .with_context(|| format!("writing {}", path.display()))?;
                path.clone()
            } else {
                save_backup(&snap)?
            };
            println!("saved profile {} to {}", snap.meta.current, path.display());
            Ok(())
        }
        Command::Restore { file } => cmd_restore(&cli, file),
        Command::Dpi {
            stages,
            active,
            color,
        } => cmd_dpi(&cli, stages.as_deref(), *active, color),
        Command::Sensor {
            lod,
            ripple,
            angle_snap,
            motion_sync,
        } => {
            let mut m = open(&cli)?;
            if lod.is_none() && ripple.is_none() && angle_snap.is_none() && motion_sync.is_none() {
                let profile = m.active_meta()?.current;
                print_sensor(&m.read_dpi(profile)?);
                return Ok(());
            }
            let snap = m.snapshot()?;
            let mut dpi = snap.dpi.clone();
            if let Some(mm) = lod {
                dpi.set_lod_mm(*mm)?;
            }
            if let Some(t) = ripple {
                dpi.set_ripple(t.on());
            }
            if let Some(t) = angle_snap {
                dpi.set_angle_snap(t.on());
            }
            if let Some(t) = motion_sync {
                dpi.set_motion_sync(t.on());
            }
            write_dpi(&cli, &mut m, &snap, dpi)
        }
        Command::Polling { hz } => {
            let mut m = open(&cli)?;
            let Some(hz) = hz else {
                let profile = m.active_meta()?.current;
                println!("polling rate: {}", fmt_polling(m.read_polling(profile)?));
                return Ok(());
            };
            let snap = m.snapshot()?;
            let p = snap.meta.current;
            let new = Polling::from_hz(p, *hz)?;
            if new.code == snap.polling.code {
                println!("polling rate already {hz} Hz");
                return Ok(());
            }
            m.ensure_backup(&snap)?;
            // Report 0x06 saves the live image under its target profile; we only
            // ever target the active profile, right after reading it in full.
            m.write("polling rate", &new.encode())?;
            if cli.verify {
                m.verify("polling rate", &new.code, |m| Ok(m.read_polling(p)?.code))?;
            }
            println!("polling rate set to {hz} Hz");
            Ok(())
        }
        Command::Lighting { mode, color, speed } => {
            let mut m = open(&cli)?;
            if mode.is_none() && color.is_none() && speed.is_none() {
                let profile = m.active_meta()?.current;
                print_lighting(&m.read_prefs(profile)?);
                return Ok(());
            }
            let snap = m.snapshot()?;
            let mut prefs = snap.prefs.clone();
            if let Some(mode) = mode {
                prefs.set_light_mode(LightMode::parse(mode)?);
            }
            if let Some(c) = color {
                prefs.set_color(parse_rgb(c)?);
            }
            if let Some(s) = speed {
                prefs.set_led_speed(*s)?;
            }
            write_prefs(&cli, &mut m, &snap, prefs)
        }
        Command::Power { sleep, deep_sleep } => {
            let mut m = open(&cli)?;
            if sleep.is_none() && deep_sleep.is_none() {
                let profile = m.active_meta()?.current;
                print_power(&m.read_prefs(profile)?);
                return Ok(());
            }
            let snap = m.snapshot()?;
            let mut prefs = snap.prefs.clone();
            if let Some(min) = sleep {
                prefs.set_sleep_minutes(*min)?;
            }
            if let Some(min) = deep_sleep {
                prefs.set_deep_sleep_minutes(*min)?;
            }
            write_prefs(&cli, &mut m, &snap, prefs)
        }
        Command::Debounce { ms } => {
            let mut m = open(&cli)?;
            let Some(ms) = ms else {
                let profile = m.active_meta()?.current;
                println!("debounce: {}", fmt_debounce(&m.read_prefs(profile)?));
                return Ok(());
            };
            let snap = m.snapshot()?;
            let mut prefs = snap.prefs.clone();
            prefs.set_debounce_ms(*ms)?;
            write_prefs(&cli, &mut m, &snap, prefs)
        }
        Command::Button(ButtonCmd::Actions) => {
            println!("Named actions:");
            for (name, code) in ACTIONS {
                println!("  {name:<18} (0x{code:02x})");
            }
            println!(
                "\nKeyboard shortcuts:  key:ctrl+c, key:alt+tab, key:super+shift+s, key:f5 ..."
            );
            println!("Raw firmware bytes:  raw:02:00:00");
            println!("Macros:              use `g3ctl macro <button> ...`");
            Ok(())
        }
        Command::Button(ButtonCmd::List { all }) => {
            let mut m = open(&cli)?;
            let profile = m.active_meta()?.current;
            print_buttons(&m.read_buttons(profile)?, *all, cli.button_layout);
            Ok(())
        }
        Command::Button(ButtonCmd::Set {
            button,
            action,
            allow_wheel,
        }) => {
            let slot = button_slot_in(button, cli.button_layout.names())?;
            let action_bytes = parse_action(action)?;
            ensure!(
                *allow_wheel || !cli.button_layout.wheel_slots().contains(&slot),
                "remapping the scroll-wheel slots is known to make actions repeat until the \
                 mouse is replugged; pass --allow-wheel if you really want this"
            );
            ensure!(
                action_bytes[0] != ACTION_MACRO,
                "use `g3ctl macro` to assign macros"
            );
            let mut m = open(&cli)?;
            let snap = m.snapshot()?;
            let mut buttons = snap.buttons.clone();
            buttons.set_slot(slot, action_bytes)?;
            write_buttons(&cli, &mut m, &snap, buttons)?;
            println!("{button} -> {}", describe_action(action_bytes));
            Ok(())
        }
        Command::Macro {
            button,
            script,
            text,
            mode,
            repeat,
            delay,
        } => {
            let slot = button_slot_in(button, cli.button_layout.names())?;
            ensure!(
                !cli.button_layout.wheel_slots().contains(&slot),
                "macros cannot be put on the scroll wheel"
            );
            let events = match (script, text) {
                (Some(s), None) => parse_macro_script(s, *delay)?,
                (None, Some(t)) => text_to_events(t, *delay)?,
                _ => bail!("give either --script or --text"),
            };
            let play = match mode {
                MacroMode::Once => PlayMode::Times(*repeat),
                MacroMode::Toggle => PlayMode::Toggle,
                MacroMode::Hold => PlayMode::Hold,
            };
            let button_id = (slot + 1) as u8;
            let pages = build_macro_pages(button_id, play, &events)?;
            let mut m = open(&cli)?;
            let snap = m.snapshot()?;
            let mut buttons = snap.buttons.clone();
            buttons.set_slot(slot, [ACTION_MACRO, 0, button_id])?;
            m.ensure_backup(&snap)?;
            m.write("button table (macro binding)", &buttons.encode())?;
            for (i, page) in pages.iter().enumerate() {
                m.write(&format!("macro page {i}"), page)?;
            }
            if cli.verify {
                m.verify("macro button binding", &[ACTION_MACRO, 0, button_id], |m| {
                    Ok(m.read_buttons(snap.meta.current)?.slot(slot))
                })?;
            }
            println!("macro with {} events assigned to {button}", events.len());
            Ok(())
        }
        Command::Profile(cmd) => cmd_profile(&cli, cmd),
        Command::Battery { timeout } => {
            let mut m = Mouse::open_events(cli.device.clone())?;
            let deadline = Instant::now()
                .checked_add(Duration::from_secs(*timeout))
                .context("battery timeout is too large")?;
            eprintln!("waiting for a battery report (move the mouse to wake it)...");
            while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                match m.next_event(remaining)? {
                    Some(InputEvent::Battery(pct)) => {
                        println!("battery: {pct}%");
                        return Ok(());
                    }
                    Some(_) => continue,
                    None => break,
                }
            }
            bail!(
                "no battery report within {timeout} s; wake the mouse and check its wireless connection"
            )
        }
        Command::Monitor => {
            let mut m = Mouse::open_events(cli.device.clone())?;
            eprintln!("listening on {} (Ctrl+C to stop)", m.info.node.display());
            loop {
                if let Some(ev) = m.next_event(Duration::from_secs(3600))? {
                    match ev {
                        InputEvent::DpiStage(s) => println!("DPI stage -> {s}"),
                        InputEvent::Profile(p) => println!("profile -> {p}"),
                        InputEvent::Battery(b) => println!("battery {b}%"),
                        InputEvent::Ack { status, report } => {
                            println!("ack report 0x{report:02x} status {status}")
                        }
                        InputEvent::DpiIndex(i) => println!("DPI index {i}"),
                        InputEvent::LedMode(l) => println!("LED mode {l}"),
                        InputEvent::Unknown(raw) => println!("event {}", hex(&raw)),
                    }
                }
            }
        }
    }
}

/// Renders one page covering every subcommand, so there is a single file to install.
fn cmd_man() -> Result<()> {
    let mut command = Cli::command();
    command.build();
    let man = clap_mangen::Man::new(command.clone());
    let mut out = Vec::new();
    man.render_title(&mut out)?;
    man.render_name_section(&mut out)?;
    man.render_synopsis_section(&mut out)?;
    man.render_description_section(&mut out)?;
    man.render_options_section(&mut out)?;
    writeln!(out, ".SH COMMANDS")?;
    write_man_commands(&mut out, &command)?;
    out.extend_from_slice(MAN_FOOTER.as_bytes());
    std::io::stdout().write_all(&out)?;
    Ok(())
}

fn write_man_commands(out: &mut Vec<u8>, command: &clap::Command) -> Result<()> {
    for sub in command
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
    {
        if sub.has_subcommands() {
            write_man_commands(out, sub)?;
            continue;
        }
        let usage = sub.clone().render_usage().to_string();
        let usage = usage.trim_start_matches("Usage: ").replace('-', "\\-");
        writeln!(out, ".SS \"{usage}\"")?;
        if let Some(about) = sub.get_about() {
            writeln!(out, "{about}")?;
        }
        for arg in sub
            .get_arguments()
            .filter(|arg| !arg.is_global_set() && arg.get_id() != "help")
        {
            let Some(help) = arg.get_help() else { continue };
            let name = arg.get_long().map_or_else(
                || arg.get_id().as_str().to_uppercase(),
                |long| format!("\\-\\-{}", long.replace('-', "\\-")),
            );
            writeln!(out, ".TP\n\\fB{name}\\fR\n{help}")?;
        }
    }
    Ok(())
}

const MAN_FOOTER: &str = r#".SH FILES
.TP
\fI~/.local/share/attack\-shark\-g3/backups/\fR
Automatic profile backups, saved before each change. \fBXDG_DATA_HOME\fR is respected.
.TP
\fI/usr/lib/udev/rules.d/70\-attack\-shark\-g3.rules\fR
Gives the logged\-in user access to the configuration interface.
.SH EXIT STATUS
0 on success, 1 when a command fails, 2 for invalid arguments.
.SH EXAMPLES
.nf
g3ctl dpi \-\-stages 400,800,1600,3200 \-\-active 2
g3ctl polling 1000
g3ctl button set forward key:ctrl+c
.fi
"#;

fn cmd_list() -> Result<()> {
    let devices = discover()?;
    if devices.is_empty() {
        println!("no Attack Shark devices found");
    }
    for d in devices {
        println!(
            "{}  {:04x}:{:04x}  {}  ({})",
            d.node.display(),
            d.vendor,
            d.product,
            d.name,
            d.product_label()
        );
    }
    Ok(())
}

fn write_dpi(cli: &Cli, m: &mut Mouse, snap: &Snapshot, dpi: g3::protocol::Dpi) -> Result<()> {
    if dpi.bytes[2..50] == snap.dpi.bytes[2..50] {
        println!("nothing to change");
        return Ok(());
    }
    m.ensure_backup(snap)?;
    m.write("DPI/sensor", &dpi.encode())?;
    if cli.verify {
        let p = snap.meta.current;
        let want = dpi.bytes[2..50].to_vec();
        m.verify("DPI/sensor", &want, |m| {
            Ok(m.read_dpi(p)?.bytes[2..50].to_vec())
        })?;
    }
    println!("done");
    Ok(())
}

fn write_prefs(
    cli: &Cli,
    m: &mut Mouse,
    snap: &Snapshot,
    prefs: g3::protocol::Preferences,
) -> Result<()> {
    if prefs.bytes[2..11] == snap.prefs.bytes[2..11] {
        println!("nothing to change");
        return Ok(());
    }
    m.ensure_backup(snap)?;
    m.write("preferences", &prefs.encode())?;
    if cli.verify {
        let p = snap.meta.current;
        let want = prefs.bytes[2..11].to_vec();
        m.verify("preferences", &want, |m| {
            Ok(m.read_prefs(p)?.bytes[2..11].to_vec())
        })?;
    }
    println!("done");
    Ok(())
}

fn write_buttons(
    cli: &Cli,
    m: &mut Mouse,
    snap: &Snapshot,
    buttons: g3::protocol::Buttons,
) -> Result<()> {
    if buttons.bytes[2..57] == snap.buttons.bytes[2..57] {
        println!("nothing to change");
        return Ok(());
    }
    m.ensure_backup(snap)?;
    m.write("button table", &buttons.encode())?;
    if cli.verify {
        let p = snap.meta.current;
        let want = buttons.bytes[2..57].to_vec();
        m.verify("button table", &want, |m| {
            Ok(m.read_buttons(p)?.bytes[2..57].to_vec())
        })?;
    }
    Ok(())
}

fn cmd_dpi(cli: &Cli, stages: Option<&[u32]>, active: Option<u8>, colors: &[String]) -> Result<()> {
    let mut m = open(cli)?;
    if stages.is_none() && active.is_none() && colors.is_empty() {
        let profile = m.active_meta()?.current;
        print_dpi(&m.read_dpi(profile)?);
        return Ok(());
    }
    let snap = m.snapshot()?;
    let mut dpi = snap.dpi.clone();
    if let Some(stages) = stages {
        dpi.set_stages(stages)?;
    }
    if let Some(a) = active {
        dpi.set_active_stage(a)?;
    }
    for c in colors {
        let (idx, rgb) = c.split_once('=').context("--color expects STAGE=RRGGBB")?;
        let idx: usize = idx.parse()?;
        ensure!(
            (1..=MAX_DPI_STAGES).contains(&idx),
            "stage must be 1..={MAX_DPI_STAGES}"
        );
        dpi.set_stage_color(idx - 1, parse_rgb(rgb)?)?;
    }
    write_dpi(cli, &mut m, &snap, dpi)
}

fn cmd_restore(cli: &Cli, file: &PathBuf) -> Result<()> {
    let text = fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let backup = parse_backup(&text)?;
    let mut m = open(cli)?;
    let snap = m.snapshot()?;
    ensure!(
        snap.meta.current == backup.profile,
        "backup is for profile {} but profile {} is active; run `g3ctl profile switch {}` first",
        backup.profile,
        snap.meta.current,
        backup.profile
    );
    m.ensure_backup(&snap)?;
    m.write("DPI/sensor", &backup.dpi.encode())?;
    m.write("preferences", &backup.prefs.encode())?;
    m.write("button table", &backup.buttons.encode())?;
    let polling = Polling {
        profile: backup.profile,
        code: backup.polling.code,
    };
    m.write("polling rate", &polling.encode())?;
    if cli.verify {
        let expected = (
            backup.dpi.encode(),
            backup.prefs.encode(),
            backup.buttons.encode(),
            polling.code,
        );
        m.verify("restore", &expected, |m| {
            let state = m.snapshot()?;
            ensure!(
                state.meta.current == backup.profile,
                "active profile changed during restore"
            );
            Ok((
                state.dpi.encode(),
                state.prefs.encode(),
                state.buttons.encode(),
                state.polling.code,
            ))
        })?;
    }
    println!(
        "restored profile {} from {}",
        backup.profile,
        file.display()
    );
    Ok(())
}

fn cmd_profile(cli: &Cli, cmd: &ProfileCmd) -> Result<()> {
    let mut m = open(cli)?;
    let meta = m.active_meta()?;
    let new = match cmd {
        ProfileCmd::Show => {
            println!("profile {} of {}", meta.current, meta.maximum);
            return Ok(());
        }
        ProfileCmd::Switch { profile } => {
            ensure!(
                *profile >= 1 && *profile <= meta.maximum,
                "profile must be 1..={} (raise it with `g3ctl profile max`)",
                meta.maximum
            );
            ProfileMeta {
                current: *profile,
                maximum: meta.maximum,
            }
        }
        ProfileCmd::Max { count } => {
            ensure!(
                *count >= meta.current,
                "maximum cannot be below the active profile ({}); switch first",
                meta.current
            );
            ProfileMeta {
                current: meta.current,
                maximum: *count,
            }
        }
    };
    if new == meta {
        println!("already profile {} of {}", meta.current, meta.maximum);
        return Ok(());
    }
    m.write("profile metadata", &new.encode()?)?;
    if cli.verify {
        m.verify("profile metadata", &new, |m| m.read_meta())?;
    }
    println!("now profile {} of {}", new.current, new.maximum);
    Ok(())
}

// ---------------------------------------------------------------------------
// Output
// ---------------------------------------------------------------------------

fn fmt_polling(p: Polling) -> String {
    p.hz().map_or_else(
        || format!("unknown code 0x{:02x}", p.code),
        |hz| format!("{hz} Hz"),
    )
}

fn fmt_debounce(prefs: &Preferences) -> String {
    prefs.debounce_ms().map_or_else(
        || format!("raw 0x{:02x}", prefs.debounce_raw()),
        |ms| format!("{ms} ms (raw 0x{:02x})", prefs.debounce_raw()),
    )
}

fn print_info(m: &Mouse, snap: &Snapshot, version: Option<&[u8]>, layout: ButtonLayout) {
    println!(
        "device:   {} ({:04x}:{:04x} {})",
        m.info.node.display(),
        m.info.vendor,
        m.info.product,
        m.info.name
    );
    if let Some(v) = version {
        println!("version:  {}", hex(v));
    }
    println!("profile:  {} of {}", snap.meta.current, snap.meta.maximum);
    println!("polling:  {}", fmt_polling(snap.polling));
    println!();
    print_dpi(&snap.dpi);
    println!();
    print_sensor(&snap.dpi);
    println!();
    print_lighting(&snap.prefs);
    println!();
    print_power(&snap.prefs);
    println!("debounce:      {}", fmt_debounce(&snap.prefs));
    println!();
    print_buttons(&snap.buttons, false, layout);
}

fn print_dpi(d: &Dpi) {
    println!("DPI stages (active = *):");
    for (i, dpi) in d.stages().iter().enumerate() {
        let c = d.stage_color(i);
        let mark = if usize::from(d.active_stage()) == i + 1 {
            '*'
        } else {
            ' '
        };
        println!(
            " {mark} {}: {dpi:>5} DPI   colour #{:02x}{:02x}{:02x}",
            i + 1,
            c[0],
            c[1],
            c[2]
        );
    }
}

fn print_sensor(d: &Dpi) {
    println!("lift-off:      {} mm", d.lod_mm());
    println!("ripple ctrl:   {}", on_off(d.ripple()));
    println!("angle snap:    {}", on_off(d.angle_snap()));
    println!("motion sync:   {}", on_off(d.motion_sync()));
}

fn print_lighting(p: &Preferences) {
    let mode = LightMode::from_raw(p.light_mode_raw()).map_or_else(
        || format!("unknown (0x{:02x})", p.light_mode_raw()),
        |m| m.name().to_owned(),
    );
    let c = p.color();
    println!("light mode:    {mode}");
    println!("light colour:  #{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
    println!("light speed:   {}", p.led_speed());
}

fn print_power(p: &Preferences) {
    println!(
        "sleep after:   {} min",
        f32::from(p.sleep_half_minutes()) / 2.0
    );
    match p.deep_sleep_minutes() {
        Some(min) => println!("deep sleep:    {min} min"),
        None => println!(
            "deep sleep:    unknown encoding ({:02x} {:02x})",
            p.bytes[4], p.bytes[5]
        ),
    }
}

fn print_buttons(buttons: &Buttons, all: bool, layout: ButtonLayout) {
    println!("buttons:");
    for slot in 0..BUTTON_SLOTS {
        let named = layout.names().iter().find(|(_, s)| *s == slot);
        if !all && named.is_none() {
            continue;
        }
        let label = named.map_or_else(|| format!("slot{slot}"), |(n, _)| (*n).to_owned());
        println!("  {label:<11} {}", describe_action(buttons.slot(slot)));
    }
}

fn print_status(snap: &Snapshot, layout: ButtonLayout) {
    let dpi = &snap.dpi;
    let prefs = &snap.prefs;
    println!("profile\t{}", snap.meta.current);
    println!("maximum\t{}", snap.meta.maximum);
    println!(
        "polling\t{}",
        snap.polling
            .hz()
            .filter(|hz| g3::protocol::POLLING_RATES.contains(hz))
            .map_or(String::new(), |hz| hz.to_string())
    );
    println!(
        "stages\t{}",
        dpi.stages()
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    );
    println!("active\t{}", dpi.active_stage());
    for i in 0..MAX_DPI_STAGES {
        let [r, g, b] = dpi.stage_color(i);
        println!("stage_color_{}\t{r:02x}{g:02x}{b:02x}", i + 1);
    }
    println!("lod\t{}", dpi.lod_mm());
    println!("ripple\t{}", on_off(dpi.ripple()));
    println!("angle_snap\t{}", on_off(dpi.angle_snap()));
    println!("motion_sync\t{}", on_off(dpi.motion_sync()));
    println!(
        "light_mode\t{}",
        LightMode::from_raw(prefs.light_mode_raw()).map_or("", LightMode::name)
    );
    let [r, g, b] = prefs.color();
    println!("light_color\t{r:02x}{g:02x}{b:02x}");
    println!("light_speed\t{}", prefs.led_speed());
    println!("sleep\t{}", f32::from(prefs.sleep_half_minutes()) / 2.0);
    println!(
        "deep_sleep\t{}",
        prefs
            .deep_sleep_minutes()
            .map_or(String::new(), |v| v.to_string())
    );
    println!(
        "debounce\t{}",
        prefs.debounce_ms().map_or(String::new(), |v| v.to_string())
    );
    for &(name, slot) in layout.names() {
        println!(
            "button_{name}\t{}",
            describe_action(snap.buttons.slot(slot))
        );
    }
    println!(
        "actions\t{}",
        ACTIONS
            .iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
            .join(",")
    );
}
