<a id="readme-top"></a>

<div align="center">

<img src="docs/assets/readme/banner.png" alt="Hype Flow: you talk, it types. Offline dictation for niri. Your voice never leaves your computer." width="100%" />

<h1>Hype Flow</h1>

**Press a key, speak, press it again. Clean text lands in the window you were in.**

[![Build](https://img.shields.io/github/actions/workflow/status/Dijo-404/hype_flow/ci.yml?branch=main&style=flat-square&label=build&labelColor=0a0a0a&color=4176e6)](https://github.com/Dijo-404/hype_flow/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-4176e6?style=flat-square&labelColor=0a0a0a)](LICENSE)
![Rust](https://img.shields.io/badge/built_with-Rust-4176e6?style=flat-square&labelColor=0a0a0a)
![Linux x86_64](https://img.shields.io/badge/Linux-x86__64-4176e6?style=flat-square&labelColor=0a0a0a)

[Quick start](#quick-start) · [How it works](#how-it-works) · [Measured](#measured) · [Known limits](#known-limits) · [Reference](#reference) · [Documentation](#documentation)

</div>

<br />

Hype Flow is a native Linux dictation app for [niri](https://github.com/YaLTeR/niri), a tiling Wayland desktop. It turns English speech into text on your own CPU, with no account and no cloud. It fixes small slips, writes numbers as digits, and learns the names you correct.

<table>
  <tr>
    <td width="33%" valign="top">
      <img src="docs/assets/readme/bar.gif" alt="The recording bar listens, works, and shows a check mark as the sentence appears in a text field" width="100%" />
      <br /><b>Stay in your app</b><br />
      A small bar shows that it is listening. Click it to finish, or right-click to cancel. Your text field keeps the focus.
    </td>
    <td width="33%" valign="top">
      <img src="docs/assets/readme/names.png" alt="A list of names, and a correction that turns open ai into OpenAI" width="100%" />
      <br /><b>Your names, spelled right</b><br />
      List them to get their capitals right. If one is misheard, correct it in the pasted text and copy it, and Hype Flow learns it.
    </td>
    <td width="33%" valign="top">
      <img src="docs/assets/readme/clean.png" alt="Three examples of what was said and what was written" width="100%" />
      <br /><b>Clean text</b><br />
      Filler words and stutters are removed, and many small grammar mistakes are fixed. The settings keep the last text as first heard.
    </td>
  </tr>
</table>

- **Keep talking.** Start the next dictation while the last one is still being written. Each text goes to its own window, in order.
- **Speak for up to five minutes.** Finished parts are decoded while you talk, so the wait at the end stays short.
- **Light when idle.** It starts at login. The speech model loads during your first recording and unloads after 10 idle minutes by default. The next dictation then takes a few seconds longer.
- **You choose if audio is saved.** It stays in memory unless you turn on history or recovery.

## Quick start

You need Linux x86_64 with niri 25.11 or newer, GTK 4.14 or newer, and about 2 GB of free disk for setup, plus room for the Rust build. See the [full list](#requirements). On Arch Linux:

```bash
sudo pacman -S --needed base-devel git rust gtk4 gtk4-layer-shell \
  pipewire pipewire-audio wireplumber wl-clipboard wtype bubblewrap
git clone https://github.com/Dijo-404/hype_flow.git
cd hype_flow
make install

~/.local/bin/hype-flow --setup  # Download the model and set up niri shortcuts and autostart.
~/.local/bin/hype-flow          # Open the settings from your niri session.
```

Setup downloads the speech model (about 500 MB, 660 MB unpacked). The app then downloads the grammar model (440 MB) in the background, and dictation works without it.

Setup also adds one `include` line to your niri config and saves a backup. If that config is a symlink, or a shortcut is already used, setup stops after the download and tells you what to change. Then run `--setup` again.

1. Focus a text field and press **Alt+Space**.
2. Speak when you hear the start sound.
3. Press **Alt+Space** again to transcribe and paste. Press **Super+Ctrl+Escape** to cancel.
4. Press **Alt+Space** again right away for the next sentence, even while the last one is still being written. Each text goes to its own window, in the order you spoke.

| Key                   | Action                                                     |
| :-------------------- | :--------------------------------------------------------- |
| **Alt+Space**         | Start or finish recording.                                 |
| **Super+Ctrl+Escape** | Cancel dictation.                                          |
| **Ctrl+S**            | In the settings window: save changes.                      |
| **Ctrl+W**            | In the settings window: close it. Dictation keeps running. |
| **Ctrl+Q**            | In the settings window: quit Hype Flow.                    |

<details>
<summary><b>What the install and setup do</b></summary>

<br />

`make install` puts the app, recognizer, and evaluator under `~/.local/bin`, adds **Hype Flow** to your launcher, and adds a `HypeFlow` systemd user service. On other distributions, install the equivalent dependencies from [Requirements](#requirements) before running `make install`.

Setup verifies the model and native runtime before activation. On CPUs with AVX-VNNI or AVX-512 VNNI, it also rebuilds the model's encoder locally, which makes decoding faster and lowers memory use. The app then downloads the grammar model (440 MB) in the background; dictation works without it. Running `--setup` again upgrades an older install. Dictation is off until setup finishes, because this version needs the new speech worker. You can also download the model under **Speech model** and add bindings with **Shortcuts → Turn on the shortcuts**. After the download, Hype Flow opens that page for you if the shortcuts are not on yet.

</details>

<details>
<summary><b>Install with Hype Niri</b></summary>

<br />

Use the `hype-flow` option in the Hype Niri installer to set up the application, speech model, shortcuts, and background startup. [Hype Niri](https://github.com/Dijo-404/hype_niri)

</details>

<p align="center">
  <img src="docs/assets/settings.png" alt="Hype Flow's General settings with dictation and microphone controls" width="820" />
</p>

## How it works

```mermaid
flowchart LR
    A["PipeWire capture"] --> B["Pause-aware audio chunks"]
    B --> C["Parakeet CPU worker"]
    C --> D["Text cleanup"]
    D --> E["Wayland clipboard and paste"]
```

1. **Record.** PipeWire captures your voice. Hype Flow prefers to cut long speech at pauses.
2. **Recognize.** A separate Rust process runs Parakeet Unified English 0.6B on the CPU. It has no network access when bubblewrap can isolate it.
3. **Clean up.** Small local models and rules add missing full stops and fix grammar, stutters, numbers, and your names.
4. **Paste.** Hype Flow returns to the window where you started, checks it, and pastes. If that window closed, the text waits on your clipboard.

<details>
<summary><b>More detail</b></summary>

<br />

The app sends PCM audio to the Rust worker through anonymous pipes. It decodes completed pieces during capture and processes the final piece when you stop. A short pause also starts decoding the words so far and checking their grammar, so the text is often ready when you stop. If you go on speaking, that early result is dropped. Your `transcript-hook` runs only on the final text. The 110M CTC profile preserves internal pauses and uses a fixed 32 ms lead-in when silence cutting is enabled. After cleanup, Hype Flow returns focus to the original window and verifies it before pasting. If that window closed, Hype Flow copies the transcript.

When a full stop is missing between two pieces, or at a clear pause in a long stretch without one, Hype Flow adds one if a small punctuation model agrees.

</details>

## Measured

These results come from public recordings and test sentences. Your voice, microphone, and computer will differ.

| What                                                         | Result                                                                                                                                           |
| :----------------------------------------------------------- | :----------------------------------------------------------------------------------------------------------------------------------------------- |
| **Word errors**                                              | About 6% on 1,400 public clips, not counting capitals and punctuation                                                                            |
| **Grammar mistakes**                                         | 118 of 178 sentences written for this test were fully corrected. None of 255 correct sentences changed, but 16 of 791 chosen to be difficult did |
| **Wait after you stop**                                      | 0.16 s on average in a simulation where recording stops 0.7 s after the last word. Longer in noise                                               |
| **Peak memory while in use**                                 | About 1 GB for the whole app on CPUs with AVX-VNNI or AVX-512 VNNI                                                                               |
| **Names invented from silence, with Listen for my words on** | 12 in 2,848 clips of silence, noise, and very faint or distant speech, with a ten-word name list                                                 |

Methods, full tables, and the tests that went badly are in the [evaluation guide](docs/eval-results/README.md) and the [implementation status](docs/status.md).

<details>
<summary><b>Disk and memory for each model</b></summary>

<br />

On CPUs with AVX-VNNI or AVX-512 VNNI, the speech and punctuation models take about 671 MB on disk, and the grammar model about 114 MB more. The whole app peaks at about 1 GB of memory while it transcribes. On other CPUs the speech worker alone peaked at about 1.2 GB, measured without the grammar model.

The 110M models take about 140 to 145 MB on disk, and their worker peaked at about 480 MB, also without the grammar model.

</details>

## Known limits

- **English only, on Linux x86_64 with niri.**
- **Older CPUs need more memory.** Run `grep -cE 'avx_vnni|avx512_vnni' /proc/cpuinfo`. If it prints 0, the speech process alone needs about 1.2 GB.
- **Sentences spoken without a pause can stay joined.** A missing full stop is added only at a clear pause.
- **A listed name can be missed.** With **Listen for my words** on, the check that stops invented names sometimes drops a real one, such as “Claude” written as “cord”.
- **Some grammar fixes are wrong.** “Your going first is fine with me” becomes “You’re going first is fine with me”.
- Recordings shorter than 0.3 seconds are ignored. If your microphone is muted, Hype Flow tells you.
- Hype Flow pastes with **Ctrl+V**, with **Ctrl+Shift+V** in known terminals, and with **Shift+Insert** in VS Code, VSCodium, and Cursor. If an app needs another key, turn off **Paste the text for me** and paste yourself.
- Vocabulary boosting and the optional noise and confidence controls can affect accuracy and latency. Use your own recordings to compare settings. [Benchmark results](docs/eval-results/README.md)

## Privacy

Recognition runs on your computer. Hype Flow uses the network only to download its models and speech runtime, and it checks their checksums. Audio is not saved unless you turn that on.

The latest text is kept until you quit or dictate again. To learn names, Hype Flow compares text you copied with your last five dictations when you paste the next one, and saves the corrected words on this computer. You can turn this off under **Vocabulary → Learned words**.

<details>
<summary><b>Everything it stores and touches</b></summary>

<br />

- Setup and the app download the models and check their checksums. The app sends nothing else over the network. Recognition runs locally. The worker uses a bubblewrap network namespace when available. Check `$XDG_RUNTIME_DIR/hype-flow/backend.log` for its sandbox status.
- The latest transcripts are stored in mode-0600 runtime files until app exit or replacement. The notch receives recording state and microphone levels over session D-Bus. Transcript text stays with Hype Flow.
- Hype Flow marks dictated text on the clipboard as sensitive. Clipboard managers may retain copied text. After automatic paste, Hype Flow waits 3 seconds and restores the previous clipboard and, for supported editors, the primary selection unless they changed. A copied password is cleared instead of being put back. A copied picture comes back too, and files copied in a file manager come back as files, without their path as text. Copy-only delivery leaves the transcript on the clipboard.
- When you paste a dictation, Hype Flow compares the text you had copied with your last five dictations, which it keeps in memory for this. It saves the misheard word, your correction, the word beside it when both are everyday words, a count, and the last day it was used, on this computer, even after one correction. Removed words stay on a blocked list until **Forget all…**. It skips text marked as a password. Recordings made for **Single words** are never saved, pasted, or passed to your transcript hook; only the pairs you accept are kept. Turn this off under **Vocabulary → Learned words**.
- Retrying a failed or saved recording under **Advanced → Saved recordings** copies the result for review. Switch off both options under **Advanced → Saved recordings** to stop saving audio. Use **Delete…** there to remove existing recordings.
- An optional executable at `~/.config/hype-flow/transcript-hook` receives cleaned text on standard input. Its output replaces the paste text. If it starts a background job, send the output of that job to `/dev/null`, or the paste waits for it. The file must belong to you and be writable only by you. A failure or 30-second timeout falls back to the cleaned text.

</details>

## Reference

### Requirements

| Requirement   | Details                                                                                                                                                    |
| :------------ | :--------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **OS**        | Linux x86_64 with a niri 25.11 or newer Wayland session and a session D-Bus                                                                                |
| **Build**     | Current stable Rust, Cargo, Make, a C toolchain, and pkg-config                                                                                            |
| **Desktop**   | GTK 4.14 or newer, gtk4-layer-shell, PipeWire with `pw-record` and a session manager such as WirePlumber, wl-clipboard 2.3 or newer, wtype, and bubblewrap |
| **Free disk** | 2 GB for the first setup, or 1.4 GB on CPUs without AVX-VNNI or AVX-512 VNNI. The grammar model then needs 550 MB for a short time                         |
| **Optional**  | `playerctl` to pause and resume media, Python 3.11 or newer for evaluation tooling, and PyGObject for desktop tests                                        |

### Everyday use

<details>
<summary><b>Correct the way a name is written</b></summary>

<br />

In **Vocabulary → Corrections**, enter what it wrote and what it should write. The correction applies at once and appears below, where you can remove it. For an everyday word, enter the word beside it too, such as `grammar collection` and `grammar correction`, so the word stays the same everywhere else. Matching ignores case and uses whole words or phrases. In `config.toml`, `corrections` holds one literal correction per line:

```text
open ai => OpenAI
```

</details>

<details>
<summary><b>Let it learn from your corrections</b></summary>

<br />

Correct a misheard name in the text you dictated, then copy the corrected text. Your next dictation notices the change. Hype Flow then makes the replacement itself, also when it hears the name slightly differently. If every word it heard is on the built-in lists of English words and common names, as in “sales force”, it waits for a second correction. It then replaces the phrase only where a name fits: “send it to sales force” changes and “the sales force” stays. A single listed word is never replaced by itself, so add such a name under **Corrections**. When you change one everyday word to another that sounds like it, Hype Flow learns it together with the word beside it, after two such corrections: “grammar collection” becomes “grammar correction”, and “stamp collection” stays. To undo a replacement, change the word back in the pasted text and copy it. Learning needs **Paste the text for me**. See, remove, or switch off learned words in **Vocabulary → Learned words**.

</details>

<details>
<summary><b>Fillers, numbers, and the text as first heard</b></summary>

<br />

Copy **Last dictation → As first heard** under **General** to recover text before cleanup. Default filler filtering removes `um`, `uh`, `erm`, `umm`, and `uhh`. Numbers are written as digits and repeated words are removed; turn either off under **Text cleanup**. Similar-word fixes and spoken punctuation are opt-in. Repeated-word removal also joins stutters such as “it will it will be” into “it will be”.

</details>

<details>
<summary><b>Fix small grammar mistakes</b></summary>

<br />

On by default; turn it off under **Text cleanup**. It corrects agreement, verb forms, plurals after a number, a/an, “should of”, and words that sound alike, such as “He don’t” to “He doesn’t” and “I know your busy” to “I know you’re busy”. It downloads 440 MB once, turns that into a 109 MB model, runs on this computer, and uses about 120 MB more memory while loaded. It never adds or removes words, and it leaves names, numbers, quotes, links, your own words, and dictations of five words or fewer alone. The check stops after about 100 ms, so pasting stays fast: a long dictation keeps the fixes found by then, and the rest is left as it is. It loads at the same time as the speech model, so it is normally ready for your first dictation. Grammar checking by [Proofbird](https://proofbird.app).

</details>

<details>
<summary><b>Teach it a single word</b></summary>

<br />

This is optional and only for a dictation of just one word. Add your names under **Your words**, save, then choose **Vocabulary → Single words → Start**. Record each word alone three times. If Hype Flow heard something else, it shows the pair and you choose. For everyday words the preselected answer is **No**, because an accepted pair always applies when you say only that. With “what's up” accepted for WhatsApp, a dictation of only “What's up?” becomes “WhatsApp”, and “What's up today?” stays. You can skip a word, start it again, or cancel at any time. Changing **Your words** starts the setup over. A pair ends when you twice change the name back to what you said and copy it, or use **Remove** under **Learned words**. Your own **Corrections** win over a pair.

</details>

<details>
<summary><b>Switch speech models</b></summary>

<br />

In **Speech model**, choose **Lighter** (110M TDT) or **Lighter and faster** (110M CTC) for lower memory and latency, then select **Download**. Dictation pauses until the new model is ready. If installation fails, your active model stays in use. **Most accurate** (Unified) also supports optional native vocabulary boosting under **Vocabulary → Listen for my words**.

</details>

<details>
<summary><b>Change the shortcuts</b></summary>

<br />

To change a shortcut, click **Dictate** or **Cancel** under **Shortcuts**, press the new combination, and choose **Save changes**. Hype Flow validates the niri config, rejects conflicting bindings, and backs up the affected files. Switches, choices, and text boxes wait for **Save changes**; closing or quitting saves them too. Every other button acts at once. **Hold while speaking** requires a niri build that supports native press and release bindings.

When a compatible Hype Niri notch is running, it shows recording state and provides dictate, cancel, copy-last, and settings controls. The built-in floating bar is available on other niri setups.

</details>

### Commands and service

<details>
<summary><b>Commands</b></summary>

<br />

| Command                  | Description                                                                                         |
| :----------------------- | :-------------------------------------------------------------------------------------------------- |
| `hype-flow`              | Open the settings window.                                                                           |
| `hype-flow --setup`      | Install the configured model and configure niri. Works from a terminal without a graphical session. |
| `hype-flow --background` | Start without opening settings.                                                                     |
| `hype-flow --toggle`     | Start recording or finish the current recording.                                                    |
| `hype-flow --cancel`     | Cancel the newest recording or inference.                                                           |
| `hype-flow --help`       | Show the GApplication command-line options.                                                         |

While Hype Flow is running, `gapplication action dev.hype.Flow copy-last` copies the last transcript again. Use `copy-raw` for the original, and `paste-last` to paste the last transcript into the focused window. No key is bound to them by default; each can be bound to one.

</details>

<details>
<summary><b>The HypeFlow service</b></summary>

<br />

Hype Flow runs as one systemd user service named `HypeFlow`. The app, microphone capture, recognizer, and clipboard helpers all run inside it. Opening the app or pressing a shortcut starts the service when needed. Without systemd, the app runs on its own.

```bash
systemctl --user status HypeFlow    # Show every running part. Its memory figure counts file cache and old peaks.
cg=$(systemctl --user show -P ControlGroup HypeFlow); [ -n "$cg" ] && grep '^anon ' "/sys/fs/cgroup$cg/memory.stat"   # Memory in use now, in bytes. Prints nothing while the service is stopped.
systemctl --user restart HypeFlow   # Apply settings edited by hand.
journalctl --user -u HypeFlow       # Read the logs.
```

</details>

### Configuration

Settings live at `~/.config/hype-flow/config.toml` by default. Every key is optional. Use the settings window for common options, including microphone selection, paste behavior, and start and stop sounds. Rare and experimental ones are under **Advanced**, including **Keep the microphone on for 30 seconds**. That last option keeps the microphone open for 30 seconds after a dictation and can include audio from up to half a second before the next shortcut.

```toml
model_variant = "unified"
dictation_shortcut = "Alt+Space"
unload_minutes = 10
```

See the [annotated config](docs/config.toml) for all options and defaults and the [niri snippet](docs/niri.kdl) for manual bindings.

<details>
<summary><b>Environment variables</b></summary>

<br />

| Variable          | Effect                                                                       |
| :---------------- | :--------------------------------------------------------------------------- |
| `XDG_CONFIG_HOME` | Settings base directory. Defaults to `~/.config`.                            |
| `XDG_DATA_HOME`   | Models, native runtime, and launcher assets. Defaults to `~/.local/share`.   |
| `XDG_STATE_HOME`  | Root for opt-in recording retention. Defaults to `~/.local/state`.           |
| `XDG_RUNTIME_DIR` | Required by the desktop app for private runtime files. Your session sets it. |
| `NIRI_CONFIG`     | Override which niri config setup and shortcut changes modify.                |

</details>

<a id="files-it-creates"></a>

<details>
<summary><b>Files it creates</b></summary>

<br />

| Path                                    | Contents                                                                                                    |
| :-------------------------------------- | :---------------------------------------------------------------------------------------------------------- |
| `~/.config/hype-flow/config.toml`       | Preferences. Model activation saves the previous config as `config.toml.previous`.                          |
| `~/.config/niri/hype-flow.kdl`          | Managed bindings and autostart. Setup adds an include and saves timestamped backups beside the niri config. |
| `~/.local/share/hype-flow/`             | Speech models, inference runtime, and setup cache.                                                          |
| `~/.local/share/hype-flow/learned.json` | Learned words, misheard forms, pairs for single words, counts, last day used, and removed words.            |
| `$XDG_RUNTIME_DIR/hype-flow/`           | Latest original and cleaned transcripts and `backend.log`.                                                  |
| `~/.local/state/hype-flow/`             | Opt-in recovery and history audio. Each collection keeps its latest 20 recordings.                          |

</details>

### Updating and uninstalling

<details>
<summary><b>Update</b></summary>

<br />

Pull the latest changes from your checkout and reinstall.

```bash
git pull --ff-only
make install
~/.local/bin/hype-flow --setup
```

Quit the running app with **Ctrl+Q** in its settings window, then reopen it. Setup reuses a compatible model, optimizes an older copy without downloading it again, and preserves saved shortcuts. Use **Speech model → Repair the speech model** to download the model and the worker again, or pick a different model under **Speech model**.

After an update from a version without grammar fixes, Hype Flow turns them on. It downloads 440 MB once in the background, as on a new install. To avoid this, add `fix_grammar = false` to `config.toml` before you start it.

</details>

<details>
<summary><b>Uninstall</b></summary>

<br />

Quit Hype Flow. Remove the include for the managed `hype-flow.kdl` from your niri config, then remove that managed file. If you added bindings or autostart manually, remove those entries from the config where you added them.

These commands remove the binaries, private library, launcher, and systemd user service from the default install prefix.

```bash
data_home="${XDG_DATA_HOME:-$HOME/.local/share}"
rm -f ~/.local/bin/hype-flow ~/.local/bin/hype-flow-recognizer ~/.local/bin/hype-flow-evaluate
rm -f ~/.local/share/hype-flow/lib/libgtk4-layer-shell.so.0
rm -f "$data_home/applications/dev.hype.Flow.desktop"
rm -f "$data_home/icons/hicolor/scalable/apps/dev.hype.Flow.svg"
rm -f "$data_home/systemd/user/HypeFlow.service"
systemctl --user daemon-reload
```

Settings, model downloads, backups, and recordings remain in the locations listed under [Files it creates](#files-it-creates). Use **Advanced → Saved recordings → Delete…** before uninstalling if you want to clear retained audio.

</details>

## Troubleshooting

<details>
<summary><b>Alt+Space starts dictation in VS Code, but the text never appears</b></summary>

<br />

Set `"window.customMenuBarAltFocus": false` in VS Code. Releasing Alt can otherwise focus the menu bar. You can also assign a shortcut that avoids Alt in **Shortcuts**.

</details>

<details>
<summary><b>Shortcuts fail to install</b></summary>

<br />

Confirm that the niri config exists and that the shortcuts are free. If it says that your niri cannot do **Hold while speaking**, set **How Dictate works** to **Press to start and stop**. If you manage your config by hand, use the [niri snippet](docs/niri.kdl).

</details>

<details>
<summary><b>The app asks for a model or worker update</b></summary>

<br />

Open **Speech model** and select **Update** or **Download**. If dictation still fails, use **Speech model → Repair the speech model**. It downloads the model again. For a model or worker configured at a custom path, repair it in place or switch to a managed profile.

</details>

## Development

Install the build dependencies, then run the test and build targets.

```bash
make check          # Rust tests, rustfmt, Clippy, and the comment limit.
make check-python   # Python unit tests and bytecode compilation.
make release        # Build release binaries for installation.
```

Run these additional checks with Ruff, Prettier, ShellCheck, shfmt, Tombi, and actionlint installed.

```bash
ruff check tests tools
ruff format --check tests tools
git ls-files -z -- '*.md' '*.json' '*.yml' '*.yaml' '*.css' | xargs -0 prettier --check
shellcheck tools/*.sh
shfmt -i 4 -d tools
tombi format --check Cargo.toml worker/Cargo.toml docs/config.toml docs/eval.toml
actionlint
```

Run `make check-desktop` inside a controlled Wayland compositor and an isolated D-Bus session. The harness uses synthetic audio and its own GTK paste target. For direct Cargo commands, add `~/.local/lib/pkgconfig` to `PKG_CONFIG_PATH` if you installed GTK4 layer shell there.

To compare recognition results, supply mono 16 kHz PCM16 WAV files and a JSONL manifest with paths relative to it. Run `hype-flow-evaluate recordings.jsonl --max-wer 0.05` to check the cleaned word error rate. See the [evaluation guide](docs/eval-results/README.md) for the manifest format, corpus setup, and metric definitions.

<details>
<summary><b>Repository map</b></summary>

<br />

```text
.
├── src/       # Desktop app, dictation pipeline, and evaluator
├── worker/    # Rust inference worker and pinned native bindings
├── assets/    # Embedded stylesheet, fonts, logo, word lists, and model recipes
├── tools/     # Installer, binding generator, and evaluation tools
├── tests/     # Rust and Python checks, fixtures, and desktop drivers
├── docs/      # Configuration, evaluation results, and provenance
└── README.md
```

</details>

<details>
<summary><b>Built with</b></summary>

<br />

| Component                  | Tool                                                                                              |
| :------------------------- | :------------------------------------------------------------------------------------------------ |
| **Application and worker** | [Rust](https://www.rust-lang.org/)                                                                |
| **Desktop, floating bar**  | [GTK 4](https://www.gtk.org/) and [GTK4 layer shell](https://github.com/wmww/gtk4-layer-shell)    |
| **Capture**                | [PipeWire](https://pipewire.org/)                                                                 |
| **Inference**              | [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx)                                              |
| **Clipboard and typing**   | [wl-clipboard](https://github.com/bugaevc/wl-clipboard) and [wtype](https://github.com/atx/wtype) |

</details>

## Documentation

| Guide                                     | What's in it                                       |
| :---------------------------------------- | :------------------------------------------------- |
| [Configuration](docs/config.toml)         | Settings and their defaults                        |
| [niri integration](docs/niri.kdl)         | Manual bindings and login startup                  |
| [Evaluation](docs/eval-results/README.md) | Reproduction steps, metrics, and benchmark results |
| [Implementation status](docs/status.md)   | Verification evidence and open work                |
| [Comparison](docs/comparison.md)          | Wispr Flow and open-source dictation projects      |
| [Provenance](docs/third-party.md)         | Models, runtimes, and third-party notices          |

## Contributing

Issues and pull requests are welcome. Include the app revision, niri version, and reproduction steps in bug reports. Run `make check` and `make check-python` before opening a pull request. [GitHub Issues](https://github.com/Dijo-404/hype_flow/issues)

## License

Hype Flow is available under the [MIT License](LICENSE). The model, runtime, and reused components have their own terms and notices. [Third-party notices](docs/third-party.md)

## Acknowledgements

- [NVIDIA Parakeet](https://github.com/NVIDIA/NeMo) and [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) for the recognition models and runtime.
- [OpenWhispr](https://github.com/OpenWhispr/openwhispr) for references on segmentation and editor paste routing.
- [Handy](https://github.com/cjpais/Handy) for the focus-preserving recording overlay reference and similar-word matching.
- [Voxtype](https://github.com/peteonrails/voxtype) for number formatting and false starts.
- [DM Sans](https://github.com/googlefonts/dm-fonts) and [Montserrat](https://github.com/JulietaUla/Montserrat) for the letters in the window.
- [Proofbird](https://proofbird.app) for the grammar model, [Edge-Punct-Casing](https://huggingface.co/frankyoujian/Edge-Punct-Casing) for the punctuation model, [Silero VAD](https://github.com/snakers4/silero-vad) for the voice detector, and [GTCRN](https://github.com/Xiaobin-Rong/gtcrn) for noise suppression.

<br />

<div align="center">
  <sub>Built by <a href="https://github.com/Dijo-404">Dijo-404</a> · <a href="#readme-top">Back to top</a></sub>
</div>
