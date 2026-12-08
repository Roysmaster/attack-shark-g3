mod view;

use g3::device::Mouse;
use g3::hidraw::discover;
use g3::protocol::InputEvent;
use gtk::{gio, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
use view::{Action, View};

const APP_ID: &str = "io.github.attackshark.G3Settings";
const STAGE_COLORS: [&str; 8] = [
    "stage_color_1",
    "stage_color_2",
    "stage_color_3",
    "stage_color_4",
    "stage_color_5",
    "stage_color_6",
    "stage_color_7",
    "stage_color_8",
];
const BATTERY_FRESHNESS: Duration = Duration::from_secs(30);

type Values = HashMap<String, String>;
type CommandResult = Result<String, String>;

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder().application_id(APP_ID).build();
    let running: RefCell<Option<Rc<Settings>>> = RefCell::new(None);
    let quit = gio::SimpleAction::new("quit", None);
    quit.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| {
            app.withdraw_notification("dpi");
            app.quit();
        }
    ));
    app.add_action(&quit);
    app.set_accels_for_action("app.quit", &["<Primary>q"]);

    app.connect_activate(move |app| {
        let settings = running
            .borrow_mut()
            .get_or_insert_with(|| Settings::new(app))
            .clone();
        settings.view.window.present();
    });
    app.run()
}

struct Watch {
    events: mpsc::Receiver<anyhow::Result<InputEvent>>,
    stop: Arc<AtomicBool>,
}

impl Watch {
    fn start(node: PathBuf) -> Self {
        let (sender, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let mut mouse = Mouse::open_events(Some(node))?;
                while !stopped.load(Ordering::Relaxed) {
                    if let Some(
                        event @ (InputEvent::Battery(_)
                        | InputEvent::DpiStage(_)
                        | InputEvent::Profile(_)),
                    ) = mouse.next_event(Duration::from_millis(350))?
                        && sender.send(Ok(event)).is_err()
                    {
                        break;
                    }
                }
                Ok(())
            })();
            if let Err(err) = result {
                let _ = sender.send(Err(err));
            }
        });
        Self { events, stop }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Settings {
    app: glib::WeakRef<gtk::Application>,
    view: View,
    cli: PathBuf,
    node: RefCell<Option<PathBuf>>,
    values: RefCell<Values>,
    stages: RefCell<Vec<u32>>,
    pending_dpi: Cell<Option<u8>>,
    profile_changed: Cell<bool>,
    busy: Cell<bool>,
    scanning: Cell<bool>,
    watch: RefCell<Option<Watch>>,
    retry_watch: Cell<Option<Instant>>,
    battery: Cell<Option<(u8, Instant)>>,
    battery_rendered: Cell<Option<(u8, bool)>>,
    notification_until: Cell<Option<Instant>>,
}

impl Settings {
    fn new(app: &gtk::Application) -> Rc<Self> {
        let cli = std::env::current_exe()
            .ok()
            .map(|path| path.with_file_name("g3ctl"))
            .filter(|path| path.is_file())
            .unwrap_or_else(|| PathBuf::from("g3ctl"));
        let settings = Rc::new(Self {
            app: app.downgrade(),
            view: View::new(app),
            cli,
            node: RefCell::new(None),
            values: RefCell::new(Values::new()),
            stages: RefCell::new(Vec::new()),
            pending_dpi: Cell::new(None),
            profile_changed: Cell::new(false),
            busy: Cell::new(false),
            scanning: Cell::new(false),
            watch: RefCell::new(None),
            retry_watch: Cell::new(None),
            battery: Cell::new(None),
            battery_rendered: Cell::new(None),
            notification_until: Cell::new(None),
        });
        let view = &settings.view;
        view.refresh.connect_clicked(glib::clone!(
            #[weak]
            settings,
            move |_| settings.rescan()
        ));
        view.device.connect_changed(glib::clone!(
            #[weak]
            settings,
            move |id| {
                if !settings.scanning.get() {
                    settings.select_device(&id);
                }
            }
        ));
        for (widget, action) in &view.actions {
            let action = *action;
            widget.connect_clicked(glib::clone!(
                #[weak]
                settings,
                move |_| settings.apply(action)
            ));
        }
        view.battery.connect_clicked(glib::clone!(
            #[weak]
            settings,
            move |_| {
                if settings.watch.borrow().is_none() {
                    settings.start_watching();
                }
                settings.render_battery(true);
            }
        ));
        view.window.connect_close_request(|window| {
            window.set_visible(false);
            glib::Propagation::Stop
        });
        glib::timeout_add_local(
            Duration::from_millis(120),
            glib::clone!(
                #[weak]
                settings,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    settings.poll_events();
                    glib::ControlFlow::Continue
                }
            ),
        );
        settings.rescan();
        settings
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.view.refresh.set_sensitive(!busy);
        self.view
            .device
            .widget()
            .set_sensitive(!busy && self.node.borrow().is_some());
        self.view.stack.set_sensitive(
            !busy && !self.values.borrow().is_empty() && !self.profile_changed.get(),
        );
        self.view.spinner.set_visible(busy);
        self.view.spinner.set_spinning(busy);
    }

    fn rescan(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let devices = match discover() {
            Ok(devices) => devices,
            Err(err) => {
                self.view.message.set_text(&format!("{err:#}"));
                return;
            }
        };
        let previous = self.node.borrow();
        let id = devices
            .iter()
            .find(|device| Some(&device.node) == previous.as_ref())
            .or_else(|| devices.first())
            .map_or_else(String::new, |device| {
                device.node.to_string_lossy().into_owned()
            });
        drop(previous);
        let picker = &self.view.device;
        self.scanning.set(true);
        picker.clear();
        if devices.is_empty() {
            picker.append("", "No device");
        }
        for device in devices {
            let node = device.node.to_string_lossy();
            picker.append(&node, &node);
        }
        picker.select(&id);
        self.scanning.set(false);
        self.select_device(&id);
    }

    fn select_device(self: &Rc<Self>, id: &str) {
        let node = (!id.is_empty()).then(|| PathBuf::from(id));
        if *self.node.borrow() != node {
            self.watch.borrow_mut().take();
            self.battery.set(None);
            self.pending_dpi.set(None);
            self.stages.borrow_mut().clear();
            self.values.borrow_mut().clear();
        }
        self.node.replace(node);
        self.profile_changed.set(false);
        self.set_busy(false);
        self.view.battery.set_sensitive(!id.is_empty());
        self.render_battery(true);
        if id.is_empty() {
            self.retry_watch
                .set(Some(Instant::now() + Duration::from_secs(5)));
            self.view
                .device_status
                .set_text("Mouse or receiver disconnected");
            self.view
                .message
                .set_text("Connect your mouse or receiver, then select Refresh.");
        } else {
            self.view.device_status.set_text(id);
            if self.watch.borrow().is_none() {
                self.start_watching();
            }
            self.refresh("Settings loaded.");
        }
    }

    fn start_watching(&self) {
        if let Some(node) = self.node.borrow().clone() {
            self.watch.replace(Some(Watch::start(node)));
            self.retry_watch.set(None);
        }
    }

    fn poll_events(self: &Rc<Self>) {
        if self
            .notification_until
            .get()
            .is_some_and(|until| Instant::now() >= until)
        {
            self.notification_until.set(None);
            if let Some(app) = self.app.upgrade() {
                app.withdraw_notification("dpi");
            }
        }
        let events: Vec<_> = self
            .watch
            .borrow()
            .as_ref()
            .map(|watch| watch.events.try_iter().collect())
            .unwrap_or_default();
        let mut read_dpi_settings = false;
        for event in events {
            match event {
                Ok(InputEvent::Battery(level)) => self.battery.set(Some((level, Instant::now()))),
                Ok(InputEvent::DpiStage(stage)) => {
                    self.dpi_pressed(stage);
                    read_dpi_settings |= self.pending_dpi.get().is_some();
                }
                Ok(InputEvent::Profile(_)) => {
                    self.stages.borrow_mut().clear();
                    self.pending_dpi.set(None);
                    self.profile_changed.set(true);
                }
                Err(err) => {
                    self.watch.borrow_mut().take();
                    self.retry_watch
                        .set(Some(Instant::now() + Duration::from_secs(5)));
                    self.view
                        .battery
                        .set_tooltip_text(Some(&format!("{err:#}")));
                }
                _ => {}
            }
        }
        self.render_battery(false);
        if !self.busy.get() && (self.profile_changed.get() || read_dpi_settings) {
            self.refresh("Active profile reloaded.");
        } else if !self.busy.get()
            && self
                .retry_watch
                .get()
                .is_some_and(|retry| Instant::now() >= retry)
        {
            self.retry_watch.set(None);
            self.rescan();
        }
    }

    fn render_battery(&self, force: bool) {
        let display = self
            .battery
            .get()
            .map(|(level, time)| (level, time.elapsed() >= BATTERY_FRESHNESS));
        if !force && self.battery_rendered.get() == display {
            return;
        }
        self.battery_rendered.set(display);
        let widget = &self.view.battery;
        match display {
            Some((level, stale)) => {
                let icon_level = (u16::from(level) + 5) / 10 * 10;
                self.view
                    .battery_icon
                    .set_icon_name(Some(&format!("battery-level-{icon_level}-symbolic")));
                let suffix = if stale { " · last seen" } else { "" };
                self.view
                    .battery_text
                    .set_text(&format!("Battery {level}%{suffix}"));
                widget.set_tooltip_text(Some(if stale {
                    "Move the mouse to wake it."
                } else {
                    view::BATTERY_CHECK
                }));
            }
            None => {
                self.view
                    .battery_icon
                    .set_icon_name(Some("battery-missing-symbolic"));
                self.view.battery_text.set_text("Battery —");
                widget.set_tooltip_text(Some(
                    "Waiting for a battery report. Move the mouse to wake it.",
                ));
            }
        }
    }

    fn dpi_pressed(&self, stage: u8) {
        let Some(dpi) = stage
            .checked_sub(1)
            .and_then(|index| self.stages.borrow().get(usize::from(index)).copied())
        else {
            self.pending_dpi.set(Some(stage));
            return;
        };
        self.pending_dpi.set(None);
        if !self.busy.get() {
            let mut values = self.values.borrow_mut();
            if values
                .get("active")
                .is_some_and(|old| self.view.field["active"].value() == *old)
            {
                self.view.field["active"].set(&stage.to_string());
            }
            values.insert("active".into(), stage.to_string());
        }
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let notification = gio::Notification::new(&format!("{dpi} DPI"));
        notification.set_icon(&gio::ThemedIcon::new("input-mouse"));
        app.send_notification(Some("dpi"), &notification);
        self.notification_until
            .set(Some(Instant::now() + Duration::from_secs(3)));
    }

    fn refresh(self: &Rc<Self>, message: &'static str) {
        self.profile_changed.set(false);
        self.run(
            vec!["status".into()],
            "Reading the active profile…",
            |this, result| {
                let out = match result {
                    Ok(out) => out,
                    Err(err) => {
                        this.values.borrow_mut().clear();
                        this.set_busy(false);
                        this.view.message.set_text(&err);
                        return;
                    }
                };
                let values: Values = out
                    .lines()
                    .filter_map(|line| line.split_once('\t'))
                    .map(|(key, value)| (key.to_owned(), value.to_owned()))
                    .collect();
                let get = |key| values.get(key).map(String::as_str).unwrap_or("");
                let profile = get("profile");
                let maximum = get("maximum");
                let node = this
                    .node
                    .borrow()
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default();
                this.view
                    .device_status
                    .set_text(&format!("Profile {profile} of {maximum}  ·  {node}"));
                for (key, widget) in &this.view.field {
                    widget.set(get(key));
                }
                for (key, label) in &this.view.button_labels {
                    label.set_text(
                        values
                            .get(&format!("button_{key}"))
                            .map_or("—", String::as_str),
                    );
                }
                this.view.profile.clear();
                view::append_numbers(&this.view.profile, 1..=maximum.parse().unwrap_or(0), "");
                this.view.profile.select(profile);
                this.view.profile_limit.select(maximum);
                let stages = get("stages")
                    .split(',')
                    .map(str::parse::<u32>)
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap_or_default();
                this.values.replace(values);
                if !this.profile_changed.get() {
                    this.stages.replace(stages);
                    if let Some(stage) = this.pending_dpi.take() {
                        this.dpi_pressed(stage);
                    }
                }
                this.set_busy(false);
                this.view.message.set_text(message);
            },
        );
    }

    fn apply(self: &Rc<Self>, action: Action) {
        use Action::*;
        match action {
            Dpi => {
                let mut args =
                    self.changed("dpi", &[("stages", "--stages"), ("active", "--active")]);
                for (i, key) in STAGE_COLORS.iter().enumerate() {
                    let color = self.view.field[key]
                        .value()
                        .trim_start_matches('#')
                        .to_ascii_lowercase();
                    if !color.is_empty() && self.values.borrow().get(*key) != Some(&color) {
                        args.extend(["--color".into(), format!("{}={color}", i + 1).into()]);
                    }
                }
                self.write_changes(args);
            }
            Sensor => self.write_changes(self.changed(
                "sensor",
                &[
                    ("lod", "--lod"),
                    ("motion_sync", "--motion-sync"),
                    ("angle_snap", "--angle-snap"),
                    ("ripple", "--ripple"),
                ],
            )),
            Polling => self.write_changes(self.changed("polling", &[("polling", "")])),
            Lighting => self.write_changes(self.changed(
                "lighting",
                &[
                    ("light_mode", "--mode"),
                    ("light_color", "--color"),
                    ("light_speed", "--speed"),
                ],
            )),
            Power => self.write_changes(self.changed(
                "power",
                &[("sleep", "--sleep"), ("deep_sleep", "--deep-sleep")],
            )),
            Debounce => self.write_changes(self.changed("debounce", &[("debounce", "")])),
            Remap => {
                let button = self.view.remap_button.value();
                let action = match self.view.remap_action.value().as_str() {
                    "" => self.view.custom_action.text().trim().to_owned(),
                    name => name.to_owned(),
                };
                if button.is_empty() || action.is_empty() {
                    self.view.message.set_text("Choose a button and an action.");
                } else {
                    self.write(vec![
                        "button".into(),
                        "set".into(),
                        button.into(),
                        action.into(),
                    ]);
                }
            }
            Macro => {
                let button = self.view.macro_button.value();
                let kind = self.view.macro_kind.value();
                let mode = self.view.macro_mode.value();
                let payload = self.view.macro_payload.text();
                if button.is_empty() || kind.is_empty() || mode.is_empty() || payload.is_empty() {
                    self.view
                        .message
                        .set_text("Choose a button, enter a macro and select its playback mode.");
                } else {
                    self.write(vec![
                        "macro".into(),
                        button.into(),
                        format!("--{kind}={payload}").into(),
                        "--mode".into(),
                        mode.into(),
                        "--repeat".into(),
                        self.view.macro_repeat.value_as_int().to_string().into(),
                    ]);
                }
            }
            SwitchProfile | ProfileLimit => {
                let (command, picker) = if matches!(action, SwitchProfile) {
                    ("switch", &self.view.profile)
                } else {
                    ("max", &self.view.profile_limit)
                };
                let value = picker.value();
                if !value.is_empty() {
                    self.write(vec!["profile".into(), command.into(), value.into()]);
                }
            }
            Backup | Restore => self.choose_backup(matches!(action, Backup)),
        }
    }

    fn changed(&self, command: &str, fields: &[(&str, &str)]) -> Vec<OsString> {
        let mut args = vec![command.into()];
        let values = self.values.borrow();
        for &(key, flag) in fields {
            let mut value = self.view.field[key].value();
            if key == "stages" {
                value = value
                    .split(',')
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(",");
            }
            if !value.is_empty() && values.get(key) != Some(&value) {
                if !flag.is_empty() {
                    args.push(flag.into());
                }
                args.push(value.into());
            }
        }
        args
    }

    fn write_changes(self: &Rc<Self>, args: Vec<OsString>) {
        if args.len() == 1 {
            self.view
                .message
                .set_text("Change a value before applying.");
        } else {
            self.write(args);
        }
    }

    fn with_profile(&self, args: Vec<OsString>, verify: bool) -> Option<Vec<OsString>> {
        let values = self.values.borrow();
        let mut command = vec!["--expected-profile".into(), values.get("profile")?.into()];
        if verify {
            command.push("--verify".into());
        }
        command.extend(args);
        Some(command)
    }

    fn write(self: &Rc<Self>, args: Vec<OsString>) {
        let Some(args) = self.with_profile(args, true) else {
            return;
        };
        self.run(
            args,
            "Saving and checking the settings…",
            |this, result| match result {
                Ok(_) => this.refresh("Settings saved to the mouse."),
                Err(err) => this.view.message.set_text(&err),
            },
        );
    }

    fn choose_backup(self: &Rc<Self>, save: bool) {
        let dialog = gtk::FileDialog::builder()
            .modal(true)
            .title(if save {
                "Save profile backup"
            } else {
                "Restore profile backup"
            })
            .build();
        if save && let Some(profile) = self.values.borrow().get("profile") {
            dialog.set_initial_name(Some(&format!("profile-{profile}.g3backup")));
        }
        let settings = self.clone();
        let done = move |result: Result<gio::File, glib::Error>| {
            let path = match result {
                Ok(file) => match file.path() {
                    Some(path) => path,
                    None => {
                        settings
                            .view
                            .message
                            .set_text("Choose a backup on a local filesystem.");
                        return;
                    }
                },
                Err(err)
                    if err.matches(gtk::DialogError::Dismissed)
                        || err.matches(gtk::DialogError::Cancelled) =>
                {
                    return;
                }
                Err(err) => {
                    settings.view.message.set_text(err.message());
                    return;
                }
            };
            if !save {
                settings.write(vec!["restore".into(), path.into_os_string()]);
            } else if let Some(args) = settings.with_profile(
                vec!["backup".into(), "--output".into(), path.into_os_string()],
                false,
            ) {
                settings.run(args, "Saving profile backup…", |this, result| {
                    this.view
                        .message
                        .set_text(&result.unwrap_or_else(|err| err));
                });
            }
        };
        if save {
            dialog.save(Some(&self.view.window), gio::Cancellable::NONE, done);
        } else {
            dialog.open(Some(&self.view.window), gio::Cancellable::NONE, done);
        }
    }

    fn run(
        self: &Rc<Self>,
        args: Vec<OsString>,
        progress: &str,
        done: impl FnOnce(&Rc<Self>, CommandResult) + 'static,
    ) {
        let Some(node) = self.node.borrow().clone() else {
            return;
        };
        let mut command = vec![
            self.cli.as_os_str(),
            OsStr::new("--device"),
            node.as_os_str(),
        ];
        command.extend(args.iter().map(OsString::as_os_str));
        let process = match gio::Subprocess::newv(
            &command,
            gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE,
        ) {
            Ok(process) => process,
            Err(err) => {
                done(self, Err(err.to_string()));
                return;
            }
        };
        self.view.message.set_text(progress);
        self.set_busy(true);
        let settings = Rc::downgrade(self);
        let child = process.clone();
        process.communicate_utf8_async(None, gio::Cancellable::NONE, move |result| {
            if let Some(this) = settings.upgrade() {
                this.set_busy(false);
                let result = match result {
                    Ok((out, _)) if child.is_successful() => {
                        Ok(out.unwrap_or_default().trim_end_matches('\n').to_owned())
                    }
                    Ok((_, err)) => Err(err.filter(|s| !s.is_empty()).map_or_else(
                        || "The driver command failed.".into(),
                        |s| s.trim().to_owned(),
                    )),
                    Err(err) => Err(err.to_string()),
                };
                done(&this, result);
            }
        });
    }
}
