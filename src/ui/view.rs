use gtk::{glib, prelude::*};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

pub const BATTERY_CHECK: &str = "Show the latest battery reading";
pub const BUTTONS: &[(&str, &str)] = &[
    ("left", "Left click"),
    ("right", "Right click"),
    ("middle", "Middle click"),
    ("dpi", "DPI button"),
    ("forward", "Forward"),
    ("back", "Back"),
];

const CSS: &str = "
.heading { font-size: 25px; font-weight: 800; }
.dim-label { opacity: 0.75; }
.panel { border: 1px solid alpha(@theme_fg_color, 0.16); border-radius: 12px;
         background: alpha(@theme_fg_color, 0.035); padding: 16px; }
.section { font-weight: 700; font-size: 16px; }
.footer { border-top: 1px solid alpha(@theme_fg_color, 0.16); padding: 12px 20px; }
.battery-icon { margin-right: 5px; }
";

pub enum Field {
    Entry(gtk::Entry),
    Choice(Choice),
}

impl Field {
    pub fn value(&self) -> String {
        match self {
            Self::Entry(entry) => entry.text().trim().to_owned(),
            Self::Choice(combo) => combo.value(),
        }
    }

    pub fn set(&self, value: &str) {
        match self {
            Self::Entry(entry) => entry.set_text(value),
            Self::Choice(combo) => combo.select(value),
        }
    }
}

#[derive(Clone)]
pub struct Choice {
    widget: gtk::DropDown,
    labels: gtk::StringList,
    ids: Rc<RefCell<Vec<String>>>,
}

impl Choice {
    pub fn new(options: &[(&str, &str)], placeholder: &str) -> Self {
        let labels = gtk::StringList::new(&[]);
        let widget = gtk::DropDown::new(Some(labels.clone()), gtk::Expression::NONE);
        let choice = Self {
            widget,
            labels,
            ids: Default::default(),
        };
        choice.append("", placeholder);
        for (id, label) in options {
            choice.append(id, label);
        }
        choice
    }

    pub fn append(&self, id: &str, label: &str) {
        self.ids.borrow_mut().push(id.to_owned());
        self.labels.append(label);
    }

    pub fn clear(&self) {
        self.ids.borrow_mut().clear();
        self.labels.splice(0, self.labels.n_items(), &[]);
    }

    pub fn value(&self) -> String {
        self.ids
            .borrow()
            .get(self.widget.selected() as usize)
            .cloned()
            .unwrap_or_default()
    }

    pub fn select(&self, value: &str) {
        let index = self
            .ids
            .borrow()
            .iter()
            .position(|id| id == value)
            .unwrap_or(0);
        self.widget.set_selected(index as u32);
    }

    pub fn connect_changed(&self, changed: impl Fn(String) + 'static) {
        let ids = self.ids.clone();
        self.widget.connect_selected_notify(move |widget| {
            let value = ids
                .borrow()
                .get(widget.selected() as usize)
                .cloned()
                .unwrap_or_default();
            changed(value);
        });
    }

    pub fn widget(&self) -> &gtk::DropDown {
        &self.widget
    }
}

pub fn append_numbers(combo: &Choice, values: impl IntoIterator<Item = u32>, unit: &str) {
    for n in values {
        combo.append(&n.to_string(), &format!("{n}{unit}"));
    }
}

type NamedWidgets<T> = HashMap<&'static str, T>;

#[derive(Clone, Copy)]
pub enum Action {
    Dpi,
    Sensor,
    Polling,
    Lighting,
    Power,
    Debounce,
    Remap,
    Macro,
    SwitchProfile,
    ProfileLimit,
    Backup,
    Restore,
}

pub struct View {
    pub window: gtk::ApplicationWindow,
    pub device_status: gtk::Label,
    pub device: Choice,
    pub refresh: gtk::Button,
    pub stack: gtk::Stack,
    pub message: gtk::Label,
    pub spinner: gtk::Spinner,
    pub battery: gtk::Button,
    pub battery_icon: gtk::Image,
    pub battery_text: gtk::Label,
    pub field: NamedWidgets<Field>,
    pub button_labels: NamedWidgets<gtk::Label>,
    pub remap_button: Choice,
    pub remap_action: Choice,
    pub custom_action: gtk::Entry,
    pub macro_button: Choice,
    pub macro_kind: Choice,
    pub macro_payload: gtk::Entry,
    pub macro_mode: Choice,
    pub macro_repeat: gtk::SpinButton,
    pub profile: Choice,
    pub profile_limit: Choice,
    pub actions: Vec<(gtk::Button, Action)>,
}

impl View {
    pub fn new(app: &gtk::Application) -> Self {
        use Action::*;
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Attack Shark G3")
            .default_width(780)
            .default_height(700)
            .build();

        let provider = gtk::CssProvider::new();
        provider.load_from_data(CSS);
        gtk::style_context_add_provider_for_display(
            &gtk::prelude::WidgetExt::display(&window),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        let header = gtk::HeaderBar::new();
        header.set_title_widget(Some(&gtk::Label::new(Some("Mouse Settings"))));
        let refresh = gtk::Button::with_label("Refresh");
        let menu = gio_menu();
        header.pack_end(&menu);
        header.pack_end(&refresh);
        window.set_titlebar(Some(&header));

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        window.set_child(Some(&root));
        let intro = gtk::Box::builder()
            .spacing(16)
            .margin_top(20)
            .margin_bottom(18)
            .margin_start(24)
            .margin_end(24)
            .build();
        let mouse = gtk::Image::from_icon_name("input-mouse-symbolic");
        mouse.set_pixel_size(36);
        intro.append(&mouse);
        let identity = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .hexpand(true)
            .build();
        let heading = text("Attack Shark G3");
        heading.add_css_class("heading");
        identity.append(&heading);
        let device_status = text("Detecting mouse…");
        device_status.add_css_class("dim-label");
        identity.append(&device_status);
        intro.append(&identity);
        let device = Choice::new(&[], "No device");
        device.widget().set_valign(gtk::Align::Center);
        intro.append(device.widget());
        root.append(&intro);

        let stack = gtk::Stack::builder()
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        let switcher = gtk::StackSwitcher::builder()
            .stack(&stack)
            .halign(gtk::Align::Center)
            .margin_bottom(4)
            .build();
        root.append(&switcher);
        root.append(&stack);

        let mut form = Form::default();
        let performance = page(&stack, "performance", "Performance");
        let grid = panel(&performance, "DPI stages");
        form.entry(&grid, 0, "DPI values", "stages", "800, 1600, 3200");
        form.number(&grid, 1, "Active stage", "active", 1..=8, "");
        let colors = gtk::Expander::new(Some("Stage indicator colors"));
        let color_grid = grid_with_spacing();
        color_grid.set_margin_top(12);
        for (i, key) in super::STAGE_COLORS.iter().enumerate() {
            form.entry(
                &color_grid,
                i as i32,
                &format!("Stage {} · hex", i + 1),
                key,
                "RRGGBB",
            );
        }
        colors.set_child(Some(&color_grid));
        grid.attach(&colors, 0, 2, 2, 1);
        form.apply(&grid, 3, "Apply DPI", Dpi);

        let grid = panel(&performance, "Sensor");
        form.number(&grid, 0, "Lift-off distance", "lod", [1, 2], " mm");
        for (i, (key, label)) in [
            ("motion_sync", "Motion sync"),
            ("angle_snap", "Angle snapping"),
            ("ripple", "Ripple control"),
        ]
        .into_iter()
        .enumerate()
        {
            form.choice(
                &grid,
                i as i32 + 1,
                label,
                key,
                &[("off", "Off"), ("on", "On")],
            );
        }
        form.apply(&grid, 4, "Apply sensor settings", Sensor);

        let grid = panel(&performance, "Polling rate");
        form.number(
            &grid,
            0,
            "Report frequency",
            "polling",
            g3::protocol::POLLING_RATES.iter().copied(),
            " Hz",
        );
        form.apply(&grid, 1, "Apply rate", Polling);

        let preferences = page(&stack, "preferences", "Lighting & Power");
        let grid = panel(&preferences, "Lighting");
        form.choice(
            &grid,
            0,
            "Mode",
            "light_mode",
            &[
                ("off", "Off"),
                ("static", "Static"),
                ("breathing", "Breathing"),
                ("neon", "Neon"),
                ("color-breathing", "Color breathing"),
                ("static-dpi", "Static DPI"),
                ("breathing-dpi", "Breathing DPI"),
            ],
        );
        form.entry(&grid, 1, "Color · hex", "light_color", "RRGGBB");
        form.number(&grid, 2, "Animation speed", "light_speed", 1..=5, "");
        form.apply(&grid, 3, "Apply lighting", Lighting);

        let grid = panel(&preferences, "Power saving");
        form.entry(&grid, 0, "Sleep after · minutes", "sleep", "0.5–30");
        form.entry(&grid, 1, "Deep sleep after · minutes", "deep_sleep", "1–60");
        form.apply(&grid, 2, "Apply timers", Power);

        let grid = panel(&preferences, "Button response");
        form.number(&grid, 0, "Debounce", "debounce", (4..=50).step_by(2), " ms");
        form.apply(&grid, 1, "Apply debounce", Debounce);

        let buttons = page(&stack, "buttons", "Buttons");
        let grid = panel(&buttons, "Button assignments");
        let mut button_labels = HashMap::new();
        for (i, &(key, title)) in BUTTONS.iter().enumerate() {
            let value = text("—");
            value.add_css_class("dim-label");
            row(&grid, i as i32, title, &value);
            button_labels.insert(key, value);
        }
        let grid = panel(&buttons, "Remap a button");
        let remap_button = Choice::new(BUTTONS, "Choose a button");
        let remap_action = Choice::new(&[], "Custom shortcut or action");
        for (name, _) in g3::protocol::ACTIONS {
            remap_action.append(name, &name.replace('-', " "));
        }
        let custom_action = gtk::Entry::builder().placeholder_text("key:ctrl+c").build();
        row(&grid, 0, "Button", remap_button.widget());
        row(&grid, 1, "Action", remap_action.widget());
        row(&grid, 2, "Custom action", &custom_action);
        remap_action.connect_changed(glib::clone!(
            #[weak]
            custom_action,
            move |value| {
                custom_action.set_sensitive(value.is_empty());
            }
        ));
        form.apply(&grid, 3, "Assign action", Remap);

        let grid = panel(&buttons, "Onboard macro");
        let macro_button = Choice::new(BUTTONS, "Choose a button");
        let macro_kind = Choice::new(
            &[("script", "Script"), ("text", "Type text · US layout")],
            "Choose input type",
        );
        macro_kind.select("script");
        let macro_payload = gtk::Entry::builder()
            .placeholder_text("tap:a wait:500 tap:b")
            .build();
        let macro_mode = Choice::new(
            &[
                ("once", "Repeat count"),
                ("toggle", "Toggle"),
                ("hold", "While held"),
            ],
            "Choose playback",
        );
        macro_mode.select("once");
        let macro_repeat = gtk::SpinButton::with_range(1.0, 255.0, 1.0);
        macro_kind.connect_changed(glib::clone!(
            #[weak]
            macro_payload,
            move |value| {
                let hint = if value == "text" {
                    "Text to type"
                } else {
                    "tap:a wait:500 tap:b"
                };
                macro_payload.set_placeholder_text(Some(hint));
            }
        ));
        macro_mode.connect_changed(glib::clone!(
            #[weak]
            macro_repeat,
            move |value| {
                macro_repeat.set_sensitive(value == "once");
            }
        ));
        row(&grid, 0, "Button", macro_button.widget());
        row(&grid, 1, "Input type", macro_kind.widget());
        row(&grid, 2, "Macro", &macro_payload);
        row(&grid, 3, "Playback", macro_mode.widget());
        row(&grid, 4, "Repetitions", &macro_repeat);
        form.apply(&grid, 5, "Save macro", Macro);

        let profiles = page(&stack, "profiles", "Profiles & Backup");
        let grid = panel(&profiles, "Onboard profiles");
        let profile = Choice::new(&[], "Choose a profile");
        let profile_limit = Choice::new(&[], "Choose a limit");
        append_numbers(
            &profile_limit,
            1..=u32::from(g3::protocol::MAX_PROFILES),
            "",
        );
        row(&grid, 0, "Active profile", profile.widget());
        form.apply(&grid, 1, "Switch profile", SwitchProfile);
        row(&grid, 2, "Profiles in rotation", profile_limit.widget());
        form.apply(&grid, 3, "Apply profile limit", ProfileLimit);
        let grid = panel(&profiles, "Profile backup");
        let explanation = text(
            "Backups include DPI, sensor, preferences, polling and button bindings. Macro recordings are stored separately by the mouse.",
        );
        explanation.add_css_class("dim-label");
        grid.attach(&explanation, 0, 0, 2, 1);
        let files = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        for (title, action) in [("Save backup…", Backup), ("Restore backup…", Restore)] {
            let button = gtk::Button::with_label(title);
            files.append(&button);
            form.actions.push((button, action));
        }
        grid.attach(&files, 0, 1, 2, 1);

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        footer.add_css_class("footer");
        let spinner = gtk::Spinner::builder()
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        footer.append(&spinner);
        let message = text("Connect your mouse or receiver.");
        message.set_hexpand(true);
        message.set_selectable(true);
        footer.append(&message);
        let battery = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .sensitive(false)
            .build();
        let charge = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        let battery_icon = gtk::Image::from_icon_name("battery-missing-symbolic");
        battery_icon.add_css_class("battery-icon");
        let battery_text = gtk::Label::new(Some("Battery —"));
        charge.append(&battery_icon);
        charge.append(&battery_text);
        battery.set_child(Some(&charge));
        battery.set_tooltip_text(Some(BATTERY_CHECK));
        footer.append(&battery);
        root.append(&footer);

        Self {
            window,
            device_status,
            device,
            refresh,
            stack,
            message,
            spinner,
            battery,
            battery_icon,
            battery_text,
            field: form.fields,
            button_labels,
            remap_button,
            remap_action,
            custom_action,
            macro_button,
            macro_kind,
            macro_payload,
            macro_mode,
            macro_repeat,
            profile,
            profile_limit,
            actions: form.actions,
        }
    }
}

fn gio_menu() -> gtk::MenuButton {
    let items = gtk::gio::Menu::new();
    items.append(Some("Quit"), Some("app.quit"));
    gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&items)
        .tooltip_text("App menu")
        .build()
}

fn text(value: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(value)
        .xalign(0.0)
        .wrap(true)
        .build()
}

fn page(stack: &gtk::Stack, name: &str, title: &str) -> gtk::Box {
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(24)
        .margin_end(24)
        .build();
    scroll.set_child(Some(&content));
    stack.add_titled(&scroll, Some(name), title);
    content
}

fn grid_with_spacing() -> gtk::Grid {
    gtk::Grid::builder()
        .column_spacing(18)
        .row_spacing(9)
        .build()
}

fn panel(page: &gtk::Box, title: &str) -> gtk::Grid {
    let panel = gtk::Box::new(gtk::Orientation::Vertical, 14);
    panel.add_css_class("panel");
    let heading = text(title);
    heading.add_css_class("section");
    panel.append(&heading);
    let grid = grid_with_spacing();
    panel.append(&grid);
    page.append(&panel);
    grid
}

fn row(grid: &gtk::Grid, row: i32, title: &str, widget: &impl IsA<gtk::Widget>) {
    grid.attach(&text(title), 0, row, 1, 1);
    widget.set_hexpand(true);
    grid.attach(widget, 1, row, 1, 1);
}

#[derive(Default)]
struct Form {
    fields: NamedWidgets<Field>,
    actions: Vec<(gtk::Button, Action)>,
}

impl Form {
    fn entry(&mut self, grid: &gtk::Grid, y: i32, title: &str, key: &'static str, hint: &str) {
        let entry = gtk::Entry::builder().placeholder_text(hint).build();
        row(grid, y, title, &entry);
        self.fields.insert(key, Field::Entry(entry));
    }
    fn choice(
        &mut self,
        grid: &gtk::Grid,
        y: i32,
        title: &str,
        key: &'static str,
        options: &[(&str, &str)],
    ) {
        let combo = Choice::new(options, "Unknown");
        row(grid, y, title, combo.widget());
        self.fields.insert(key, Field::Choice(combo));
    }
    fn number(
        &mut self,
        grid: &gtk::Grid,
        y: i32,
        title: &str,
        key: &'static str,
        values: impl IntoIterator<Item = u32>,
        unit: &str,
    ) {
        let combo = Choice::new(&[], "Unknown");
        append_numbers(&combo, values, unit);
        row(grid, y, title, combo.widget());
        self.fields.insert(key, Field::Choice(combo));
    }
    fn apply(&mut self, grid: &gtk::Grid, y: i32, title: &str, action: Action) {
        let button = gtk::Button::builder()
            .label(title)
            .halign(gtk::Align::End)
            .build();
        button.add_css_class("suggested-action");
        grid.attach(&button, 0, y, 2, 1);
        self.actions.push((button, action));
    }
}
