use crate::{
    process::{run_command, run_command_until, run_command_without_stderr},
    vocabulary::whitespace,
};
use anyhow::{Result, bail, ensure};
use serde_json::Value;
use std::{
    env,
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    os::{fd::AsRawFd, unix::net::UnixStream},
    process::Command,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

const TERMINALS: &[&str] = &[
    "konsole",
    "gnome-terminal",
    "terminal",
    "kitty",
    "alacritty",
    "terminator",
    "xterm",
    "urxvt",
    "rxvt",
    "tilix",
    "terminology",
    "wezterm",
    "foot",
    "st",
    "yakuake",
    "ghostty",
    "guake",
    "tilda",
    "hyper",
    "tabby",
    "sakura",
    "warp",
    "termius",
    "waveterm",
    "ptyxis",
    "kgx",
    "org.gnome.console",
    "cosmicterm",
    "xst",
    "stterm",
];
const RESTORE_DELAY: Duration = Duration::from_secs(3);
const PASTE_READ: Duration = Duration::from_millis(500);
// The address bar of Chromium and VS Code read the clipboard in the background, so an early Return overtakes the paste.
const SUBMIT_DELAY: Duration = Duration::from_millis(150);
const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(3);
const RELEASE_MINIMUM: Duration = Duration::from_millis(50);
const RELEASE_FALLBACK: Duration = Duration::from_millis(180);
const MOVE_NOTICE: Duration = Duration::from_millis(500);
const COPIED_TEXT_LIMIT: usize = 20_000;
const TEXT_MIME: &str = "text/plain;charset=utf-8";
struct Selection {
    generation: u64,
    pending: Option<Pending>,
    own: Vec<u8>,
    pasted: Option<Instant>,
}

struct Pending {
    original: Clipboard,
    transcript: String,
    generation: u64,
}

static SELECTION: Mutex<Selection> = Mutex::new(Selection {
    generation: 0,
    pending: None,
    own: Vec::new(),
    pasted: None,
});
static PRIMARY: Mutex<Selection> = Mutex::new(Selection {
    generation: 0,
    pending: None,
    own: Vec::new(),
    pasted: None,
});
static MOVED: Mutex<Option<(Value, u64, Instant)>> = Mutex::new(None);
static RESTORERS: Mutex<Vec<thread::JoinHandle<()>>> = Mutex::new(Vec::new());

fn selection_state(primary: bool) -> &'static Mutex<Selection> {
    if primary { &PRIMARY } else { &SELECTION }
}

fn socket_focused_window() -> Option<Value> {
    let mut stream = UnixStream::connect(env::var_os("NIRI_SOCKET")?).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    stream.write_all(b"\"FocusedWindow\"\n").ok()?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).ok()?;
    let mut reply: Value = serde_json::from_str(&reply).ok()?;
    Some(reply.get_mut("Ok")?.get_mut("FocusedWindow")?.take())
}

pub fn focused_window() -> Option<Value> {
    let window = socket_focused_window().or_else(|| {
        let output = run_command(
            Command::new("niri").args(["msg", "--json", "focused-window"]),
            None,
            Duration::from_secs(2),
        )
        .ok()?;
        if !output.status.success() {
            return None;
        }
        serde_json::from_slice(&output.stdout).ok()
    })?;
    window_id(&window)?;
    Some(window)
}

pub fn window_at(pressed: Instant) -> Option<Value> {
    let window = focused_window()?;
    let moved = MOVED.lock().unwrap_or_else(|error| error.into_inner());
    let before = moved.as_ref().filter(|(_, id, at)| {
        window_id(&window) == Some(*id) && pressed.saturating_duration_since(*at) < MOVE_NOTICE
    });
    Some(before.map_or(window, |(before, ..)| before.clone()))
}

pub fn is_terminal(app_id: &str) -> bool {
    let app_id = app_id.to_lowercase();
    TERMINALS.iter().any(|name| {
        if name.len() > 2 {
            app_id.contains(name)
        } else {
            app_id
                .split(|character: char| !character.is_ascii_alphanumeric())
                .any(|word| word == *name)
        }
    })
}

pub fn use_shift_insert(app_id: &str) -> bool {
    matches!(
        app_id.to_ascii_lowercase().as_str(),
        "code"
            | "code-insiders"
            | "code - insiders"
            | "code-oss"
            | "code - oss"
            | "com.microsoft.vscode"
            | "com.microsoft.vscodeinsiders"
            | "cursor"
            | "com.todesktop.230313mzl4w4u92"
            | "codium"
            | "vscodium"
            | "com.vscodium.codium"
    )
}

fn window_id(window: &Value) -> Option<u64> {
    window.get("id")?.as_u64()
}

fn same_focus(id: u64) -> bool {
    focused_window().as_ref().and_then(window_id) == Some(id)
}

fn refocus(id: u64) -> bool {
    *MOVED.lock().unwrap_or_else(|error| error.into_inner()) =
        focused_window().map(|before| (before, id, Instant::now()));
    let result = run_command(
        Command::new("niri").args(["msg", "action", "focus-window", "--id", &id.to_string()]),
        None,
        Duration::from_secs(2),
    );
    if result.is_ok_and(|output| output.status.success()) {
        thread::sleep(Duration::from_millis(100));
        return same_focus(id);
    }
    false
}

fn write_clipboard(args: &[&str], data: Option<&[u8]>) -> Result<()> {
    let mut command = Command::new("wl-copy");
    command.env("CLIPBOARD_STATE", "sensitive");
    // wl-copy keeps stderr open in the daemon that owns the clipboard.
    let output = run_command_without_stderr(command.args(args), data, CLIPBOARD_TIMEOUT)?;
    ensure!(
        output.status.success(),
        "wl-copy failed with {}. Hype Flow needs wl-clipboard 2.3 or newer",
        output.status
    );
    Ok(())
}

fn copy_selection(text: &str, primary: bool) -> Result<()> {
    let args = ["--primary", "--sensitive", "--type", TEXT_MIME];
    write_clipboard(&args[if primary { 0 } else { 1 }..], Some(text.as_bytes()))
}

pub fn copy_text(text: &str, primary: bool) -> Result<()> {
    let mut selection = selection_state(primary)
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    replace_selection(text, primary, false, &mut selection)?;
    Ok(())
}

enum Clipboard {
    Empty,
    Secret,
    Content {
        kind: String,
        data: Vec<u8>,
        own: bool,
    },
}

impl Clipboard {
    fn copied_text(&self) -> Option<String> {
        match self {
            Self::Content {
                kind,
                data,
                own: false,
            } if kind.starts_with("text/plain") && data.len() <= COPIED_TEXT_LIMIT => {
                String::from_utf8(data.clone()).ok()
            }
            _ => None,
        }
    }
}

fn read_selection(kind: &str, primary: bool) -> Option<Vec<u8>> {
    let mut command = Command::new("wl-paste");
    if primary {
        command.arg("--primary");
    }
    let output = run_command(
        command.args(["--no-newline", "--type", kind]),
        None,
        CLIPBOARD_TIMEOUT,
    )
    .ok()?;
    output.status.success().then_some(output.stdout)
}

fn previous_selection(primary: bool, own: &[u8]) -> Option<Clipboard> {
    let mut command = Command::new("wl-paste");
    if primary {
        command.arg("--primary");
    }
    let listing = run_command(
        command.args(["--list-types"]).env("LC_ALL", "C"),
        None,
        CLIPBOARD_TIMEOUT,
    )
    .ok()?;
    if !listing.status.success() {
        return (String::from_utf8_lossy(&listing.stderr).trim() == "Nothing is copied")
            .then_some(Clipboard::Empty);
    }
    let names = std::str::from_utf8(&listing.stdout).ok()?;
    let mut names = names.split_whitespace();
    let secret = names
        .clone()
        .any(|name| name == "x-kde-passwordManagerHint");
    let Some(kind) = names
        .clone()
        .find(|name| *name == "x-special/gnome-copied-files")
        .or_else(|| names.clone().find(|name| name.starts_with("text/plain")))
        .or_else(|| names.clone().find(|name| name.starts_with("image/")))
        .or_else(|| names.next())
    else {
        return Some(Clipboard::Empty);
    };
    let data = read_selection(kind, primary)?;
    if secret && data != own {
        return Some(Clipboard::Secret);
    }
    Some(Clipboard::Content {
        kind: kind.to_owned(),
        data,
        own: secret,
    })
}

fn still_selected(transcript: &str, primary: bool) -> bool {
    read_selection("text", primary).as_deref() == Some(transcript.as_bytes())
}

fn replace_selection(
    text: &str,
    primary: bool,
    preserve: bool,
    selection: &mut Selection,
) -> Result<Option<Clipboard>> {
    let inherited = preserve
        && selection
            .pending
            .as_ref()
            .is_some_and(|pending| still_selected(&pending.transcript, primary));
    let previous = if preserve && !inherited {
        previous_selection(primary, &selection.own)
    } else {
        None
    };
    copy_selection(text, primary)?;
    selection.own = text.into();
    let previous = if inherited {
        selection.pending.take().map(|pending| pending.original)
    } else {
        previous
    };
    selection.pending = None;
    selection.generation = selection.generation.wrapping_add(1);
    Ok(previous)
}

fn restore_after_paste(
    previous: Option<Clipboard>,
    transcript: String,
    selection: &mut Selection,
    primary: bool,
) {
    selection.pasted = Some(Instant::now());
    let Some(previous) = previous else { return };
    let generation = selection.generation;
    selection.pending = Some(Pending {
        original: previous,
        transcript,
        generation,
    });
    let handle = thread::spawn(move || {
        thread::sleep(RESTORE_DELAY);
        let mut selection = selection_state(primary)
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if selection
            .pending
            .as_ref()
            .is_none_or(|pending| pending.generation != generation)
        {
            return;
        }
        let pending = selection.pending.take().expect("matching pending restore");
        if !still_selected(&pending.transcript, primary) {
            return;
        }
        let _ = match pending.original {
            Clipboard::Empty | Clipboard::Secret => {
                let args = ["--primary", "--clear"];
                write_clipboard(&args[if primary { 0 } else { 1 }..], None)
            }
            Clipboard::Content { kind, data, own } => {
                let mut args = vec!["--type", &kind];
                if own {
                    args.insert(0, "--sensitive");
                }
                if primary {
                    args.insert(0, "--primary");
                }
                let written = write_clipboard(&args, Some(&data));
                if own {
                    selection.own = data;
                }
                written
            }
        };
    });
    let mut restorers = RESTORERS.lock().unwrap_or_else(|error| error.into_inner());
    restorers.retain(|restorer| !restorer.is_finished());
    restorers.push(handle);
}

pub fn finish_pending() {
    let handles = std::mem::take(&mut *RESTORERS.lock().unwrap_or_else(|error| error.into_inner()));
    for handle in handles {
        let _ = handle.join();
    }
}

fn type_keys(args: &[&str], cancelled: &impl Fn() -> bool) -> Result<()> {
    let output = run_command_until(
        Command::new("wtype").args(args),
        None,
        Duration::from_secs(3),
        true,
        cancelled,
    )?;
    ensure!(
        output.status.success(),
        "wtype failed with {}",
        output.status
    );
    Ok(())
}

const KEY_BITMAP_BYTES: usize = 96;
const MODIFIER_KEYS: &[usize] = &[29, 42, 54, 56, 97, 100, 125, 126];

fn key_pressed(bitmap: &[u8; KEY_BITMAP_BYTES], key: usize) -> bool {
    bitmap[key / 8] & (1 << (key % 8)) != 0
}

fn keyboard_devices() -> Option<Vec<File>> {
    let mut keyboards = Vec::new();
    for entry in fs::read_dir("/dev/input").ok()? {
        let entry = entry.ok()?;
        if !entry.file_name().to_str()?.starts_with("event") {
            continue;
        }
        let device = File::open(entry.path()).ok()?;
        let mut supported = [0u8; KEY_BITMAP_BYTES];
        // Linux EVIOCGBIT(EV_KEY, 96), read capabilities without consuming events.
        if unsafe {
            libc::ioctl(
                device.as_raw_fd(),
                0x80604521 as libc::c_ulong,
                supported.as_mut_ptr(),
            )
        } < 0
        {
            return None;
        }
        if key_pressed(&supported, 30) && key_pressed(&supported, 44) && key_pressed(&supported, 28)
        {
            keyboards.push(device);
        }
    }
    (!keyboards.is_empty()).then_some(keyboards)
}

fn modifiers_down(keyboards: &[File]) -> Option<bool> {
    let mut held = false;
    for device in keyboards {
        let mut pressed = [0u8; KEY_BITMAP_BYTES];
        // Linux EVIOCGKEY(96); this does not require grabbing the keyboard.
        if unsafe {
            libc::ioctl(
                device.as_raw_fd(),
                0x80604518 as libc::c_ulong,
                pressed.as_mut_ptr(),
            )
        } < 0
        {
            return None;
        }
        held |= MODIFIER_KEYS.iter().any(|&key| key_pressed(&pressed, key));
    }
    Some(held)
}

fn wait_release(
    probe: impl Fn() -> Option<bool>,
    paused: &impl Fn() -> bool,
    cancelled: &impl Fn() -> bool,
    mut minimum: Duration,
    maximum: Duration,
    mut fallback: Duration,
) -> Result<()> {
    let mut started = Instant::now();
    let mut readable = true;
    loop {
        ensure!(!cancelled(), "Clipboard delivery cancelled");
        if paused() {
            (started, minimum, fallback) = (Instant::now(), RELEASE_MINIMUM, RELEASE_FALLBACK);
            thread::sleep(Duration::from_millis(15));
            continue;
        }
        let held = if readable { probe() } else { None };
        readable &= held.is_some();
        let elapsed = started.elapsed();
        if readable && elapsed >= minimum && held == Some(false) || !readable && elapsed >= fallback
        {
            return Ok(());
        }
        ensure!(
            elapsed < maximum,
            "Paste cancelled: shortcut modifiers are still pressed"
        );
        thread::sleep(Duration::from_millis(15));
    }
}

fn wait_for_modifiers(
    enabled: bool,
    stopped: Instant,
    paused: &impl Fn() -> bool,
    cancelled: &impl Fn() -> bool,
) -> Result<()> {
    let keyboards = enabled.then(keyboard_devices).flatten();
    wait_release(
        || keyboards.as_deref().and_then(modifiers_down),
        paused,
        cancelled,
        RELEASE_MINIMUM.saturating_sub(stopped.elapsed()),
        Duration::from_millis(1500),
        RELEASE_FALLBACK.saturating_sub(stopped.elapsed()),
    )
}

pub fn deliver(
    text: &str,
    target: Option<&Value>,
    paste: bool,
    trailing_space: bool,
    press_enter: bool,
    cancelled: impl Fn() -> bool,
) -> Result<String> {
    deliver_guarded_until(
        text,
        target,
        paste,
        trailing_space,
        press_enter,
        false,
        Instant::now(),
        &mut None,
        || false,
        cancelled,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn deliver_guarded_until(
    text: &str,
    target: Option<&Value>,
    paste: bool,
    trailing_space: bool,
    press_enter: bool,
    modifier_release_guard: bool,
    stopped: Instant,
    copied: &mut Option<String>,
    paused: impl Fn() -> bool,
    cancelled: impl Fn() -> bool,
) -> Result<String> {
    ensure!(!cancelled(), "Clipboard delivery cancelled");
    let mut transcript = text.to_owned();
    if trailing_space && !text.ends_with(whitespace) {
        transcript.push(' ');
    }
    let mut selection = SELECTION.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(pasted) = selection.pasted {
        thread::sleep(PASTE_READ.saturating_sub(pasted.elapsed()));
    }
    ensure!(!cancelled(), "Clipboard delivery cancelled");
    let previous = replace_selection(&transcript, false, paste, &mut selection)?;
    *copied = previous.as_ref().and_then(Clipboard::copied_text);
    if !paste {
        copy_text(&transcript, true)?;
        return Ok("Copied".to_owned());
    }
    let settle = || wait_for_modifiers(modifier_release_guard, stopped, &paused, &cancelled);
    let waited = settle();
    if cancelled() {
        restore_after_paste(previous, transcript, &mut selection, false);
        bail!("Clipboard delivery cancelled");
    }
    waited?;
    let id = target.and_then(window_id);
    let app_id = target
        .and_then(|window| window.get("app_id"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let terminal = is_terminal(app_id);
    let shift_insert = use_shift_insert(app_id);
    let focused = || {
        id.is_some_and(|id| {
            loop {
                let there = same_focus(id) || !paused() && refocus(id);
                if !paused() {
                    return there;
                }
                if settle().is_err() || !still_selected(&transcript, shift_insert) {
                    return false;
                }
            }
        })
    };
    let unpasted = || {
        if still_selected(&transcript, false) {
            "Copied · paste it where you need it".to_owned()
        } else {
            "Not pasted · copy it in Hype Flow under General".to_owned()
        }
    };
    if !shift_insert && !(still_selected(&transcript, false) && focused()) {
        copy_text(&transcript, true)?;
        return Ok(unpasted());
    }
    ensure!(!cancelled(), "Clipboard delivery cancelled");
    if shift_insert {
        let mut primary = PRIMARY.lock().unwrap_or_else(|error| error.into_inner());
        let previous_primary = replace_selection(&transcript, true, true, &mut primary)?;
        if !still_selected(&transcript, false) {
            return Ok("Not pasted · copy it in Hype Flow under General".to_owned());
        }
        let pasted: Result<bool> = (|| {
            ensure!(!cancelled(), "Clipboard delivery cancelled");
            if !still_selected(&transcript, true) || !focused() {
                return Ok(false);
            }
            type_keys(&["-M", "shift", "-k", "Insert", "-m", "shift"], &cancelled)?;
            Ok(true)
        })();
        restore_after_paste(previous_primary, transcript.clone(), &mut primary, true);
        if !pasted? {
            return Ok(unpasted());
        }
    } else if terminal {
        type_keys(
            &[
                "-M", "ctrl", "-M", "shift", "-P", "v", "-p", "v", "-m", "shift", "-m", "ctrl",
            ],
            &cancelled,
        )?;
    } else {
        type_keys(
            &["-M", "ctrl", "-P", "v", "-p", "v", "-m", "ctrl"],
            &cancelled,
        )?;
    }
    let unsaved = matches!(previous, None | Some(Clipboard::Secret));
    restore_after_paste(previous, transcript, &mut selection, false);
    let submitted = if press_enter && !terminal {
        thread::sleep(SUBMIT_DELAY);
        if settle().is_ok() && id.is_some_and(same_focus) && !cancelled() {
            type_keys(&["-k", "Return"], &cancelled).is_ok()
        } else {
            false
        }
    } else {
        false
    };
    let message = if submitted {
        "Pasted and sent"
    } else {
        "Pasted"
    };
    Ok(if unsaved {
        format!("{message} · replaced what you had copied")
    } else {
        message.to_owned()
    })
}

#[cfg(test)]
mod modifier_tests {
    use super::*;

    #[test]
    fn modifier_bitmap_covers_both_sides_without_ordinary_keys() {
        let mut bitmap = [0u8; KEY_BITMAP_BYTES];
        bitmap[30 / 8] |= 1 << (30 % 8);
        assert!(!MODIFIER_KEYS.iter().any(|&key| key_pressed(&bitmap, key)));
        for &key in MODIFIER_KEYS {
            bitmap[key / 8] |= 1 << (key % 8);
            assert!(key_pressed(&bitmap, key));
            bitmap[key / 8] &= !(1 << (key % 8));
        }
    }

    #[test]
    fn modifier_wait_requires_release_and_honors_cancellation() {
        let timeout = Duration::from_millis(25);
        assert!(
            wait_release(
                || Some(true),
                &|| false,
                &|| false,
                Duration::ZERO,
                timeout,
                timeout
            )
            .is_err()
        );
        assert!(
            wait_release(
                || Some(false),
                &|| false,
                &|| true,
                Duration::ZERO,
                timeout,
                timeout
            )
            .is_err()
        );
        assert!(
            wait_release(
                || Some(false),
                &|| false,
                &|| false,
                Duration::ZERO,
                timeout,
                timeout
            )
            .is_ok()
        );
    }

    #[test]
    fn unreadable_keyboard_uses_fallback_wait() {
        let started = Instant::now();
        let fallback = Duration::from_millis(15);
        wait_release(
            || None,
            &|| false,
            &|| false,
            Duration::ZERO,
            Duration::from_secs(1),
            fallback,
        )
        .unwrap();
        assert!(started.elapsed() >= fallback);
    }

    #[test]
    fn a_paused_paste_waits_for_the_key_release_however_long_it_takes() {
        let started = Instant::now();
        let paused = || started.elapsed() < Duration::from_millis(100);
        let probe = || {
            assert!(!paused());
            Some(false)
        };
        let timeout = Duration::from_millis(80);
        wait_release(probe, &paused, &|| false, Duration::ZERO, timeout, timeout).unwrap();
        assert!(!paused());
    }

    #[test]
    fn fallback_wait_counts_from_the_stop_shortcut() {
        let started = Instant::now();
        let stopped = started.checked_sub(Duration::from_secs(1)).unwrap();
        wait_for_modifiers(false, stopped, &|| false, &|| false).unwrap();
        assert!(started.elapsed() < Duration::from_millis(180));
    }
}
