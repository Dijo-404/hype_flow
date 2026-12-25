use crate::{
    audio::{self, MIN_RECORDING_BYTES, Recorder},
    backend::Engine,
    cleanup,
    config::{self, Config},
    controller::{DOUBLE_PRESS, Session, Transcript},
    feedback::{self, MediaPause},
    hook,
    learned::Learned,
    output, recovery, setup, shortcuts,
    ui::{self, Home, Overlay, SETUP_MESSAGE, quick_done},
};
use anyhow::{Context, Result};
use gtk::{gio, glib, prelude::*};
use std::{
    cell::RefCell,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const SHORT_RECORDING: &str = "Recording too short · speak a little longer";
const MICROPHONE_FAILED: &str = "Could not use the microphone · choose another one under General";
const CUT_SHORT: &str = "Recording stopped early";
const CUT_SHORT_EMPTY: &str = "Recording stopped early · check your microphone";
const SILENT: &str = "Microphone is silent · unmute it or change it under General";
const EARLIER_UNPASTED: &str = "Earlier text not pasted · copy it in Hype Flow under General";

fn validate_recording_length(bytes: usize) -> Result<()> {
    anyhow::ensure!(bytes >= MIN_RECORDING_BYTES, "{SHORT_RECORDING}");
    Ok(())
}

enum Event {
    Warmed(u64, Result<()>),
    Started(
        u64,
        Result<(Recorder, Option<serde_json::Value>, Option<PathBuf>)>,
    ),
    Frame(u64, f64, f64),
    CaptureEnded(u64),
    CaptureStopped(u64),
    Transcribed(u64, Result<Transcript>),
    Delivered(Result<String>),
    PastedLast(Result<String>),
    Learned(u64, Vec<String>),
    Downloaded(String, Result<(String, String)>),
    Saved(Box<Config>, Result<()>),
    Recovered(Result<usize>),
    Copied(&'static str),
    GrammarReady,
    Notice(Result<String>),
    Progress(String),
    Quit,
}

fn discard_pending_capture(event: Event) {
    if let Event::Started(_, Ok((recorder, _, spool))) = event {
        drop(recorder);
        recovery::discard(spool.as_deref());
    }
}

struct AppState {
    weak: Weak<RefCell<Self>>,
    application: gtk::Application,
    _hold: gio::ApplicationHoldGuard,
    values: Config,
    runtime: PathBuf,
    session: Session,
    engine: Arc<Engine>,
    learned: Arc<Learned>,
    recorder: Option<Recorder>,
    recording_spool: Option<PathBuf>,
    workers: Vec<thread::JoinHandle<()>>,
    stop_pending: Option<Option<&'static str>>,
    pressed: Instant,
    held: bool,
    paused: Arc<AtomicBool>,
    unpasted: bool,
    missed: Option<String>,
    target: Option<serde_json::Value>,
    media: MediaPause,
    home: Option<Rc<Home>>,
    overlay: Overlay,
    status: gio::SimpleAction,
    tx: async_channel::Sender<Event>,
    rx: async_channel::Receiver<Event>,
    notch: Option<gio::DBusActionGroup>,
    notch_watch: Option<gio::WatcherId>,
    last: (&'static str, String, bool, f64, f64),
    unloading: Option<glib::SourceId>,
    settling: Option<glib::SourceId>,
    downloading: bool,
    recovering: bool,
    signals: Option<signal_hook::iterator::Handle>,
}

fn write_private(path: &std::path::Path, text: &str) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(text.as_bytes())?;
    Ok(())
}

fn setup_advice(error: &anyhow::Error) -> String {
    let cause = format!("{}.", error.root_cause());
    let offline = error.chain().any(|cause| {
        let inner = cause
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref);
        cause.is::<reqwest::Error>() || inner.is_some_and(|inner| inner.is::<reqwest::Error>())
    });
    if cause.contains("free disk space") {
        cause
    } else if offline {
        "Check your internet connection and try again.".into()
    } else {
        "Close any other Hype Flow setup and try again. If that does not help, install Hype Flow again.".into()
    }
}

fn worker_changed(old: &Config, new: &Config) -> bool {
    old.model != new.model
        || old.server != new.server
        || old.language != new.language
        || old.threads != new.threads
        || old.blank_penalty != new.blank_penalty
        || old.max_active_paths != new.max_active_paths
        || old.vad_threshold != new.vad_threshold
        || old.vad_min_silence != new.vad_min_silence
        || old.max_piece_seconds != new.max_piece_seconds
        || old.vocabulary_boosting != new.vocabulary_boosting
        || new.vocabulary_boosting
            && (old.prompt != new.prompt || old.boost_score != new.boost_score)
        || old.cut_silence != new.cut_silence
        || old.noise_suppression != new.noise_suppression
        || old.normalize_gain != new.normalize_gain
        || old.feature_dim != new.feature_dim
        || old.provider != new.provider
        || old.soft_speech_retry != new.soft_speech_retry
        || old.fix_grammar != new.fix_grammar
}

fn clean(
    heard: &crate::backend::Transcription,
    values: &Config,
    learned: &Learned,
) -> Result<String> {
    if let Some(word) = learned.whole(&heard.text, values)? {
        return Ok(word);
    }
    let mut rules = learned.rules(values)?;
    rules.extend(learned.kept());
    cleanup::process_with_confidence(&heard.text, values, &heard.words, &rules)
}

fn saves_audio(values: &Config, lesson: bool) -> bool {
    !lesson && (values.recover_recordings || values.history_enabled)
}

fn finish_recognition(
    transcript: crate::backend::Transcription,
    values: &Config,
    learned: &Learned,
    engine: &Engine,
    lesson: bool,
    cancelled: impl Fn() -> bool,
) -> Result<(String, String, Option<String>)> {
    anyhow::ensure!(!cancelled(), "Speech inference cancelled");
    if lesson || transcript.text.is_empty() {
        return Ok((transcript.text, String::new(), None));
    }
    let cleaned = clean(&transcript, values, learned)?;
    let cleaned = engine.fix_grammar(cleaned, values, &cancelled);
    let (text, note) = hook::run_hook(&cleaned, cancelled);
    Ok((transcript.text, text, note))
}

impl AppState {
    fn show(&mut self) {
        if self.home.is_none() {
            let application = self.application.downgrade();
            let actions: Rc<dyn Fn(&str)> = Rc::new(move |name| {
                if let Some(application) = application.upgrade() {
                    application.activate_action(name, None);
                }
            });
            let weak = self.weak.clone();
            let save: Rc<dyn Fn(Config) -> bool> = Rc::new(move |values| {
                weak.upgrade()
                    .is_some_and(|app| app.borrow_mut().save(values))
            });
            let home = Home::new(
                &self.application,
                &self.values,
                self.learned.clone(),
                actions,
                save,
            );
            home.update(self.last.0, &self.last.1, setup::assets_ready(&self.values));
            if self.downloading {
                home.set_downloading(true);
            }
            self.home = Some(home);
        }
        self.refresh_recent();
        if let Some(home) = &self.home {
            if !setup::assets_ready(&self.values) {
                home.open("model");
            } else if self.last.0 == "error"
                && let Some(page) = ui::page_named_in(&self.last.1)
            {
                home.open(page);
            }
            home.window.present();
        }
        if self.last.0 == "error" {
            let last = self.last.clone();
            self.publish(last.0, &last.1, false, last.3, last.4);
        }
    }

    fn refresh_recent(&self) {
        let Some(home) = &self.home else {
            return;
        };
        let read = |name| fs::read_to_string(self.runtime.join(name)).unwrap_or_default();
        let (cleaned, raw) = (read("last-transcript.txt"), read("last-raw-transcript.txt"));
        let (failed, history) = (recovery::exists("failed"), recovery::exists("history"));
        let rows: Vec<_> = [
            ("copy-last", !cleaned.is_empty()),
            ("copy-raw", !raw.is_empty() && raw != cleaned),
            ("retry-last", failed),
            ("retry-history", history),
            (
                "clear-recordings",
                failed || history || recovery::exists("spool"),
            ),
        ]
        .into_iter()
        .filter_map(|(name, shown)| shown.then_some(name))
        .collect();
        home.set_recent(&rows);
    }

    fn fail(&mut self, summary: &str, error: &anyhow::Error) {
        eprintln!("{summary}: {error:#}");
        self.report("error", summary);
    }

    fn report(&mut self, phase: &'static str, message: &str) {
        if self.session.occupied() && (phase == "error" || message.contains(CUT_SHORT)) {
            self.missed = Some(message.into());
        }
        if self.session.capturing() {
            return;
        }
        if self.session.unfinished() {
            self.publish("transcribing", "Transcribing", true, 0.0, 0.0);
            return;
        }
        match self.missed.take() {
            Some(missed) if phase != "error" => self.publish("error", &missed, true, 0.0, 0.0),
            _ => self.publish(phase, message, phase != "idle", 0.0, 0.0),
        }
    }

    fn settings_error(&self, error: &anyhow::Error) {
        eprintln!("{error:#}");
        if let Some(home) = &self.home {
            home.fail(&error.to_string());
        }
    }

    fn publish(
        &mut self,
        phase: &'static str,
        message: &str,
        visible: bool,
        volume: f64,
        duration: f64,
    ) {
        self.session.phase = phase;
        let changed = self.last.0 != phase || self.last.1 != message;
        self.last = (phase, message.to_string(), visible, volume, duration);
        self.status
            .set_state(&(phase, message, volume, duration, visible).to_variant());
        let notch = self
            .notch
            .as_ref()
            .is_some_and(|group| group.has_action("dictation"));
        self.overlay
            .update(phase, message, visible && !notch, volume, duration);
        if changed && let Some(home) = &self.home {
            home.update(phase, message, setup::assets_ready(&self.values));
        }
        if matches!(phase, "idle" | "done" | "error")
            && self
                .home
                .as_ref()
                .is_some_and(|home| home.window.is_visible())
        {
            self.refresh_recent();
        }
        if !matches!(phase, "idle" | "done" | "error") {
            if let Some(timer) = self.unloading.take() {
                timer.remove();
            }
        } else if self.unloading.is_none()
            && self.values.unload_minutes > 0
            && self.session.ready
            && !self.session.unloaded
        {
            let weak = self.weak.clone();
            self.unloading = Some(glib::timeout_add_local_once(
                if self.values.unload_minutes == config::UNLOAD_AFTER_EACH {
                    Duration::ZERO
                } else {
                    Duration::from_secs(u64::from(self.values.unload_minutes) * 60)
                },
                move || {
                    if let Some(app) = weak.upgrade() {
                        let mut app = app.borrow_mut();
                        app.unloading.take();
                        if !app.session.occupied() {
                            let reap = app.engine.stop_in_background();
                            app.workers.push(reap);
                            app.session.unloaded = true;
                        }
                    }
                },
            ));
        }
        if phase == "done" {
            if let Some(timer) = self.settling.take() {
                timer.remove();
            }
            let weak = self.weak.clone();
            let generation = self.session.generation;
            self.settling = Some(glib::timeout_add_local_once(
                Duration::from_millis(if quick_done(message) && !notch {
                    800
                } else if message.contains(" · ") {
                    6000
                } else {
                    1800
                }),
                move || {
                    if let Some(app) = weak.upgrade() {
                        let mut app = app.borrow_mut();
                        app.settling.take();
                        if app.session.current(generation) && app.session.phase == "done" {
                            app.publish("idle", "Ready", false, 0.0, 0.0);
                        }
                    }
                },
            ));
        }
    }

    fn warm(&mut self) {
        self.engine.prepare();
        self.session.unloaded = false;
        self.session.busy = true;
        self.publish("loading", "Loading speech model", false, 0.0, 0.0);
        let tx = self.tx.clone();
        let engine = self.engine.clone();
        let generation = self.session.generation;
        self.workers.push(thread::spawn(move || {
            let result = engine.ensure();
            let _ = tx.send_blocking(Event::Warmed(generation, result));
        }));
    }

    fn command(&mut self, name: &str) {
        self.workers.retain(|worker| !worker.is_finished());
        match name {
            "show" => self.show(),
            "quit" => self.application.quit(),
            "copy-last" | "copy-raw" => {
                let (name, file) = if name == "copy-raw" {
                    ("copy-raw", "last-raw-transcript.txt")
                } else {
                    ("copy-last", "last-transcript.txt")
                };
                let path = self.runtime.join(file);
                let tx = self.tx.clone();
                let learned = self.learned.clone();
                thread::spawn(move || {
                    let copied = fs::read_to_string(path)
                        .context("Nothing to copy yet")
                        .and_then(|text| {
                            anyhow::ensure!(
                                !text.is_empty(),
                                "Every word was removed. Copy it as first heard instead."
                            );
                            learned.ignore(&text);
                            output::copy_text(&text, false).context("Could not copy the text")
                        });
                    let _ = tx.send_blocking(match copied {
                        Ok(()) => Event::Copied(name),
                        Err(error) => Event::Notice(Err(error)),
                    });
                });
            }
            "paste-last" => {
                let path = self.runtime.join("last-transcript.txt");
                let text = fs::read_to_string(path).unwrap_or_default();
                if text.is_empty() {
                    if !self.session.occupied() {
                        self.report("error", "Nothing to paste yet");
                    }
                    return;
                }
                let tx = self.tx.clone();
                let values = self.values.clone();
                let pressed = Instant::now();
                self.workers.push(thread::spawn(move || {
                    let result = output::deliver_guarded_until(
                        &text,
                        output::focused_window().as_ref(),
                        true,
                        values.trailing_space,
                        false,
                        values.modifier_release_guard,
                        pressed,
                        &mut None,
                        || false,
                        || tx.is_closed(),
                    );
                    let _ = tx.send_blocking(Event::PastedLast(result));
                }));
            }
            "retry-last" => self.retry("failed"),
            "retry-history" => self.retry("history"),
            "clear-recordings" => {
                if !self.recovering && !self.session.occupied() {
                    let cleared = recovery::clear().context("Could not delete the recordings");
                    self.refresh_recent();
                    self.handle(Event::Notice(
                        cleared.map(|()| "Saved recordings deleted.".into()),
                    ));
                }
            }
            "press" => {
                if self.downloading || !setup::assets_ready(&self.values) {
                    self.show();
                    return;
                }
                self.pressed = Instant::now();
                if self.session.capturing() {
                    self.held |= self.stop_pending.take_if(|cut| cut.is_none()).is_some();
                } else if self.session.ready {
                    self.held = self.start(false);
                } else if !self.session.occupied() {
                    self.warm();
                }
            }
            "release" => {
                self.pressed = Instant::now();
                self.held = false;
                if self.session.capturing() {
                    self.stop(None);
                } else {
                    self.paused.store(false, Ordering::Release);
                }
            }
            "download" => self.download(),
            "shortcuts" => {
                let tx = self.tx.clone();
                thread::spawn(move || {
                    let _ = tx.send_blocking(Event::Notice(shortcuts::install()));
                });
            }
            "cancel" => {
                self.pressed = Instant::now();
                self.cancel();
            }
            "toggle" => {
                if !self.session.capturing()
                    && (self.downloading || !setup::assets_ready(&self.values))
                {
                    self.show();
                    return;
                }
                let since = self.pressed.elapsed();
                self.pressed = Instant::now();
                if self.session.capturing() {
                    if since < DOUBLE_PRESS
                        || self.stop_pending.take_if(|cut| cut.is_none()).is_none()
                    {
                        self.stop(None);
                    }
                } else if self.session.busy || self.session.accidental(since) {
                    if self.session.phase != "idle" {
                        let last = self.last.clone();
                        self.publish(last.0, &last.1, true, last.3, last.4);
                    }
                } else if !self.session.ready {
                    self.warm();
                } else {
                    self.start(false);
                }
            }
            "voice" => {
                let ready = !self.downloading && setup::assets_ready(&self.values);
                if self.session.capturing() && self.session.newest_is_lesson() {
                    self.stop(None);
                } else if ready && !self.session.occupied() && !self.session.ready {
                    self.warm();
                } else if !(ready && self.start(true))
                    && let Some(home) = &self.home
                {
                    home.voice.ended("Hype Flow is busy · Wait a moment");
                }
            }
            "voice-cancel" if self.session.newest_is_lesson() => self.cancel(),
            _ => {}
        }
    }

    fn start(&mut self, lesson: bool) -> bool {
        if self.recovering {
            if let Some(home) = &self.home {
                home.fail("Still saving an interrupted recording. Try again in a moment.");
            }
            return false;
        }
        let fresh = !self.session.unfinished();
        let started = if lesson {
            self.session.start_lesson()
        } else {
            self.session.start()
        };
        let Some(generation) = started else {
            return false;
        };
        if fresh {
            self.unpasted = false;
            self.missed = None;
        }
        self.held = false;
        self.paused.store(true, Ordering::Release);
        self.stop_pending = None;
        self.engine.prepare();
        if self.values.pause_media {
            self.media.pause();
        }
        self.session.unloaded = false;
        let tx = self.tx.clone();
        let pressed = self.pressed;
        let target = self.values.input_target.clone();
        let hold = self.values.keep_mic_ready;
        let engine = self.engine.clone();
        let maximum_seconds = self.values.max_piece_seconds as usize;
        let recover_audio = saves_audio(&self.values, lesson);
        let values = self.values.clone();
        let learned = self.learned.clone();
        self.workers.push(thread::spawn(move || {
            let ahead = (values.clone(), learned.clone());
            let frames = tx.clone();
            let ends = tx.clone();
            let spool = if recover_audio {
                recovery::begin().context(recovery::SPOOL_FAILED).map(Some)
            } else {
                Ok(None)
            };
            let result = spool.and_then(|spool| {
                let result = Recorder::start_eager(
                    &target,
                    hold,
                    move |level, duration| {
                        let _ = frames.try_send(Event::Frame(generation, level, duration));
                    },
                    move || {
                        let _ = ends.send_blocking(Event::CaptureEnded(generation));
                    },
                    engine,
                    maximum_seconds,
                    spool.as_deref(),
                    move |heard| {
                        let (values, learned) = &ahead;
                        let cleaned = values.fix_grammar.then(|| clean(heard, values, learned));
                        cleaned?.ok()
                    },
                )
                .map(|recorder| {
                    let target = output::window_at(pressed);
                    (recorder, target, spool.clone())
                });
                if result.is_err() {
                    recovery::discard(spool.as_deref());
                }
                result
            });
            if let Err(error) = tx.send_blocking(Event::Started(generation, result)) {
                discard_pending_capture(error.into_inner());
            }
            let _ = learned
                .rules(&values)
                .and_then(|rules| cleanup::process_with_confidence("ready", &values, &[], &rules));
        }));
        self.publish("starting", "Opening microphone", true, 0.0, 0.0);
        true
    }

    fn stop(&mut self, cut_short: Option<&'static str>) {
        let Some(recorder) = self.recorder.take() else {
            self.stop_pending.get_or_insert(cut_short);
            return;
        };
        self.held &= cut_short.is_some();
        self.paused.store(self.held, Ordering::Release);
        let generation = self.session.generation;
        let Some(cancelled) = self.session.stop(self.target.take(), cut_short.is_some()) else {
            return;
        };
        let engine = self.engine.clone();
        let learned = self.learned.clone();
        let values = self.values.clone();
        let tx = self.tx.clone();
        let runtime = self.runtime.clone();
        let lesson = self.session.newest_is_lesson();
        let recording_epoch = engine.recording_epoch();
        let spool = self.recording_spool.take();
        let stopped = Instant::now();
        self.workers.push(thread::spawn(move || {
            let cancelled = || cancelled.load(Ordering::Acquire);
            let mut recording_too_short = false;
            let mut captured = false;
            let result = (|| {
                let (pcm, committed, recorded) = recorder
                    .stop_eager(|| {
                        captured = true;
                        if cancelled() {
                            return;
                        }
                        let _ = tx.send_blocking(Event::CaptureStopped(generation));
                        if values.sounds && !cancelled() {
                            let _ = feedback::play_cue("stop", &runtime);
                        }
                    })
                    .map_err(|error| {
                        if captured {
                            error
                        } else {
                            error.context(MICROPHONE_FAILED)
                        }
                    })?;
                recording_too_short = recorded < MIN_RECORDING_BYTES;
                validate_recording_length(recorded)?;
                anyhow::ensure!(!cancelled(), "Speech inference cancelled");
                engine.ensure_scoped(recording_epoch, &cancelled)?;
                let (committed, _) = committed.finish(&pcm, |tail| {
                    engine.transcribe_detailed_scoped(tail, recording_epoch, &|| false)
                })?;
                let silent = committed.text.is_empty() && !pcm.iter().any(|byte| *byte != 0);
                let (raw, text, note) =
                    finish_recognition(committed, &values, &learned, &engine, lesson, cancelled)?;
                if let (Some(_), Some(note)) = (cut_short, &note) {
                    eprintln!("{note}");
                }
                let note = cut_short.map(Into::into).or(note);
                Ok((raw, text, note, silent, stopped))
            })();
            if let Some(path) = spool.as_deref() {
                if cancelled() || recording_too_short || !captured {
                    recovery::discard(Some(path));
                } else if result.is_err() && values.recover_recordings {
                    if let Err(error) = recovery::retain(path, "failed") {
                        eprintln!("Could not retain failed recording: {error:#}");
                    }
                } else if result.is_ok() && values.history_enabled {
                    if let Err(error) = recovery::retain(path, "history") {
                        eprintln!("Could not retain recording history: {error:#}");
                    }
                } else {
                    recovery::discard(Some(path));
                }
            }
            let _ = tx.send_blocking(Event::Transcribed(generation, result));
        }));
        self.publish("transcribing", "Transcribing", true, 0.0, 0.0);
    }

    fn cancel(&mut self) {
        if !self.session.cancel() {
            let last = self.last.clone();
            self.publish(last.0, &last.1, false, last.3, last.4);
            return;
        }
        self.held = false;
        self.paused.store(false, Ordering::Release);
        self.stop_pending = None;
        self.media.resume();
        if let Some(recorder) = self.recorder.take() {
            recorder.cancel_eager();
            let spool = self.recording_spool.take();
            self.workers.push(thread::spawn(move || {
                drop(recorder);
                recovery::discard(spool.as_deref());
            }));
        } else if !self.session.unfinished() {
            // A pending opener or the stop thread owns the eager decoder; only a new epoch aborts it.
            self.session.unloaded = true;
            self.workers.push(self.engine.stop_in_background());
        }
        self.report("idle", "Cancelled");
    }

    fn save(&mut self, values: Config) -> bool {
        if self.recovering || self.downloading || self.session.occupied() {
            if let Some(home) = &self.home {
                home.fail("Wait until dictation or setup finishes, then save again.");
            }
            return false;
        }
        let shortcuts_changed = values.dictation_shortcut != self.values.dictation_shortcut
            || values.cancel_shortcut != self.values.cancel_shortcut
            || values.dictation_mode != self.values.dictation_mode;
        if shortcuts_changed {
            self.session.busy = true;
            let tx = self.tx.clone();
            self.workers.push(thread::spawn(move || {
                let saved = shortcuts::save(&values).map(|_| ());
                let _ = tx.send_blocking(Event::Saved(Box::new(values), saved));
            }));
            if let Some(home) = &self.home {
                home.show_save("saving");
            }
            return false;
        }
        let saved = values.save().context("Could not save your settings");
        self.apply(values, saved)
    }

    fn apply(&mut self, values: Config, saved: Result<()>) -> bool {
        if let Err(error) = saved {
            self.settings_error(&error);
            return false;
        }
        let reload = worker_changed(&self.values, &values);
        let switched_on = values.fix_grammar && !self.values.fix_grammar;
        self.values = values;
        if let Some(timer) = self.unloading.take() {
            timer.remove();
        }
        if !self.values.keep_mic_ready {
            audio::release();
        }
        self.learned
            .set_learning(self.values.learn_words && self.values.paste);
        if reload || !self.session.ready {
            self.session.generation += 1;
            self.workers.push(self.engine.stop_in_background());
            self.engine = Arc::new(
                Engine::new(self.values.clone(), self.runtime.clone())
                    .with_learned(self.learned.clone()),
            );
            if setup::assets_ready(&self.values) {
                self.session.ready = true;
                self.session.unloaded = true;
            }
        }
        self.download_grammar(switched_on);
        if setup::assets_ready(&self.values) {
            self.publish("idle", "Ready", false, 0.0, 0.0);
        } else {
            let last = self.last.clone();
            self.publish(last.0, &last.1, last.2, last.3, last.4);
        }
        true
    }

    fn retry(&mut self, kind: &'static str) {
        if self.recovering || self.downloading || self.session.occupied() {
            return;
        }
        if !recovery::exists(kind) {
            self.publish(
                "error",
                "Nothing to try again · no recording is saved",
                true,
                0.0,
                0.0,
            );
            return;
        }
        self.session.generation += 1;
        let generation = self.session.generation;
        let cancelled = self.session.queue(None, false);
        self.unpasted = false;
        self.missed = None;
        self.engine.prepare();
        let epoch = self.engine.recording_epoch();
        self.session.unloaded = false;
        self.publish("transcribing", "Retrying saved recording", true, 0.0, 0.0);
        let values = self.values.clone();
        let engine = self.engine.clone();
        let learned = self.learned.clone();
        let tx = self.tx.clone();
        self.workers.push(thread::spawn(move || {
            let cancelled = || cancelled.load(Ordering::Acquire);
            let result = (|| {
                let pcm = recovery::last(kind)?;
                validate_recording_length(pcm.len())?;
                engine.ensure_scoped(epoch, &cancelled)?;
                let transcript = engine.transcribe_detailed_scoped(&pcm, epoch, &cancelled)?;
                let (raw, text, note) =
                    finish_recognition(transcript, &values, &learned, &engine, false, cancelled)?;
                Ok((raw, text, note, false, Instant::now()))
            })();
            let _ = tx.send_blocking(Event::Transcribed(generation, result));
        }));
    }

    fn download(&mut self) {
        if self.downloading || self.session.occupied() {
            if let Some(home) = &self.home {
                home.fail("Wait until dictation or setup finishes, then try again.");
            }
            return;
        }
        self.downloading = true;
        if let Some(home) = &self.home {
            home.set_downloading(true);
        }
        let tx = self.tx.clone();
        let variant = self.values.model_variant.clone();
        let again = setup::assets_ready(&self.values) && setup::managed(&self.values);
        thread::spawn(move || {
            let progress = tx.clone();
            let result = setup::install_variant(&variant, again, move |message| {
                let _ = progress.send_blocking(Event::Progress(message.to_string()));
            });
            let _ = tx.send_blocking(Event::Downloaded(variant, result));
        });
    }

    fn download_grammar(&self, switched_on: bool) {
        if !self.values.fix_grammar || !switched_on && setup::grammar_ready(&self.values) {
            return;
        }
        let tx = self.tx.clone();
        let values = self.values.clone();
        thread::spawn(move || {
            let result = setup::install_grammar(&values, |message| {
                let _ = tx.send_blocking(Event::Notice(Ok(message.to_string())));
            })
            .context("Could not get the grammar model. Dictation still works without it.");
            let _ = match result {
                Ok(true) => tx.send_blocking(Event::GrammarReady),
                Ok(false) => Ok(()),
                Err(error) => tx.send_blocking(Event::Notice(Err(error))),
            };
        });
    }

    fn delivered(&mut self, result: Result<String>) {
        match result {
            Ok(message) if message.starts_with("Not pasted") => self.report("error", &message),
            Ok(message) => self.report("done", &message),
            Err(error) => {
                self.fail(
                    "Could not paste · copy it in Hype Flow under General",
                    &error,
                );
            }
        }
    }

    fn save_last(&self, raw: &str, text: &str) -> Result<()> {
        write_private(&self.runtime.join("last-raw-transcript.txt"), raw)?;
        let path = self.runtime.join("last-transcript.txt");
        let mut last = String::new();
        if self.unpasted {
            last = fs::read_to_string(&path).unwrap_or_default() + " ";
        }
        write_private(&path, &(last + text))
    }

    fn deliver_next(&mut self) {
        while let Some((job, outcome)) = self.session.next_outcome() {
            let (raw, text, note, silent, stopped) = match outcome {
                Ok(transcript) => transcript,
                Err(error) if error.to_string() == SHORT_RECORDING => {
                    self.report("done", SHORT_RECORDING);
                    continue;
                }
                Err(error) if error.to_string() == MICROPHONE_FAILED => {
                    self.fail(MICROPHONE_FAILED, &error);
                    continue;
                }
                Err(error) => {
                    if !self.session.occupied() {
                        self.session.unloaded = true;
                        self.workers.push(self.engine.stop_in_background());
                    }
                    let next = if self.values.recover_recordings {
                        "Could not turn speech into text · try it again under Advanced"
                    } else {
                        "Could not turn speech into text · please say it again"
                    };
                    self.fail(next, &error);
                    continue;
                }
            };
            self.session.ready = true;
            if self.session.lesson == Some(job.generation) {
                if let Some(home) = &self.home {
                    home.voice.heard(&raw);
                }
                self.report("idle", "Ready");
                continue;
            }
            if raw.is_empty() {
                if note.as_deref() == Some(CUT_SHORT) {
                    self.report("done", CUT_SHORT_EMPTY);
                } else if silent {
                    self.report("error", SILENT);
                } else {
                    self.report("done", note.as_deref().unwrap_or("No speech heard"));
                }
                continue;
            }
            if let Err(error) = self.save_last(&raw, &text) {
                eprintln!("Could not save the text for copying again: {error:#}");
            }
            if text.is_empty() {
                let nothing = "Nothing to paste · every word was removed";
                self.report("done", note.as_deref().unwrap_or(nothing));
                continue;
            }
            self.session.delivering = Some(job.cancelled.clone());
            let values = self.values.clone();
            let tx = self.tx.clone();
            let learned = self.learned.clone();
            let paused = self.paused.clone();
            let pressed = stopped.max(self.pressed);
            self.workers.push(thread::spawn(move || {
                let mut copied = None;
                let result = output::deliver_guarded_until(
                    &text,
                    job.target.as_ref(),
                    values.paste,
                    values.trailing_space,
                    values.press_enter && note.as_deref() != Some(CUT_SHORT),
                    values.modifier_release_guard,
                    pressed,
                    &mut copied,
                    || paused.load(Ordering::Acquire),
                    || job.cancelled.load(Ordering::Acquire),
                )
                .map(|message| {
                    if note.as_deref() == Some(CUT_SHORT) {
                        format!("{message} · {CUT_SHORT}, check the end")
                    } else if let Some(note) = note {
                        format!("{message} · {note}")
                    } else {
                        message
                    }
                });
                let _ = tx.send_blocking(Event::Delivered(result));
                match learned.observe(&raw, &text, copied.as_deref()) {
                    Ok(words) if words.is_empty() => {}
                    Ok(words) => {
                        let _ = tx.send_blocking(Event::Learned(job.generation, words));
                    }
                    Err(error) => eprintln!("Could not learn words: {error:#}"),
                }
            }));
            if !self.session.capturing() {
                self.publish("delivering", "Copying transcript", true, 0.0, 0.0);
            }
        }
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Warmed(generation, result) if self.session.current(generation) => {
                self.session.busy = false;
                self.session.ready = result.is_ok();
                match result {
                    Ok(()) => self.publish("idle", "Ready", false, 0.0, 0.0),
                    Err(error) => {
                        self.workers.push(self.engine.stop_in_background());
                        self.fail(
                            "Speech model did not start · repair it under Speech model",
                            &error,
                        );
                    }
                }
            }
            Event::Started(generation, result) => {
                if !self.session.current(generation) {
                    self.workers.push(thread::spawn(move || {
                        if let Ok((recorder, _, spool)) = result {
                            drop(recorder);
                            recovery::discard(spool.as_deref());
                        }
                    }));
                    return;
                }
                self.paused.store(self.held, Ordering::Release);
                match result {
                    Ok((recorder, target, spool)) => {
                        self.recording_spool = spool;
                        self.recorder = Some(recorder);
                        self.target = target;
                        if let Some(cut_short) = self.stop_pending.take() {
                            self.stop(cut_short);
                        }
                    }
                    Err(error) => {
                        self.session.phase = "idle";
                        self.media.resume();
                        let summary = if error.to_string() == recovery::SPOOL_FAILED {
                            recovery::SPOOL_FAILED
                        } else {
                            MICROPHONE_FAILED
                        };
                        self.fail(summary, &error);
                    }
                }
            }
            Event::Frame(generation, volume, duration) => {
                let first = self.session.phase == "starting";
                if self.session.frame(generation) {
                    if first && self.values.sounds {
                        let _ = feedback::play_cue("start", &self.runtime);
                    }
                    self.publish("recording", "Listening", true, volume, duration);
                }
            }
            Event::CaptureEnded(generation)
                if self.session.current(generation)
                    && matches!(self.session.phase, "starting" | "recording") =>
            {
                self.stop(Some(CUT_SHORT))
            }
            Event::CaptureStopped(generation) if self.session.current(generation) => {
                self.media.resume();
            }
            Event::Transcribed(generation, result) => {
                if !self.session.capturing() {
                    self.media.resume();
                }
                self.session.finish(generation, result);
                self.deliver_next();
            }
            Event::Delivered(result) => {
                self.session.delivering = None;
                let pasted = matches!(&result, Ok(message) if message.starts_with("Pasted"));
                if !pasted && self.session.occupied() {
                    self.unpasted = true;
                    let error = result.map_or_else(|error| error, anyhow::Error::msg);
                    self.fail(EARLIER_UNPASTED, &error);
                } else {
                    self.delivered(result);
                }
                self.deliver_next();
            }
            Event::PastedLast(result) if !self.session.occupied() => self.delivered(result),
            Event::Learned(generation, words)
                if self.session.current(generation) && self.session.phase == "done" =>
            {
                let message = format!("{} · Learned {}", self.last.1, words.join(", "));
                self.publish("done", &message, true, 0.0, 0.0);
            }
            Event::Saved(values, saved) => {
                self.session.busy = false;
                let applied = self.apply(*values, saved);
                if let Some(home) = &self.home {
                    if applied {
                        home.saved(self.values.clone());
                    } else {
                        home.not_saved();
                    }
                }
            }
            Event::Downloaded(variant, result) => {
                self.downloading = false;
                if let Some(home) = &self.home {
                    home.set_downloading(false);
                }
                match result {
                    Ok((model, server)) => {
                        let mut values = self.values.clone();
                        let spec = match setup::model_spec(&variant) {
                            Ok(spec) => spec,
                            Err(error) => {
                                self.publish("error", &format!("{error:#}"), false, 0.0, 0.0);
                                return;
                            }
                        };
                        values.model_variant = variant;
                        values.feature_dim = spec.feature_dim as i32;
                        values.provider = "cpu".into();
                        if !spec.boosting {
                            values.vocabulary_boosting = false;
                        }
                        values.model = model.clone();
                        values.server = server;
                        values.language = "en".into();
                        if self.save(values)
                            && let Some(home) = &self.home
                        {
                            home.saved(self.values.clone());
                        }
                        if self.values.model == model {
                            self.workers.push(self.engine.stop_in_background());
                            self.warm();
                            if shortcuts::on() == Some(false)
                                && let Some(home) = &self.home
                            {
                                home.open("shortcuts");
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!("Setup did not finish: {error:#}");
                        if let Some(home) = &self.home {
                            home.download_failed(&setup_advice(&error));
                        }
                        self.publish(
                            "error",
                            "Setup did not finish · try again under Speech model",
                            true,
                            0.0,
                            0.0,
                        );
                    }
                }
            }
            Event::Recovered(result) => {
                self.recovering = false;
                self.refresh_recent();
                self.handle(Event::Notice(match result {
                    Ok(0) => return,
                    Ok(_) => Ok("A recording was cut off · try it again under Advanced".into()),
                    Err(error) => Err(error.context("Could not recover a recording. It was kept.")),
                }));
            }
            Event::Copied(name) => {
                if let Some(home) = &self.home {
                    home.copied(name);
                }
            }
            Event::GrammarReady if self.values.fix_grammar => {
                if self.session.occupied() {
                    let tx = self.tx.clone();
                    glib::timeout_add_seconds_local_once(1, move || {
                        let _ = tx.try_send(Event::GrammarReady);
                    });
                    return;
                }
                self.session.unloaded = true;
                self.workers.push(self.engine.stop_in_background());
                self.handle(Event::Notice(Ok("Grammar fixes are ready.".into())));
            }
            Event::Progress(message) => {
                if let Some(home) = &self.home {
                    home.progress(&message);
                }
            }
            Event::Notice(Ok(message)) => {
                if let Some(home) = &self.home {
                    home.feedback(&message);
                }
            }
            Event::Notice(Err(error)) => self.settings_error(&error),
            Event::Quit => self.application.quit(),
            _ => {}
        }
    }

    fn close(&mut self) {
        self.session.close();
        self.tx.close();
        self.media.resume();
        self.engine.stop();
        self.recorder.take();
        recovery::discard(self.recording_spool.take().as_deref());
        audio::release();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
        while let Ok(event) = self.rx.try_recv() {
            discard_pending_capture(event);
        }
        output::finish_pending();
        if let Some(handle) = self.signals.take() {
            handle.close();
        }
        if let Some(timer) = self.unloading.take() {
            timer.remove();
        }
        if let Some(timer) = self.settling.take() {
            timer.remove();
        }
        if let Some(watch) = self.notch_watch.take() {
            gio::bus_unwatch_name(watch);
        }
        self.overlay.window.close();
        if let Some(home) = &self.home {
            home.window.destroy();
        }
        for name in ["last-transcript.txt", "last-raw-transcript.txt"] {
            let _ = fs::remove_file(self.runtime.join(name));
        }
    }
}

pub fn run(values: Config) -> Result<glib::ExitCode> {
    ui::load_fonts();
    let runtime = config::runtime_dir()?;
    let application = gtk::Application::builder()
        .application_id("dev.hype.Flow")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    for name in ["background", "toggle", "cancel", "press", "release"] {
        application.add_main_option(
            name,
            glib::Char::from(0),
            glib::OptionFlags::NONE,
            glib::OptionArg::None,
            "Desktop integration",
            None,
        );
    }
    let shared: Rc<RefCell<Option<Rc<RefCell<AppState>>>>> = Rc::new(RefCell::new(None));
    let startup = shared.clone();
    let startup_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let errors = startup_error.clone();
    application.connect_startup(move |application| {
        let status = gio::SimpleAction::new_stateful(
            "status",
            None,
            &("idle", "Ready", 0.0f64, 0.0f64, false).to_variant(),
        );
        application.add_action(&status);
        let (tx, rx) = async_channel::bounded(128);
        let actions: Rc<dyn Fn(&str)> = {
            let application = application.downgrade();
            Rc::new(move |name| {
                if let Some(application) = application.upgrade() {
                    application.activate_action(name, None);
                }
            })
        };
        let overlay = match Overlay::new(actions.clone()) {
            Ok(overlay) => overlay,
            Err(error) => {
                *errors.borrow_mut() = Some(format!("{error:#}"));
                application.quit();
                return;
            }
        };
        let learned = Arc::new(Learned::load(config::data_dir().join("learned.json")));
        learned.set_learning(values.learn_words && values.paste);
        let app = Rc::new_cyclic(|weak| {
            RefCell::new(AppState {
                weak: weak.clone(),
                application: application.clone(),
                _hold: application.hold(),
                values: values.clone(),
                runtime: runtime.clone(),
                session: Session::default(),
                engine: Arc::new(
                    Engine::new(values.clone(), runtime.clone()).with_learned(learned.clone()),
                ),
                learned,
                recorder: None,
                recording_spool: None,
                workers: Vec::new(),
                stop_pending: None,
                pressed: Instant::now() - DOUBLE_PRESS,
                held: false,
                paused: Arc::default(),
                unpasted: false,
                missed: None,
                target: None,
                media: MediaPause::default(),
                home: None,
                overlay,
                status,
                tx: tx.clone(),
                rx: rx.clone(),
                notch: None,
                notch_watch: None,
                last: ("loading", String::new(), false, 0.0, 0.0),
                unloading: None,
                settling: None,
                downloading: false,
                recovering: false,
                signals: None,
            })
        });
        for name in [
            "toggle",
            "cancel",
            "show",
            "copy-last",
            "copy-raw",
            "paste-last",
            "retry-last",
            "retry-history",
            "clear-recordings",
            "voice",
            "voice-cancel",
            "press",
            "release",
            "quit",
            "download",
            "shortcuts",
        ] {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(&app);
            action.connect_activate(move |action, _| {
                if let Some(app) = weak.upgrade() {
                    app.borrow_mut().command(action.name().as_str());
                }
            });
            application.add_action(&action);
        }
        let weak = Rc::downgrade(&app);
        glib::MainContext::default().spawn_local(async move {
            while let Ok(event) = rx.recv().await {
                let Some(app) = weak.upgrade() else {
                    break;
                };
                app.borrow_mut().handle(event);
            }
        });
        if let Some(connection) = application.dbus_connection() {
            let appeared = Rc::downgrade(&app);
            let vanished = appeared.clone();
            let watch = gio::bus_watch_name_on_connection(
                &connection,
                "dev.hype_niri.Notch",
                gio::BusNameWatcherFlags::NONE,
                move |connection, name, _| {
                    let group =
                        gio::DBusActionGroup::get(&connection, Some(name), "/dev/hype_niri/Notch");
                    for removed in [false, true] {
                        let weak = appeared.clone();
                        let changed = move |_: &gio::DBusActionGroup, _: &str| {
                            if let Some(app) = weak.upgrade() {
                                let mut app = app.borrow_mut();
                                let last = app.last.clone();
                                app.publish(last.0, &last.1, last.2, last.3, last.4);
                            }
                        };
                        if removed {
                            group.connect_action_removed(None, changed);
                        } else {
                            group.connect_action_added(None, changed);
                        }
                    }
                    if let Some(app) = appeared.upgrade() {
                        let mut app = app.borrow_mut();
                        app.notch = Some(group);
                        let last = app.last.clone();
                        app.publish(last.0, &last.1, last.2, last.3, last.4);
                    }
                },
                move |_, _| {
                    if let Some(app) = vanished.upgrade() {
                        let mut app = app.borrow_mut();
                        app.notch = None;
                        let last = app.last.clone();
                        app.publish(last.0, &last.1, last.2, last.3, last.4);
                    }
                },
            );
            app.borrow_mut().notch_watch = Some(watch);
        }
        if let Ok(mut signals) = signal_hook::iterator::Signals::new([libc::SIGTERM, libc::SIGINT])
        {
            app.borrow_mut().signals = Some(signals.handle());
            let tx = tx.clone();
            thread::spawn(move || {
                if signals.forever().next().is_some() {
                    let _ = tx.send_blocking(Event::Quit);
                }
            });
        }
        if values.recover_recordings || values.history_enabled {
            let tx = tx.clone();
            app.borrow_mut().recovering = true;
            let recovery = thread::spawn(move || {
                let result = recovery::recover_interrupted();
                let _ = tx.send_blocking(Event::Recovered(result));
            });
            app.borrow_mut().workers.push(recovery);
        }
        if setup::assets_ready(&values) {
            let mut app = app.borrow_mut();
            app.session.ready = true;
            app.session.unloaded = true;
            app.publish("idle", "Ready", false, 0.0, 0.0);
        } else {
            app.borrow_mut()
                .publish("idle", SETUP_MESSAGE, false, 0.0, 0.0);
        }
        app.borrow().download_grammar(false);
        *startup.borrow_mut() = Some(app);
    });
    let commands = shared.clone();
    application.connect_command_line(move |_, command| {
        if let Some(app) = commands.borrow().as_ref() {
            let options = command.options_dict();
            let mut app = app.borrow_mut();
            if options.contains("toggle") {
                app.command("toggle");
            } else if options.contains("cancel") {
                app.command("cancel");
            } else if options.contains("press") {
                app.command("press");
            } else if options.contains("release") {
                app.command("release");
            } else if !options.contains("background") {
                app.command("show");
            }
        }
        glib::ExitCode::SUCCESS
    });
    let shutdown = shared.clone();
    application.connect_shutdown(move |_| {
        if let Some(app) = shutdown.borrow_mut().take() {
            app.borrow_mut().close();
        }
    });
    let code = application.run();
    if let Some(error) = startup_error.borrow_mut().take() {
        anyhow::bail!(error);
    }
    Ok(code)
}

#[cfg(test)]
mod finish_tests {
    use super::*;
    #[test]
    fn live_and_retried_recordings_require_three_hundred_milliseconds() {
        assert!(validate_recording_length(0).is_err());
        assert!(validate_recording_length(MIN_RECORDING_BYTES - 2).is_err());
        assert!(validate_recording_length(MIN_RECORDING_BYTES).is_ok());
    }

    #[test]
    fn cancellation_wins_over_a_finished_recognition() {
        let values = Config::default();
        let transcript = crate::backend::Transcription {
            text: "original words".into(),
            ..Default::default()
        };
        let learned = Learned::load("/nonexistent/learned.json".into());
        let engine = Engine::new(values.clone(), PathBuf::new());
        assert!(
            finish_recognition(transcript, &values, &learned, &engine, false, || true).is_err()
        );
    }

    #[test]
    fn only_the_final_text_reaches_the_hook() {
        let Some(root) = std::env::var_os("HYPE_HOOK_FIXTURE").map(PathBuf::from) else {
            let temp = tempfile::tempdir().unwrap();
            let folder = temp.path().join("hype-flow");
            fs::create_dir(&folder).unwrap();
            let mut hook = OpenOptions::new();
            let hook = hook.write(true).create_new(true).mode(0o700);
            let mut hook = hook.open(folder.join("transcript-hook")).unwrap();
            hook.write_all(b"#!/bin/sh\ncat >> \"$HYPE_HOOK_FIXTURE/ran\"\n")
                .unwrap();
            drop(hook);
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app::finish_tests::only_the_final_text_reaches_the_hook",
                ])
                .env("HYPE_HOOK_FIXTURE", temp.path())
                .env("XDG_CONFIG_HOME", temp.path())
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(fs::read(temp.path().join("ran")).unwrap(), b"final words");
            return;
        };
        let values = Config::default();
        let transcript = crate::backend::Transcription {
            text: "final words".into(),
            ..Default::default()
        };
        let learned = Learned::load("/nonexistent/learned.json".into());
        let engine = Engine::new(values.clone(), PathBuf::new());
        assert_eq!(
            clean(&transcript, &values, &learned).unwrap(),
            "final words"
        );
        assert!(!root.join("ran").exists());
        let setup = crate::backend::Transcription {
            text: "setup reading".into(),
            ..Default::default()
        };
        let read = finish_recognition(setup, &values, &learned, &engine, true, || false);
        assert_eq!(read.unwrap(), ("setup reading".into(), String::new(), None));
        finish_recognition(transcript, &values, &learned, &engine, false, || false).unwrap();
    }

    #[test]
    fn a_setup_reading_is_never_saved_and_an_accepted_pair_is_written() {
        let mut values = Config {
            prompt: "WhatsApp".into(),
            history_enabled: true,
            recover_recordings: false,
            ..Config::default()
        };
        assert!(saves_audio(&values, false) && !saves_audio(&values, true));
        (values.history_enabled, values.recover_recordings) = (false, true);
        assert!(saves_audio(&values, false) && !saves_audio(&values, true));

        let directory = tempfile::tempdir().unwrap();
        let learned = Learned::load(directory.path().join("learned.json"));
        let heard = crate::backend::Transcription {
            text: "Watts up.".into(),
            ..Default::default()
        };
        assert_eq!(clean(&heard, &values, &learned).unwrap(), "Watts up.");
        learned
            .teach_alone("WhatsApp", "watts up", &values)
            .unwrap();
        assert_eq!(clean(&heard, &values, &learned).unwrap(), "WhatsApp.");
    }

    #[test]
    fn only_settings_the_worker_reads_restart_it() {
        let old = Config {
            vocabulary_boosting: false,
            ..Config::default()
        };
        let app_only = Config {
            prompt: "Hype Flow".into(),
            boost_score: old.boost_score + 1.0,
            ..old.clone()
        };
        assert!(!worker_changed(&old, &app_only));
        let boosted = Config {
            vocabulary_boosting: true,
            ..old.clone()
        };
        assert!(worker_changed(&old, &boosted));
        for changed in [
            Config {
                prompt: "Hype Flow".into(),
                ..boosted.clone()
            },
            Config {
                boost_score: boosted.boost_score + 1.0,
                ..boosted.clone()
            },
            Config {
                fix_grammar: !boosted.fix_grammar,
                ..boosted.clone()
            },
        ] {
            assert!(worker_changed(&boosted, &changed));
        }
    }

    #[test]
    fn only_a_failed_download_blames_the_internet() {
        let offline = || {
            reqwest::blocking::Client::new()
                .get("x")
                .send()
                .unwrap_err()
        };
        for (error, advice) in [
            (anyhow::Error::new(offline()).context("Setup"), "internet"),
            (io::Error::other(offline()).into(), "internet"),
            (anyhow::anyhow!("Speech setup is already running"), "other"),
            (
                anyhow::anyhow!("Setup needs 9 MB of free disk space"),
                "9 MB",
            ),
        ] {
            let shown = setup_advice(&error);
            assert!(shown.contains(advice), "{shown}");
        }
    }
}
