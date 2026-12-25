//! Window layout. Holds widgets only; behaviour lives in `main.rs`.

use adw::prelude::*;
use gtk::{gio, glib};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

use g3::protocol::{ACTIONS, DPI_MAX, DPI_MIN, MAX_DPI_STAGES, MAX_PROFILES, POLLING_RATES};

pub const BATTERY_CHECK: &str = "Show the latest battery reading";
pub const BUTTONS: &[(&str, &str)] = &[
    ("left", "Left click"),
    ("right", "Right click"),
    ("middle", "Middle click"),
    ("dpi", "DPI button"),
    ("forward", "Forward"),
    ("back", "Back"),
];
/// One editable setting, exchanged with `g3ctl` as text.
///
/// Controls cannot display every value a mouse may report, such as an unknown
/// timer encoding. An untouched field therefore returns exactly what was
/// loaded, so applying one change never rewrites a neighbouring setting.
pub struct Field {
    input: Input,
    loaded: RefCell<Option<Loaded>>,
}

struct Loaded {
    raw: String,
    shown: String,
}

enum Input {
    Choice(Choice),
    Spin(adw::SpinRow),
    Switch(adw::SwitchRow),
    Stages {
        count: adw::SpinRow,
        rows: Vec<adw::SpinRow>,
    },
}

impl Field {
    fn new(input: Input) -> Self {
        Self {
            input,
            loaded: RefCell::new(None),
        }
    }

    pub fn value(&self) -> String {
        let shown = self.input.get();
        match &*self.loaded.borrow() {
            Some(loaded) if loaded.shown == shown => loaded.raw.clone(),
            _ => shown,
        }
    }

    pub fn set(&self, raw: &str) {
        self.input.set(raw);
        self.loaded.replace(Some(Loaded {
            raw: raw.to_owned(),
            shown: self.input.get(),
        }));
    }
}

impl Input {
    fn get(&self) -> String {
        match self {
            Self::Choice(choice) => choice.value(),
            Self::Spin(row) => spin_text(row),
            Self::Switch(row) => if row.is_active() { "on" } else { "off" }.to_owned(),
            Self::Stages { count, rows } => rows
                .iter()
                .take(count.value() as usize)
                .map(spin_text)
                .collect::<Vec<_>>()
                .join(","),
        }
    }

    fn set(&self, raw: &str) {
        match self {
            Self::Choice(choice) => choice.select(raw),
            Self::Spin(row) => {
                if let Ok(value) = raw.parse() {
                    row.set_value(value);
                }
            }
            Self::Switch(row) => row.set_active(raw == "on"),
            Self::Stages { count, rows } => {
                let stages: Vec<f64> = raw.split(',').filter_map(|s| s.parse().ok()).collect();
                count.set_value(stages.len() as f64);
                for (row, dpi) in rows.iter().zip(stages) {
                    row.set_value(dpi);
                }
            }
        }
    }
}

fn spin_text(row: &adw::SpinRow) -> String {
    ((row.value() * 10.0).round() / 10.0).to_string()
}

/// A drop-down whose entries carry an ID separate from their label.
#[derive(Clone)]
pub struct Choice {
    // A gtk::DropDown or adw::ComboRow; both have the same `selected` property.
    widget: gtk::Widget,
    labels: gtk::StringList,
    ids: Rc<RefCell<Vec<String>>>,
}

impl Choice {
    fn drop_down() -> Self {
        let labels = gtk::StringList::new(&[]);
        let widget = gtk::DropDown::new(Some(labels.clone()), gtk::Expression::NONE);
        Self {
            widget: widget.upcast(),
            labels,
            ids: Default::default(),
        }
    }

    fn row(title: &str, options: &[(&str, &str)], placeholder: &str) -> (adw::ComboRow, Self) {
        let labels = gtk::StringList::new(&[]);
        let row = adw::ComboRow::builder().title(title).model(&labels).build();
        let choice = Self {
            widget: row.clone().upcast(),
            labels,
            ids: Default::default(),
        };
        choice.append("", placeholder);
        for (id, label) in options {
            choice.append(id, label);
        }
        (row, choice)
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
        let selected = self.widget.property::<u32>("selected");
        self.ids
            .borrow()
            .get(selected as usize)
            .cloned()
            .unwrap_or_default()
    }

    pub fn select(&self, value: &str) {
        let index = self.ids.borrow().iter().position(|id| id == value);
        self.widget
            .set_property("selected", index.unwrap_or(0) as u32);
    }

    pub fn connect_changed(&self, changed: impl Fn(String) + 'static) {
        let ids = self.ids.clone();
        self.widget
            .connect_notify_local(Some("selected"), move |widget, _| {
                let selected = widget.property::<u32>("selected");
                let value = ids.borrow().get(selected as usize).cloned();
                changed(value.unwrap_or_default());
            });
    }

    pub fn widget(&self) -> &gtk::Widget {
        &self.widget
    }
}

pub fn append_numbers(choice: &Choice, values: impl IntoIterator<Item = u32>, unit: &str) {
    for n in values {
        choice.append(&n.to_string(), &format!("{n}{unit}"));
    }
}

type NamedWidgets<T> = HashMap<&'static str, T>;

#[derive(Clone, Copy)]
pub enum Action {
    Dpi,
    Sensor,
    Polling,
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
    pub window: adw::ApplicationWindow,
    pub device: Choice,
    pub refresh: gtk::Button,
    pub settings: adw::ViewStack,
    pub battery: gtk::Button,
    pub battery_icon: gtk::Image,
    pub battery_text: gtk::Label,
    pub field: NamedWidgets<Field>,
    pub button_labels: NamedWidgets<gtk::Label>,
    pub remap_button: Choice,
    pub remap_action: Choice,
    pub custom_action: adw::EntryRow,
    pub macro_button: Choice,
    pub macro_kind: Choice,
    pub macro_payload: adw::EntryRow,
    pub macro_mode: Choice,
    pub macro_repeat: adw::SpinRow,
    pub profile: Choice,
    pub profile_limit: Choice,
    pub actions: Vec<(gtk::Button, Action)>,
    pages: gtk::Stack,
    placeholder: adw::StatusPage,
    toasts: adw::ToastOverlay,
    device_status: gtk::Label,
    progress: gtk::Label,
    spinner: gtk::Spinner,
}

impl View {
    pub fn new(app: &adw::Application) -> Self {
        let settings = adw::ViewStack::new();
        let mut form = Form::default();
        performance_page(&settings, &mut form);
        power_page(&settings, &mut form);
        let buttons = buttons_page(&settings, &mut form);
        let (profile, profile_limit) = profiles_page(&settings, &mut form);

        // Shown instead of the settings while there is nothing to edit.
        let placeholder = adw::StatusPage::builder()
            .icon_name("input-mouse-symbolic")
            .build();
        let pages = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .vexpand(true)
            .build();
        pages.add_named(&placeholder, Some("placeholder"));
        pages.add_named(&settings, Some("settings"));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&pages));

        let refresh = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text("Read the settings again")
            .build();
        let device = Choice::drop_down();
        device.widget().set_tooltip_text(Some("Mouse to configure"));
        let switcher = adw::ViewSwitcher::builder()
            .stack(&settings)
            .policy(adw::ViewSwitcherPolicy::Wide)
            .build();
        let header = adw::HeaderBar::builder().title_widget(&switcher).build();
        header.pack_start(&refresh);
        header.pack_start(device.widget());
        header.pack_end(&app_menu());

        let spinner = gtk::Spinner::builder().visible(false).build();
        let device_status = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["dim-label"])
            .build();
        let progress = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .visible(false)
            .build();
        let battery_icon = gtk::Image::from_icon_name("battery-missing-symbolic");
        let battery_text = gtk::Label::builder()
            .label("Battery —")
            .css_classes(["numeric"])
            .build();
        let charge = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        charge.append(&battery_icon);
        charge.append(&battery_text);
        let battery = gtk::Button::builder()
            .child(&charge)
            .css_classes(["flat"])
            .sensitive(false)
            .tooltip_text(BATTERY_CHECK)
            .build();
        let footer = gtk::Box::builder()
            .spacing(8)
            .margin_start(12)
            .margin_end(6)
            .margin_top(4)
            .margin_bottom(4)
            .build();
        footer.append(&spinner);
        footer.append(&progress);
        footer.append(&device_status);
        footer.append(&battery);

        let switcher_bar = adw::ViewSwitcherBar::builder().stack(&settings).build();
        let layout = adw::ToolbarView::builder()
            .content(&toasts)
            .bottom_bar_style(adw::ToolbarStyle::RaisedBorder)
            .build();
        layout.add_top_bar(&header);
        layout.add_bottom_bar(&footer);
        layout.add_bottom_bar(&switcher_bar);

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Attack Shark G3")
            .icon_name(super::APP_ID)
            .default_width(900)
            .default_height(760)
            .width_request(360)
            .height_request(400)
            .content(&layout)
            .build();
        // Move the page switcher to the bottom when the window is narrow.
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            760.0,
            adw::LengthUnit::Sp,
        ));
        narrow.add_setter(
            &header,
            "title-widget",
            Some(&None::<gtk::Widget>.to_value()),
        );
        narrow.add_setter(&switcher_bar, "reveal", Some(&true.to_value()));
        window.add_breakpoint(narrow);

        Self {
            window,
            device,
            refresh,
            settings,
            battery,
            battery_icon,
            battery_text,
            field: form.fields,
            button_labels: buttons.labels,
            remap_button: buttons.remap_button,
            remap_action: buttons.remap_action,
            custom_action: buttons.custom_action,
            macro_button: buttons.macro_button,
            macro_kind: buttons.macro_kind,
            macro_payload: buttons.macro_payload,
            macro_mode: buttons.macro_mode,
            macro_repeat: buttons.macro_repeat,
            profile,
            profile_limit,
            actions: form.actions,
            pages,
            placeholder,
            toasts,
            device_status,
            progress,
            spinner,
        }
    }

    pub fn show_settings(&self) {
        self.pages.set_visible_child_name("settings");
    }

    pub fn show_placeholder(&self, title: &str, description: &str) {
        self.placeholder.set_title(title);
        // The description is Pango markup, and errors may contain '<' or '&'.
        self.placeholder
            .set_description(Some(&glib::markup_escape_text(description)));
        self.pages.set_visible_child_name("placeholder");
    }

    pub fn set_device_status(&self, text: &str) {
        self.device_status.set_text(text);
    }

    pub fn set_progress(&self, text: &str) {
        self.progress.set_text(text);
    }

    pub fn set_busy(&self, busy: bool) {
        self.spinner.set_visible(busy);
        self.spinner.set_spinning(busy);
        self.progress.set_visible(busy);
        self.device_status.set_visible(!busy);
    }

    pub fn toast(&self, text: &str) {
        let toast = adw::Toast::builder()
            .title(text)
            .use_markup(false)
            .timeout(3)
            .build();
        self.toasts.add_toast(toast);
    }

    /// Errors can be long, so they get a dialog rather than a one-line toast.
    pub fn show_error(&self, heading: &str, details: &str) {
        let dialog = adw::AlertDialog::new(Some(heading), Some(details));
        dialog.add_response("close", "Close");
        dialog.present(Some(&self.window));
    }
}

pub fn show_about(parent: Option<&gtk::Window>) {
    adw::AboutDialog::builder()
        .application_name("Attack Shark G3")
        .application_icon(super::APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .developer_name("Attack Shark G3 Linux driver contributors")
        .comments("Configure the Attack Shark G3 gaming mouse. This is a community project, not affiliated with Attack Shark.")
        .license_type(gtk::License::MitX11)
        .build()
        .present(parent);
}

fn app_menu() -> gtk::MenuButton {
    let items = gio::Menu::new();
    items.append(Some("About Attack Shark G3"), Some("app.about"));
    items.append(Some("Quit"), Some("app.quit"));
    gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&items)
        .tooltip_text("Main menu")
        .primary(true)
        .build()
}

fn performance_page(stack: &adw::ViewStack, form: &mut Form) {
    let page = page(
        stack,
        "performance",
        "Performance",
        "preferences-system-symbolic",
    );

    let dpi = group(
        &page,
        "DPI stages",
        "The DPI button cycles through these stages.",
    );
    form.apply(&dpi, "Apply", Action::Dpi);
    let count = spin("Number of stages", 1.0, MAX_DPI_STAGES as f64, 1.0);
    dpi.add(&count);
    let (row, active) = Choice::row("Active stage", &[], "Unknown");
    dpi.add(&row);
    form.fields
        .insert("active", Field::new(Input::Choice(active.clone())));
    let rows: Vec<_> = (1..=MAX_DPI_STAGES)
        .map(|stage| {
            let row = spin(
                &format!("Stage {stage}"),
                f64::from(DPI_MIN),
                f64::from(DPI_MAX),
                50.0,
            );
            dpi.add(&row);
            row
        })
        .collect();
    let shown = rows.clone();
    let show_enabled = move |count: &adw::SpinRow| {
        let enabled = count.value() as u32;
        let previous = active.value();
        active.clear();
        append_numbers(&active, 1..=enabled, "");
        // Like Dpi::set_stages, fall back to stage 1 if the active stage was removed.
        active.select(&previous);
        for (i, row) in shown.iter().enumerate() {
            row.set_visible(i < enabled as usize);
        }
    };
    show_enabled(&count);
    count.connect_value_notify(show_enabled);
    form.fields
        .insert("stages", Field::new(Input::Stages { count, rows }));

    let sensor = group(&page, "Sensor", "");
    form.apply(&sensor, "Apply", Action::Sensor);
    form.number(&sensor, "Lift-off distance", "lod", [1, 2], " mm");
    for (key, title, subtitle) in [
        (
            "motion_sync",
            "Motion sync",
            "Align sensor readings with USB polls",
        ),
        (
            "angle_snap",
            "Angle snapping",
            "Straighten near-straight movement",
        ),
        ("ripple", "Ripple control", "Smooth jitter at high DPI"),
    ] {
        let row = adw::SwitchRow::builder()
            .title(title)
            .subtitle(subtitle)
            .build();
        sensor.add(&row);
        form.fields.insert(key, Field::new(Input::Switch(row)));
    }

    let polling = group(&page, "Polling rate", "");
    form.apply(&polling, "Apply", Action::Polling);
    form.number(
        &polling,
        "Report frequency",
        "polling",
        POLLING_RATES.iter().copied(),
        " Hz",
    );
}

fn power_page(stack: &adw::ViewStack, form: &mut Form) {
    let page = page(stack, "power", "Power", "battery-good-symbolic");

    let power = group(&page, "Power saving", "Minutes without movement.");
    form.apply(&power, "Apply", Action::Power);
    for (key, title, low, high, step) in [
        ("sleep", "Sleep after", 0.5, 30.0, 0.5),
        ("deep_sleep", "Deep sleep after", 1.0, 60.0, 1.0),
    ] {
        let row = spin(title, low, high, step);
        power.add(&row);
        form.fields.insert(key, Field::new(Input::Spin(row)));
    }
}

struct Buttons {
    labels: NamedWidgets<gtk::Label>,
    remap_button: Choice,
    remap_action: Choice,
    custom_action: adw::EntryRow,
    macro_button: Choice,
    macro_kind: Choice,
    macro_payload: adw::EntryRow,
    macro_mode: Choice,
    macro_repeat: adw::SpinRow,
}

fn buttons_page(stack: &adw::ViewStack, form: &mut Form) -> Buttons {
    let page = page(stack, "buttons", "Buttons", "input-mouse-symbolic");

    let assignments = group(&page, "Current assignments", "");
    let mut labels = HashMap::new();
    for &(key, title) in BUTTONS {
        let label = gtk::Label::builder()
            .label("—")
            .css_classes(["dim-label"])
            .build();
        let row = adw::ActionRow::builder().title(title).build();
        row.add_suffix(&label);
        assignments.add(&row);
        labels.insert(key, label);
    }

    let response = group(
        &page,
        "Button response",
        "Raise the debounce time if single clicks register twice.",
    );
    form.apply(&response, "Apply", Action::Debounce);
    form.number(
        &response,
        "Debounce",
        "debounce",
        (4..=50).step_by(2),
        " ms",
    );

    let remap = group(&page, "Remap a button", "");
    form.apply(&remap, "Assign", Action::Remap);
    let (row, remap_button) = Choice::row("Button", BUTTONS, "Choose a button");
    remap.add(&row);
    let (row, remap_action) = Choice::row("Action", &[], "Custom");
    for (name, _) in ACTIONS {
        remap_action.append(name, &name.replace('-', " "));
    }
    row.set_expression(Some(&gtk::PropertyExpression::new(
        gtk::StringObject::static_type(),
        gtk::Expression::NONE,
        "string",
    )));
    row.set_enable_search(true);
    remap.add(&row);
    let custom_action = adw::EntryRow::builder()
        .title("Custom action, for example key:ctrl+c")
        .build();
    remap.add(&custom_action);
    remap_action.connect_changed(glib::clone!(
        #[weak]
        custom_action,
        move |value| custom_action.set_visible(value.is_empty())
    ));

    let macros = group(
        &page,
        "Onboard macro",
        "Stored in the mouse, so it works on any computer.",
    );
    form.apply(&macros, "Save to mouse", Action::Macro);
    let (row, macro_button) = Choice::row("Button", BUTTONS, "Choose a button");
    macros.add(&row);
    let (row, macro_kind) = Choice::row(
        "Input type",
        &[("script", "Script"), ("text", "Type text (US layout)")],
        "Choose a type",
    );
    macros.add(&row);
    let macro_payload = adw::EntryRow::new();
    macros.add(&macro_payload);
    macro_kind.connect_changed(glib::clone!(
        #[weak]
        macro_payload,
        move |value| macro_payload.set_title(if value == "text" {
            "Text to type"
        } else {
            "Script, for example tap:a wait:500 tap:b"
        })
    ));
    macro_kind.select("script");
    let (row, macro_mode) = Choice::row(
        "Playback",
        &[
            ("once", "Fixed number of times"),
            ("toggle", "Until pressed again"),
            ("hold", "While held"),
        ],
        "Choose playback",
    );
    macros.add(&row);
    let macro_repeat = spin("Repetitions", 1.0, 255.0, 1.0);
    macros.add(&macro_repeat);
    macro_mode.connect_changed(glib::clone!(
        #[weak]
        macro_repeat,
        move |value| macro_repeat.set_visible(value == "once")
    ));
    macro_mode.select("once");

    Buttons {
        labels,
        remap_button,
        remap_action,
        custom_action,
        macro_button,
        macro_kind,
        macro_payload,
        macro_mode,
        macro_repeat,
    }
}

fn profiles_page(stack: &adw::ViewStack, form: &mut Form) -> (Choice, Choice) {
    let page = page(stack, "profiles", "Profiles", "user-bookmarks-symbolic");

    let profiles = group(
        &page,
        "Onboard profiles",
        "Every other page edits the active profile.",
    );
    let (row, profile) = Choice::row("Active profile", &[], "Choose a profile");
    row.add_suffix(&form.button("Switch", Action::SwitchProfile));
    profiles.add(&row);
    let (row, limit) = Choice::row("Profiles in rotation", &[], "Choose a limit");
    append_numbers(&limit, 1..=u32::from(MAX_PROFILES), "");
    row.add_suffix(&form.button("Set", Action::ProfileLimit));
    profiles.add(&row);

    let backup = group(
        &page,
        "Backup",
        "Includes DPI, sensor, power, polling and button settings. Macro recordings are not included.",
    );
    for (title, subtitle, label, action) in [
        (
            "Save a backup",
            "Write the active profile to a file",
            "Save…",
            Action::Backup,
        ),
        (
            "Restore a backup",
            "Replace the active profile with a saved one",
            "Restore…",
            Action::Restore,
        ),
    ] {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(subtitle)
            .build();
        row.add_suffix(&form.button(label, action));
        backup.add(&row);
    }
    (profile, limit)
}

fn page(stack: &adw::ViewStack, name: &str, title: &str, icon: &str) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    stack.add_titled_with_icon(&page, Some(name), title, icon);
    page
}

fn group(page: &adw::PreferencesPage, title: &str, description: &str) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).build();
    if !description.is_empty() {
        group.set_description(Some(description));
    }
    page.add(&group);
    group
}

fn spin(title: &str, low: f64, high: f64, step: f64) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(low, high, step);
    row.set_title(title);
    row.set_snap_to_ticks(true);
    row
}

#[derive(Default)]
struct Form {
    fields: NamedWidgets<Field>,
    actions: Vec<(gtk::Button, Action)>,
}

impl Form {
    fn number(
        &mut self,
        group: &adw::PreferencesGroup,
        title: &str,
        key: &'static str,
        values: impl IntoIterator<Item = u32>,
        unit: &str,
    ) {
        let (row, choice) = Choice::row(title, &[], "Unknown");
        append_numbers(&choice, values, unit);
        group.add(&row);
        self.fields.insert(key, Field::new(Input::Choice(choice)));
    }

    fn button(&mut self, label: &str, action: Action) -> gtk::Button {
        let button = gtk::Button::builder()
            .label(label)
            .valign(gtk::Align::Center)
            .build();
        self.actions.push((button.clone(), action));
        button
    }

    fn apply(&mut self, group: &adw::PreferencesGroup, label: &str, action: Action) {
        let button = self.button(label, action);
        button.add_css_class("suggested-action");
        group.set_header_suffix(Some(&button));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a display, run with xvfb-run"]
    fn active_stage_tracks_enabled_stages() {
        adw::init().unwrap();
        let mut form = Form::default();
        performance_page(&adw::ViewStack::new(), &mut form);
        let stages = &form.fields["stages"];
        let active = &form.fields["active"];
        stages.set("400,800,1600");
        active.set("3");
        let Input::Stages { count, .. } = &stages.input else {
            unreachable!()
        };
        count.set_value(4.0);
        assert_eq!(active.value(), "3");
        count.set_value(2.0);
        assert_eq!(active.value(), "1");
        assert_eq!(stages.value(), "400,800");
        active.input.set("3");
        assert_eq!(active.value(), "1");
    }
}
