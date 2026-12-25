#![cfg(feature = "desktop")]

use gtk::{gdk, gio, glib, prelude::*};
use gtk4_layer_shell::LayerShell;
use hype_flow::{
    config::Config,
    learned::Learned,
    ui::{Control, Home, Overlay, PAGES, load_fonts},
};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

fn settle() {
    wait(250);
}

fn wait(milliseconds: u64) {
    let deadline = Instant::now() + Duration::from_millis(milliseconds);
    while Instant::now() < deadline {
        while glib::MainContext::default().iteration(false) {}
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn draw(window: &gtk::ApplicationWindow) {
    let clock = window.frame_clock().unwrap();
    let drawn = clock.frame_counter() + 3;
    while clock.frame_counter() < drawn {
        window.queue_draw();
        wait(20);
    }
}

fn button(widget: &gtk::Widget, text: &str) -> Option<gtk::Button> {
    descendants(widget)
        .into_iter()
        .rev()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| button.label().as_deref() == Some(text))
}

fn descendants(widget: &impl IsA<gtk::Widget>) -> Vec<gtk::Widget> {
    let mut found = Vec::new();
    let mut pending = vec![widget.clone().upcast::<gtk::Widget>()];
    while let Some(widget) = pending.pop() {
        if widget.is_mapped() {
            pending.extend(std::iter::successors(widget.first_child(), |child| {
                child.next_sibling()
            }));
            found.push(widget);
        }
    }
    found
}

fn check_alignment(home: &Home, place: &str) {
    draw(&home.window);
    let edges = |widget: &gtk::Widget| {
        let bounds = widget.compute_bounds(&home.window).unwrap();
        let (left, top) = (bounds.x(), bounds.y());
        (left, left + bounds.width(), top + bounds.height() / 2.0)
    };
    let same = |name: &str, found: f32, expected: f32| {
        assert!(
            (found - expected).abs() < 0.75,
            "{place}: {name} is at {found}, expected {expected}"
        );
    };
    let page = descendants(&home.stack.visible_child().unwrap());
    let panels: Vec<_> = page
        .iter()
        .filter(|widget| widget.has_css_class("settings-panel"))
        .collect();
    let (left, right, _) = edges(panels[0]);
    same("page title", edges(home.title.upcast_ref()).0, left);
    same("status text", edges(home.status.upcast_ref()).0, left);
    same("status word", edges(home.badge.upcast_ref()).1, right);
    if home.save_button.is_mapped() {
        same("Save button", edges(home.save_button.upcast_ref()).1, right);
    }
    for panel in &panels {
        same("panel", edges(panel).0, left);
        same("panel end", edges(panel).1, right);
        for text in descendants(&panel.parent().unwrap()) {
            if text.parent() == panel.parent() {
                same("text beside a panel", edges(&text).0, left);
            }
        }
    }
    let rows = page
        .iter()
        .filter(|widget| widget.has_css_class("setting-row"));
    for row in rows {
        let labels: Vec<_> = descendants(row)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .filter(|label| label.ancestor(gtk::Button::static_type()).is_none())
            .collect();
        let name = labels.last().unwrap().text();
        let text = row.first_child().unwrap();
        let block = row.downcast_ref::<gtk::Box>().unwrap();
        let stacked = block.orientation() == gtk::Orientation::Vertical;
        for label in labels.iter().filter(|label| label.is_ancestor(&text)) {
            let ink = label.layout_offsets().0 as f32;
            let lines = label.layout().line_count();
            assert!(lines <= 2, "{place}: {lines} lines in {}", label.text());
            same(&name, edges(label.upcast_ref()).0 + ink, left + 16.0);
        }
        if stacked {
            for field in std::iter::successors(text.next_sibling(), |field| field.next_sibling()) {
                if field.is_mapped() && !field.is::<gtk::Label>() {
                    same(&format!("{name} field"), edges(&field).0, left + 16.0);
                    same(&format!("{name} field end"), edges(&field).1, right - 16.0);
                }
            }
            continue;
        }
        let control = row.last_child().unwrap();
        let (start, end, _) = edges(&control);
        same(&format!("{name} control"), end, right - 16.0);
        assert!(
            start > left + 16.0,
            "{place}: {name} control covers its text"
        );
        let inside = descendants(&control).pop().unwrap();
        let line = match labels.as_slice() {
            [title] => title.upcast_ref(),
            _ => &text,
        };
        same(&format!("{name} centre"), edges(line).2, edges(&inside).2);
    }
}

#[test]
#[ignore = "run under an isolated D-Bus/Wayland session with tools/check-desktop.sh"]
fn settings_pages_save_validation_compact_layout_and_layer_surface() {
    load_fonts();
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
            let drawn = std::iter::repeat_with(|| {
                draw(&home.window);
                let snapshot = gtk::Snapshot::new();
                paintable.snapshot(
                    &snapshot,
                    f64::from(home.window.width()),
                    f64::from(home.window.height()),
                );
                snapshot.to_node()
            });
            let node = drawn.take(5).flatten().next().unwrap();
            home.window
                .renderer()
                .unwrap()
                .render_texture(node, None)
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
    let recent = home.stack.clone().upcast::<gtk::Widget>();
    let texts = |widget: &gtk::Widget| -> Vec<String> {
        descendants(widget)
            .iter()
            .filter_map(|widget| widget.downcast_ref::<gtk::Label>())
            .map(|label| label.text().into())
            .collect()
    };
    assert!(!texts(&recent).contains(&"Last dictation".into()));
    home.set_recent(&["copy-last", "clear-recordings"]);
    settle();
    let shown = texts(&recent);
    for (text, expected) in [
        ("Last dictation", true),
        ("Finished text", true),
        ("As first heard", false),
    ] {
        assert_eq!(shown.contains(&text.into()), expected, "{text}");
    }
    home.copied("copy-last");
    assert!(texts(&recent).contains(&"Copied".into()));
    (0..3).for_each(|_| settle());
    home.copied("copy-last");
    (0..3).for_each(|_| settle());
    assert!(texts(&recent).contains(&"Copied".into()));
    let row_shown = |name: &str| switch(name).parent().unwrap().get_visible();
    assert!(!row_shown("confidence_filtering"));
    switch("fuzzy_vocabulary").set_active(true);
    assert!(row_shown("confidence_filtering"));
    switch("fuzzy_vocabulary").set_active(false);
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
        check_alignment(&home, name);
        shot_page(name);
    }
    home.navigation
        .select_row(home.navigation.row_at_index(2).as_ref());
    switch("auto_correct").set_active(false);
    settle();
    assert!(
        texts(&home.stack.visible_child().unwrap())
            .iter()
            .any(|text| text.contains("above to use this"))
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
        home.notice.text(),
        "Could not paste. Copy it in Hype Flow under General."
    );
    assert!(home.notice.is_mapped());
    shot("error");
    home.navigation
        .select_row(home.navigation.row_at_index(4).as_ref());
    home.update("idle", "Download the speech model to get started", false);
    assert_eq!(home.badge.text(), "Setup needed");
    shot("setup-needed");
    home.update("idle", "Ready", true);
    assert_eq!(learned.active()[0].word, "niri");
    home.open("vocabulary");
    settle();
    let remove = button(home.stack.upcast_ref(), "Remove").unwrap();
    remove.grab_focus();
    remove.emit_clicked();
    assert!(learned.active().is_empty());
    assert!(button(home.stack.upcast_ref(), "Remove").is_none());
    settle();
    check_alignment(&home, "vocabulary with a removed word");
    shot_page("vocabulary-removed");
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
    press(gdk::Key::d, gdk::ModifierType::SHIFT_MASK);
    assert_eq!(
        capture.button.label().as_deref(),
        Some("Add Ctrl, Alt or Super")
    );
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
    shows("Add a name under Your words");
    assert!(
        !button(home.stack.upcast_ref(), "Start")
            .unwrap()
            .is_sensitive()
    );
    let Control::Text(names) = control("prompt") else {
        unreachable!()
    };
    let save_names = |text: &str| {
        names.set_text(text);
        assert_eq!(home.status.text(), "Changes not saved yet.");
        press(gdk::Key::s, gdk::ModifierType::CONTROL_MASK);
        assert_eq!(
            home.changes().unwrap(),
            saved.borrow().last().unwrap().clone()
        );
    };
    save_names("++, WhatsApp, Niri");
    click("Start");
    shows("Word 1 of 2");
    draw(&home.window);
    settle();
    let record = button(home.stack.upcast_ref(), "Record").unwrap();
    let bounds = record.compute_bounds(&home.stack).unwrap();
    assert!(bounds.y() + bounds.height() <= home.stack.height() as f32);
    for reading in ["What's up?", "", "WhatsApp.", "what's up"] {
        shows("say only “WhatsApp”");
        click("Record");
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
    shows("Word 2 of 2, recording 1 of 3");
    click("Record");
    home.update("recording", "Listening", true);
    home.update("done", "Recording too short · speak a little longer", true);
    shows("Speak a little longer. Say it again.");
    click("Record");
    home.window.set_visible(false);
    settle();
    assert_eq!(actions.borrow().last().unwrap(), "voice-cancel");
    home.update("recording", "Listening", true);
    home.window.present();
    settle();
    click("Start");
    shows("Word 2 of 2");
    let main = |text: &str| button(home.stack.upcast_ref(), text).unwrap();
    assert!(!main("Record").is_sensitive());
    home.update("idle", "Ready", true);
    click("Record");
    home.voice.ended("Hype Flow is busy · Wait a moment");
    shows("Wait a moment. Say it again.");
    click("Record");
    for state in ["recording", "transcribing", "starting", "recording"] {
        home.update(state, state, true);
    }
    main("Wait…").emit_clicked();
    assert_eq!(actions.borrow().last().unwrap(), "voice");
    let asked = actions.borrow().len();
    main("Wait…").emit_clicked();
    assert_eq!(actions.borrow().len(), asked);
    home.voice.heard("Niri.");
    shows("recording 2 of 3");
    home.update("idle", "Ready", true);
    save_names("Grafana, WhatsApp, Niri");
    click("Start");
    shows("Word 1 of 3");
    click("Skip");
    click("Skip");
    click("Skip");
    shows("You can do it again at any time.");
    shot("voice-setup-done");
    click("Remove");
    assert!(learned.alone().is_empty());
    let entries: Vec<_> = descendants(&home.stack)
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Entry>().ok())
        .collect();
    let [wanted, heard] = entries.as_slice() else {
        panic!("two boxes for a correction")
    };
    click("Add");
    shows("Fill in both boxes.");
    for (from, to) in [("open ai", "OpenAI"), ("محمد", "محمود")] {
        heard.set_text(from);
        wanted.set_text(to);
        click("Add");
        shows("Added below.");
        shows(&format!("Instead of “{from}”"));
    }
    assert_eq!(
        saved.borrow().last().unwrap().corrections,
        "open ai => OpenAI\nمحمد => محمود"
    );
    check_alignment(&home, "vocabulary with corrections");
    shot_page("vocabulary-corrections");
    click("Remove");
    click("Remove");
    assert_eq!(saved.borrow().last().unwrap().corrections, "");
    let before = saved.borrow().last().unwrap().clone();
    let rules: Vec<_> = (0..8)
        .map(|index| format!("wrong {index} => Right {index}"))
        .collect();
    home.saved(Config {
        corrections: rules.join("\n"),
        ..before.clone()
    });
    shows("3 more");
    check_alignment(&home, "vocabulary with many corrections");
    click("Show all");
    shows("Right 0");
    home.saved(before);
    home.open("advanced");
    settle();
    click("Delete…");
    let focus = || gtk::prelude::GtkWindowExt::focus(&home.window).unwrap();
    let keep = button(home.stack.upcast_ref(), "Keep").unwrap();
    assert_eq!(focus(), keep);
    click("Keep");
    assert!(!keep.is_visible());
    click("Delete…");
    assert_ne!(actions.borrow().last().unwrap(), "clear-recordings");
    click("Delete all");
    assert_eq!(actions.borrow().last().unwrap(), "clear-recordings");
    home.navigation.selected_row().unwrap().grab_focus();
    press(gdk::Key::Tab, gdk::ModifierType::empty());
    assert!(focus().is_ancestor(&home.stack));
    assert_eq!(home.stack.visible_child_name().as_deref(), Some("advanced"));
    let toggled = switch("trailing_space")
        .parent()
        .unwrap()
        .first_child()
        .unwrap();
    let controllers = toggled.observe_controllers();
    let click = (0..controllers.n_items())
        .find_map(|index| {
            controllers
                .item(index)?
                .downcast::<gtk::GestureClick>()
                .ok()
        })
        .unwrap();
    for active in [true, false] {
        click.emit_by_name::<()>("released", &[&1, &0.0, &0.0]);
        assert_eq!(switch("trailing_space").is_active(), active);
    }
    let hidden = || !home.window.is_visible();
    let close = || press(gdk::Key::w, gdk::ModifierType::CONTROL_MASK);
    switch("trailing_space").set_active(true);
    close();
    assert!(saved.borrow().last().unwrap().trailing_space);
    assert!(hidden());
    home.window.present();
    settle();
    names.set_text(&"x".repeat(81));
    close();
    settle();
    assert!(home.window.is_visible());
    shows("is too long");
    assert!(home.notice.text().contains("Close again to leave"));
    close();
    assert!(hidden());
    home.window.present();
    settle();
    names.set_text("");
    home.show_save("saving");
    close();
    assert!(!hidden());
    home.saved(home.changes().unwrap());
    settle();
    assert!(hidden());
    home.window.present();
    settle();
    switch("trailing_space").set_active(false);
    save_names("");
    saved.borrow_mut().clear();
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
    assert!(!home.download_button.is_visible() && !home.save_button.is_sensitive());
    for (key, control) in &home.controls {
        match (key.as_str(), control) {
            ("prompt", Control::Text(buffer)) => buffer.set_text("नमस्ते, niri"),
            ("paste", Control::Switch(switch)) => switch.set_active(false),
            ("vocabulary_boosting", Control::Switch(switch)) => assert!(switch.is_sensitive()),
            ("boost_score", Control::Choice(dropdown, _)) => {
                assert!(!dropdown.is_mapped());
                dropdown.set_selected(2);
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
    assert_eq!(config.boost_score, 2.5);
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
    assert!(!home.download_button.is_visible());
    home.progress("Downloading… 25%");
    home.navigation
        .select_row(home.navigation.row_at_index(4).as_ref());
    shot("model-downloading");
    home.set_downloading(false);
    assert!(home.download_button.is_sensitive());
    let many: Vec<_> = (0..101).map(|index| format!("name{index}")).collect();
    names.set_text(&many.join(", "));
    assert!(!home.save_button.has_css_class("saved"));
    home.open("general");
    home.save_button.emit_clicked();
    settle();
    assert_eq!(saved.borrow().len(), 2);
    shows("Use at most 100 words. You have 101.");
    draw(&home.window);
    let page = descendants(&home.stack.visible_child().unwrap());
    let editor = page.iter().find(|field| field.has_css_class("text-editor"));
    assert!(editor.unwrap().height() > 160);
    shot("names-too-many");
    home.update("recording", "Listening", true);
    home.update("idle", "Ready", true);
    shows("You have 101.");
    names.set_text("नमस्ते, niri");
    assert!(!texts(&recent).iter().any(|text| text.contains("You have")));
    home.saved(Config {
        model: "/test/parakeet-110m-en-int8".into(),
        feature_dim: 80,
        vocabulary_boosting: false,
        ..config
    });
    assert!(!switch("vocabulary_boosting").is_active());
    assert!(!switch("vocabulary_boosting").is_sensitive());
    home.update("error", "Test error details", true);
    assert_eq!(home.notice.text(), "Test error details");
    assert_eq!(home.badge.text(), "Needs attention");
    home.resize_layout(660);
    let first_page = home.navigation.row_at_index(0).unwrap();
    assert!(first_page.has_tooltip());
    home.update("idle", "Ready", true);
    home.window.set_default_size(620, 680);
    for _ in 0..20 {
        if home.window.width() != 620 {
            draw(&home.window);
        }
    }
    for (name, _, _) in PAGES {
        home.open(name);
        settle();
        assert_eq!(home.window.width(), 620);
        check_alignment(&home, &format!("narrow {name}"));
        shot_page(&format!("{name}-narrow"));
    }
    home.window.set_default_size(960, 680);
    settle();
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
