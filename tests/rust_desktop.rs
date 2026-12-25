#![cfg(feature = "desktop")]

use gtk::{gdk, gio, glib, prelude::*};
use gtk4_layer_shell::LayerShell;
use hype_flow::{
    config::Config,
    learned::Learned,
    ui::{Control, Home, Overlay, PAGES},
};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

fn settle() {
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        while glib::MainContext::default().iteration(false) {}
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn button(widget: &gtk::Widget, text: &str) -> Option<gtk::Button> {
    let found = widget.downcast_ref::<gtk::Button>();
    if let Some(button) = found.filter(|button| button.label().as_deref() == Some(text)) {
        return Some(button.clone());
    }
    std::iter::successors(widget.first_child(), |child| child.next_sibling())
        .find_map(|child| button(&child, text))
}

#[test]
#[ignore = "run under an isolated D-Bus/Wayland session with tools/check-desktop.sh"]
fn settings_pages_save_validation_compact_layout_and_layer_surface() {
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("dev.hype.Flow.UiTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let by_hand = Config {
        dictation_shortcut: "alt+space".into(),
        fuzzy_tolerance: 0.12345,
        ..Config::default()
    };
    let nothing = Arc::new(Learned::load(
        tempfile::tempdir().unwrap().path().join("learned.json"),
    ));
    let untouched = Home::new(&app, &by_hand, nothing, Rc::new(|_| {}), Rc::new(|_| true));
    assert_eq!(untouched.changes().unwrap(), by_hand);
    untouched.window.destroy();
    let saved = Rc::new(RefCell::new(Vec::new()));
    let actions = Rc::new(RefCell::new(Vec::new()));
    let saved_copy = saved.clone();
    let actions_copy = actions.clone();
    let values = Config {
        server: "/test/old-worker".into(),
        threads: 3,
        ..Config::default()
    };
    let words = tempfile::tempdir().unwrap();
    std::fs::write(
        words.path().join("learned.json"),
        r#"[{"word":"niri","votes":3,"last_day":1,"blocked":false,"heard":{"neerie":3}}]"#,
    )
    .unwrap();
    let learned = Arc::new(Learned::load(words.path().join("learned.json")));
    let home = Home::new(
        &app,
        &values,
        learned.clone(),
        Rc::new(move |name| actions_copy.borrow_mut().push(name.to_string())),
        Rc::new(move |values| {
            saved_copy.borrow_mut().push(values);
            true
        }),
    );
    home.update("idle", "Ready", true);
    assert!(!home.download_button.is_visible());
    let captures = std::env::var_os("HYPE_FLOW_UI_CAPTURE_DIR").map(|directory| {
        gtk::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(false);
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        (directory, gtk::WidgetPaintable::new(Some(&home.window)))
    });
    let shot = |name: &str| {
        if let Some((directory, paintable)) = &captures {
            let clock = home.window.frame_clock().unwrap();
            let drawn = clock.frame_counter() + 3;
            while clock.frame_counter() < drawn {
                home.window.queue_draw();
                settle();
            }
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(
                &snapshot,
                f64::from(home.window.width()),
                f64::from(home.window.height()),
            );
            home.window
                .renderer()
                .unwrap()
                .render_texture(snapshot.to_node().unwrap(), None)
                .save_to_png(directory.join(format!("{name}.png")))
                .unwrap();
        }
    };
    let shot_page = |name: &str| {
        if captures.is_none() {
            return;
        }
        let page = home.stack.visible_child().unwrap();
        let scroll = page
            .downcast::<gtk::ScrolledWindow>()
            .unwrap()
            .vadjustment();
        scroll.set_value(0.0);
        shot(name);
        let mut part = 1;
        while scroll.value() + scroll.page_size() < scroll.upper() {
            part += 1;
            scroll.set_value(scroll.value() + scroll.page_size());
            shot(&format!("{name}-{part}"));
        }
    };
    let control = |name: &str| &home.controls.iter().find(|(key, _)| key == name).unwrap().1;
    let switch = |name: &str| match control(name) {
        Control::Switch(switch) => switch.clone(),
        _ => panic!("{name} is not a switch"),
    };
    home.window.present();
    settle();
    let recent = home.stack.child_by_name("general").unwrap();
    let texts = |widget: &gtk::Widget| {
        let mut found = Vec::new();
        let mut pending = vec![widget.clone()];
        while let Some(widget) = pending.pop() {
            if let Some(label) = widget.downcast_ref::<gtk::Label>()
                && label.is_mapped()
            {
                found.push(label.text().to_string());
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                pending.push(widget);
            }
        }
        found
    };
    assert!(!texts(&recent).contains(&"Recent dictations".into()));
    home.set_recent(&["copy-last", "clear-recordings"]);
    settle();
    let shown = texts(&recent);
    for (text, expected) in [
        ("Recent dictations", true),
        ("Last dictation", true),
        ("Delete…", true),
        ("Last failed recording", false),
    ] {
        assert_eq!(shown.contains(&text.into()), expected, "{text}");
    }
    home.copied("copy-last");
    assert!(texts(&recent).contains(&"Copied".into()));
    (0..3).for_each(|_| settle());
    home.copied("copy-last");
    (0..3).for_each(|_| settle());
    assert!(texts(&recent).contains(&"Copied".into()));
    assert!(!switch("confidence_filtering").is_sensitive());
    assert!(switch("press_enter").is_sensitive());
    switch("paste").set_active(false);
    assert!(home.save_button.is_sensitive());
    assert!(!switch("press_enter").is_sensitive());
    switch("paste").set_active(true);
    assert!(!home.save_button.is_sensitive());
    home.set_recent(&[
        "copy-last",
        "copy-raw",
        "retry-last",
        "retry-history",
        "clear-recordings",
    ]);
    for (index, (name, _, _)) in PAGES.iter().enumerate() {
        home.navigation
            .select_row(home.navigation.row_at_index(index as i32).as_ref());
        settle();
        assert_eq!(home.stack.visible_child_name().as_deref(), Some(*name));
        shot_page(name);
    }
    home.navigation
        .select_row(home.navigation.row_at_index(2).as_ref());
    switch("auto_correct").set_active(false);
    settle();
    assert!(
        texts(&home.stack.visible_child().unwrap())
            .iter()
            .any(|text| text.contains("in Advanced to add words here"))
    );
    shot("vocabulary-off");
    switch("auto_correct").set_active(true);
    home.navigation
        .select_row(home.navigation.row_at_index(0).as_ref());
    home.update(
        "error",
        "Could not paste · copy it in Hype Flow under General",
        true,
    );
    assert_eq!(
        home.status.text(),
        "Could not paste. Copy it in Hype Flow under General."
    );
    shot("error");
    home.navigation
        .select_row(home.navigation.row_at_index(4).as_ref());
    home.update("idle", "Download the speech model to get started", false);
    assert_eq!(home.badge.text(), "Setup needed");
    shot("setup-needed");
    home.update("idle", "Ready", true);
    assert_eq!(learned.active()[0].word, "niri");
    let remove = button(home.stack.upcast_ref(), "Remove for good").unwrap();
    remove.emit_clicked();
    assert!(learned.active().is_empty());
    assert!(button(home.stack.upcast_ref(), "Remove for good").is_none());
    let controllers = home.window.observe_controllers();
    let keys = (0..controllers.n_items())
        .find_map(|index| {
            controllers
                .item(index)?
                .downcast::<gtk::EventControllerKey>()
                .ok()
        })
        .unwrap();
    let capture = home
        .controls
        .iter()
        .find_map(|(key, control)| match (key.as_str(), control) {
            ("dictation_shortcut", Control::Shortcut(capture)) => Some(capture.clone()),
            _ => None,
        })
        .unwrap();
    let press = |key: gdk::Key, modifiers: gdk::ModifierType| {
        assert!(keys.emit_by_name::<bool>("key-pressed", &[&key, &0u32, &modifiers]));
    };
    capture.button.emit_clicked();
    assert_eq!(capture.button.label().as_deref(), Some("Press keys…"));
    press(gdk::Key::Control_L, gdk::ModifierType::CONTROL_MASK);
    assert_eq!(
        home.changes().unwrap().dictation_shortcut,
        values.dictation_shortcut
    );
    press(gdk::Key::Escape, gdk::ModifierType::empty());
    assert_eq!(
        home.changes().unwrap().dictation_shortcut,
        values.dictation_shortcut
    );
    assert!(!home.save_button.is_sensitive());
    capture.button.emit_clicked();
    home.navigation.grab_focus();
    assert_ne!(capture.button.label().as_deref(), Some("Press keys…"));
    capture.button.emit_clicked();
    press(gdk::Key::q, gdk::ModifierType::CONTROL_MASK);
    assert!(!actions.borrow().iter().any(|action| action == "quit"));
    assert_eq!(home.changes().unwrap().dictation_shortcut, "Ctrl+q");
    assert_eq!(capture.button.label().as_deref(), Some("Ctrl + Q"));
    capture.button.emit_clicked();
    settle();
    let wayland = std::env::var_os("HYPE_FLOW_UI_NO_LAYER_SHELL").is_none();
    assert_eq!(gtk4_layer_shell::is_supported(), wayland);
    if !wayland {
        press(gdk::Key::space, gdk::ModifierType::ALT_MASK);
    } else {
        let surface = home
            .window
            .surface()
            .unwrap()
            .downcast::<gdk::Toplevel>()
            .unwrap();
        assert!(surface.is_shortcuts_inhibited());
        assert!(
            std::process::Command::new("wtype")
                .args(["-M", "alt", "-k", "space", "-m", "alt"])
                .status()
                .unwrap()
                .success()
        );
        settle();
        assert!(!surface.is_shortcuts_inhibited());
    }
    assert_eq!(capture.button.label().as_deref(), Some("Alt + Space"));
    assert!(!home.save_button.is_sensitive());
    home.navigation
        .select_row(home.navigation.row_at_index(2).as_ref());
    let click = |text: &str| {
        button(home.stack.upcast_ref(), text)
            .unwrap_or_else(|| panic!("no {text} button"))
            .emit_clicked();
        settle();
    };
    let shows = |text: &str| {
        let shown = texts(&home.stack.visible_child().unwrap());
        assert!(shown.iter().any(|label| label.contains(text)), "{shown:?}");
    };
    click("Start");
    shows("Add a name under Your words");
    home.saved(Config {
        prompt: "++, WhatsApp, Niri".into(),
        ..values.clone()
    });
    click("Start");
    shows("Word 1 of 2");
    for reading in ["What's up?", "", "WhatsApp.", "what's up"] {
        shows("Say only “WhatsApp”");
        click("Say it");
        assert_eq!(actions.borrow().last().unwrap(), "voice");
        home.update("recording", "Listening", true);
        shot("voice-setup");
        assert!(button(home.stack.upcast_ref(), "Stop").is_some());
        home.voice.heard(reading);
        home.update("idle", "Ready", true);
        settle();
    }
    shows("When you say only “what's up”, write “WhatsApp”?");
    let focused = gtk::prelude::GtkWindowExt::focus(&home.window).unwrap();
    assert_eq!(
        focused
            .downcast_ref::<gtk::Button>()
            .unwrap()
            .label()
            .unwrap(),
        "No"
    );
    assert!(focused.has_css_class("primary"));
    shot("voice-setup-question");
    click("Yes");
    assert_eq!(
        learned.alone(),
        [("what's up".to_owned(), "WhatsApp".to_owned())]
    );
    shows("Word 2 of 2. Reading 1 of 3.");
    click("Say it");
    home.update("recording", "Listening", true);
    home.update("done", "Recording too short · speak a little longer", true);
    shows("Speak a little longer. Say it again.");
    click("Say it");
    home.window.set_visible(false);
    settle();
    assert_eq!(actions.borrow().last().unwrap(), "voice-cancel");
    home.update("recording", "Listening", true);
    home.window.present();
    settle();
    click("Start");
    shows("Word 2 of 2");
    let main = |text: &str| button(home.stack.upcast_ref(), text).unwrap();
    assert!(!main("Say it").is_sensitive());
    home.update("idle", "Ready", true);
    click("Say it");
    home.voice.ended("Hype Flow is busy · Wait a moment");
    shows("Wait a moment. Say it again.");
    click("Say it");
    for state in ["recording", "transcribing", "starting", "recording"] {
        home.update(state, state, true);
    }
    assert!(!main("Wait…").is_sensitive());
    home.voice.heard("Niri.");
    shows("Reading 2 of 3");
    home.update("idle", "Ready", true);
    home.saved(Config {
        prompt: "Grafana, WhatsApp, Niri".into(),
        ..values.clone()
    });
    click("Start");
    shows("Word 1 of 3");
    click("Skip");
    click("Skip");
    click("Skip");
    shows("You can do it again at any time.");
    shot("voice-setup-done");
    click("Remove");
    assert!(learned.alone().is_empty());
    home.saved(values.clone());
    let Control::Choice(models, _) = control("model_variant") else {
        unreachable!()
    };
    assert!(!home.download_button.is_visible());
    home.navigation
        .select_row(home.navigation.row_at_index(4).as_ref());
    models.set_selected(1);
    shot("model-selected");
    assert!(home.download_button.get_visible() && !home.save_button.is_sensitive());
    models.set_selected(0);
    assert!(!home.download_button.get_visible() && !home.save_button.is_sensitive());
    for (key, control) in &home.controls {
        match (key.as_str(), control) {
            ("prompt", Control::Entry(entry)) => entry.set_text("नमस्ते, niri"),
            ("paste", Control::Switch(switch)) => switch.set_active(false),
            ("vocabulary_boosting", Control::Switch(switch)) => assert!(switch.is_sensitive()),
            ("boost_score", Control::Number(spin)) => {
                assert!(!spin.is_sensitive());
                spin.set_value(2.0);
            }
            ("model_variant", Control::Choice(dropdown, _)) => dropdown.set_selected(1),
            ("corrections", Control::Text(buffer)) => buffer.set_text("open ai => OpenAI"),
            _ => {}
        }
    }
    assert!(home.save_button.is_sensitive());
    let offers = ["Download", "Use this model"];
    assert!(home.download_button.is_visible() && home.download_button.is_sensitive());
    assert!(offers.contains(&home.download_button.label().unwrap().as_str()));
    home.save_button.emit_clicked();
    let config = saved.borrow()[0].clone();
    assert_eq!(config.prompt, "नमस्ते, niri");
    assert_eq!(config.dictation_shortcut, "Alt+Space");
    assert_eq!(config.cancel_shortcut, "Mod+Ctrl+Escape");
    assert!(!config.paste);
    assert_eq!(config.boost_score, 2.0);
    assert_eq!(config.corrections, "open ai => OpenAI");
    assert_eq!(config.model, values.model);
    assert_eq!(config.model_variant, values.model_variant);
    assert_eq!(config.feature_dim, values.feature_dim);
    assert_eq!(config.threads, 3);
    assert!(!home.save_button.is_sensitive());
    assert!(home.save_button.has_css_class("saved"));
    assert!(home.download_button.is_sensitive());
    match control("model_variant") {
        Control::Choice(dropdown, _) => dropdown.set_selected(2),
        _ => unreachable!(),
    }
    switch("sounds").set_active(false);
    home.download_button.emit_clicked();
    assert_eq!(saved.borrow().len(), 2);
    assert_eq!(
        saved.borrow()[1],
        Config {
            model_variant: "parakeet-ctc".into(),
            ..config.clone()
        }
    );
    assert_eq!(
        actions.borrow().last().map(String::as_str),
        Some("download")
    );
    assert!(home.save_button.is_sensitive());
    home.set_downloading(true);
    assert!(!home.download_button.is_sensitive());
    home.progress("Downloading… 25%");
    home.navigation
        .select_row(home.navigation.row_at_index(4).as_ref());
    shot("model-downloading");
    home.set_downloading(false);
    assert!(home.download_button.is_sensitive());
    for (key, control) in &home.controls {
        if key == "corrections"
            && let Control::Text(buffer) = control
        {
            buffer.set_text("invalid rule");
        }
    }
    assert!(!home.save_button.has_css_class("saved"));
    home.save_button.emit_clicked();
    assert_eq!(saved.borrow().len(), 2);
    assert!(home.status.has_css_class("error"));
    if let Control::Text(buffer) = control("corrections") {
        buffer.set_text("open ai => OpenAI");
    }
    assert!(!home.status.has_css_class("error"));
    home.saved(Config {
        model: "/test/parakeet-110m-en-int8".into(),
        feature_dim: 80,
        vocabulary_boosting: false,
        ..config
    });
    assert!(!switch("vocabulary_boosting").is_active());
    assert!(!switch("vocabulary_boosting").is_sensitive());
    home.update("error", "Test error details", true);
    assert_eq!(home.status.text(), "Test error details");
    assert_eq!(home.badge.text(), "Needs attention");
    assert!(home.status.has_css_class("error"));
    home.resize_layout(660);
    let first_page = home.navigation.row_at_index(0).unwrap();
    assert!(first_page.has_tooltip());
    if captures.is_some() {
        home.update("idle", "Ready", true);
        home.window.set_default_size(620, 680);
        for (index, (name, _, _)) in PAGES.iter().enumerate() {
            home.navigation
                .select_row(home.navigation.row_at_index(index as i32).as_ref());
            shot_page(&format!("{name}-narrow"));
        }
        home.window.set_default_size(960, 680);
        settle();
    }
    home.resize_layout(960);
    assert!(!first_page.has_tooltip());
    if !wayland {
        home.window.destroy();
        return;
    }
    let overlay = Overlay::new(Rc::new(|_| {})).unwrap();
    overlay.update("recording", "Listening", true, 0.4, 3.0);
    settle();
    assert_eq!(
        overlay.window.keyboard_mode(),
        gtk4_layer_shell::KeyboardMode::None
    );
    assert_eq!(overlay.window.layer(), gtk4_layer_shell::Layer::Overlay);
    assert!(overlay.window.is_visible());
    overlay.window.set_tooltip_text(Some("unchanged"));
    overlay.update("recording", "Listening", true, 0.6, 3.1);
    assert_eq!(overlay.window.tooltip_text().as_deref(), Some("unchanged"));
    overlay.update("idle", "Ready", false, 0.0, 0.0);
    overlay.update("recording", "Listening", true, 0.5, 3.2);
    settle();
    assert!(overlay.window.is_visible());
    overlay.update("idle", "Ready", false, 0.0, 0.0);
    settle();
    assert!(!overlay.window.is_visible());
    overlay.window.close();
    home.window.destroy();
}
