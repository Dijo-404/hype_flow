use crate::{audio, config::Config, learned::Learned, setup, shortcuts, vocabulary};
use gtk::{
    accessible::{Property, Relation},
    gdk, gio, glib,
    glib::translate::{ToGlibPtr, from_glib_full},
    prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

mod style;
mod voice;
pub use style::load_fonts;
use style::{color, line_icon, points, token};
use voice::Voice;

pub const SETUP_MESSAGE: &str = "Download the speech model to get started";
pub const PAGES: [(&str, &str, &str); 6] = [
    (
        "general",
        "General",
        "M2 5H8M12 5H14M2 11H4M8 11H14M10 3A2 2 0 1 1 10 7A2 2 0 1 1 10 3ZM6 9A2 2 0 1 1 6 13A2 2 0 1 1 6 9Z",
    ),
    (
        "shortcuts",
        "Shortcuts",
        "M3 3.75H13A1.5 1.5 0 0 1 14.5 5.25V10.75A1.5 1.5 0 0 1 13 12.25H3A1.5 1.5 0 0 1 1.5 10.75V5.25A1.5 1.5 0 0 1 3 3.75ZM4.5 6.75V6.8M8 6.75V6.8M11.5 6.75V6.8M5.5 9.5H10.5",
    ),
    (
        "vocabulary",
        "Vocabulary",
        "M8 4.5C6.5 3.3 4.5 3 2 3V12C4.5 12 6.5 12.3 8 13.5C9.5 12.3 11.5 12 14 12V3C11.5 3 9.5 3.3 8 4.5ZM8 4.5V13.5",
    ),
    (
        "cleanup",
        "Text cleanup",
        "M2 4H14M2 8H9M2 12H6M9.5 11.25L11.5 13.25L14.5 9.5",
    ),
    (
        "model",
        "Speech model",
        "M8 1.75A2.25 2.25 0 0 1 10.25 4V7.5A2.25 2.25 0 0 1 5.75 7.5V4A2.25 2.25 0 0 1 8 1.75ZM3.5 7.75A4.5 4.5 0 0 0 12.5 7.75M8 12.25V14.25M5.75 14.25H10.25",
    ),
    (
        "advanced",
        "Advanced",
        "M8 1.75L13.4 4.9V11.1L8 14.25L2.6 11.1V4.9ZM8 6A2 2 0 1 1 8 10A2 2 0 1 1 8 6Z",
    ),
];

pub struct ShortcutCapture {
    pub button: gtk::Button,
    value: RefCell<String>,
    recording: Cell<bool>,
    surface: RefCell<Option<gdk::Toplevel>>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
}

impl ShortcutCapture {
    fn new(value: &str) -> Rc<Self> {
        let capture = Rc::new(Self {
            button: gtk::Button::builder()
                .label(" ")
                .css_classes(["wide"])
                .build(),
            value: RefCell::new(value.into()),
            recording: Cell::new(false),
            surface: RefCell::new(None),
            changed: RefCell::new(None),
        });
        let weak = Rc::downgrade(&capture);
        capture.button.connect_clicked(move |_| {
            if let Some(capture) = weak.upgrade() {
                if capture.recording.get() {
                    capture.cancel();
                    return;
                }
                capture.button.grab_focus();
                capture.recording.set(true);
                capture.button.add_css_class("live");
                capture.label("Press keys, or Escape");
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
        if let Some(text) = self.button.child().and_downcast::<gtk::Label>() {
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.set_max_width_chars(1);
            text.set_hexpand(true);
        }
    }

    fn cancel(&self) {
        self.recording.set(false);
        if let Some(surface) = self.surface.borrow_mut().take() {
            surface.restore_system_shortcuts();
        }
        self.button.remove_css_class("live");
        let keys = shortcut_label(&self.value.borrow());
        self.label(&keys);
        self.button
            .set_tooltip_text(Some(&format!("{keys}. Click to change it.")));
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
        let key = if key == gdk::Key::ISO_Left_Tab {
            gdk::Key::Tab
        } else {
            key
        };
        if parts.is_empty() || parts == ["Shift"] && key.to_unicode().is_some() {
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
            "BackSpace" => "Backspace".into(),
            key if key.len() == 1 => key.to_uppercase(),
            key => key.into(),
        })
        .collect();
    parts.join(" + ")
}

fn say(label: &gtk::Label, message: &str) {
    label.set_label(message);
    label.set_visible(!message.is_empty());
    if !message.is_empty() {
        label.announce(message, gtk::AccessibleAnnouncementPriority::Medium);
    }
}

fn tell(label: &gtk::Label, result: Result<&str, &str>) {
    let message = match result {
        Ok(message) => {
            label.remove_css_class("error");
            message
        }
        Err(message) => {
            label.add_css_class("error");
            message
        }
    };
    say(label, message);
}

struct FixWord {
    note: gtk::Label,
    heard: gtk::Entry,
    wanted: gtk::Entry,
    add: gtk::Button,
    rows: WordRows,
}

impl FixWord {
    fn new(group: &gtk::Box, enabled: &gtk::Switch) -> Self {
        let body = panel_body(group);
        let detail = label(" ", "muted");
        body.append(&caption(
            &label("When a word keeps coming out wrong", ""),
            &detail,
        ));
        enabled
            .bind_property("active", &detail, "label")
            .transform_to(|_, enabled: bool| {
                Some(if enabled {
                    "The sure way: enter it here, and Hype Flow replaces it every time."
                } else {
                    "Turn on “Use my words and corrections” above to use this."
                })
            })
            .sync_create()
            .build();
        enabled
            .bind_property("active", group, "sensitive")
            .sync_create()
            .build();
        let line = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(4)
            .build();
        let entry = |column, name| {
            let title = label(name, "muted");
            let entry = gtk::Entry::builder().hexpand(true).width_chars(8).build();
            entry.update_relation(&[Relation::LabelledBy(&[title.upcast_ref()])]);
            line.attach(&title, column, 0, 1, 1);
            line.attach(&entry, column, 1, 1, 1);
            entry
        };
        let (heard, wanted) = (entry(0, "It wrote"), entry(1, "It should write"));
        let add = gtk::Button::with_label("Add");
        line.attach(&add, 2, 1, 1, 1);
        body.append(&line);
        let note = label("", "muted");
        note.set_visible(false);
        body.append(&note);
        let press = add.clone();
        wanted.connect_activate(move |_| press.emit_clicked());
        Self {
            note,
            heard,
            wanted,
            add,
            rows: WordRows::new(group),
        }
    }
}

struct Word {
    word: String,
    detail: String,
    remove: Box<dyn Fn()>,
}

#[derive(Clone)]
struct WordRows {
    list: gtk::Box,
    all: Rc<Cell<bool>>,
}

impl WordRows {
    fn new(group: &gtk::Box) -> Self {
        Self {
            list: part(group),
            all: Rc::default(),
        }
    }

    fn fill(&self, words: Vec<Word>) {
        const SHOWN: usize = 5;
        let focused = children(&self.list).position(|row| row.focus_child().is_some());
        for row in children(&self.list).collect::<Vec<_>>() {
            self.list.remove(&row);
        }
        let count = words.len();
        for word in words {
            let button = action_button("Remove");
            setting(&self.list, &word.word, &word.detail, &button);
            button.connect_clicked(move |_| (word.remove)());
        }
        let rows: Vec<_> = children(&self.list).collect();
        if let Some(row) = focused.and_then(|index| rows.get(index).or(rows.last())) {
            row.child_focus(gtk::DirectionType::TabForward);
        }
        if self.all.get() || count <= SHOWN + 1 {
            return;
        }
        let hidden = rows[SHOWN..].to_vec();
        hidden.iter().for_each(|row| row.set_visible(false));
        let button = action_button("Show all");
        let more = format!("{} more", hidden.len());
        let last = setting(&self.list, &more, "", &button);
        let all = self.all.clone();
        button.connect_clicked(move |_| {
            all.set(true);
            hidden.iter().for_each(|row| row.set_visible(true));
            hidden[0].child_focus(gtk::DirectionType::TabForward);
            last.set_visible(false);
        });
    }
}

fn add_correction(rules: &str, heard: &str, wanted: &str) -> anyhow::Result<String> {
    let (heard, wanted) = (heard.trim(), wanted.trim());
    anyhow::ensure!(
        !heard.is_empty() && !wanted.is_empty(),
        "Fill in both boxes."
    );
    anyhow::ensure!(
        heard.chars().any(char::is_alphanumeric) && !heard.contains("=>"),
        "“It wrote” needs a letter or a number, and no “=>”."
    );
    anyhow::ensure!(
        heard.chars().count().max(wanted.chars().count()) <= 160,
        "That is too long. Use at most 160 letters in each box."
    );
    anyhow::ensure!(
        listed(rules).count() < 100,
        "You have 100 corrections, and that is the limit. Remove one first."
    );
    anyhow::ensure!(
        !rules
            .lines()
            .filter_map(|line| line.split_once("=>"))
            .any(|(known, _)| known.trim().to_lowercase() == heard.to_lowercase()),
        "“{heard}” is already in the list below."
    );
    let rules = rules.trim_end();
    let separator = if rules.is_empty() { "" } else { "\n" };
    let updated = format!("{rules}{separator}{heard} => {wanted}");
    crate::cleanup::corrections(&updated)?;
    Ok(updated)
}

fn listed(rules: &str) -> impl Iterator<Item = (&str, &str)> {
    rules
        .lines()
        .filter_map(|line| line.split_once("=>"))
        .map(|(heard, wanted)| (heard.trim(), wanted.trim()))
}

fn remove_correction(rules: &str, heard: &str) -> String {
    let kept = rules.lines().filter(|line| {
        line.split_once("=>")
            .is_none_or(|(known, _)| known.trim() != heard)
    });
    kept.collect::<Vec<_>>().join("\n")
}

fn ask(open: &str, yes: &str, done: impl Fn() + 'static) -> gtk::Box {
    let choice = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let [open, yes, keep] = [open, yes, "Keep"].map(action_button);
    let turn = {
        let (open, yes, keep) = (open.clone(), yes.clone(), keep.clone());
        Rc::new(move |asking: bool, focus: bool| {
            let next = if asking { &keep } else { &open };
            next.set_visible(true);
            if focus {
                next.grab_focus();
            }
            open.set_visible(!asking);
            yes.set_visible(asking);
            keep.set_visible(asking);
        })
    };
    for button in [&open, &yes, &keep] {
        choice.append(button);
    }
    open.add_css_class("destructive-action");
    yes.add_css_class("destructive-action");
    turn(false, false);
    let start = turn.clone();
    open.connect_clicked(move |_| start(true, true));
    let stop = turn.clone();
    keep.connect_clicked(move |_| stop(false, true));
    let stop = turn.clone();
    yes.connect_clicked(move |_| {
        stop(false, true);
        done();
    });
    let keys = gtk::EventControllerKey::new();
    let stop = turn.clone();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key != gdk::Key::Escape || !keep.is_visible() {
            return glib::Propagation::Proceed;
        }
        stop(false, true);
        glib::Propagation::Stop
    });
    choice.add_controller(keys);
    let focus = gtk::EventControllerFocus::new();
    focus.connect_leave(move |_| turn(false, false));
    choice.add_controller(focus);
    choice
}

fn learned_words(
    page: &gtk::Box,
    learned: Arc<Learned>,
    active: bool,
) -> (gtk::Switch, Rc<dyn Fn()>) {
    fn fill(lesson: &gtk::Box, summary: &gtk::Box, rows: &WordRows, learned: &Arc<Learned>) {
        let again = {
            let (lesson, summary, rows) = (lesson.clone(), summary.clone(), rows.clone());
            let learned = learned.clone();
            Rc::new(move |result: anyhow::Result<()>| {
                fill(&lesson, &summary, &rows, &learned);
                if let Err(error) = result {
                    let note = label("", "");
                    panel_body(&summary).append(&note);
                    tell(
                        &note,
                        Err(&format!("Could not update the saved words: {error:#}")),
                    );
                }
            })
        };
        let mut words = Vec::new();
        for term in learned.active() {
            let heard = term.heard_as();
            let detail = if heard.is_empty() {
                "Not replaced yet. If it stays wrong, add it under Corrections.".into()
            } else {
                format!("Heard as: {}", heard.join(", "))
            };
            let (word, again, learned) = (term.word.clone(), again.clone(), learned.clone());
            words.push(Word {
                word: term.word,
                detail,
                remove: Box::new(move || again(learned.remove(&word))),
            });
        }
        for (heard, word) in learned.alone() {
            let (again, learned) = (again.clone(), learned.clone());
            words.push(Word {
                word,
                detail: format!("Written when you say only “{heard}”."),
                remove: Box::new(move || again(learned.forget_alone(&heard))),
            });
        }
        let focused = summary.focus_child().is_some();
        for row in children(summary).collect::<Vec<_>>() {
            summary.remove(&row);
        }
        let damaged = learned.damaged();
        lesson.set_sensitive(!damaged);
        let count = match words.len() {
            1 => "1 learned word".into(),
            count => format!("{count} learned words"),
        };
        let (title, detail) = if damaged {
            (
                "Your learned words could not be read",
                "Learning is paused. Choose “Forget all…” to start again.",
            )
        } else if learned.is_empty() {
            (
                "Nothing learned yet",
                "What it learns is saved only on this computer.",
            )
        } else if words.is_empty() {
            (
                "No learned words in use",
                "Words you removed are not learned again until you choose “Forget all…”.",
            )
        } else {
            (
                count.as_str(),
                "Saved only on this computer. A word you remove is not learned again.",
            )
        };
        let title = label(title, if damaged { "error" } else { "" });
        let detail = label(detail, "muted");
        if learned.is_empty() {
            panel_body(summary).append(&caption(&title, &detail));
        } else {
            let learned = learned.clone();
            let forget = ask("Forget all…", "Forget all", move || {
                again(learned.forget_all())
            });
            row(summary, &title, &detail, &forget);
        }
        rows.fill(words);
        if focused && !summary.child_focus(gtk::DirectionType::TabForward) {
            lesson.child_focus(gtk::DirectionType::TabForward);
        }
    }
    let group = section(page, "Learned words");
    let switch = gtk::Switch::builder().active(active).build();
    let lesson = setting(
        &group,
        "Learn from my corrections",
        "Correct a name in your dictated text and copy it. The next dictation learns it. Some need this twice.",
        &switch,
    );
    let (summary, rows) = (part(&group), WordRows::new(&group));
    let refresh: Rc<dyn Fn()> = Rc::new(move || fill(&lesson, &summary, &rows, &learned));
    let shown = refresh.clone();
    group.connect_map(move |_| shown());
    (switch, refresh)
}

#[derive(Clone)]
pub enum Control {
    Switch(gtk::Switch),
    Text(gtk::TextBuffer),
    Choice(gtk::DropDown, RefCell<Vec<String>>),
    Shortcut(Rc<ShortcutCapture>),
}

impl Control {
    fn value(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Self::Switch(widget) => json!(widget.is_active()),
            Self::Shortcut(capture) => json!(*capture.value.borrow()),
            Self::Text(buffer) => json!(text_of(buffer)),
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
            Self::Shortcut(capture) => {
                *capture.changed.borrow_mut() = Some(changed);
            }
            Self::Text(buffer) => {
                buffer.connect_changed(move |_| changed());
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
    model_progress: gtk::ProgressBar,
    repair_title: gtk::Label,
    repair_detail: gtk::Label,
    repair_button: gtk::Button,
    shortcuts_title: gtk::Label,
    shortcuts_detail: gtk::Label,
    shortcuts_button: gtk::Button,
    boosting_detail: gtk::Label,
    recent: Vec<(&'static str, gtk::Box, gtk::Widget)>,
    recent_group: gtk::Box,
    lists: Vec<(&'static str, gtk::TextView, gtk::Label)>,
    fix_word: FixWord,
    pub notice: gtk::Label,
    remedy: gtk::Button,
    passing: Cell<bool>,
    phase: RefCell<String>,
    failure: RefCell<String>,
    model_ready: Cell<bool>,
    downloading: Cell<bool>,
    refreshing: Cell<bool>,
    leaving: Cell<Option<(&'static str, bool)>>,
    focused: glib::WeakRef<gtk::Widget>,
    action: Rc<dyn Fn(&str)>,
    save: Rc<dyn Fn(Config) -> bool>,
    confirming: RefCell<HashMap<&'static str, glib::SourceId>>,
    status_dot: gtk::Box,
    sidebar: gtk::Box,
    navigation_labels: Vec<gtk::Label>,
    compact: Cell<bool>,
    pub title: gtk::Label,
    pub voice: Rc<Voice>,
}

fn children(widget: &impl IsA<gtk::Widget>) -> impl Iterator<Item = gtk::Widget> {
    std::iter::successors(widget.first_child(), |child| child.next_sibling())
}

fn label(text: &str, class: &str) -> gtk::Label {
    let attributes = gtk::pango::AttrList::new();
    attributes.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
    let widget = gtk::Label::builder()
        .label(text)
        .attributes(&attributes)
        .halign(gtk::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(48)
        .build();
    if !class.is_empty() {
        widget.add_css_class(class);
    }
    widget
}

fn wide_label(class: &str) -> gtk::Label {
    let widget = label("", class);
    widget.set_hexpand(true);
    widget.set_halign(gtk::Align::Fill);
    widget.set_max_width_chars(-1);
    widget
}

fn input_choices(sources: Vec<(String, String)>, keep: &[&str]) -> Vec<(String, String)> {
    let mut choices = vec![("auto".to_string(), "System default".to_string())];
    choices.extend(sources);
    for id in keep {
        if !choices.iter().any(|(key, _)| key == id) {
            choices.push((id.to_string(), "Not connected".into()));
        }
    }
    choices
}

fn choice_row(dropdown: &gtk::DropDown, in_list: bool) -> gtk::SignalListItemFactory {
    fn show(item: &gtk::ListItem, dropdown: &glib::WeakRef<gtk::DropDown>) {
        let name = item.item().and_downcast::<gtk::StringObject>();
        let text = item.child().and_then(|line| line.first_child());
        let (Some(name), Some(text), Some(dropdown)) =
            (name, text.and_downcast::<gtk::Label>(), dropdown.upgrade())
        else {
            return;
        };
        let name = name.string();
        item.set_accessible_label(&name);
        text.set_label(&name);
        if let Some(tick) = text.next_sibling() {
            tick.set_opacity(f64::from(u8::from(item.position() == dropdown.selected())));
        } else {
            text.set_tooltip_text(Some(&*name).filter(|name| name.chars().count() > 24));
        }
    }
    let factory = gtk::SignalListItemFactory::new();
    let owner = dropdown.downgrade();
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let text = gtk::Label::builder().xalign(0.0).hexpand(true).build();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&text);
        if in_list {
            line.append(&line_icon(style::TICK));
        } else {
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.set_max_width_chars(1);
        }
        item.set_child(Some(&line));
        let (item, owner) = (item.downgrade(), owner.clone());
        line.connect_map(move |_| {
            if let Some(item) = item.upgrade() {
                show(&item, &owner);
            }
        });
    });
    let owner = dropdown.downgrade();
    factory.connect_bind(move |_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            show(item, &owner);
        }
    });
    factory
}

fn section(page: &gtk::Box, title: &str) -> gtk::Box {
    let block = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let heading = label(title, "section-title");
    heading.set_accessible_role(gtk::AccessibleRole::Heading);
    block.append(&heading);
    let group = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .accessible_role(gtk::AccessibleRole::Group)
        .css_classes(["settings-panel"])
        .build();
    group.update_relation(&[Relation::LabelledBy(&[heading.upcast_ref()])]);
    block.append(&group);
    page.append(&block);
    group
}

fn part(panel: &gtk::Box) -> gtk::Box {
    let part = gtk::Box::new(gtk::Orientation::Vertical, 0);
    part.add_css_class("part");
    panel.append(&part);
    part
}

fn panel_body(group: &gtk::Box) -> gtk::Box {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.add_css_class("setting-row");
    group.append(&body);
    body
}

fn caption(title: &gtk::Label, detail: &gtk::Label) -> gtk::Box {
    let text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    text.append(title);
    detail.set_halign(gtk::Align::Fill);
    detail
        .bind_property("label", detail, "visible")
        .transform_to(|_, text: String| Some(!text.is_empty()))
        .sync_create()
        .build();
    text.append(detail);
    text.set_hexpand(true);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    line.append(&text);
    line
}

fn shown_text(widget: &gtk::Widget) -> Option<gtk::Label> {
    let shown = children(widget).filter(|child| child.is_child_visible());
    shown
        .map(|child| child.downcast::<gtk::Label>())
        .find_map(|child| child.map_or_else(|child| shown_text(&child), Some))
}

fn row(
    group: &gtk::Box,
    title: &gtk::Label,
    detail: &gtk::Label,
    control: &impl IsA<gtk::Widget>,
) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    row.add_css_class("setting-row");
    let text = caption(title, detail);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    row.append(&text);
    control.set_valign(gtk::Align::Center);
    control.set_halign(gtk::Align::End);
    control.set_hexpand(false);
    row.append(control);
    group.append(&row);
    let control = control.upcast_ref::<gtk::Widget>();
    let mut targets = vec![control.clone()];
    if control.is::<gtk::Box>() {
        targets.extend(children(control));
    }
    for target in targets {
        let title = title.clone();
        let name = move |target: &gtk::Widget| {
            let value = shown_text(target).unwrap_or_else(|| title.clone());
            let names = [title.upcast_ref(), value.upcast_ref()];
            let names = if value == title {
                &names[..1]
            } else {
                &names[..]
            };
            target.update_relation(&[Relation::LabelledBy(names)]);
        };
        name(&target);
        target.connect_map(name);
        let describe = move |detail: &gtk::Label| {
            target.update_property(&[Property::Description(&detail.label())]);
        };
        describe(detail);
        detail.connect_label_notify(describe);
    }
    if let Some(switch) = control.downcast_ref::<gtk::Switch>() {
        let click = gtk::GestureClick::new();
        let switch = switch.downgrade();
        click.connect_released(move |_, _, _, _| {
            if let Some(switch) = switch.upgrade().filter(|switch| switch.is_sensitive()) {
                switch.set_active(!switch.is_active());
            }
        });
        text.add_controller(click);
    }
    row
}

fn setting(
    group: &gtk::Box,
    title: &str,
    detail: &str,
    control: &impl IsA<gtk::Widget>,
) -> gtk::Box {
    row(group, &label(title, ""), &label(detail, "muted"), control)
}

fn action_button(text: &str) -> gtk::Button {
    let button = gtk::Button::with_label(text);
    button.add_css_class("action");
    button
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

fn list_problem(key: &str, value: &str) -> Option<String> {
    let checked = if key == "prompt" {
        vocabulary::hotwords(value).map(drop)
    } else {
        vocabulary::terms(value).map(drop)
    };
    checked.err().map(|error| error.to_string())
}

pub(crate) fn page_named_in(message: &str) -> Option<&'static str> {
    PAGES
        .iter()
        .find(|(_, title, _)| message.contains(&format!("under {title}")))
        .map(|(name, _, _)| *name)
}

impl Home {
    pub fn new(
        app: &gtk::Application,
        values: &Config,
        learned: Arc<Learned>,
        action: Rc<dyn Fn(&str)>,
        save: Rc<dyn Fn(Config) -> bool>,
    ) -> Rc<Self> {
        style::load();
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Hype Flow")
            .default_width(960)
            .default_height(680)
            .decorated(false)
            .build();
        window.set_size_request(620, 480);
        window.set_widget_name("hype-settings");
        let shell = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sidebar.set_widget_name("settings-sidebar");
        sidebar.set_size_request(200, -1);
        shell.append(&sidebar);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        buttons.add_css_class("window-buttons");
        let [close, maximize] = [
            (
                style::CLOSE,
                "Close window (Ctrl+W). Dictation keeps working. Ctrl+Q quits Hype Flow.",
            ),
            (style::MAXIMIZE, "Maximize"),
        ]
        .map(|(icon, description)| {
            let button = gtk::Button::builder()
                .child(&line_icon(icon))
                .css_classes(["window-button"])
                .tooltip_text(description)
                .focusable(false)
                .build();
            button.update_property(&[Property::Label(description)]);
            buttons.append(&button);
            button
        });
        let weak = window.downgrade();
        maximize.connect_clicked(move |_| {
            if let Some(window) = weak.upgrade() {
                window.set_maximized(!window.is_maximized());
            }
        });
        let handle = gtk::WindowHandle::new();
        handle.set_child(Some(&buttons));
        sidebar.append(&handle);
        let brand = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        brand.add_css_class("brand");
        let bytes = glib::Bytes::from_static(include_bytes!("../assets/logo.svg"));
        let icon = gdk::Texture::from_bytes(&bytes).ok();
        let image = gtk::Image::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .pixel_size(24)
            .build();
        image.set_paintable(icon.as_ref());
        brand.append(&image);
        let brand_name = label("Hype Flow", "brand-name");
        brand.append(&brand_name);
        sidebar.append(&brand);
        let navigation = gtk::ListBox::new();
        navigation.set_widget_name("settings-navigation");
        navigation.set_selection_mode(gtk::SelectionMode::Single);
        navigation.update_property(&[Property::Label("Settings pages")]);
        sidebar.append(&navigation);
        let mut navigation_labels = vec![brand_name];
        for (_, title, icon) in PAGES {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let image = gtk::CenterBox::new();
            image.add_css_class("icon");
            image.set_center_widget(Some(&line_icon(icon)));
            content.append(&image);
            let text = label(title, "");
            navigation_labels.push(text.clone());
            content.append(&text);
            let item = gtk::ListBoxRow::new();
            item.update_property(&[Property::Label(title)]);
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
        title.set_accessible_role(gtk::AccessibleRole::Heading);
        title.set_hexpand(true);
        title.set_valign(gtk::Align::BaselineFill);
        header.append(&title);
        let status_dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        status_dot.add_css_class("status-dot");
        status_dot.set_valign(gtk::Align::Center);
        let badge = label("", "muted");
        badge.set_valign(gtk::Align::BaselineFill);
        let state = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        state.set_valign(gtk::Align::BaselineCenter);
        state.append(&status_dot);
        state.append(&badge);
        header.append(&state);
        content.append(&header);
        let warning = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        warning.add_css_class("notice");
        warning.set_visible(false);
        warning.append(&line_icon(style::WARNING));
        let notice = wide_label("");
        notice.set_valign(gtk::Align::Center);
        warning.append(&notice);
        let remedy = action_button("Copy text");
        let dismiss = gtk::Button::builder()
            .child(&line_icon(style::CLOSE))
            .css_classes(["window-button"])
            .tooltip_text("Hide this message")
            .build();
        dismiss.update_property(&[Property::Label("Hide this message")]);
        for button in [&remedy, &dismiss] {
            button.set_valign(gtk::Align::Center);
            warning.append(button);
        }
        content.append(&warning);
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
            let page = gtk::Box::new(gtk::Orientation::Vertical, 24);
            page.add_css_class("settings-page");
            let view = gtk::Viewport::builder()
                .vscroll_policy(gtk::ScrollablePolicy::Natural)
                .child(&page)
                .build();
            let scroll = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&view)
                .build();
            let owner = window.downgrade();
            scroll.vadjustment().connect_upper_notify(move |_| {
                let owner = owner.clone();
                glib::idle_add_local_once(move || {
                    let window = owner.upgrade();
                    if let Some(widget) =
                        window.and_then(|window| gtk::prelude::GtkWindowExt::focus(&window))
                    {
                        show_whole_row(&widget);
                    }
                });
            });
            stack.add_named(&scroll, Some(name));
            page
        });
        let mut controls = Vec::new();
        let mut dependents: Vec<(&str, gtk::Widget, &str)> = Vec::new();
        let recent_group = section(&general, "Last dictation");
        let dictation = section(&general, "Dictation");
        let audio_panel = section(&general, "Microphone and sound");
        let (microphone, sound) = (part(&audio_panel), part(&audio_panel));
        let shortcuts_group = section(&shortcut_page, "Keyboard shortcuts");
        if let Some(block) = shortcuts_group.parent().and_downcast::<gtk::Box>() {
            block.append(&label(
                "You can also click the floating bar to finish, or right-click it to cancel.",
                "muted",
            ));
        }
        let niri = section(&shortcut_page, "Desktop setup");
        let words = section(&vocabulary, "Your words");
        let [rules, names, similar, boosting] = [(); 4].map(|()| part(&words));
        let fixes = section(&vocabulary, "Corrections");
        let (learning, refresh) = learned_words(&vocabulary, learned.clone(), values.learn_words);
        dependents.push(("paste", learning.clone().upcast(), "sensitive"));
        controls.push(("learn_words".into(), Control::Switch(learning)));
        let teaching = section(&vocabulary, "Single words");
        let voice = Voice::new(&teaching, values, learned, action.clone(), refresh);
        let filler_panel = section(&cleanup, "Filler words");
        let [fillers, removed, capitals] = [(); 3].map(|()| part(&filler_panel));
        let style = section(&cleanup, "Writing style");
        let model = section(&model_page, "Model");
        let memory = section(&model_page, "Memory");
        let timing = section(&advanced, "Timing");
        let recordings = section(&advanced, "Saved recordings");
        let recognition = section(&advanced, "Speech recognition");
        let boosting_detail = label("", "muted");

        let json = serde_json::to_value(values).expect("valid settings serialize");
        for (key, title, detail, group) in [
            (
                "paste",
                "Paste the text for me",
                "It goes where you started speaking. If that fails, copy it on this page. When off, it is only copied.",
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
                "Sends chat messages at once, but also presses Enter in every other app except terminals. Turn it on only while you chat.",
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
                "auto_correct",
                "Use my words and corrections",
                "When off, your spellings, corrections and learned words are ignored.",
                &rules,
            ),
            (
                "fuzzy_vocabulary",
                "Fix words that sound like these",
                "“Charge B” becomes “ChargeBee”.",
                &similar,
            ),
            (
                "confidence_filtering",
                "Only fix words it was unsure about",
                "Words it heard clearly are left alone.",
                &similar,
            ),
            ("vocabulary_boosting", "Listen for my words", "", &boosting),
            (
                "filter_words",
                "Remove filler words",
                "Takes out the words listed below.",
                &fillers,
            ),
            (
                "capitalize_after_filler",
                "Start with a capital after a removed word",
                "“Um, so it works” becomes “So it works”.",
                &capitals,
            ),
            (
                "format_numbers",
                "Write numbers as digits",
                "“Twenty five dollars” becomes “$25”.",
                &style,
            ),
            (
                "remove_repetitions",
                "Remove repeated words",
                "“The the” becomes “the”, and “it will it will be” becomes “it will be”.",
                &style,
            ),
            (
                "fix_grammar",
                "Fix small grammar mistakes",
                "“He don’t” becomes “He doesn’t”. 440\u{a0}MB download, 120\u{a0}MB of memory. Grammar checking by Proofbird (proofbird.app).",
                &style,
            ),
            (
                "spoken_commands",
                "Turn spoken punctuation into symbols",
                "Say “comma” or “question mark”. Say “new line” on its own for a line break.",
                &style,
            ),
            (
                "remove_restarts",
                "Remove false starts",
                "When you say “I mean” or start over, keeps only the last version. It can remove words you wanted.",
                &style,
            ),
            (
                "keep_mic_ready",
                "Keep the microphone on for 30 seconds",
                "The next dictation then starts faster. It can also record the half second before you press the shortcut.",
                &timing,
            ),
            (
                "modifier_release_guard",
                "Wait until I let go of the shortcut",
                "Try this if pasting triggers other commands. It has no effect if Hype Flow may not read your keyboard.",
                &timing,
            ),
            (
                "recover_recordings",
                "Keep recordings that fail",
                "Saves the sound of the last 20 on this computer. Only the newest can be tried again here.",
                &recordings,
            ),
            (
                "history_enabled",
                "Keep recent recordings",
                "Saves the sound of your last 20 dictations on this computer. Only the newest can be turned into text again here.",
                &recordings,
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
            let detail = if key == "vocabulary_boosting" {
                boosting_detail.clone()
            } else {
                label(detail, "muted")
            };
            let row = row(group, &label(title, ""), &detail, &switch);
            match key {
                "press_enter" => dependents.push(("paste", switch.clone().upcast(), "sensitive")),
                "confidence_filtering" => {
                    dependents.push(("fuzzy_vocabulary", row.upcast(), "visible"));
                }
                "capitalize_after_filler" => {
                    dependents.push(("filter_words", switch.clone().upcast(), "sensitive"));
                }
                _ => {}
            }
            controls.push((key.to_string(), Control::Switch(switch)));
        }

        for (key, title, detail, value) in [
            (
                "dictation_shortcut",
                "Dictate",
                "Starts and finishes a dictation. Click the keys to change them.",
                &values.dictation_shortcut,
            ),
            (
                "cancel_shortcut",
                "Cancel",
                "Throws away what you are saying.",
                &values.cancel_shortcut,
            ),
        ] {
            let capture = ShortcutCapture::new(value);
            setting(&shortcuts_group, title, detail, &capture.button);
            capture.cancel();
            controls.push((key.into(), Control::Shortcut(capture)));
        }

        let mut sources = input_choices(Vec::new(), &[]);
        if values.input_target != "auto" {
            sources.push((values.input_target.clone(), "Saved microphone".into()));
        }
        let levels = |value: f64, known: [(f64, &str); 3]| {
            let mut levels = known
                .map(|(level, name)| (level.to_string(), name.into()))
                .to_vec();
            if !known.iter().any(|(level, _)| *level == value) {
                levels.push((value.to_string(), "Custom".into()));
            }
            levels
        };
        for (key, title, detail, choices, group) in [
            (
                "model_variant",
                "Which model to use",
                "English only. “Most accurate” uses about 1\u{a0}GB of memory, others half.",
                vec![
                    ("unified".into(), "Most accurate".into()),
                    ("low-memory".into(), "Lighter".into()),
                    ("parakeet-ctc".into(), "Lighter and faster".into()),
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
                &shortcuts_group,
            ),
            (
                "input_target",
                "Microphone",
                "If your words are not heard, choose another one here.",
                sources,
                &microphone,
            ),
            (
                "fuzzy_tolerance",
                "How alike they must sound",
                "“Eager” fixes more words, but may change correct ones.",
                levels(
                    values.fuzzy_tolerance,
                    [(0.12, "Careful"), (0.18, "Normal"), (0.28, "Eager")],
                ),
                &similar,
            ),
            (
                "boost_score",
                "How strongly to expect them",
                "“A lot” catches your words more often, but adds more mistakes.",
                levels(
                    values.boost_score,
                    [(0.5, "A little"), (1.5, "Normal"), (2.5, "A lot")],
                ),
                &boosting,
            ),
            (
                "unload_minutes",
                "Free memory when not in use",
                "The next dictation then takes a few seconds longer.",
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
            dropdown.set_list_factory(Some(&choice_row(&dropdown, true)));
            dropdown.set_factory(Some(&choice_row(&dropdown, false)));
            let current = match key {
                "unload_minutes" => values.unload_minutes.to_string(),
                "model_variant" => values.model_variant.clone(),
                "dictation_mode" => values.dictation_mode.clone(),
                "fuzzy_tolerance" => values.fuzzy_tolerance.to_string(),
                "boost_score" => values.boost_score.to_string(),
                _ => values.input_target.clone(),
            };
            dropdown.set_selected(
                choices
                    .iter()
                    .position(|(id, _)| id == &current)
                    .unwrap_or(0) as u32,
            );
            let row = setting(group, title, detail, &dropdown);
            match key {
                "fuzzy_tolerance" => {
                    dependents.push(("fuzzy_vocabulary", row.upcast(), "visible"));
                }
                "boost_score" => dependents.push(("vocabulary_boosting", row.upcast(), "visible")),
                _ => {}
            }
            controls.push((
                key.to_string(),
                Control::Choice(
                    dropdown,
                    RefCell::new(choices.into_iter().map(|(id, _)| id).collect()),
                ),
            ));
        }

        let (model_status, model_detail) = (label("", ""), label("", "muted"));
        let download_button = action_button("");
        download_button.add_css_class("primary");
        row(&model, &model_status, &model_detail, &download_button);
        let model_progress = gtk::ProgressBar::builder().visible(false).build();
        model_progress.update_relation(&[Relation::LabelledBy(&[model_status.upcast_ref()])]);
        if let Some(text) = model_status.parent().and_downcast::<gtk::Box>() {
            text.append(&model_progress);
        }

        let mut lists = Vec::new();
        for (key, title, detail, group, source, lines) in [
            (
                "prompt",
                "Names and unusual words",
                "Written your way, for example Priya, ChargeBee, Kubernetes. Separate them with commas.",
                &names,
                "auto_correct",
                3,
            ),
            (
                "blocked_words",
                "Words to remove",
                "Separate them with commas.",
                &removed,
                "filter_words",
                1,
            ),
        ] {
            let body = panel_body(group);
            let (title, text) = (label(title, ""), label(detail, "muted"));
            body.append(&caption(&title, &text));
            let editor = gtk::TextView::builder()
                .accepts_tab(false)
                .wrap_mode(gtk::WrapMode::WordChar)
                .top_margin(6)
                .bottom_margin(6)
                .left_margin(12)
                .right_margin(12)
                .build();
            editor.update_relation(&[Relation::LabelledBy(&[title.upcast_ref()])]);
            editor.update_property(&[Property::Description(detail)]);
            editor
                .buffer()
                .set_text(json[key].as_str().unwrap_or_default());
            let scroll = gtk::ScrolledWindow::builder()
                .min_content_height(12 + 20 * lines)
                .max_content_height(12 + 20 * 8)
                .propagate_natural_height(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&editor)
                .build();
            scroll.add_css_class("text-editor");
            body.append(&scroll);
            let problem = label("", "muted");
            problem.set_visible(false);
            body.append(&problem);
            dependents.push((source, scroll.upcast(), "sensitive"));
            controls.push((key.to_string(), Control::Text(editor.buffer())));
            lists.push((key, editor, problem));
        }
        let enabled = controls.iter().find_map(|(key, control)| match control {
            Control::Switch(switch) if key == "auto_correct" => Some(switch),
            _ => None,
        });
        let fix_word = FixWord::new(&fixes, enabled.expect("a switch for corrections"));
        for (source, target, property) in dependents {
            for (key, control) in &controls {
                if key == source
                    && let Control::Switch(switch) = control
                {
                    switch
                        .bind_property("active", &target, property)
                        .sync_create()
                        .build();
                }
            }
        }

        let mut recent: Vec<_> = [
            (
                "copy-last",
                "Finished text",
                "Kept until your next dictation or until Hype Flow quits.",
                "Copy",
                &recent_group,
            ),
            (
                "copy-raw",
                "As first heard",
                "Before Hype Flow cleaned it up.",
                "Copy",
                &recent_group,
            ),
            (
                "retry-last",
                "Last recording that failed",
                "Turns it into text again and copies it.",
                "Try again",
                &recordings,
            ),
            (
                "retry-history",
                "Last saved recording",
                "Turns it into text again and copies it.",
                "Try again",
                &recordings,
            ),
        ]
        .map(|(name, title, detail, text, group)| {
            let button = action_button(text);
            let row = setting(group, title, detail, &button);
            let action = action.clone();
            button.connect_clicked(move |_| action(name));
            (name, row, button.upcast())
        })
        .into();
        {
            let action = action.clone();
            let clear = ask("Delete…", "Delete all", move || {
                action("clear-recordings")
            });
            let row = setting(
                &recordings,
                "Delete all recordings",
                "Deletes all sound Hype Flow saved on this computer.",
                &clear,
            );
            recent.push(("clear-recordings", row, clear.upcast()));
        }

        let shortcuts_button = action_button("");
        let (shortcuts_title, shortcuts_detail) = (label("", ""), label("", "muted"));
        row(
            &niri,
            &shortcuts_title,
            &shortcuts_detail,
            &shortcuts_button,
        );
        {
            let action = action.clone();
            shortcuts_button.connect_clicked(move |_| action("shortcuts"));
        }
        let repair_button = action_button("");
        let (repair_title, repair_detail) = (label("", ""), label("", "muted"));
        row(&model, &repair_title, &repair_detail, &repair_button);
        {
            let action = action.clone();
            repair_button.connect_clicked(move |_| action("download"));
        }
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        footer.add_css_class("settings-footer");
        let status = wide_label("muted");
        status.set_valign(gtk::Align::Center);
        footer.append(&status);
        let save_button = action_button("Save changes");
        save_button.set_tooltip_text(Some("Save changes (Ctrl+S)"));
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
            model_progress,
            repair_title,
            repair_detail,
            repair_button,
            shortcuts_title,
            shortcuts_detail,
            shortcuts_button,
            boosting_detail,
            recent,
            recent_group,
            lists,
            fix_word,
            notice,
            remedy,
            passing: Cell::new(false),
            phase: RefCell::default(),
            failure: RefCell::default(),
            model_ready: Cell::new(false),
            downloading: Cell::new(false),
            refreshing: Cell::new(false),
            leaving: Cell::new(None),
            focused: glib::WeakRef::new(),
            action: action.clone(),
            save,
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
                home.leaving.set(None);
                home.review();
            }
        });
        for (key, control) in &home.controls {
            let changed = changed.clone();
            if key == "model_variant" {
                let weak = Rc::downgrade(&home);
                control.connect_changed(Rc::new(move || {
                    if let Some(home) = weak.upgrade() {
                        home.failure.take();
                        home.update_model();
                    }
                    changed();
                }));
            } else {
                control.connect_changed(changed);
            }
        }
        let on_click = |button: &gtk::Button, click: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(&home);
            button.connect_clicked(move |_| {
                if let Some(home) = weak.upgrade() {
                    click(&home);
                }
            });
        };
        on_click(&home.download_button, Self::download);
        on_click(&home.save_button, |home| {
            home.leaving.set(None);
            home.store();
        });
        on_click(&home.fix_word.add, Self::add_correction);
        on_click(&home.remedy, |home| (home.action)("copy-last"));
        on_click(&dismiss, |home| home.hide_notice());
        on_click(&close, |home| home.leave("close"));
        home.show_corrections();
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
                let Some(home) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                match key.to_lower() {
                    gdk::Key::w => home.leave("close"),
                    gdk::Key::q => home.leave("quit"),
                    gdk::Key::s if home.save_button.is_sensitive() => {
                        home.save_button.emit_clicked();
                    }
                    _ => return glib::Propagation::Proceed,
                }
                return glib::Propagation::Stop;
            }
            if modifiers
                .intersection(gtk::accelerator_get_default_mod_mask())
                .difference(gdk::ModifierType::SHIFT_MASK)
                .is_empty()
                && let Some(home) = weak.upgrade()
                && home.navigation.focus_child().is_some()
            {
                let (area, direction) = match key {
                    gdk::Key::Tab => (
                        home.stack.upcast_ref::<gtk::Widget>(),
                        gtk::DirectionType::TabForward,
                    ),
                    gdk::Key::ISO_Left_Tab => {
                        (content.upcast_ref(), gtk::DirectionType::TabBackward)
                    }
                    _ => return glib::Propagation::Proceed,
                };
                if area.child_focus(direction) {
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        home.window.add_controller(keys);
        let weak = Rc::downgrade(&home);
        home.window.connect_focus_widget_notify(move |window| {
            if let (Some(home), Some(widget)) =
                (weak.upgrade(), gtk::prelude::GtkWindowExt::focus(window))
                && widget.is_ancestor(&home.stack)
            {
                home.focused.set(Some(&widget));
                show_whole_row(&widget);
            }
        });
        let weak = Rc::downgrade(&home);
        home.window.connect_close_request(move |_| {
            if let Some(home) = weak.upgrade() {
                home.leave("close");
            }
            glib::Propagation::Stop
        });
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

    pub fn open(&self, page: &str) {
        let index = PAGES.iter().position(|(name, _, _)| *name == page);
        let row = index.and_then(|index| self.navigation.row_at_index(index as i32));
        self.navigation.select_row(row.as_ref());
    }

    fn leave(self: &Rc<Self>, how: &'static str) {
        let before = self.leaving.get().filter(|(known, _)| *known == how);
        let warned = self.notice_shown() && before.is_some_and(|(_, warned)| warned);
        self.leaving.set(Some((how, warned)));
        let button = &self.save_button;
        let label = || button.label().unwrap_or_default();
        let settled = !button.is_visible() || button.has_css_class("saved");
        let saving = label() == "Saving…";
        if settled
            || saving && before.is_some()
            || !saving && !self.downloading.get() && self.store()
        {
            self.left();
        } else if label() == "Save changes" {
            self.stay();
        }
    }

    fn stay(self: &Rc<Self>) {
        let Some((how, warned)) = self.leaving.get() else {
            return;
        };
        if warned {
            let home = self.clone();
            glib::idle_add_local_once(move || home.left());
            return;
        }
        self.leaving.set(Some((how, true)));
        let reason = if self.downloading.get() {
            "Your changes cannot be saved until the download finishes.".into()
        } else if self.notice_shown() {
            format!("{}.", self.notice.label().trim_end_matches('.'))
        } else {
            "Your changes are not saved.".into()
        };
        let again = if how == "quit" { "Quit" } else { "Close" };
        self.fail(&format!("{reason} {again} again to leave without saving."));
    }

    pub fn not_saved(self: &Rc<Self>) {
        self.show_save("unsaved");
        self.stay();
    }

    fn left(&self) {
        match self.leaving.take() {
            Some(("quit", _)) => (self.action)("quit"),
            Some(_) => self.window.set_visible(false),
            None => {}
        }
    }

    fn store(self: &Rc<Self>) -> bool {
        self.hide_notice();
        for (key, editor, _) in &self.lists {
            if list_problem(key, &text_of(&editor.buffer())).is_some() {
                self.open(if *key == "prompt" {
                    "vocabulary"
                } else {
                    "cleanup"
                });
                editor.grab_focus();
                return false;
            }
        }
        match self.changes() {
            Ok(values) => {
                let stored = (self.save)(values.clone());
                if stored {
                    self.saved(values);
                }
                stored
            }
            Err(error) => {
                self.fail(&format!("{error:#}"));
                false
            }
        }
    }

    fn download(self: &Rc<Self>) {
        let mut values = self.values.borrow().clone();
        let selected = self.selected_model();
        if values.model_variant != selected {
            values.model_variant = selected;
            if !(self.save)(values.clone()) {
                return;
            }
            self.saved(values);
        }
        (self.action)("download");
    }

    fn add_correction(self: &Rc<Self>) {
        let form = &self.fix_word;
        let word = form.heard.text().trim().to_owned();
        let rules = self.values.borrow().corrections.clone();
        match add_correction(&rules, &word, &form.wanted.text()) {
            Ok(rules) => {
                if !self.store_corrections(rules) {
                    return;
                }
                let note = if crate::cleanup::is_common_word(&word) {
                    format!(
                        "Added. “{word}” is an everyday word, so it will change every time. To change it in one phrase only, add the word beside it too, like “grammar collection”."
                    )
                } else {
                    "Added below.".into()
                };
                tell(&form.note, Ok(&note));
                form.heard.set_text("");
                form.wanted.set_text("");
                form.heard.grab_focus();
            }
            Err(error) => tell(&form.note, Err(&format!("{error:#}"))),
        }
    }

    fn store_corrections(self: &Rc<Self>, corrections: String) -> bool {
        let values = Config {
            corrections,
            ..self.values.borrow().clone()
        };
        if !(self.save)(values.clone()) {
            return false;
        }
        self.saved(values);
        true
    }

    fn show_corrections(self: &Rc<Self>) {
        let rules = self.values.borrow().corrections.clone();
        let words = listed(&rules).map(|(heard, wanted)| {
            let (weak, heard) = (Rc::downgrade(self), heard.to_owned());
            Word {
                word: wanted.into(),
                detail: format!("Instead of “{heard}”"),
                remove: Box::new(move || {
                    if let Some(home) = weak.upgrade() {
                        let rules = home.values.borrow().corrections.clone();
                        say(&home.fix_word.note, "");
                        home.store_corrections(remove_correction(&rules, &heard));
                    }
                }),
            }
        });
        let mut words: Vec<_> = words.collect();
        words.reverse();
        self.fix_word.rows.fill(words);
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
        for (key, editor, problem) in &self.lists {
            let wrong = list_problem(key, &text_of(&editor.buffer())).unwrap_or_default();
            if problem.label() == wrong {
                continue;
            }
            tell(problem, Err(&wrong));
            let state = if wrong.is_empty() {
                gtk::AccessibleInvalidState::False
            } else {
                gtk::AccessibleInvalidState::True
            };
            editor.update_state(&[gtk::accessible::State::Invalid(state)]);
            if let Some(frame) = editor.parent() {
                if wrong.is_empty() {
                    frame.remove_css_class("invalid");
                } else {
                    frame.add_css_class("invalid");
                }
            }
        }
        let differs = self
            .changes()
            .map_or(true, |draft| draft != *self.values.borrow());
        self.show_save(if differs { "unsaved" } else { "clean" });
        self.rest();
    }

    pub fn changes(&self) -> anyhow::Result<Config> {
        let mut values = serde_json::to_value(&*self.values.borrow())?;
        for (key, control) in &self.controls {
            let mut value = control.value();
            if key == "model_variant"
                && let Some(row) = self.download_button.parent()
                && row.get_visible()
            {
                continue;
            }
            match key.as_str() {
                "unload_minutes" => {
                    value = value.as_str().unwrap_or("10").parse::<u32>()?.into();
                }
                "fuzzy_tolerance" | "boost_score" => {
                    value = value.as_str().unwrap_or("1").parse::<f64>()?.into();
                }
                _ => {}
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
        if compact {
            self.window.add_css_class("compact");
        } else {
            self.window.remove_css_class("compact");
        }
        self.sidebar
            .set_size_request(if compact { 69 } else { 200 }, -1);
        for label in &self.navigation_labels {
            label.set_visible(!compact);
            if let Some(line) = label.parent() {
                line.set_halign(if compact {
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
        let waited = self.save_button.label().as_deref() == Some("Saving…");
        *self.values.borrow_mut() = values.clone();
        self.voice.saved(&values);
        self.show_corrections();
        self.update_boosting_controls();
        self.update_model();
        if !self.passing.get() {
            self.clear_notice();
        }
        self.show_save(if self.changes().is_ok_and(|draft| draft == values) {
            "saved"
        } else {
            "unsaved"
        });
        self.rest();
        if waited {
            let home = self.clone();
            glib::idle_add_local_once(move || home.left());
        }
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
        let unsaved = state == "unsaved";
        let sensitive = unsaved && !self.downloading.get();
        if !sensitive
            && button.has_focus()
            && let Some(widget) = self.focused.upgrade()
        {
            widget.grab_focus();
        }
        button.set_sensitive(sensitive);
        self.shortcuts_button.set_sensitive(!unsaved);
        self.voice.set_unsaved(unsaved);
        button.remove_css_class("saved");
        button.set_visible(state != "clean");
        if self.voice.running() {
            button.remove_css_class("primary");
        } else {
            button.add_css_class("primary");
        }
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
        for (action, _, control) in &self.recent {
            if *action == name
                && let Some(button) = control.downcast_ref::<gtk::Button>()
            {
                button.set_label("Copied");
                button.announce("Copied", gtk::AccessibleAnnouncementPriority::Medium);
                let button = button.clone();
                self.confirm(action, move |_| button.set_label("Copy"));
            }
        }
        if name == "copy-last" && self.remedy.is_mapped() {
            self.remedy.set_label("Copied");
            self.confirm("remedy", |home| {
                if home.remedy.label().as_deref() == Some("Copied") {
                    home.hide_notice();
                }
            });
        }
    }

    pub fn set_recent(&self, names: &[&str]) {
        for (name, row, _) in &self.recent {
            row.set_visible(names.contains(name));
        }
        if let Some(block) = self.recent_group.parent() {
            block.set_visible(names.iter().any(|name| name.starts_with("copy-")));
        }
    }

    pub fn feedback(&self, message: &str) {
        say(&self.status, &sentences(message));
        self.show_state();
    }

    pub fn fail(&self, message: &str) {
        self.passing.set(false);
        let copy = " · copy it in Hype Flow under General";
        self.remedy.set_label("Copy text");
        self.remedy.set_visible(message.contains(copy));
        if let Some(warning) = self.notice.parent() {
            warning.set_visible(true);
        }
        say(&self.notice, &sentences(&message.replace(copy, "")));
    }

    fn notice_shown(&self) -> bool {
        self.notice
            .parent()
            .is_some_and(|notice| notice.get_visible())
    }

    fn clear_notice(&self) {
        if let Some(notice) = self.notice.parent() {
            notice.set_visible(false);
        }
    }

    fn hide_notice(&self) {
        self.clear_notice();
        self.rest();
    }

    fn show_state(&self) -> bool {
        let phase = self.phase.borrow();
        let working = match phase.as_str() {
            "" | "loading" | "starting" => "Getting ready",
            "recording" => "Listening",
            "transcribing" => "Writing",
            "delivering" => "Pasting",
            _ => "",
        };
        let resting = working.is_empty();
        let on = resting.then(shortcuts::on).flatten();
        if resting {
            let (title, detail, action) = if on == Some(true) {
                (
                    "Shortcuts are on",
                    "If they stop working, set them up again. Your niri settings are backed up first.",
                    "Set up again",
                )
            } else {
                (
                    "Turn on the shortcuts",
                    "Needed once. Adds them to niri and starts Hype Flow when you log in. Your niri settings are backed up first.",
                    "Turn on",
                )
            };
            self.shortcuts_title.set_label(title);
            self.shortcuts_detail.set_label(detail);
            self.shortcuts_button.set_label(action);
            if on == Some(false) {
                self.shortcuts_button.add_css_class("primary");
            } else {
                self.shortcuts_button.remove_css_class("primary");
            }
        }
        let missing = on == Some(false);
        if !self.downloading.get() {
            let (word, tone) = match phase.as_str() {
                _ if !resting => (working, "busy"),
                "error" if self.notice_shown() => ("Needs attention", "error"),
                _ if missing || !self.model_ready.get() => ("Setup needed", "wait"),
                _ => ("Ready", "ok"),
            };
            self.badge.set_label(word);
            self.set_tone(tone);
        }
        missing
    }

    fn rest(&self) {
        let missing = self.show_state();
        let values = self.values.borrow();
        let keys = shortcut_label(&values.dictation_shortcut);
        let hold = values.dictation_mode == "hold";
        self.status.set_label(&match self.phase.borrow().as_str() {
            _ if self.downloading.get() => {
                "Dictation is paused until the speech model is ready.".into()
            }
            "recording" if hold => format!("Listening. Let go of {keys} to finish."),
            "recording" => format!("Listening. Press {keys} to finish."),
            "transcribing" | "delivering" => "Writing your text…".into(),
            _ if self.save_button.is_sensitive() => "Changes not saved yet.".into(),
            _ if !self.model_ready.get() => format!("{SETUP_MESSAGE}."),
            _ if missing => "Your shortcut is not on yet. Choose Turn on under Shortcuts.".into(),
            _ if hold => format!("Hold {keys} while you speak."),
            _ => format!("Press {keys}, speak, then press it again."),
        });
    }

    pub fn progress(&self, message: &str) {
        self.model_status.set_label(message);
        let done = message.strip_suffix('%').and_then(|message| {
            let digits = message.rsplit(' ').next()?;
            digits.parse::<f64>().ok()
        });
        self.model_progress.set_visible(done.is_some());
        self.model_progress
            .set_fraction(done.unwrap_or_default() / 100.0);
        self.badge.set_label(if done.is_some() {
            message
        } else {
            "Getting ready"
        });
    }

    pub fn set_downloading(self: &Rc<Self>, downloading: bool) {
        self.downloading.set(downloading);
        self.model_progress.set_visible(false);
        if downloading {
            self.failure.take();
            self.clear_notice();
            self.set_tone("busy");
            self.progress("Getting ready…");
        }
        self.update_model();
        self.review();
    }

    pub fn download_failed(self: &Rc<Self>, reason: &str) {
        self.failure.replace(reason.into());
        self.update_model();
        self.model_detail
            .announce(reason, gtk::AccessibleAnnouncementPriority::Medium);
    }

    fn update_boosting_controls(&self) {
        let supported =
            setup::variant_for_path(std::path::Path::new(&self.values.borrow().model)) == "unified";
        self.boosting_detail.set_label(if supported {
            "Helps Hype Flow hear the names above. It may sometimes write one you did not say."
        } else {
            "Works only with “Most accurate”. Choose it under Speech model."
        });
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
        let values = self.values.borrow();
        let selected = self.selected_model();
        let mut model = std::path::PathBuf::from(&values.model);
        let current = setup::variant_for_path(&model);
        let active = current == selected;
        let downloading = self.downloading.get();
        self.download_button.set_sensitive(!downloading);
        self.download_button.set_visible(!downloading);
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
        self.repair_button.set_label(action);
        if let Some(row) = self.repair_button.parent() {
            row.set_visible(self.model_ready.get() || !managed);
        }
        let show_row = |shown| {
            if let Some(row) = self.download_button.parent() {
                row.set_visible(shown);
            }
        };
        if downloading {
            self.model_detail
                .set_label("Dictation is paused until this finishes. You can close this window.");
            show_row(true);
            return;
        }
        let mut size = 0;
        if !active && let Ok(spec) = setup::model_spec(&selected) {
            model = crate::config::data_dir().join("models").join(spec.name);
            size = spec.installed_bytes().div_ceil(1_000_000);
        } else if let Ok(spec) = setup::model_spec(current) {
            size = spec.installed_bytes().div_ceil(1_000_000);
        }
        let on_disk = setup::model_files(&model)
            .iter()
            .all(|name| model.join(name).is_file());
        let ready = self.model_ready.get();
        let failure = self.failure.borrow();
        let (title, detail, action) = match (active, ready, on_disk) {
            _ if !failure.is_empty() => ("Download did not finish", failure.clone(), "Try again"),
            (true, true, _) => ("", String::new(), ""),
            (true, false, true) => (
                "Needs an update",
                "Dictation works again after the update.".into(),
                "Update",
            ),
            (false, _, true) => (
                "Not in use yet",
                "Already downloaded. Dictation pauses for a moment while it changes.".into(),
                "Use this model",
            ),
            (false, true, false) => (
                "Not in use yet",
                format!(
                    "Needs a download and {size}\u{a0}MB of disk space. Dictation pauses until it is ready."
                ),
                "Download",
            ),
            (_, false, false) => (
                "Not downloaded yet",
                format!(
                    "Needed once. Takes {size}\u{a0}MB on disk. Grammar fixes download 440\u{a0}MB more; turn them off in Text cleanup."
                ),
                "Download",
            ),
        };
        self.model_status.set_label(title);
        self.model_detail.set_label(&detail);
        self.download_button.set_label(action);
        show_row(!action.is_empty());
    }

    pub fn update(self: &Rc<Self>, state: &str, message: &str, ready: bool) {
        self.phase.replace(state.into());
        self.model_ready.set(ready);
        self.update_model();
        self.voice.update(state, message, ready);
        let busy = !matches!(state, "idle" | "done" | "error");
        for (_, _, control) in &self.recent {
            control.set_sensitive(!busy);
        }
        if !busy
            && self.window.is_visible()
            && gtk::prelude::GtkWindowExt::focus(&self.window).is_none()
            && let Some(widget) = self.focused.upgrade()
        {
            widget.grab_focus();
        }
        if state == "error" {
            self.fail(message);
            self.passing.set(true);
            self.leaving.set(None);
        } else if self.passing.take() {
            self.clear_notice();
        }
        if ready && state == "done" && message.contains(" · ") {
            self.feedback(message);
        } else {
            self.rest();
        }
    }

    fn set_tone(&self, tone: &str) {
        self.status_dot.set_css_classes(&["status-dot", tone]);
    }
}

fn text_of(buffer: &gtk::TextBuffer) -> String {
    buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), true)
        .into()
}

fn show_whole_row(widget: &gtk::Widget) {
    const MARGIN: f64 = 16.0;
    let row = std::iter::successors(Some(widget.clone()), |widget| widget.parent())
        .find(|widget| widget.has_css_class("setting-row"));
    let scroll = widget
        .ancestor(gtk::Viewport::static_type())
        .and_then(|view| view.ancestor(gtk::ScrolledWindow::static_type()))
        .and_downcast::<gtk::ScrolledWindow>();
    if let (Some(row), Some(scroll)) = (row, scroll)
        && let Some(bounds) = row.compute_bounds(&scroll)
    {
        let position = scroll.vadjustment();
        let top = position.value() + f64::from(bounds.y());
        position.clamp_page(top - MARGIN, top + f64::from(bounds.height()) + MARGIN);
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
const WIDEST: f64 = 310.0;
const TEXT_ROOM: f64 = 66.0;

#[link(name = "pangocairo-1.0")]
unsafe extern "C" {
    fn pango_cairo_create_layout(
        cr: *mut gtk::cairo::ffi::cairo_t,
    ) -> *mut gtk::pango::ffi::PangoLayout;
    fn pango_cairo_show_layout(
        cr: *mut gtk::cairo::ffi::cairo_t,
        layout: *mut gtk::pango::ffi::PangoLayout,
    );
}

fn text_line(cr: &gtk::cairo::Context, text: &str, size: &str) -> gtk::pango::Layout {
    // SAFETY: cr is a live context, and the new layout is owned by the returned value.
    let layout: gtk::pango::Layout =
        unsafe { from_glib_full(pango_cairo_create_layout(cr.to_raw_none())) };
    let mut font = gtk::pango::FontDescription::new();
    font.set_family(&token("--text-font").replace('"', ""));
    font.set_size((points(size) * f64::from(gtk::pango::SCALE)) as i32);
    layout.set_font_description(Some(&font));
    layout.set_single_paragraph_mode(true);
    layout.context().set_round_glyph_positions(false);
    layout.set_ellipsize(gtk::pango::EllipsizeMode::End);
    layout.set_text(text);
    layout
}

fn show_line(cr: &gtk::cairo::Context, line: &gtk::pango::Layout, x: f64, baseline: f64) {
    let rise = f64::from(line.baseline()) / f64::from(gtk::pango::SCALE);
    cr.move_to(x, baseline - rise);
    // SAFETY: both pointers come from live objects.
    unsafe { pango_cairo_show_layout(cr.to_raw_none(), line.to_glib_none().0) };
}

fn bar_text<'a>(phase: &str, message: &'a str) -> (&'a str, &'a str) {
    match phase {
        "error" | "done" => {
            let (title, notes) = message
                .split_once(" · ")
                .or_else(|| message.split_once(". "))
                .unwrap_or((message, ""));
            let first = notes.split_once(" · ").map_or(notes, |(first, _)| first);
            (title, first)
        }
        "loading" => ("Getting ready", "This takes a few seconds"),
        _ => ("Hype Flow", "Press your shortcut to speak"),
    }
}

fn text_width(phase: &str, message: &str) -> Option<f64> {
    let surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::A8, 1, 1).ok()?;
    let cr = gtk::cairo::Context::new(&surface).ok()?;
    let (title, detail) = bar_text(phase, message);
    let [title, detail] = [
        (title, "--detail-size"),
        (&*capitalized(detail), "--small-size"),
    ]
    .map(|(text, size)| f64::from(text_line(&cr, text, size).pixel_size().0));
    Some(title.max(detail))
}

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
            text_width(phase, message)
                .map_or(WIDEST, |text| (text + TEXT_ROOM).clamp(160.0, WIDEST))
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
        style::load();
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
            if changed && phase == "error" {
                self.area
                    .announce(message, gtk::AccessibleAnnouncementPriority::High);
            }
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
        paint(cr, "--accent", 0.18 * ring);
        capsule(cr, x - 4.0, y - 4.0, w + 8.0, h + 8.0);
        let _ = cr.fill();
        let (mx, my) = (x + w / 2.0, y + h / 2.0);
        let (dx, dy) = (angle.cos() * w / 2.0, angle.sin() * h / 2.0);
        let gradient = gtk::cairo::LinearGradient::new(mx + dx, my + dy, mx - dx, my - dy);
        for (offset, name) in [(0.0, "--text"), (0.35, "--accent"), (1.0, "--pill")] {
            let [red, green, blue] = channels(color(name));
            gradient.add_color_stop_rgba(offset, red, green, blue, ring);
        }
        let _ = cr.set_source(&gradient);
        capsule(cr, x - 2.0, y - 2.0, w + 4.0, h + 4.0);
        let _ = cr.fill();
    }
    capsule(cr, x, y, w, h);
    paint(cr, "--bar", 1.0);
    let _ = cr.fill_preserve();
    let _ = cr.save();
    cr.clip();
    let cx = (x + 24.0).round();
    let cy = height / 2.0;
    cr.set_line_width(2.0);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    if quick {
        paint(cr, "--text", 1.0);
        cr.set_dash(&[TICK_LENGTH * state.tick, TICK_LENGTH], 0.0);
        cr.move_to(cx - 6.0, cy + 0.5);
        cr.line_to(cx - 2.0, cy + 4.5);
        cr.line_to(cx + 6.5, cy - 4.5);
        let _ = cr.stroke();
    } else {
        let tone = match state.phase.as_str() {
            "error" => "--error",
            "recording" => "--accent",
            _ => "--text",
        };
        paint(cr, tone, 1.0);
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
    paint(cr, "--text", reveal);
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
        let (title, detail) = bar_text(&state.phase, &state.message);
        let width = ((state.target - TEXT_ROOM + 1.0) * f64::from(gtk::pango::SCALE)) as i32;
        let title = text_line(cr, title, "--detail-size");
        title.set_width(width);
        let baseline = if detail.is_empty() { 4.5 } else { -3.5 };
        show_line(cr, &title, cx + 22.0, cy + baseline);
        if !detail.is_empty() {
            let detail = text_line(cr, &capitalized(detail), "--small-size");
            detail.set_width(width);
            paint(cr, "--muted", reveal);
            show_line(cr, &detail, cx + 22.0, cy + 13.0);
        }
    }
    let _ = cr.restore();
    capsule(cr, x + 0.5, y + 0.5, w - 1.0, h - 1.0);
    let outline = if state.phase == "error" {
        "--error-outline"
    } else {
        "--outline"
    };
    paint(cr, outline, 1.0);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
    if presence < 1.0 {
        let _ = cr.pop_group_to_source();
        let _ = cr.paint_with_alpha(presence);
    }
}

fn channels(color: gdk::RGBA) -> [f64; 3] {
    [color.red(), color.green(), color.blue()].map(f64::from)
}

fn paint(cr: &gtk::cairo::Context, name: &str, strength: f64) {
    let color = color(name);
    let [red, green, blue] = channels(color);
    cr.set_source_rgba(red, green, blue, f64::from(color.alpha()) * strength);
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
        for (heard, wanted) in [("", "x"), ("x", " "), ("Kaikad", "KiCad")] {
            assert!(add_correction(&second, heard, wanted).is_err(), "{heard}");
        }
        let many: Vec<_> = (0..100).map(|index| format!("w{index} => W")).collect();
        for (rules, heard, answer) in [
            ("", "!!!".into(), "needs a letter"),
            ("", "a => b".into(), "no “=>”"),
            ("", "x".repeat(161), "at most 160 letters"),
            (&many.join("\n"), "new".into(), "Remove one first"),
        ] {
            let error = add_correction(rules, &heard, "c").unwrap_err().to_string();
            assert!(error.contains(answer), "{error}");
        }
        assert_eq!(
            add_correction(&second, "Kaikad", "KiCad")
                .unwrap_err()
                .to_string(),
            "“Kaikad” is already in the list below."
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
        assert_eq!(shortcut_label("Alt+BackSpace"), "Alt + Backspace");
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

    #[test]
    fn every_message_fits_the_bar() {
        load_fonts();
        let sources = [
            include_str!("app.rs"),
            include_str!("output.rs"),
            include_str!("recovery.rs"),
        ];
        let messages: Vec<_> = sources
            .iter()
            .flat_map(|source| source.split('"'))
            .filter(|text| text.contains(" · ") && !text.contains(['{', '\n']))
            .chain(["Pasted · Recording stopped early, check the end"])
            .collect();
        assert!(messages.len() > 10);
        for message in messages {
            let width = text_width("error", message).unwrap();
            assert!(width + TEXT_ROOM <= WIDEST, "{message}: {width}");
        }
        for (message, note) in [
            (
                "Not pasted · copy it in Hype Flow under General · Recording stopped early, check the end",
                "copy it in Hype Flow under General",
            ),
            (
                "Pasted · replaced what you had copied · Learned Kubernetes",
                "replaced what you had copied",
            ),
        ] {
            assert_eq!(bar_text("done", message).1, note);
        }
        let cut_off = "A recording was cut off. You can try it again.";
        assert_eq!(
            bar_text("error", cut_off),
            ("A recording was cut off", "You can try it again.")
        );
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
        load_fonts();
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
            assert_eq!(pill.width, pill.target);
            assert!(text > 100, "{phase} shows its message once settled");
        }
    }

    #[test]
    fn overlay_frames_fit_the_surface() {
        load_fonts();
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
                (
                    "pci",
                    "Tiger Lake-LP Smart Sound Technology Audio Controller Digital Mic"
                ),
                ("unplugged", "Not connected"),
            ]
            .map(|(id, label)| (id.to_string(), label.to_string()))
        );
    }
}
