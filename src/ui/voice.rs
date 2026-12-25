use super::{action_button, caption, label, panel_body, row, tell};
use crate::{
    cleanup::key,
    config::Config,
    learned::{Learned, everyday},
    vocabulary::terms,
};
use gtk::{gdk, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

const READINGS: usize = 3;
const PURPOSE: &str =
    "Optional. For a dictation of just one word. Names inside a sentence are fixed above.";

pub struct Voice {
    learned: Arc<Learned>,
    values: RefCell<Config>,
    action: Rc<dyn Fn(&str)>,
    changed: Rc<dyn Fn()>,
    words: RefCell<Vec<String>>,
    at: Cell<usize>,
    readings: RefCell<Vec<String>>,
    offers: RefCell<Vec<String>>,
    phase: RefCell<String>,
    outcome: RefCell<String>,
    purpose: gtk::Label,
    ready: Cell<bool>,
    unsaved: Cell<bool>,
    waiting: Cell<bool>,
    recording: Cell<bool>,
    idle_row: gtk::Box,
    start: gtk::Button,
    panel: gtk::Box,
    title: gtk::Label,
    progress: gtk::Label,
    note: gtk::Label,
    main: gtk::Button,
    skip: gtk::Button,
    redo: gtk::Button,
}

impl Voice {
    pub(super) fn new(
        group: &gtk::Box,
        values: &Config,
        learned: Arc<Learned>,
        action: Rc<dyn Fn(&str)>,
        changed: Rc<dyn Fn()>,
    ) -> Rc<Self> {
        let start = action_button("Start");
        let purpose = label("", "muted");
        let title = label("When you dictate only a name", "");
        let idle_row = row(group, &title, &purpose, &start);
        let panel = panel_body(group);
        let (title, progress) = (label("", ""), label("", "muted"));
        let note = label("", "muted");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let [cancel, redo, skip, main] = ["Cancel", "Start over", "Skip", "Record"].map(|text| {
            let button = action_button(text);
            buttons.append(&button);
            button
        });
        redo.set_tooltip_text(Some("Start this word again"));
        cancel.add_css_class("quiet");
        redo.add_css_class("quiet");
        redo.set_hexpand(true);
        redo.set_halign(gtk::Align::Start);
        panel.append(&caption(&title, &progress));
        panel.append(&note);
        panel.append(&buttons);
        let voice = Rc::new(Self {
            learned,
            values: RefCell::new(values.clone()),
            action,
            changed,
            words: RefCell::default(),
            at: Cell::new(0),
            readings: RefCell::default(),
            offers: RefCell::default(),
            phase: RefCell::new("idle".into()),
            outcome: RefCell::default(),
            purpose,
            ready: Cell::new(false),
            unsaved: Cell::new(false),
            waiting: Cell::new(false),
            recording: Cell::new(false),
            idle_row,
            start,
            panel,
            title,
            progress,
            note,
            main,
            skip,
            redo,
        });
        for (button, click) in [
            (&voice.start, Self::start as fn(&Self)),
            (&voice.main, Self::confirm),
            (&voice.skip, Self::skip),
            (&voice.redo, Self::redo),
            (&cancel, Self::cancel),
        ] {
            let weak = Rc::downgrade(&voice);
            button.connect_clicked(move |_| {
                if let Some(voice) = weak.upgrade() {
                    click(&voice);
                }
            });
        }
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&voice);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape
                && let Some(voice) = weak.upgrade()
            {
                voice.cancel();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        voice.panel.add_controller(keys);
        voice.render();
        voice
    }

    pub(super) fn saved(&self, values: &Config) {
        let old = self.values.replace(values.clone());
        if old.prompt != values.prompt {
            self.at.set(0);
            self.cancel();
        }
        self.render();
    }

    pub(super) fn set_unsaved(&self, unsaved: bool) {
        if self.unsaved.replace(unsaved) != unsaved {
            self.render();
        }
    }

    pub(super) fn running(&self) -> bool {
        !self.words.borrow().is_empty()
    }

    fn wanted(&self) -> Vec<String> {
        let mut words = terms(&self.values.borrow().prompt).unwrap_or_default();
        words.retain(|word| !key(word).is_empty());
        words
    }

    fn missing(&self) -> &'static str {
        if self.learned.damaged() {
            "Your learned words could not be read. Choose “Forget all…” above to start again."
        } else if !self.values.borrow().auto_correct {
            "Turn on “Use my words and corrections” above first."
        } else if self.unsaved.get() {
            "Save your changes first."
        } else if self.wanted().is_empty() {
            "Add a name under Your words first."
        } else if !self.ready.get() {
            "Download the speech model first."
        } else {
            ""
        }
    }

    fn start(&self) {
        let words = self.wanted();
        if self.at.get() >= words.len() {
            self.at.set(0);
        }
        *self.words.borrow_mut() = words;
        tell(&self.note, Ok(""));
        self.redo();
    }

    fn word(&self) -> String {
        let words = self.words.borrow();
        words.get(self.at.get()).cloned().unwrap_or_default()
    }

    fn confirm(&self) {
        if self.waiting.get() && !self.recording.get() {
            return;
        }
        let offer = self.offers.borrow().first().cloned();
        let Some(heard) = offer else {
            self.waiting.set(true);
            self.recording.set(true);
            (self.action)("voice");
            return;
        };
        let taught = self
            .learned
            .teach_alone(&self.word(), &heard, &self.values.borrow());
        (self.changed)();
        if let Err(error) = taught {
            tell(&self.note, Err(&format!("Could not save it: {error:#}")));
            return;
        }
        self.answered();
    }

    fn skip(&self) {
        if self.offers.borrow().is_empty() {
            self.stop();
            self.next("");
        } else {
            self.answered();
        }
    }

    fn answered(&self) {
        self.offers.borrow_mut().remove(0);
        if self.offers.borrow().is_empty() {
            self.next("");
        } else {
            self.ask();
        }
    }

    fn redo(&self) {
        self.stop();
        self.readings.borrow_mut().clear();
        self.offers.borrow_mut().clear();
        self.ask();
    }

    fn ask(&self) {
        self.render();
        let offers = self.offers.borrow();
        let doubtful = offers.first().is_some_and(|heard| everyday(heard));
        let (chosen, other) = if doubtful {
            (&self.skip, &self.main)
        } else {
            (&self.main, &self.skip)
        };
        other.remove_css_class("primary");
        chosen.add_css_class("primary");
        chosen.grab_focus();
    }

    fn next(&self, note: &str) {
        self.at.set(self.at.get() + 1);
        if self.at.get() < self.words.borrow().len() {
            tell(&self.note, Ok(note));
            self.redo();
        } else {
            self.close(format!("{note} Done. You can do it again at any time.").trim());
        }
    }

    fn stop(&self) {
        self.recording.set(false);
        if self.waiting.take() {
            (self.action)("voice-cancel");
        }
    }

    pub(super) fn cancel(&self) {
        self.stop();
        self.close("");
    }

    fn close(&self, outcome: &str) {
        let focused = self.panel.focus_child().is_some();
        self.words.borrow_mut().clear();
        self.outcome.replace(outcome.into());
        self.render();
        if focused {
            self.start.grab_focus();
        }
    }

    pub(super) fn hidden(self: &Rc<Self>) {
        if self.waiting.get() {
            let voice = self.clone();
            glib::idle_add_local_once(move || voice.cancel());
        }
    }

    pub fn heard(&self, text: &str) {
        if !self.waiting.take() {
            return;
        }
        self.recording.set(false);
        if *self.phase.borrow() == "transcribing" {
            self.phase.replace("idle".into());
        }
        if text.is_empty() {
            tell(&self.note, Ok("No speech heard. Say it again."));
        } else {
            tell(&self.note, Ok(&format!("Heard: {text}")));
            self.readings.borrow_mut().push(text.into());
        }
        if self.readings.borrow().len() == READINGS {
            let word = self.word();
            let forms =
                self.learned
                    .misheard(&word, &self.readings.borrow(), &self.values.borrow());
            *self.offers.borrow_mut() = forms.unwrap_or_default();
            if self.offers.borrow().is_empty() {
                self.next(&format!("Nothing to change for “{word}”."));
                return;
            }
        }
        self.ask();
    }

    pub fn update(&self, state: &str, message: &str, ready: bool) {
        self.ready.set(ready);
        self.phase.replace(state.into());
        if !matches!(state, "starting" | "recording") {
            self.recording.set(false);
        }
        if self.idle() {
            self.ended(message);
        } else {
            self.render();
        }
    }

    pub fn ended(&self, message: &str) {
        if self.waiting.take() {
            self.recording.set(false);
            let message = super::sentences(&format!("{message} · Say it again"));
            tell(&self.note, Err(&message));
        }
        self.render();
    }

    fn idle(&self) -> bool {
        matches!(&**self.phase.borrow(), "idle" | "done" | "error")
    }

    fn render(&self) {
        let words = self.words.borrow();
        self.idle_row.set_visible(words.is_empty());
        self.panel.set_visible(!words.is_empty());
        if words.is_empty() {
            let missing = self.missing();
            let outcome = self.outcome.borrow();
            self.start.set_sensitive(missing.is_empty());
            self.purpose.set_label(match (missing, outcome.as_str()) {
                ("", "") => PURPOSE,
                ("", outcome) => outcome,
                (missing, _) => missing,
            });
            return;
        }
        let word = self.word();
        let offers = self.offers.borrow();
        self.main.remove_css_class("live");
        self.main
            .set_sensitive(self.recording.get() || self.waiting.get() || self.idle());
        if let Some(heard) = offers.first() {
            self.title
                .set_label(&format!("When you say only “{heard}”, write “{word}”?"));
            self.progress
                .set_label("Choose No if you also say this and mean it.");
            self.main.set_label("Yes");
            self.skip.set_label("No");
        } else {
            self.title.set_label(&if self.recording.get() {
                format!("Now say only “{word}”")
            } else {
                format!("Press Record and say only “{word}”")
            });
            self.progress.set_label(&format!(
                "Word {} of {}, recording {} of {READINGS}",
                self.at.get() + 1,
                words.len(),
                (self.readings.borrow().len() + 1).min(READINGS)
            ));
            self.main
                .set_label(match (self.recording.get(), self.waiting.get()) {
                    (true, _) => {
                        self.main.add_css_class("live");
                        "Stop"
                    }
                    (_, true) => "Wait…",
                    _ => "Record",
                });
            self.skip.set_label("Skip");
        }
        if self.note.label().is_empty() {
            self.note.set_label("Heard: nothing yet");
        }
        self.note.set_visible(true);
    }
}
