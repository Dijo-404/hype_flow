use crate::{audio, config::Config, learned::Learned, setup};
use gtk::{gdk, gio, glib, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

mod voice;
use voice::Voice;

pub const SETUP_MESSAGE: &str = "Download the speech model to get started";
pub const PAGES: [(&str, &str, &str); 6] = [
    ("general", "General", "preferences-system-symbolic"),
    ("shortcuts", "Shortcuts", "input-keyboard-symbolic"),
    (
        "vocabulary",
        "Vocabulary",
        "accessories-dictionary-symbolic",
    ),
    ("cleanup", "Text cleanup", "edit-clear-symbolic"),
    ("model", "Speech model", "audio-input-microphone-symbolic"),
    ("advanced", "Advanced", "emblem-system-symbolic"),
];

pub struct ShortcutCapture {
    pub button: gtk::Button,
    title: String,
    value: RefCell<String>,
    recording: Cell<bool>,
    surface: RefCell<Option<gdk::Toplevel>>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
}

impl ShortcutCapture {
    fn new(title: &str, value: &str) -> Rc<Self> {
        let capture = Rc::new(Self {
            button: gtk::Button::builder().width_request(184).build(),
            title: title.into(),
            value: RefCell::new(value.into()),
            recording: Cell::new(false),
            surface: RefCell::new(None),
            changed: RefCell::new(None),
        });
        capture
            .button
            .set_tooltip_text(Some("Click, then press your shortcut. Escape cancels."));
        let weak = Rc::downgrade(&capture);
        capture.button.connect_clicked(move |_| {
            if let Some(capture) = weak.upgrade() {
                if capture.recording.get() {
                    capture.cancel();
                    return;
                }
                capture.button.grab_focus();
                capture.recording.set(true);
                capture.label("Press keys…");
                if let Some(surface) = capture
                    .button
                    .native()
                    .and_then(|native| native.surface())
                    .and_then(|surface| surface.downcast::<gdk::Toplevel>().ok())
                {
                    surface.inhibit_system_shortcuts(None::<gdk::Event>);
                    *capture.surface.borrow_mut() = Some(surface);
                }
            }
        });
        let weak = Rc::downgrade(&capture);
        capture.button.connect_has_focus_notify(move |button| {
            if !button.has_focus()
                && let Some(capture) = weak.upgrade()
            {
                capture.cancel();
            }
        });
        capture
    }

    fn label(&self, label: &str) {
        self.button.set_label(label);
        self.button
            .update_property(&[gtk::accessible::Property::Label(&format!(
                "{} shortcut: {label}",
                self.title
            ))]);
    }

    fn cancel(&self) {
        self.recording.set(false);
        if let Some(surface) = self.surface.borrow_mut().take() {
            surface.restore_system_shortcuts();
        }
        self.label(&shortcut_label(&self.value.borrow()));
    }

    fn key_pressed(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        if !self.recording.get() {
            return false;
        }
        let mut parts = Vec::new();
        for (mask, name) in [
            (gdk::ModifierType::SUPER_MASK, "Super"),
            (gdk::ModifierType::CONTROL_MASK, "Ctrl"),
            (gdk::ModifierType::ALT_MASK, "Alt"),
            (gdk::ModifierType::SHIFT_MASK, "Shift"),
        ] {
            if modifiers.contains(mask) {
                parts.push(name.to_owned());
            }
        }
        if key == gdk::Key::Escape && parts.is_empty() {
            self.cancel();
            return true;
        }
        if matches!(
            key,
            gdk::Key::Shift_L
                | gdk::Key::Shift_R
                | gdk::Key::Control_L
                | gdk::Key::Control_R
                | gdk::Key::Alt_L
                | gdk::Key::Alt_R
                | gdk::Key::Super_L
                | gdk::Key::Super_R
                | gdk::Key::Meta_L
                | gdk::Key::Meta_R
                | gdk::Key::Hyper_L
                | gdk::Key::Hyper_R
                | gdk::Key::ISO_Level3_Shift
                | gdk::Key::ISO_Level5_Shift
        ) {
            return true;
        }
        if parts.is_empty() {
            self.label("Add Ctrl, Alt or Super");
            return true;
        }
        if let Some(key) = key.to_lower().name() {
            parts.push(key.to_string());
            if let Ok(value) = crate::shortcuts::normalize(&parts.join("+")) {
                let changed = *self.value.borrow() != value;
                *self.value.borrow_mut() = value;
                self.cancel();
                if changed && let Some(changed) = &*self.changed.borrow() {
                    changed();
                }
            }
        }
        true
    }
}

impl Drop for ShortcutCapture {
    fn drop(&mut self) {
        if let Some(surface) = self.surface.get_mut().take() {
            surface.restore_system_shortcuts();
        }
    }
}

fn shortcut_label(shortcut: &str) -> String {
    let parts: Vec<_> = shortcut
        .split('+')
        .map(|part| match part {
            "Mod" => "Super".into(),
            key if key.len() == 1 => key.to_uppercase(),
            key => key.into(),
        })
        .collect();
    parts.join(" + ")
}

fn fix_word(group: &gtk::Box, rules: &gtk::TextBuffer, enabled: &gtk::Switch) {
    let hint = |enabled: &gtk::Switch| {
        if enabled.is_active() {
            "If a word keeps coming out wrong, add it here."
        } else {
            "Turn on “Use my words and corrections” in Advanced to add words here."
        }
    };
    let body = panel_body(group);
    let note = label(hint(enabled), "muted");
    body.append(&note);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let entry = |hint: &str| {
        let entry = gtk::Entry::builder()
            .placeholder_text(hint)
            .hexpand(true)
            .build();
        entry.update_property(&[gtk::accessible::Property::Label(hint)]);
        line.append(&entry);
        entry
    };
    let heard = entry("What it typed");
    let wanted = entry("What you said");
    let add = gtk::Button::with_label("Add");
    line.append(&add);
    body.append(&line);
    enabled
        .bind_property("active", &line, "sensitive")
        .sync_create()
        .build();
    {
        let note = note.clone();
        enabled.connect_active_notify(move |enabled| {
            note.set_text(hint(enabled));
            note.remove_css_class("error");
        });
    }
    {
        let add = add.clone();
        wanted.connect_activate(move |_| add.emit_clicked());
    }
    let rules = rules.clone();
    add.connect_clicked(move |_| {
        let current = rules.text(&rules.start_iter(), &rules.end_iter(), false);
        match add_correction(&current, &heard.text(), &wanted.text()) {
            Ok(updated) => {
                let word = heard.text();
                let word = word.trim();
                note.set_text(&if crate::cleanup::is_common_word(word) {
                    format!("Added. “{word}” is an everyday word, so it will change every time. To change it in one phrase only, add the word beside it too, like “grammar collection”. Save changes to use it.")
                } else {
                    "Added. Save changes to use it. To change or remove it, open Advanced.".into()
                });
                note.remove_css_class("error");
                rules.set_text(&updated);
                heard.set_text("");
                wanted.set_text("");
                heard.grab_focus();
            }
            Err(error) => {
                note.set_text(&format!("{error:#}"));
                note.add_css_class("error");
            }
        }
    });
}

fn add_correction(rules: &str, heard: &str, wanted: &str) -> anyhow::Result<String> {
    let (heard, wanted) = (heard.trim(), wanted.trim());
    anyhow::ensure!(
        !heard.is_empty() && !wanted.is_empty() && !heard.contains("=>"),
        "Fill in both boxes."
    );
    anyhow::ensure!(
        !rules
            .lines()
            .filter_map(|line| line.split_once("=>"))
            .any(|(known, _)| known.trim().to_lowercase() == heard.to_lowercase()),
        "You already have a correction for “{heard}”."
    );
    let rules = rules.trim_end();
    let separator = if rules.is_empty() { "" } else { "\n" };
    let updated = format!("{rules}{separator}{heard} => {wanted}");
    crate::cleanup::corrections(&updated)?;
    Ok(updated)
}

fn learned_words(
    page: &gtk::Box,
    learned: Arc<Learned>,
    active: bool,
) -> (gtk::Switch, Rc<dyn Fn()>) {
    fn fill(list: &gtk::Box, learned: &Arc<Learned>) {
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
        let (words, alone) = (learned.active(), learned.alone());
        if words.is_empty() && alone.is_empty() {
            let note = label(
                if learned.damaged() {
                    "Saved words could not be read, so learning is off. Forget all starts again."
                } else {
                    "Nothing learned yet."
                },
                "muted",
            );
            note.add_css_class("panel-body");
            list.append(&note);
        }
        for term in words {
            let heard = term.heard_as();
            let detail = if heard.is_empty() {
                "Not replaced yet. If it stays wrong, add it under Your words.".into()
            } else {
                format!("Heard as: {}", heard.join(", "))
            };
            let remove = action_button();
            remove.set_label("Remove for good");
            setting(list, &term.word, &detail, &remove);
            remove.update_property(&[gtk::accessible::Property::Label(&format!(
                "Remove {} for good",
                term.word
            ))]);
            let (list, learned) = (list.clone(), learned.clone());
            remove.connect_clicked(move |_| {
                let result = learned.remove(&term.word);
                fill(&list, &learned);
                report(&list, result);
            });
        }
        let taught = !alone.is_empty();
        for (heard, word) in alone {
            let remove = action_button();
            remove.set_label("Remove");
            let detail = format!("Written when you say only “{heard}”.");
            setting(list, &word, &detail, &remove);
            remove.update_property(&[gtk::accessible::Property::Label(&format!(
                "Remove “{heard}” for {word}"
            ))]);
            let (list, learned) = (list.clone(), learned.clone());
            remove.connect_clicked(move |_| {
                let result = learned.forget_alone(Some(&heard));
                fill(&list, &learned);
                report(&list, result);
            });
        }
        if taught {
            let reset = action_button();
            reset.set_label("Reset");
            let detail = "Forgets what you chose in Voice setup, all of it.";
            setting(list, "Reset voice setup", detail, &reset);
            let (list, learned) = (list.clone(), learned.clone());
            reset.connect_clicked(move |_| {
                let result = learned.forget_alone(None);
                fill(&list, &learned);
                report(&list, result);
            });
        }
        if learned.is_empty() {
            return;
        }
        let forget = action_button();
        forget.set_label("Forget all");
        forget.add_css_class("destructive-action");
        setting(
            list,
            "Forget learned words",
            "Deletes everything learned so far, voice setup too.",
            &forget,
        );
        let (list, learned) = (list.clone(), learned.clone());
        forget.connect_clicked(move |_| {
            let result = learned.forget_all();
            fill(&list, &learned);
            report(&list, result);
        });
    }
    fn report(list: &gtk::Box, result: anyhow::Result<()>) {
        if let Err(error) = result {
            list.append(&label(
                &format!("Could not update the saved words: {error:#}"),
                "muted",
            ));
        }
    }
    let group = section(page, "Learned words");
    let switch = gtk::Switch::builder().active(active).build();
    setting(
        &group,
        "Learn from my corrections",
        "Fix a wrong word in the text you dictated, then copy the text. Hype Flow then fixes many names for you, some after a second time. Words are saved only on this computer.",
        &switch,
    );
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    group.append(&list);
    let shown = (list.clone(), learned.clone());
    list.connect_map(move |list| fill(list, &learned));
    (switch, Rc::new(move || fill(&shown.0, &shown.1)))
}

#[derive(Clone)]
pub enum Control {
    Switch(gtk::Switch),
    Entry(gtk::Entry),
    Text(gtk::TextBuffer),
    Number(gtk::SpinButton),
    Choice(gtk::DropDown, RefCell<Vec<String>>),
    Shortcut(Rc<ShortcutCapture>),
}

impl Control {
    fn value(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Self::Switch(widget) => json!(widget.is_active()),
            Self::Entry(widget) => json!(widget.text().as_str()),
            Self::Shortcut(capture) => json!(*capture.value.borrow()),
            Self::Text(buffer) => json!(
                buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), true)
                    .as_str()
            ),
            Self::Number(widget) => json!((widget.value() * 1e4).round() / 1e4),
            Self::Choice(widget, values) => json!(
                values
                    .borrow()
                    .get(widget.selected() as usize)
                    .cloned()
                    .unwrap_or_default()
            ),
        }
    }

    fn connect_changed(&self, changed: Rc<dyn Fn()>) {
        match self {
            Self::Switch(widget) => {
                widget.connect_active_notify(move |_| changed());
            }
            Self::Entry(widget) => {
                widget.connect_changed(move |_| changed());
            }
            Self::Shortcut(capture) => {
                *capture.changed.borrow_mut() = Some(changed);
            }
            Self::Text(buffer) => {
                buffer.connect_changed(move |_| changed());
            }
            Self::Number(widget) => {
                widget.connect_value_changed(move |_| changed());
            }
            Self::Choice(widget, _) => {
                widget.connect_selected_notify(move |_| changed());
            }
        }
    }
}

pub struct Home {
    pub window: gtk::ApplicationWindow,
    pub stack: gtk::Stack,
    pub navigation: gtk::ListBox,
    pub controls: Vec<(String, Control)>,
    pub save_button: gtk::Button,
    pub status: gtk::Label,
    pub badge: gtk::Label,
    pub download_button: gtk::Button,
    values: RefCell<Config>,
    model_status: gtk::Label,
    model_detail: gtk::Label,
    repair_title: gtk::Label,
    repair_detail: gtk::Label,
    repair_button: gtk::Button,
    recent: Vec<(&'static str, &'static str, gtk::Box, gtk::Button)>,
    recent_group: gtk::Box,
    model_ready: Cell<bool>,
    downloading: Cell<bool>,
    refreshing: Cell<bool>,
    invalid: Cell<bool>,
    confirming: RefCell<HashMap<&'static str, glib::SourceId>>,
    status_dot: gtk::Box,
    sidebar: gtk::Box,
    navigation_labels: Vec<gtk::Label>,
    compact: Cell<bool>,
    title: gtk::Label,
    pub voice: Rc<Voice>,
}

fn label(text: &str, class: &str) -> gtk::Label {
    let widget = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(60)
        .build();
    if !class.is_empty() {
        widget.add_css_class(class);
    }
    widget
}

fn input_choices(sources: Vec<(String, String)>, keep: &[&str]) -> Vec<(String, String)> {
    let mut choices = vec![("auto".to_string(), "System default".to_string())];
    choices.extend(sources.into_iter().map(|(id, name)| {
        let letters: Vec<char> = name.chars().collect();
        if letters.len() <= 32 {
            return (id, name);
        }
        let (start, end) = (&letters[..12], &letters[letters.len() - 19..]);
        (id, start.iter().chain(&['…']).chain(end).collect())
    }));
    for id in keep {
        if !choices.iter().any(|(key, _)| key == id) {
            choices.push((id.to_string(), "Saved microphone (not connected)".into()));
        }
    }
    choices
}

fn section(page: &gtk::Box, title: &str) -> gtk::Box {
    let heading = label(title, "section-title");
    page.append(&heading);
    let group = gtk::Box::new(gtk::Orientation::Vertical, 0);
    group.add_css_class("settings-panel");
    page.append(&group);
    group
}

fn part(panel: &gtk::Box) -> gtk::Box {
    let part = gtk::Box::new(gtk::Orientation::Vertical, 0);
    panel.append(&part);
    part
}

fn panel_body(group: &gtk::Box) -> gtk::Box {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.add_css_class("setting-row");
    body.add_css_class("panel-body");
    group.append(&body);
    body
}

fn caption(title: &gtk::Label, detail: &gtk::Label) -> gtk::Box {
    let text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    text.append(title);
    detail.set_visible(!detail.text().is_empty());
    text.append(detail);
    text
}

fn row(group: &gtk::Box, text: &gtk::Box, control: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("setting-row");
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    row.append(text);
    control.set_valign(gtk::Align::Center);
    control.set_halign(gtk::Align::End);
    row.append(control);
    group.append(&row);
    row
}

fn setting(
    group: &gtk::Box,
    title: &str,
    detail: &str,
    control: &impl IsA<gtk::Widget>,
) -> gtk::Box {
    control
        .as_ref()
        .update_property(&[gtk::accessible::Property::Label(title)]);
    let text = caption(&label(title, ""), &label(detail, "muted"));
    row(group, &text, control)
}

fn action_button() -> gtk::Button {
    gtk::Button::builder().width_request(184).build()
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .chain(chars)
        .collect()
}

fn sentences(message: &str) -> String {
    if !message.contains(" · ") {
        return message.into();
    }
    let parts: Vec<_> = message
        .split(" · ")
        .map(|part| format!("{}.", capitalized(part.trim_end_matches('.'))))
        .collect();
    parts.join(" ")
}

fn relabel(button: &gtk::Button, title: &str, text: &str) {
    button.set_label(text);
    button.remove_css_class("saved");
    button.update_property(&[gtk::accessible::Property::Label(&format!(
        "{title}: {text}"
    ))]);
}

impl Home {
    pub fn new(
        app: &gtk::Application,
        values: &Config,
        learned: Arc<Learned>,
        action: Rc<dyn Fn(&str)>,
        save: Rc<dyn Fn(Config) -> bool>,
    ) -> Rc<Self> {
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("../assets/settings.css"));
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Hype Flow")
            .default_width(960)
            .default_height(680)
            .hide_on_close(true)
            .decorated(false)
            .build();
        window.set_size_request(620, 480);
        window.set_widget_name("hype-settings");
        let shell = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 14);
        sidebar.set_widget_name("settings-sidebar");
        sidebar.set_size_request(200, -1);
        shell.append(&sidebar);
        let lights = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        lights.add_css_class("traffic-lights");
        for (name, glyph, description) in [
            ("close", "×", "Close window (Ctrl+W)"),
            ("zoom", "+", "Maximize"),
        ] {
            let button = gtk::Button::with_label(glyph);
            button.add_css_class("traffic");
            button.add_css_class(name);
            button.set_tooltip_text(Some(description));
            button.set_focusable(false);
            button.update_property(&[gtk::accessible::Property::Label(description)]);
            let window = window.downgrade();
            button.connect_clicked(move |_| {
                if let Some(window) = window.upgrade() {
                    if name == "close" {
                        window.set_visible(false);
                    } else if window.is_maximized() {
                        window.unmaximize();
                    } else {
                        window.maximize();
                    }
                }
            });
            lights.append(&button);
        }
        let handle = gtk::WindowHandle::new();
        handle.set_child(Some(&lights));
        sidebar.append(&handle);
        let brand = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        brand.add_css_class("brand");
        let bytes = glib::Bytes::from_static(include_bytes!("../assets/logo.svg"));
        let icon = gdk::Texture::from_bytes(&bytes).ok();
        let image = gtk::Image::from_paintable(icon.as_ref());
        image.set_pixel_size(30);
        brand.append(&image);
        let brand_name = label("Hype Flow", "brand-name");
        brand.append(&brand_name);
        sidebar.append(&brand);
        let navigation = gtk::ListBox::new();
        navigation.set_widget_name("settings-navigation");
        navigation.set_selection_mode(gtk::SelectionMode::Single);
        sidebar.append(&navigation);
        let mut navigation_labels = vec![brand_name];
        for (index, (_, title, icon)) in PAGES.iter().enumerate() {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 9);
            let image = gtk::Image::from_icon_name(icon);
            image.add_css_class("tile");
            image.add_css_class(["gray", "indigo", "orange", "green", "blue", "graphite"][index]);
            content.append(&image);
            let text = label(title, "");
            navigation_labels.push(text.clone());
            content.append(&text);
            let item = gtk::ListBoxRow::new();
            item.set_tooltip_text(Some(title));
            item.set_has_tooltip(false);
            item.set_child(Some(&content));
            navigation.append(&item);
        }
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.set_widget_name("settings-content");
        content.set_hexpand(true);
        shell.append(&content);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.add_css_class("page-header");
        let title = label("General", "page-title");
        title.set_hexpand(true);
        header.append(&title);
        let status_dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        status_dot.add_css_class("status-dot");
        status_dot.add_css_class("busy");
        status_dot.set_valign(gtk::Align::Center);
        header.append(&status_dot);
        let badge = label("Getting ready", "muted");
        header.append(&badge);
        content.append(&header);
        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(120)
            .vexpand(true)
            .build();
        content.append(&stack);
        let [
            general,
            shortcut_page,
            vocabulary,
            cleanup,
            model_page,
            advanced,
        ] = PAGES.map(|(name, _, _)| {
            let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
            page.add_css_class("settings-page");
            let scroll = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&page)
                .build();
            stack.add_named(&scroll, Some(name));
            page
        });
        let mut controls = Vec::new();
        let mut dependents: Vec<(&str, gtk::Widget)> = Vec::new();
        let dictation = section(&general, "Dictation");
        let audio_panel = section(&general, "Microphone and sound");
        let (microphone, sound) = (part(&audio_panel), part(&audio_panel));
        let recent_group = section(&general, "Recent dictations");
        let shortcuts = section(&shortcut_page, "Keyboard shortcuts");
        shortcut_page.append(&label(
            "You can also click the floating bar to finish, or right-click it to cancel.",
            "muted",
        ));
        let niri = section(&shortcut_page, "Desktop setup");
        let words = section(&vocabulary, "Your words");
        let fixes = section(&vocabulary, "Fix a word");
        let teaching = section(&vocabulary, "Voice setup");
        let (learning, refresh) = learned_words(&vocabulary, learned.clone(), values.learn_words);
        let voice = Voice::new(&teaching, values, learned, action.clone(), refresh);
        controls.push(("learn_words".into(), Control::Switch(learning)));
        let fillers = section(&cleanup, "Filler words");
        let style = section(&cleanup, "Writing style");
        let model = section(&model_page, "Model");
        let memory = section(&model_page, "Memory");
        let timing = section(&advanced, "Dictation");
        let recordings = section(&advanced, "Saved recordings");
        let own_words = section(&advanced, "Vocabulary");
        let (similar, boosting, rules) = (part(&own_words), part(&own_words), part(&own_words));
        let editing = section(&advanced, "Text cleanup");
        let recognition = section(&advanced, "Speech recognition");

        let prompt = gtk::Entry::builder()
            .text(&values.prompt)
            .placeholder_text("Priya, ChargeBee, Kubernetes")
            .build();
        let prompt_title = "Names and unusual words";
        prompt.update_property(&[gtk::accessible::Property::Label(prompt_title)]);
        let body = panel_body(&words);
        body.append(&caption(
            &label(prompt_title, ""),
            &label(
                "Hype Flow spells these the way you write them. Separate them with commas, up to 100.",
                "muted",
            ),
        ));
        body.append(&prompt);
        controls.push(("prompt".into(), Control::Entry(prompt)));

        let json = serde_json::to_value(values).expect("valid settings serialize");
        for (key, title, detail, group) in [
            (
                "paste",
                "Paste the text for me",
                "It goes where you started speaking. When off, it is only copied.",
                &dictation,
            ),
            (
                "trailing_space",
                "Add a space at the end",
                "Keeps one dictation from running into the next.",
                &dictation,
            ),
            (
                "press_enter",
                "Press Enter after pasting",
                "Sends chat messages right away. Not used in terminal apps, but it is used in the terminal inside VS Code.",
                &dictation,
            ),
            (
                "sounds",
                "Play a sound at start and stop",
                "Begin speaking after the first sound.",
                &sound,
            ),
            (
                "pause_media",
                "Pause music and videos",
                "They continue when you finish speaking.",
                &sound,
            ),
            (
                "fuzzy_vocabulary",
                "Fix words that sound like these",
                "“Charge B” becomes “ChargeBee”.",
                &words,
            ),
            (
                "filter_words",
                "Remove filler words",
                "Takes out the words listed below.",
                &fillers,
            ),
            (
                "spoken_commands",
                "Turn spoken punctuation into symbols",
                "Say “comma” or “question mark”. Say “new line” on its own for a line break.",
                &style,
            ),
            (
                "format_numbers",
                "Write numbers as digits",
                "“Twenty five dollars” becomes “$25”.",
                &style,
            ),
            (
                "fix_grammar",
                "Fix small grammar mistakes",
                "“He don’t” becomes “He doesn’t”. Downloads 440 MB once and uses about 120 MB more memory while loaded. Grammar checking by Proofbird (https://proofbird.app).",
                &style,
            ),
            (
                "remove_repetitions",
                "Remove repeated words",
                "“The the” becomes “the”, and “it will it will be” becomes “it will be”.",
                &style,
            ),
            (
                "keep_mic_ready",
                "Keep the microphone on for 30 seconds",
                "Stays on after each dictation so the next one starts faster. It may include half a second from before you press the shortcut.",
                &timing,
            ),
            (
                "modifier_release_guard",
                "Wait until I let go of the shortcut",
                "Try this if pasting triggers other commands. Needs permission to read your keyboard.",
                &timing,
            ),
            (
                "recover_recordings",
                "Keep recordings that fail",
                "Saves the last 20 privately on this computer so you can try again.",
                &recordings,
            ),
            (
                "history_enabled",
                "Keep recent recordings",
                "Saves your last 20 dictations privately on this computer.",
                &recordings,
            ),
            (
                "confidence_filtering",
                "Only fix words it was unsure about",
                "Needs “Fix words that sound like these” in Vocabulary. Words it heard clearly are left alone.",
                &similar,
            ),
            (
                "vocabulary_boosting",
                "Listen for my words",
                "Works only with the most accurate model. May add words you did not say.",
                &boosting,
            ),
            (
                "auto_correct",
                "Use my words and corrections",
                "When off, your corrections and exact spellings are not applied.",
                &rules,
            ),
            (
                "remove_restarts",
                "Remove false starts",
                "When you say “I mean” or start over, keeps only the last version. It can remove words you wanted.",
                &editing,
            ),
            (
                "capitalize_after_filler",
                "Fix capitals after removing fillers",
                "Starts each sentence with a capital letter.",
                &editing,
            ),
            (
                "cut_silence",
                "Leave out silence",
                "Skips quiet gaps before turning speech into text. Best left on.",
                &recognition,
            ),
            (
                "soft_speech_retry",
                "Listen again when quiet speech is missed",
                "Tries once more if there was sound but no words.",
                &recognition,
            ),
            (
                "noise_suppression",
                "Reduce background noise",
                "Not recommended. It made noisy speech less accurate in tests.",
                &recognition,
            ),
        ] {
            let switch = gtk::Switch::builder()
                .active(json[key].as_bool().unwrap_or(false))
                .build();
            setting(group, title, detail, &switch);
            match key {
                "press_enter" => dependents.push(("paste", switch.clone().upcast())),
                "confidence_filtering" => {
                    dependents.push(("fuzzy_vocabulary", switch.clone().upcast()));
                }
                _ => {}
            }
            controls.push((key.to_string(), Control::Switch(switch)));
        }

        for (key, title, detail, value) in [
            (
                "dictation_shortcut",
                "Dictate",
                "Starts and finishes a dictation.",
                &values.dictation_shortcut,
            ),
            (
                "cancel_shortcut",
                "Cancel",
                "Throws away what you are saying.",
                &values.cancel_shortcut,
            ),
        ] {
            let capture = ShortcutCapture::new(title, value);
            setting(&shortcuts, title, detail, &capture.button);
            capture.cancel();
            controls.push((key.into(), Control::Shortcut(capture)));
        }

        let mut sources = input_choices(Vec::new(), &[]);
        if values.input_target != "auto" {
            sources.push((values.input_target.clone(), "Saved microphone".into()));
        }
        let unified = setup::model_spec("unified")
            .map(|spec| spec.installed_bytes().div_ceil(1_000_000))
            .unwrap_or_default();
        for (key, title, detail, choices, group) in [
            (
                "model_variant",
                "Which model to use",
                "English only. Your voice never leaves this computer.",
                vec![
                    ("unified".into(), format!("Most accurate · {unified} MB")),
                    ("low-memory".into(), "Low memory · 137 MB".into()),
                    ("parakeet-ctc".into(), "Fastest · 132 MB".into()),
                ],
                &model,
            ),
            (
                "dictation_mode",
                "How Dictate works",
                "Holding works only if your version of niri supports it.",
                vec![
                    ("toggle".into(), "Press to start and stop".into()),
                    ("hold".into(), "Hold while speaking".into()),
                ],
                &shortcuts,
            ),
            ("input_target", "Microphone", "", sources, &microphone),
            (
                "unload_minutes",
                "Free memory when not in use",
                "The model loads again when you next speak.",
                crate::config::UNLOAD_CHOICES
                    .into_iter()
                    .map(|n| {
                        let text = match n {
                            0 => "Never".into(),
                            1 => "After 1 minute".into(),
                            60 => "After 1 hour".into(),
                            crate::config::UNLOAD_AFTER_EACH => "After each dictation".into(),
                            _ => format!("After {n} minutes"),
                        };
                        (n.to_string(), text)
                    })
                    .collect(),
                &memory,
            ),
        ] {
            let labels: Vec<&str> = choices
                .iter()
                .map(|(_, description)| description.as_str())
                .collect();
            let dropdown = gtk::DropDown::from_strings(&labels);
            let current = match key {
                "unload_minutes" => values.unload_minutes.to_string(),
                "model_variant" => values.model_variant.clone(),
                "dictation_mode" => values.dictation_mode.clone(),
                _ => values.input_target.clone(),
            };
            dropdown.set_selected(
                choices
                    .iter()
                    .position(|(id, _)| id == &current)
                    .unwrap_or(0) as u32,
            );
            setting(group, title, detail, &dropdown);
            controls.push((
                key.to_string(),
                Control::Choice(
                    dropdown,
                    RefCell::new(choices.into_iter().map(|(id, _)| id).collect()),
                ),
            ));
        }

        let (model_status, model_detail) = (label("", ""), label("", "muted"));
        let download_button = action_button();
        download_button.add_css_class("primary");
        row(
            &model,
            &caption(&model_status, &model_detail),
            &download_button,
        );

        for (key, title, detail, minimum, maximum, step, group, source) in [
            (
                "fuzzy_tolerance",
                "How loosely to match",
                "Higher fixes more words, but may change correct ones.",
                0.05,
                0.4,
                0.01,
                &similar,
                "fuzzy_vocabulary",
            ),
            (
                "boost_score",
                "How hard to listen for them",
                "Higher catches your words more often, but adds more mistakes. Start low.",
                0.5,
                3.0,
                0.5,
                &boosting,
                "vocabulary_boosting",
            ),
        ] {
            let spin = gtk::SpinButton::with_range(minimum, maximum, step);
            spin.set_digits(if key == "boost_score" { 1 } else { 2 });
            spin.set_value(json[key].as_f64().unwrap_or(minimum));
            setting(group, title, detail, &spin);
            dependents.push((source, spin.clone().upcast()));
            controls.push((key.to_string(), Control::Number(spin)));
        }

        for (key, title, detail, group, source) in [
            (
                "corrections",
                "Corrections",
                "One per line, like: open ai => OpenAI",
                &rules,
                "auto_correct",
            ),
            (
                "blocked_words",
                "Words to remove",
                "Separate them with commas.",
                &fillers,
                "filter_words",
            ),
        ] {
            let body = panel_body(group);
            body.append(&caption(&label(title, ""), &label(detail, "muted")));
            let editor = gtk::TextView::builder()
                .wrap_mode(gtk::WrapMode::WordChar)
                .top_margin(8)
                .bottom_margin(8)
                .left_margin(8)
                .right_margin(8)
                .build();
            editor.update_property(&[gtk::accessible::Property::Label(title)]);
            editor
                .buffer()
                .set_text(json[key].as_str().unwrap_or_default());
            let scroll = gtk::ScrolledWindow::builder()
                .min_content_height(72)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&editor)
                .build();
            scroll.add_css_class("text-editor");
            body.append(&scroll);
            if key == "corrections"
                && let Some(enabled) = controls.iter().find_map(|(key, control)| match control {
                    Control::Switch(switch) if key == source => Some(switch),
                    _ => None,
                })
            {
                fix_word(&fixes, &editor.buffer(), enabled);
            }
            dependents.push((source, scroll.upcast()));
            controls.push((key.to_string(), Control::Text(editor.buffer())));
        }
        for (source, target) in dependents {
            for (key, control) in &controls {
                if key == source
                    && let Control::Switch(switch) = control
                {
                    switch
                        .bind_property("active", &target, "sensitive")
                        .sync_create()
                        .build();
                }
            }
        }

        let recent = [
            ("copy-last", "Last dictation", "", "Copy"),
            (
                "copy-raw",
                "Last dictation, as first heard",
                "Before Hype Flow cleaned it up.",
                "Copy",
            ),
            (
                "retry-last",
                "Last failed recording",
                "Turns it into text again and copies it.",
                "Try again",
            ),
            (
                "retry-history",
                "Last saved recording",
                "Turns it into text again and copies it.",
                "Redo",
            ),
            (
                "clear-recordings",
                "Saved recordings",
                "Deletes all audio Hype Flow saved on this computer.",
                "Delete…",
            ),
        ]
        .map(|(name, title, detail, text)| {
            let button = action_button();
            let row = setting(&recent_group, title, detail, &button);
            relabel(&button, title, text);
            if name == "clear-recordings" {
                button.add_css_class("destructive-action");
                button.connect_has_focus_notify(move |button| {
                    if !button.has_focus() {
                        relabel(button, title, text);
                    }
                });
            }
            let action = action.clone();
            button.connect_clicked(move |button| {
                if name == "clear-recordings" && button.label().as_deref() == Some(text) {
                    button.grab_focus();
                    relabel(button, title, "Delete all?");
                    return;
                }
                relabel(button, title, text);
                action(name);
            });
            (name, title, row, button)
        })
        .into();

        let configure = action_button();
        setting(
            &niri,
            "Set up niri",
            "Adds these shortcuts and starts Hype Flow when you log in. Your niri settings are backed up first.",
            &configure,
        );
        configure.set_label("Set up");
        {
            let action = action.clone();
            configure.connect_clicked(move |_| action("shortcuts"));
        }
        let repair_button = action_button();
        let (repair_title, repair_detail) = (label("", ""), label("-", "muted"));
        row(
            &recognition,
            &caption(&repair_title, &repair_detail),
            &repair_button,
        );
        {
            let action = action.clone();
            repair_button.connect_clicked(move |_| action("download"));
        }
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        footer.add_css_class("settings-footer");
        let status = label("", "muted");
        status.set_hexpand(true);
        status.set_lines(2);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        footer.append(&status);
        let save_button = gtk::Button::with_label("Save changes");
        save_button.add_css_class("primary");
        save_button.set_valign(gtk::Align::Center);
        footer.append(&save_button);
        content.append(&footer);
        window.set_child(Some(&shell));
        let home = Rc::new(Self {
            window,
            stack,
            navigation,
            controls,
            save_button,
            status,
            badge,
            download_button,
            values: RefCell::new(values.clone()),
            model_status,
            model_detail,
            repair_title,
            repair_detail,
            repair_button,
            recent,
            recent_group,
            model_ready: Cell::new(false),
            downloading: Cell::new(false),
            refreshing: Cell::new(false),
            invalid: Cell::new(false),
            confirming: RefCell::new(HashMap::new()),
            status_dot,
            sidebar,
            navigation_labels,
            compact: Cell::new(false),
            title,
            voice,
        });
        let weak = Rc::downgrade(&home);
        home.navigation.connect_row_selected(move |_, row| {
            if let (Some(home), Some(row)) = (weak.upgrade(), row)
                && let Some((name, title, _)) = PAGES.get(row.index() as usize)
            {
                home.cancel_shortcut_capture();
                home.stack.set_visible_child_name(name);
                home.title.set_label(title);
            }
        });
        let weak = Rc::downgrade(&home);
        let changed: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(home) = weak.upgrade()
                && !home.refreshing.get()
            {
                home.review();
            }
        });
        for (key, control) in &home.controls {
            let changed = changed.clone();
            if key == "model_variant" {
                let weak = Rc::downgrade(&home);
                control.connect_changed(Rc::new(move || {
                    if let Some(home) = weak.upgrade() {
                        home.update_model();
                    }
                    changed();
                }));
            } else {
                control.connect_changed(changed);
            }
        }
        {
            let weak = Rc::downgrade(&home);
            let (action, save) = (action.clone(), save.clone());
            home.download_button.connect_clicked(move |_| {
                let Some(home) = weak.upgrade() else {
                    return;
                };
                let mut values = home.values.borrow().clone();
                let selected = home.selected_model();
                if values.model_variant != selected {
                    values.model_variant = selected;
                    if !save(values.clone()) {
                        return;
                    }
                    home.saved(values);
                }
                action("download");
            });
        }
        let weak = Rc::downgrade(&home);
        home.save_button.connect_clicked(move |_| {
            if let Some(home) = weak.upgrade() {
                match home.changes() {
                    Ok(values) => {
                        if save(values.clone()) {
                            home.saved(values);
                        }
                    }
                    Err(error) => {
                        home.fail(&format!("{error:#}"));
                        home.invalid.set(true);
                    }
                }
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&home);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            if let Some(home) = weak.upgrade() {
                for (_, control) in &home.controls {
                    if let Control::Shortcut(capture) = control
                        && capture.key_pressed(key, modifiers)
                    {
                        return glib::Propagation::Stop;
                    }
                }
            }
            if modifiers.intersection(gtk::accelerator_get_default_mod_mask())
                == gdk::ModifierType::CONTROL_MASK
            {
                if key == gdk::Key::w || key == gdk::Key::W {
                    if let Some(home) = weak.upgrade() {
                        home.window.set_visible(false);
                    }
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::q || key == gdk::Key::Q {
                    action("quit");
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        home.window.add_controller(keys);
        let weak = Rc::downgrade(&home);
        home.window.connect_is_active_notify(move |window| {
            if !window.is_active()
                && let Some(home) = weak.upgrade()
            {
                home.cancel_shortcut_capture();
            }
        });
        let weak = Rc::downgrade(&home);
        home.window.connect_hide(move |_| {
            if let Some(home) = weak.upgrade() {
                home.cancel_shortcut_capture();
                home.voice.hidden();
            }
        });
        let weak = Rc::downgrade(&home);
        home.window.connect_show(move |_| {
            let weak = weak.clone();
            glib::spawn_future_local(async move {
                if let Ok(sources) = gio::spawn_blocking(audio::sources).await
                    && let Some(home) = weak.upgrade()
                {
                    home.set_sources(sources);
                }
            });
        });
        let weak = Rc::downgrade(&home);
        home.window.connect_realize(move |window| {
            let weak = weak.clone();
            if let Some(surface) = window.surface() {
                surface.connect_width_notify(move |surface| {
                    if let Some(home) = weak.upgrade() {
                        home.resize_layout(surface.width());
                    }
                });
            }
        });
        home.navigation
            .select_row(home.navigation.row_at_index(0).as_ref());
        home.update_boosting_controls();
        home.set_recent(&[]);
        home.show_save("clean");
        home.rest();
        home
    }

    fn cancel_shortcut_capture(&self) {
        for (_, control) in &self.controls {
            if let Control::Shortcut(capture) = control {
                capture.cancel();
            }
        }
    }

    fn set_sources(&self, sources: Vec<(String, String)>) {
        let Some((dropdown, ids)) = self
            .controls
            .iter()
            .find_map(|(key, control)| match control {
                Control::Choice(dropdown, ids) if key == "input_target" => Some((dropdown, ids)),
                _ => None,
            })
        else {
            return;
        };
        let selected = ids
            .borrow()
            .get(dropdown.selected() as usize)
            .cloned()
            .unwrap_or_else(|| "auto".into());
        let choices = input_choices(sources, &[&self.values.borrow().input_target, &selected]);
        let labels: Vec<&str> = choices.iter().map(|(_, label)| label.as_str()).collect();
        let position = choices.iter().position(|(id, _)| *id == selected);
        *ids.borrow_mut() = choices.iter().map(|(id, _)| id.clone()).collect();
        self.refreshing.set(true);
        dropdown.set_model(Some(&gtk::StringList::new(&labels)));
        dropdown.set_selected(position.unwrap_or(0) as u32);
        self.refreshing.set(false);
    }

    fn review(self: &Rc<Self>) {
        let draft = self.changes();
        if draft.is_ok() && self.invalid.get() {
            self.rest();
        }
        let differs = draft.map_or(true, |draft| draft != *self.values.borrow());
        self.show_save(if differs { "unsaved" } else { "clean" });
    }

    pub fn changes(&self) -> anyhow::Result<Config> {
        let mut values = serde_json::to_value(&*self.values.borrow())?;
        for (key, control) in &self.controls {
            let mut value = control.value();
            if key == "model_variant" && self.download_button.get_visible() {
                continue;
            }
            if let (Control::Number(_), Some(saved), Some(shown)) =
                (control, values[key].as_f64(), value.as_f64())
                && (saved - shown).abs() < 1e-4
            {
                continue;
            }
            if key == "unload_minutes" {
                value = serde_json::json!(value.as_str().unwrap_or("10").parse::<u32>()?);
            }
            values[key] = value;
        }
        let config: Config = serde_json::from_value(values)?;
        config.validate()?;
        Ok(config)
    }

    pub fn resize_layout(&self, width: i32) {
        let compact = width < 760;
        if self.compact.replace(compact) == compact {
            return;
        }
        self.sidebar
            .set_size_request(if compact { 64 } else { 200 }, -1);
        for label in &self.navigation_labels {
            label.set_visible(!compact);
            if let Some(parent) = label.parent() {
                parent.set_halign(if compact {
                    gtk::Align::Center
                } else {
                    gtk::Align::Fill
                });
            }
            if let Some(row) = label.ancestor(gtk::ListBoxRow::static_type()) {
                row.set_has_tooltip(compact);
            }
        }
    }

    pub fn saved(self: &Rc<Self>, values: Config) {
        *self.values.borrow_mut() = values.clone();
        self.voice.saved(&values);
        self.update_boosting_controls();
        self.update_model();
        self.show_save(if self.changes().is_ok_and(|draft| draft == values) {
            "saved"
        } else {
            "unsaved"
        });
        self.rest();
    }

    fn confirm(self: &Rc<Self>, name: &'static str, done: impl FnOnce(&Rc<Self>) + 'static) {
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(CONFIRMATION, move || {
            if let Some(home) = weak.upgrade() {
                home.confirming.borrow_mut().remove(name);
                done(&home);
            }
        });
        if let Some(previous) = self.confirming.borrow_mut().insert(name, timer) {
            previous.remove();
        }
    }

    pub fn show_save(self: &Rc<Self>, state: &str) {
        let button = &self.save_button;
        button.set_sensitive(state == "unsaved");
        if state == "clean" {
            button.add_css_class("clean");
            return;
        }
        button.remove_css_class("clean");
        button.remove_css_class("saved");
        button.set_label(match state {
            "saving" => "Saving…",
            "saved" => "Saved",
            _ => "Save changes",
        });
        if state == "saved" {
            button.add_css_class("saved");
            self.confirm("save", |home| {
                if home.save_button.has_css_class("saved") {
                    home.show_save("clean");
                }
            });
        }
    }

    pub fn copied(self: &Rc<Self>, name: &str) {
        for (action, title, _, button) in &self.recent {
            if *action == name {
                relabel(button, title, "Copied");
                button.add_css_class("saved");
                let (button, title) = (button.clone(), *title);
                self.confirm(action, move |_| relabel(&button, title, "Copy"));
            }
        }
    }

    pub fn set_recent(&self, names: &[&str]) {
        for (name, _, row, _) in &self.recent {
            row.set_visible(names.contains(name));
        }
        self.recent_group.set_visible(!names.is_empty());
        if let Some(heading) = self.recent_group.prev_sibling() {
            heading.set_visible(!names.is_empty());
        }
    }

    pub fn feedback(&self, message: &str) {
        let message = sentences(message);
        self.status.set_label(&message);
        self.status.set_tooltip_text(Some(&message));
        self.status.remove_css_class("error");
        self.invalid.set(false);
    }

    pub fn fail(&self, message: &str) {
        self.feedback(message);
        self.status.add_css_class("error");
    }

    fn rest(&self) {
        if self.downloading.get() {
            self.feedback("Dictation is paused until the speech model is ready.");
            return;
        }
        if !self.model_ready.get() {
            self.feedback(SETUP_MESSAGE);
            return;
        }
        let values = self.values.borrow();
        let keys = shortcut_label(&values.dictation_shortcut);
        self.feedback(&if values.dictation_mode == "hold" {
            format!("Hold {keys} while you speak.")
        } else {
            format!("Press {keys}, speak, then press it again.")
        });
    }

    pub fn progress(&self, message: &str) {
        self.model_status.set_label(message);
    }

    pub fn set_downloading(self: &Rc<Self>, downloading: bool) {
        self.downloading.set(downloading);
        if downloading {
            self.progress("Getting ready…");
        }
        self.update_model();
        self.review();
        self.rest();
    }

    fn update_boosting_controls(&self) {
        let supported =
            setup::variant_for_path(std::path::Path::new(&self.values.borrow().model)) == "unified";
        for (key, control) in &self.controls {
            if key == "vocabulary_boosting"
                && let Control::Switch(switch) = control
            {
                if !supported {
                    switch.set_active(false);
                }
                switch.set_sensitive(supported);
            }
        }
    }

    fn selected_model(&self) -> String {
        self.controls
            .iter()
            .find(|(key, _)| key == "model_variant")
            .and_then(|(_, control)| control.value().as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    fn update_model(&self) {
        const PAUSES: &str =
            "Dictation pauses until it is ready. If it fails, your current model stays.";
        let values = self.values.borrow();
        let selected = self.selected_model();
        let mut model = std::path::PathBuf::from(&values.model);
        let current = setup::variant_for_path(&model);
        let active = current == selected;
        let downloading = self.downloading.get();
        self.download_button.set_sensitive(!downloading);
        self.repair_button
            .set_sensitive(!downloading && current == values.model_variant);
        let managed = setup::model_spec(current).is_ok_and(|spec| {
            let standard = crate::config::data_dir().join("models").join(spec.name);
            crate::config::same_path(&model, &standard)
        });
        let (title, detail, action) = if managed {
            (
                "Repair the speech model",
                "Downloads and installs it again. Try this if dictation keeps failing.",
                "Repair",
            )
        } else {
            (
                "Use the standard model",
                "Installs it in place of the model from your own folder.",
                "Install",
            )
        };
        self.repair_title.set_label(title);
        self.repair_detail.set_label(detail);
        relabel(
            &self.repair_button,
            title,
            if downloading { "Installing…" } else { action },
        );
        let show_row = |shown| {
            if let Some(row) = self.download_button.parent() {
                row.set_visible(shown);
            }
        };
        if downloading {
            self.model_detail
                .set_label("Dictation is paused until this finishes.");
            self.model_detail.set_visible(true);
            show_row(true);
            return;
        }
        if !active && let Ok(spec) = setup::model_spec(&selected) {
            model = crate::config::data_dir().join("models").join(spec.name);
        }
        let on_disk = setup::model_files(&model)
            .iter()
            .all(|name| model.join(name).is_file());
        let ready = self.model_ready.get();
        let (title, detail, action) = match (active, ready, on_disk) {
            (true, true, _) => ("", "", ""),
            (true, false, true) => (
                "Needs an update",
                "Dictation works again after the update.",
                "Update",
            ),
            (false, true, true) => ("Already downloaded", PAUSES, "Use this model"),
            (false, false, true) => ("Already downloaded", "", "Use this model"),
            (false, true, false) => ("Not downloaded yet", PAUSES, "Download"),
            (_, false, false) => (
                "Not downloaded yet",
                "You need it once. After that, Hype Flow works without internet.",
                "Download",
            ),
        };
        self.model_status.set_label(title);
        self.model_detail.set_label(detail);
        self.model_detail.set_visible(!detail.is_empty());
        relabel(&self.download_button, "Speech model", action);
        self.download_button.set_visible(!action.is_empty());
        show_row(!action.is_empty());
    }

    pub fn update(&self, state: &str, message: &str, ready: bool) {
        self.model_ready.set(ready);
        self.update_model();
        self.voice.update(state, message);
        self.recent_group
            .set_sensitive(matches!(state, "idle" | "done" | "error"));
        if state == "error" {
            self.fail(message);
        } else if ready && state == "done" && message.contains(" · ") {
            self.feedback(message);
        } else {
            self.rest();
        }
        self.badge.set_label(match state {
            "loading" | "starting" => "Getting ready",
            "recording" => "Listening",
            "transcribing" => "Writing",
            "delivering" => "Pasting",
            "error" => "Needs attention",
            _ if !ready => "Setup needed",
            _ => "Ready",
        });
        for tone in ["ok", "busy", "error"] {
            self.status_dot.remove_css_class(tone);
        }
        self.status_dot.add_css_class(if state == "error" {
            "error"
        } else if ready && matches!(state, "idle" | "done") {
            "ok"
        } else {
            "busy"
        });
    }
}

const CONFIRMATION: std::time::Duration = std::time::Duration::from_millis(1200);
const MORPH_US: i64 = 160_000;
const TICK_US: i64 = 160_000;
const FADE_IN_US: i64 = 120_000;
const FADE_OUT_US: i64 = 110_000;
const FIRST_PRESENCE: f64 = 0.4;
const TICK_LENGTH: f64 = 18.1;
const RISE: f64 = 5.0;

pub(crate) fn quick_done(message: &str) -> bool {
    matches!(message, "Pasted" | "Pasted and sent" | "Copied")
}

fn ease_out_cubic(t: f64) -> f64 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

struct PillState {
    phase: String,
    message: String,
    levels: [f64; 11],
    width: f64,
    from: f64,
    target: f64,
    moved: i64,
    since: i64,
    tick: f64,
    shown: f64,
    show_from: f64,
    faded: i64,
    wanted: bool,
    input: [i32; 4],
}

impl PillState {
    fn animating(&self, animated: bool) -> bool {
        if !self.wanted {
            return self.shown != 0.0;
        }
        self.shown != 1.0
            || self.width != self.target
            || (animated
                && (matches!(self.phase.as_str(), "transcribing" | "delivering")
                    || self.quick_done() && self.tick < 1.0))
    }

    fn quick_done(&self) -> bool {
        self.phase == "done" && quick_done(&self.message)
    }

    fn set_phase(&mut self, phase: &str, message: &str, now: i64) -> bool {
        let target = if phase == "recording" {
            112.0
        } else if matches!(phase, "starting" | "transcribing" | "delivering")
            || phase == "done" && quick_done(message)
        {
            48.0
        } else {
            310.0
        };
        if target != self.target {
            (self.from, self.target, self.moved) = (self.width, target, now);
        }
        if self.phase == phase && self.message == message {
            return false;
        }
        if self.phase != phase {
            self.levels = [0.0; 11];
        }
        self.phase = phase.into();
        self.message = message.into();
        (self.since, self.tick) = (now, 0.0);
        true
    }

    fn set_wanted(&mut self, wanted: bool, now: i64) {
        if wanted != self.wanted {
            let floor = if wanted { FIRST_PRESENCE } else { 0.0 };
            (self.wanted, self.show_from, self.faded) = (wanted, self.shown.max(floor), now);
        }
    }

    fn step(&mut self, now: i64, animated: bool) {
        let t = (now - self.moved) as f64 / MORPH_US as f64;
        self.width = if animated && t < 1.0 {
            self.from + (self.target - self.from) * ease_out_cubic(t)
        } else {
            self.target
        };
        self.tick = if animated {
            ease_out_cubic((now - self.since) as f64 / TICK_US as f64)
        } else {
            1.0
        };
        let (goal, length) = if self.wanted {
            (1.0, FADE_IN_US)
        } else {
            (0.0, FADE_OUT_US)
        };
        let t = (now - self.faded) as f64 / length as f64;
        self.shown = if animated && t < 1.0 {
            self.show_from + (goal - self.show_from) * ease_out_cubic(t)
        } else {
            goal
        };
    }
}

fn animations() -> bool {
    gtk::Settings::default().is_none_or(|settings| {
        settings.is_gtk_enable_animations()
            && !(settings
                .find_property("gtk-interface-reduced-motion")
                .is_some()
                && glib::EnumValue::from_value(
                    &settings.property_value("gtk-interface-reduced-motion"),
                )
                .is_some_and(|(_, value)| value.value() == 1))
    })
}

pub struct Overlay {
    pub window: gtk::Window,
    area: gtk::DrawingArea,
    state: Rc<RefCell<PillState>>,
    ticking: Rc<Cell<bool>>,
}

impl Overlay {
    pub fn new(action: Rc<dyn Fn(&str)>) -> anyhow::Result<Self> {
        anyhow::ensure!(
            gtk4_layer_shell::is_supported(),
            "Wayland layer-shell is unavailable. Run inside niri."
        );
        let window = gtk::Window::builder()
            .title("Hype Flow")
            .decorated(false)
            .resizable(false)
            .build();
        window.set_widget_name("hype-flow");
        window.init_layer_shell();
        window.set_namespace(Some("hype-flow"));
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_exclusive_zone(0);
        window.set_anchor(Edge::Bottom, true);
        window.set_margin(Edge::Bottom, 20);
        let css = gtk::CssProvider::new();
        css.load_from_string("#hype-flow {background:transparent; box-shadow:none;}");
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let area = gtk::DrawingArea::builder()
            .content_width(340)
            .content_height(72)
            .build();
        area.set_cursor_from_name(Some("pointer"));
        area.update_property(&[gtk::accessible::Property::Label("Hype Flow dictation")]);
        window.set_child(Some(&area));
        let state = Rc::new(RefCell::new(PillState {
            phase: "idle".into(),
            message: "Ready".into(),
            levels: [0.0; 11],
            width: 310.0,
            from: 310.0,
            target: 310.0,
            moved: 0,
            since: 0,
            tick: 1.0,
            shown: 0.0,
            show_from: 0.0,
            faded: 0,
            wanted: false,
            input: [0; 4],
        }));
        let draw_state = state.clone();
        area.set_draw_func(move |area, cr, width, height| {
            let mut state = draw_state.borrow_mut();
            let now = area
                .frame_clock()
                .map_or_else(glib::monotonic_time, |clock| clock.frame_time());
            let (width, height) = (f64::from(width), f64::from(height));
            draw_pill(cr, &mut state, width, height, now, animations());
            let input = if state.wanted {
                let x = (width - state.width) / 2.0;
                let y = (height - 48.0) / 2.0;
                [x as i32, y as i32, state.width.ceil() as i32, 48]
            } else {
                [0; 4]
            };
            if state.input != input
                && let Some(surface) = area.native().and_then(|native| native.surface())
            {
                let region = gtk::cairo::Region::create_rectangle(&gtk::cairo::RectangleInt::new(
                    input[0], input[1], input[2], input[3],
                ));
                surface.set_input_region(Some(&region));
                state.input = input;
            }
        });
        let gesture = gtk::GestureClick::new();
        gesture.set_button(0);
        let click_state = state.clone();
        gesture.connect_released(move |gesture, _, _, _| {
            if gesture.current_button() == 3 {
                action("cancel");
            } else if gesture.current_button() == 1 {
                let state = click_state.borrow();
                let name = match state.phase.as_str() {
                    "recording" | "starting" => "toggle",
                    "transcribing" | "delivering" => return,
                    _ if state.quick_done() => return,
                    _ => "show",
                };
                drop(state);
                action(name);
            }
        });
        area.add_controller(gesture);
        Ok(Self {
            window,
            area,
            state,
            ticking: Rc::new(Cell::new(false)),
        })
    }

    pub fn update(&self, phase: &str, message: &str, visible: bool, volume: f64, _duration: f64) {
        let animated = animations();
        let now = glib::monotonic_time();
        let mut state = self.state.borrow_mut();
        state.step(now, animated);
        let fading = !visible && self.window.is_visible();
        let changed = !fading && state.set_phase(phase, message, now);
        if !fading && phase == "recording" {
            state.levels.rotate_left(1);
            state.levels[10] = volume;
        }
        if changed || state.wanted != visible || self.window.is_visible() != visible {
            self.area
                .update_property(&[gtk::accessible::Property::Label(message)]);
            self.window.set_tooltip_text(Some(if phase == "recording" {
                "Click to finish dictation. Right-click to cancel."
            } else {
                message
            }));
            state.set_wanted(visible, now);
            if visible && !self.window.is_visible() {
                (state.width, state.from) = (state.target, state.target);
                self.window.set_visible(true);
            } else if !visible && !(animated && self.area.is_mapped()) {
                (state.shown, state.show_from) = (0.0, 0.0);
                self.window.set_visible(false);
            }
        }
        let animating = self.window.is_visible() && state.animating(animated);
        drop(state);
        self.area.queue_draw();
        if animating && !self.ticking.replace(true) {
            let state = self.state.clone();
            let ticking = self.ticking.clone();
            let window = self.window.downgrade();
            self.area.add_tick_callback(move |area, _| {
                area.queue_draw();
                if area.is_mapped() && state.borrow().animating(animations()) {
                    return glib::ControlFlow::Continue;
                }
                if !state.borrow().wanted
                    && let Some(window) = window.upgrade()
                {
                    window.set_visible(false);
                }
                ticking.set(false);
                glib::ControlFlow::Break
            });
        }
    }
}

fn draw_pill(
    cr: &gtk::cairo::Context,
    state: &mut PillState,
    width: f64,
    height: f64,
    now: i64,
    animated: bool,
) {
    state.step(now, animated);
    let presence = state.shown;
    if presence <= 0.0 {
        return;
    }
    if presence < 1.0 {
        let (mx, my) = (width / 2.0, height / 2.0);
        let scale = 0.94 + 0.06 * presence;
        cr.translate(mx, my + (1.0 - presence) * RISE);
        cr.scale(scale, scale);
        cr.translate(-mx, -my);
        cr.push_group();
    }
    let (w, h) = (state.width, 48.0);
    let x = (width - w) / 2.0;
    let y = (height - h) / 2.0;
    let error = state.phase == "error";
    for (spread, alpha) in [
        (6.0, 0.03),
        (5.0, 0.03),
        (4.0, 0.035),
        (3.0, 0.04),
        (2.0, 0.045),
        (1.0, 0.05),
    ] {
        cr.set_source_rgba(0.0, 0.0, 0.0, alpha);
        capsule(
            cr,
            x - spread,
            y - spread + 2.0,
            w + 2.0 * spread,
            h + 2.0 * spread,
        );
        let _ = cr.fill();
    }
    let reveal = (1.0 - (state.target - w).abs() / 40.0).clamp(0.0, 1.0);
    let quick = state.quick_done();
    let ring = match state.phase.as_str() {
        "transcribing" | "delivering" => reveal,
        _ if quick => reveal * (1.0 - state.tick),
        _ => 0.0,
    };
    if ring > 0.0 {
        let angle = if animated {
            (now as f64 / 1_000_000.0).fract() * std::f64::consts::TAU
        } else {
            0.0
        };
        cr.set_source_rgba(0.04, 0.52, 1.0, 0.18 * ring);
        capsule(cr, x - 4.0, y - 4.0, w + 8.0, h + 8.0);
        let _ = cr.fill();
        let (mx, my) = (x + w / 2.0, y + h / 2.0);
        let (dx, dy) = (angle.cos() * w / 2.0, angle.sin() * h / 2.0);
        let gradient = gtk::cairo::LinearGradient::new(mx + dx, my + dy, mx - dx, my - dy);
        gradient.add_color_stop_rgba(0.0, 0.85, 0.93, 1.0, ring);
        gradient.add_color_stop_rgba(0.35, 0.04, 0.52, 1.0, ring);
        gradient.add_color_stop_rgba(1.0, 0.0, 0.25, 0.75, ring);
        let _ = cr.set_source(&gradient);
        capsule(cr, x - 2.0, y - 2.0, w + 4.0, h + 4.0);
        let _ = cr.fill();
    }
    capsule(cr, x, y, w, h);
    cr.set_source_rgb(0.149, 0.149, 0.157);
    let _ = cr.fill_preserve();
    let _ = cr.save();
    cr.clip();
    let cx = (x + 24.0).round();
    let cy = height / 2.0;
    cr.set_line_width(2.0);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    if quick {
        cr.set_source_rgb(0.188, 0.82, 0.345);
        cr.set_dash(&[TICK_LENGTH * state.tick, TICK_LENGTH], 0.0);
        cr.move_to(cx - 6.0, cy + 0.5);
        cr.line_to(cx - 2.0, cy + 4.5);
        cr.line_to(cx + 6.5, cy - 4.5);
        let _ = cr.stroke();
    } else {
        if error {
            cr.set_source_rgb(1.0, 0.41, 0.38);
        } else {
            cr.set_source_rgb(0.92, 0.92, 0.92);
        }
        capsule(cr, cx - 3.0, cy - 10.0, 6.0, 12.0);
        let _ = cr.stroke();
        cr.arc(cx, cy - 1.0, 7.0, 0.0, std::f64::consts::PI);
        let _ = cr.stroke();
        cr.move_to(cx, cy + 6.0);
        cr.line_to(cx, cy + 10.0);
        cr.move_to(cx - 4.0, cy + 10.0);
        cr.line_to(cx + 4.0, cy + 10.0);
        let _ = cr.stroke();
    }
    cr.set_source_rgba(0.92, 0.92, 0.92, reveal);
    if state.phase == "recording" {
        for (index, level) in state.levels.iter().enumerate() {
            let length = 4.0 + level.powf(0.75) * 18.0;
            let bar = cx + 20.0 + index as f64 * 5.0;
            cr.move_to(bar, cy - length / 2.0);
            cr.line_to(bar, cy + length / 2.0);
        }
        let _ = cr.stroke();
    } else if !quick
        && !matches!(
            state.phase.as_str(),
            "starting" | "transcribing" | "delivering"
        )
    {
        let (title, detail) = match state.phase.as_str() {
            "error" => state
                .message
                .split_once(" · ")
                .unwrap_or((&state.message, "Click for details")),
            "done" => state
                .message
                .split_once(" · ")
                .unwrap_or((&state.message, "")),
            "loading" => ("Getting ready", "This takes a few seconds"),
            _ => ("Hype Flow", "Press your shortcut to speak"),
        };
        let max = state.target - 66.0;
        cr.select_font_face(
            "Noto Sans",
            gtk::cairo::FontSlant::Normal,
            gtk::cairo::FontWeight::Normal,
        );
        cr.set_font_size(13.0);
        let baseline = if detail.is_empty() { 4.5 } else { -3.0 };
        cr.move_to(cx + 22.0, cy + baseline);
        let _ = cr.show_text(&fit(cr, title, max));
        cr.set_font_size(12.0);
        cr.set_source_rgba(0.62, 0.62, 0.64, reveal);
        cr.move_to(cx + 22.0, cy + 13.0);
        let _ = cr.show_text(&fit(cr, &capitalized(detail), max));
    }
    let _ = cr.restore();
    capsule(cr, x + 0.5, y + 0.5, w - 1.0, h - 1.0);
    if error {
        cr.set_source_rgba(1.0, 0.41, 0.38, 0.55);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
    }
    cr.set_line_width(1.0);
    let _ = cr.stroke();
    if presence < 1.0 {
        let _ = cr.pop_group_to_source();
        let _ = cr.paint_with_alpha(presence);
    }
}

fn fit(cr: &gtk::cairo::Context, text: &str, max: f64) -> String {
    let width = |text: &str| {
        cr.text_extents(text)
            .map_or(0.0, |extents| extents.x_advance())
    };
    if width(text) <= max {
        return text.into();
    }
    let mut cut = text.to_string();
    while cut.pop().is_some() {
        let candidate = format!("{}…", cut.trim_end());
        if width(&candidate) <= max {
            return candidate;
        }
    }
    "…".into()
}

fn capsule(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    let radius = height.min(width) / 2.0;
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        FRAC_PI_2,
    );
    cr.arc(x + radius, y + height - radius, radius, FRAC_PI_2, PI);
    cr.arc(x + radius, y + radius, radius, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_words_become_valid_unique_rules() {
        let first = add_correction("", " kaikad ", "KiCad").unwrap();
        assert_eq!(first, "kaikad => KiCad");
        let second = add_correction(&format!("{first}\n"), "emcp", "MCP").unwrap();
        assert_eq!(second, "kaikad => KiCad\nemcp => MCP");
        for (heard, wanted) in [("", "x"), ("x", " "), ("a => b", "c"), ("Kaikad", "KiCad")] {
            assert!(add_correction(&second, heard, wanted).is_err(), "{heard}");
        }
        assert_eq!(
            add_correction(&second, "Kaikad", "KiCad")
                .unwrap_err()
                .to_string(),
            "You already have a correction for “Kaikad”."
        );
    }

    #[test]
    fn window_messages_are_sentences() {
        assert_eq!(
            sentences("Could not paste · copy it in Hype Flow under General"),
            "Could not paste. Copy it in Hype Flow under General."
        );
        assert_eq!(sentences("No speech heard"), "No speech heard");
    }

    #[test]
    fn shortcuts_read_like_the_keyboard() {
        assert_eq!(shortcut_label("Mod+Ctrl+Escape"), "Super + Ctrl + Escape");
        assert_eq!(shortcut_label("Ctrl+q"), "Ctrl + Q");
    }

    #[test]
    fn quick_done_ticks_once_and_then_rests() {
        for message in ["Pasted", "Pasted and sent", "Copied"] {
            let mut pill = settled_pill("delivering", "Copying transcript");
            pill.set_phase("done", message, 1_000_000);
            assert!(pill.animating(true));
            pill.step(1_000_000 + TICK_US / 2, true);
            assert!(pill.tick < 1.0 && pill.animating(true));
            pill.step(1_000_000 + TICK_US, true);
            assert_eq!((pill.tick, pill.width), (1.0, 48.0));
            assert!(!pill.animating(true));
        }
        let mut pill = settled_pill("delivering", "Copying transcript");
        pill.set_phase("done", "Pasted", 1_000_000);
        pill.step(1_000_000, false);
        assert_eq!(pill.tick, 1.0);
        assert!(!pill.animating(false));
    }

    fn idle_pill() -> PillState {
        PillState {
            phase: "idle".into(),
            message: "Ready".into(),
            levels: [0.0; 11],
            width: 310.0,
            from: 310.0,
            target: 310.0,
            moved: 0,
            since: 0,
            tick: 1.0,
            shown: 1.0,
            show_from: 1.0,
            faded: 0,
            wanted: true,
            input: [0; 4],
        }
    }

    fn settled_pill(phase: &str, message: &str) -> PillState {
        let mut pill = idle_pill();
        pill.set_phase(phase, message, 0);
        pill.step(MORPH_US, true);
        pill
    }

    fn render(pill: &mut PillState, now: i64, background: Option<f64>) -> gtk::cairo::ImageSurface {
        let surface =
            gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 340, 72).unwrap();
        let cr = gtk::cairo::Context::new(&surface).unwrap();
        if let Some(shade) = background {
            cr.set_source_rgb(shade, shade, shade);
            cr.paint().unwrap();
        }
        draw_pill(&cr, pill, 340.0, 72.0, now, true);
        drop(cr);
        surface.flush();
        surface
    }

    fn pixels(mut surface: gtk::cairo::ImageSurface) -> Vec<Vec<[u8; 4]>> {
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        data.chunks(stride)
            .map(|row| {
                row[..340 * 4]
                    .chunks(4)
                    .map(|pixel| pixel.try_into().unwrap())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn overlay_ticks_only_while_something_moves() {
        let mut pill = idle_pill();
        assert!(!pill.animating(true));
        pill.target = 112.0;
        assert!(pill.animating(true));
        pill.phase = "recording".into();
        pill.width = 112.0;
        assert!(!pill.animating(true));
        pill.shown = 0.5;
        assert!(pill.animating(false));
        pill.shown = 1.0;
        pill.phase = "transcribing".into();
        pill.width = 48.0;
        pill.target = 48.0;
        assert!(pill.animating(true));
        assert!(!pill.animating(false));
    }

    #[test]
    fn overlay_width_settles_exactly_so_the_tick_stops() {
        let mut pill = idle_pill();
        pill.set_phase("transcribing", "Transcribing", 0);
        pill.step(MORPH_US / 2, true);
        assert!(pill.width > 48.0 && pill.width < 310.0 && pill.animating(false));
        pill.step(MORPH_US, true);
        assert_eq!(pill.width, 48.0);
        assert!(!pill.animating(false));
    }

    #[test]
    fn overlay_motion_ignores_the_frame_rate() {
        let (mut slow, mut fast) = (idle_pill(), idle_pill());
        for pill in [&mut slow, &mut fast] {
            pill.set_phase("starting", "Opening microphone", 0);
            (pill.wanted, pill.shown) = (false, 0.0);
            pill.set_wanted(true, 0);
        }
        for frame in 0..6 {
            slow.step(frame * 16_667, true);
        }
        for frame in 0..15 {
            fast.step(frame * 6_944, true);
        }
        slow.step(100_000, true);
        fast.step(100_000, true);
        assert!(slow.width > 48.0 && slow.width < 310.0 && slow.shown < 1.0);
        assert_eq!((slow.width, slow.shown), (fast.width, fast.shown));
    }

    #[test]
    fn overlay_fade_out_ends_hidden_and_reverses_smoothly() {
        let mut pill = idle_pill();
        pill.set_wanted(false, 0);
        pill.step(FADE_OUT_US / 2, true);
        assert!(pill.shown > 0.0 && pill.shown < FIRST_PRESENCE && pill.animating(true));
        pill.set_wanted(true, FADE_OUT_US / 2);
        pill.step(FADE_OUT_US / 2, true);
        assert_eq!(pill.shown, FIRST_PRESENCE);
        pill.step(FADE_OUT_US / 2 + FADE_IN_US, true);
        assert_eq!(pill.shown, 1.0);
        pill.set_wanted(false, 1_000_000);
        pill.step(1_000_000 + FADE_OUT_US, true);
        assert_eq!(pill.shown, 0.0);
        assert!(!pill.animating(true));
        pill.set_wanted(true, 2_000_000);
        pill.step(2_000_000, true);
        assert_eq!(pill.shown, FIRST_PRESENCE);
        pill.step(2_000_000, false);
        assert_eq!(pill.shown, 1.0);
    }

    #[test]
    fn repeated_audio_frames_keep_the_overlay_phase() {
        let mut pill = idle_pill();
        assert!(pill.set_phase("recording", "Listening", 0));
        pill.levels[10] = 0.6;
        assert!(!pill.set_phase("recording", "Listening", 50_000));
        assert_eq!((pill.moved, pill.levels[10], pill.target), (0, 0.6, 112.0));
        assert!(pill.set_phase("recording", "Microphone busy", 100_000));
        assert_eq!(pill.levels[10], 0.6);
    }

    #[test]
    fn overlay_content_never_leaves_the_capsule_while_it_grows() {
        let error = "Could not turn speech into text because of a very long reason that never fits · try again";
        for (from, phase, message) in [
            (
                "delivering",
                "done",
                "Microphone is silent · check it is not muted",
            ),
            ("recording", "error", error),
        ] {
            let mut pill = settled_pill(from, "");
            pill.set_phase(phase, message, 0);
            let mut text = 0;
            for now in (0..=MORPH_US + 20_000).step_by(2_000) {
                let rows = pixels(render(&mut pill, now, None));
                let (left, right) = (
                    (340.0 - pill.width) / 2.0 + 24.0,
                    (340.0 + pill.width) / 2.0 - 24.0,
                );
                text = 0;
                for (row, pixels) in rows.iter().enumerate() {
                    for (column, pixel) in pixels.iter().enumerate() {
                        let (px, py) = (column as f64 + 0.5, row as f64 + 0.5);
                        let inside = (px - px.clamp(left, right)).hypot(py - 36.0) <= 25.0;
                        assert!(
                            inside || pixel[..3] == [0, 0, 0],
                            "{phase} at {now}us: ink at {column},{row}"
                        );
                        text += usize::from(column > 61 && pixel[1] > 128);
                    }
                }
            }
            assert_eq!(pill.width, 310.0);
            assert!(text > 100, "{phase} shows its message once settled");
        }
    }

    #[test]
    fn overlay_frames_fit_the_surface() {
        let error = "Could not turn speech into text because of a very long reason that never fits · try again";
        let phases = [
            ("idle", "Ready"),
            ("loading", "Loading speech model"),
            ("starting", "Opening microphone"),
            ("done", "Pasted"),
            ("recording", "Listening"),
            ("transcribing", "Transcribing"),
            ("delivering", "Copying transcript"),
            ("done", "Microphone is silent · check it is not muted"),
            ("error", error),
        ];
        for (phase, message) in phases {
            for presence in [0.01, 0.1, 0.3, 0.5, 0.8, 1.0] {
                for now in [1_000_000, 1_250_000, 1_500_000, 1_750_000] {
                    let mut pill = settled_pill(phase, message);
                    pill.levels = [1.0; 11];
                    (pill.show_from, pill.faded) = (presence, now);
                    let rows = pixels(render(&mut pill, now, None));
                    let mut edges = rows[0]
                        .iter()
                        .chain(&rows[71])
                        .chain(rows.iter().flat_map(|row| [&row[0], &row[339]]));
                    assert!(
                        edges.all(|pixel| pixel[3] == 0),
                        "{phase} at presence {presence} touches the surface edge"
                    );
                }
            }
        }
        let Some(directory) = std::env::var_os("HYPE_FLOW_UI_CAPTURE_DIR") else {
            return;
        };
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        const T: i64 = 1_000_000;
        let mut recording = settled_pill("recording", "Listening");
        recording.levels = [0.05, 0.2, 0.5, 0.9, 1.0, 0.7, 0.4, 0.3, 0.6, 0.15, 0.02];
        let mut growing = settled_pill("delivering", "Copying transcript");
        growing.set_phase("done", "Copied · paste it where you need it", T);
        let mut appearing = settled_pill("recording", "Listening");
        (appearing.wanted, appearing.shown) = (false, 0.0);
        appearing.set_wanted(true, T);
        let mut ticking = settled_pill("delivering", "Copying transcript");
        ticking.set_phase("done", "Pasted", T);
        let mut leaving = settled_pill("done", "Pasted");
        leaving.set_wanted(false, T);
        let long =
            "Copied because the focused window changed before paste · check the target window";
        let frames = [
            ("idle", settled_pill("idle", "Ready"), T),
            (
                "starting",
                settled_pill("starting", "Opening microphone"),
                T,
            ),
            ("recording", recording, T),
            (
                "transcribing-0",
                settled_pill("transcribing", "Transcribing"),
                1_000_000,
            ),
            (
                "transcribing-270",
                settled_pill("transcribing", "Transcribing"),
                1_750_000,
            ),
            (
                "loading",
                settled_pill("loading", "Loading speech model"),
                T,
            ),
            ("mid-tick", ticking, T + TICK_US / 5),
            ("done-quick", settled_pill("done", "Pasted"), T),
            ("done-single", settled_pill("done", "No speech heard"), T),
            (
                "done",
                settled_pill("done", "Copied · paste it where you need it"),
                T,
            ),
            ("done-long", settled_pill("done", long), T),
            ("error-long", settled_pill("error", error), T),
            (
                "error",
                settled_pill(
                    "error",
                    "Could not paste · copy it in Hype Flow under General",
                ),
                T,
            ),
            ("mid-morph", growing, T + 90_000),
            ("mid-appear", appearing, T + FADE_IN_US / 5),
            ("mid-leave", leaving, T + FADE_OUT_US / 3),
        ];
        for (name, mut pill, now) in frames {
            for (shade, background) in [("dark", 0.118), ("light", 0.95)] {
                let mut surface = render(&mut pill, now, Some(background));
                let stride = surface.stride() as usize;
                let bytes = glib::Bytes::from(&*surface.data().unwrap());
                gdk::MemoryTexture::new(
                    340,
                    72,
                    gdk::MemoryFormat::B8g8r8a8Premultiplied,
                    &bytes,
                    stride,
                )
                .save_to_png(directory.join(format!("{name}-{shade}.png")))
                .unwrap();
            }
        }
    }

    #[test]
    fn refreshed_input_choices_keep_saved_and_selected_devices() {
        let choices = input_choices(
            vec![
                ("usb".into(), "USB microphone".into()),
                (
                    "pci".into(),
                    "Tiger Lake-LP Smart Sound Technology Audio Controller Digital Mic".into(),
                ),
            ],
            &["unplugged", "usb", "auto", "unplugged"],
        );
        assert_eq!(
            choices,
            [
                ("auto", "System default"),
                ("usb", "USB microphone"),
                ("pci", "Tiger Lake-L…troller Digital Mic"),
                ("unplugged", "Saved microphone (not connected)"),
            ]
            .map(|(id, label)| (id.to_string(), label.to_string()))
        );
    }
}
