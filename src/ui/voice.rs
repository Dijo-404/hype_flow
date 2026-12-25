use super::{action_button, caption, label, panel_body, relabel, row};
use crate::{
    cleanup::key,
    config::Config,
    learned::{Learned, everyday},
    vocabulary::terms,
};
use gtk::{glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

const READINGS: usize = 3;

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
    waiting: Cell<bool>,
    recording: Cell<bool>,
    idle_row: gtk::Box,
    idle_note: gtk::Label,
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
        let start = action_button();
        start.set_label("Start");
        let idle_note = label(
            "Optional. Say each of your words on its own three times. When it hears something else, you choose what to write.",
            "muted",
        );
        let idle_row = row(
            group,
            &caption(&label("Teach it how you say your words", ""), &idle_note),
            &start,
        );
        let panel = panel_body(group);
        let (title, progress) = (label("", ""), label("", "muted"));
        let note = label("", "muted");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let button = |text: &str| {
            let button = gtk::Button::with_label(text);
            buttons.append(&button);
            button
        };
        let (main, skip) = (button("Say it"), button("Skip"));
        let (redo, cancel) = (button("Start this word again"), button("Cancel"));
        panel.append(&caption(&title, &progress));
        progress.set_visible(true);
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
            waiting: Cell::new(false),
            recording: Cell::new(false),
            idle_row,
            idle_note,
            panel,
            title,
            progress,
            note,
            main,
            skip,
            redo,
        });
        for (button, click) in [
            (&start, Self::start as fn(&Self)),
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
        voice.render();
        voice
    }

    pub(super) fn saved(&self, values: &Config) {
        let old = self.values.replace(values.clone());
        if old.prompt != values.prompt {
            self.at.set(0);
            self.cancel();
        }
    }

    fn start(&self) {
        let words = {
            let values = self.values.borrow();
            let mut words = terms(&values.prompt).unwrap_or_default();
            words.retain(|word| !key(word).is_empty());
            let missing = if self.learned.damaged() {
                "Saved words could not be read. Choose “Forget all” below to start again."
            } else if !values.auto_correct {
                "Turn on “Use my words and corrections” in Advanced first."
            } else if words.is_empty() {
                "Add a name under Your words and save your changes first."
            } else {
                ""
            };
            if !missing.is_empty() {
                self.idle_note.set_label(missing);
                return;
            }
            words
        };
        if self.at.get() >= words.len() {
            self.at.set(0);
        }
        *self.words.borrow_mut() = words;
        self.note.set_label("");
        self.redo();
    }

    fn word(&self) -> String {
        let words = self.words.borrow();
        words.get(self.at.get()).cloned().unwrap_or_default()
    }

    fn confirm(&self) {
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
            self.note
                .set_label(&format!("Could not save it: {error:#}"));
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
            self.note.set_label(note);
            self.redo();
        } else {
            self.words.borrow_mut().clear();
            self.idle_note
                .set_label(format!("{note} Done. You can do it again at any time.").trim());
            self.render();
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
        self.words.borrow_mut().clear();
        self.render();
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
            self.note.set_label("No speech heard. Say it again.");
        } else {
            self.note.set_label(&format!("Heard: {text}"));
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

    pub fn update(&self, state: &str, message: &str) {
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
            self.note
                .set_label(&super::sentences(&format!("{message} · Say it again")));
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
        let word = self.word();
        let offers = self.offers.borrow();
        let main = if let Some(heard) = offers.first() {
            self.title
                .set_label(&format!("When you say only “{heard}”, write “{word}”?"));
            self.progress
                .set_label("Choose No if you also say this and mean it.");
            "Yes"
        } else {
            self.title.set_label(&format!("Say only “{word}”"));
            self.progress.set_label(&format!(
                "Word {} of {}. Reading {} of {READINGS}.",
                self.at.get() + 1,
                words.len(),
                (self.readings.borrow().len() + 1).min(READINGS)
            ));
            match (self.recording.get(), self.waiting.get()) {
                (true, _) => "Stop",
                (_, true) => "Wait…",
                _ => "Say it",
            }
        };
        let title = self.title.label();
        relabel(&self.main, &title, main);
        self.main
            .set_sensitive(self.recording.get() || self.idle() && !self.waiting.get());
        let skip = if offers.is_empty() { "Skip" } else { "No" };
        relabel(&self.skip, &title, skip);
        self.note.set_visible(!self.note.text().is_empty());
    }
}
