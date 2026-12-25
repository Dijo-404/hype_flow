<a id="readme-top"></a>

<div align="center">

<picture>
  <img src="assets/logo.svg" alt="Hype Flow logo" width="110" />
</picture>

# Hype Flow

**Offline English dictation for niri. Speak into your active window.**

[![Build](https://img.shields.io/github/actions/workflow/status/Dijo-404/hype_flow/ci.yml?branch=main&style=for-the-badge&label=build&color=555555)](https://github.com/Dijo-404/hype_flow/actions/workflows/ci.yml)
![Rust](https://img.shields.io/badge/Rust-555555?style=for-the-badge&logo=rust&logoColor=white)
![Linux x86_64](https://img.shields.io/badge/Linux-x86__64-555555?style=for-the-badge&logo=linux&logoColor=white)

[Quick start](#quick-start) · [Usage](#usage) · [Documentation](#documentation) · [Contributing](#contributing)

</div>

<br />

<p align="center">
  <picture>
    <img src="docs/assets/settings.png" alt="Hype Flow's General settings with dictation and microphone controls" width="820" />
  </picture>
</p>

## Overview

Hype Flow is a native Linux dictation app for niri. Press a shortcut, speak, and press it again to paste into the window where you started. Recognition runs locally on the CPU using Parakeet Unified English 0.6B INT8 by default.

### Features

- **Dictate without leaving your app.** The floating bar keeps focus on your text field. Click it to finish or right-click to cancel.
- **Start at login with a light idle footprint.** On CPUs with AVX-VNNI or AVX-512 VNNI, the speech and punctuation models take about 671 MB on disk, and the grammar model about 114 MB more. The whole app peaks at about 1 GB of memory while it transcribes. On other CPUs the speech worker alone peaked at about 1.2 GB, measured without the grammar model. The worker loads during your first recording and unloads after 10 idle minutes by default. The 110M models take about 140 to 145 MB on disk, and their worker peaked at about 480 MB, also without the grammar model.
- **Keep your names right.** List names and unusual words, add exact corrections, or correct a name in pasted text and copy it, and Hype Flow learns it.
- **Get clean text.** Filler words, stutters, and small grammar mistakes are fixed, and numbers become digits. You can copy the text as first heard whenever you need it.
- **Keep talking.** Start the next dictation while the last one is still being written. Each text goes to its own window, in order.
- **Work with longer dictation.** Capture up to five minutes. Hype Flow prefers pauses when splitting audio and decodes completed pieces while you speak. When a full stop is missing between two pieces, or at a clear pause in a long stretch without one, it adds one if a small punctuation model agrees.
- **Choose what stays on disk.** Audio stays in memory by default. Enable history or recovery to keep recent recordings for retry.

## Requirements

| Requirement   | Details                                                                                                                            |
| :------------ | :--------------------------------------------------------------------------------------------------------------------------------- |
| **OS**        | Linux x86_64 with a niri Wayland session and a session D-Bus                                                                       |
| **Build**     | Current stable Rust, Cargo, Make, a C toolchain, and pkg-config                                                                    |
| **Desktop**   | GTK 4.14 or newer, gtk4-layer-shell, PipeWire, wl-clipboard 2.3 or newer, wtype, and bubblewrap                                    |
| **Free disk** | 2 GB for the first setup, or 1.4 GB on CPUs without AVX-VNNI or AVX-512 VNNI. The grammar model then needs 550 MB for a short time |
| **Optional**  | `playerctl` to pause and resume media, Python 3.11 or newer for evaluation tooling, and PyGObject for desktop tests                |

## Installation

On Arch Linux, install the dependencies and build Hype Flow from source.

```bash
sudo pacman -S --needed base-devel git rust gtk4 gtk4-layer-shell pipewire wl-clipboard wtype bubblewrap
git clone https://github.com/Dijo-404/hype_flow.git
cd hype_flow
make install
```

This installs the app, recognizer, and evaluator under `~/.local/bin`, adds **Hype Flow** to your launcher, and adds a `HypeFlow` systemd user service. On other distributions, install the equivalent dependencies from [Requirements](#requirements) before running `make install`.

<details>
<summary><b>Hype Niri installation</b></summary>

<br />

Use the `hype-flow` option in the Hype Niri installer to set up the application, speech model, shortcuts, and background startup. [Hype Niri](https://github.com/Dijo-404/hype_niri)

</details>

### Updating

Pull the latest changes from your checkout and reinstall.

```bash
git pull --ff-only
make install
~/.local/bin/hype-flow --setup
```

Quit the running app with **Ctrl+Q** in its settings window, then reopen it. Setup reuses a compatible model, optimizes an older copy without downloading it again, and preserves saved shortcuts. Use **Speech model → Repair the speech model** to download the model and the worker again, or pick a different model under **Speech model**.

After an update from a version without grammar fixes, Hype Flow turns them on. It downloads 440 MB once in the background, as on a new install. To avoid this, add `fix_grammar = false` to `config.toml` before you start it.

### Uninstalling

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

## Quick start

```bash
~/.local/bin/hype-flow --setup  # Download the model and configure niri shortcuts and autostart.
~/.local/bin/hype-flow          # Open Hype Flow settings from your niri session.
```

1. Focus a text field and press **Alt+Space**.
2. Speak when you hear the start sound.
3. Press **Alt+Space** again to transcribe and paste. Press **Super+Ctrl+Escape** to cancel.
4. Press **Alt+Space** again right away for the next sentence, even while the last one is still being written. Each text goes to its own window, in the order you spoke.

Setup verifies the model and native runtime before activation. On CPUs with AVX-VNNI or AVX-512 VNNI, it also rebuilds the model's encoder locally, which makes decoding faster and lowers memory use. The app then downloads the grammar model (440 MB) in the background; dictation works without it. Running `--setup` again upgrades an older install. Dictation is off until setup finishes, because this version needs the new speech worker. You can also download the model under **Speech model** and add bindings with **Shortcuts → Turn on the shortcuts**. After the download, Hype Flow opens that page for you if the shortcuts are not on yet.

## Usage

### Commands

| Command                  | Description                                                                                         |
| :----------------------- | :-------------------------------------------------------------------------------------------------- |
| `hype-flow`              | Open the settings window.                                                                           |
| `hype-flow --setup`      | Install the configured model and configure niri. Works from a terminal without a graphical session. |
| `hype-flow --background` | Start without opening settings.                                                                     |
| `hype-flow --toggle`     | Start recording or finish the current recording.                                                    |
| `hype-flow --cancel`     | Cancel the newest recording or inference.                                                           |
| `hype-flow --help`       | Show the GApplication command-line options.                                                         |

While Hype Flow is running, `gapplication action dev.hype.Flow copy-last` copies the last transcript again. Use `copy-raw` for the original, and `paste-last` to paste the last transcript into the focused window. No key is bound to them by default; each can be bound to one.

### Service

Hype Flow runs as one systemd user service named `HypeFlow`. The app, microphone capture, recognizer, and clipboard helpers all run inside it. Opening the app or pressing a shortcut starts the service when needed. Without systemd, the app runs on its own.

```bash
systemctl --user status HypeFlow    # Show every running part. Its memory figure counts file cache and old peaks.
cg=$(systemctl --user show -P ControlGroup HypeFlow); [ -n "$cg" ] && grep '^anon ' "/sys/fs/cgroup$cg/memory.stat"   # Memory in use now, in bytes. Prints nothing while the service is stopped.
systemctl --user restart HypeFlow   # Apply settings edited by hand.
journalctl --user -u HypeFlow       # Read the logs.
```

### Keybindings

| Key                   | Action                                     |
| :-------------------- | :----------------------------------------- |
| **Alt+Space**         | Start or finish recording.                 |
| **Super+Ctrl+Escape** | Cancel dictation.                          |
| **Ctrl+S**            | Save changed settings.                     |
| **Ctrl+W**            | Close settings and keep dictation running. |
| **Ctrl+Q**            | Quit Hype Flow.                            |

To change a shortcut, click **Dictate** or **Cancel** under **Shortcuts**, press the new combination, and choose **Save changes**. Hype Flow validates the niri config, rejects conflicting bindings, and backs up the affected files. Switches, choices, and text boxes wait for **Save changes**; closing or quitting saves them too. Every other button acts at once. **Hold while speaking** requires a niri build that supports native press and release bindings.

When a compatible Hype Niri notch is running, it shows recording state and provides dictate, cancel, copy-last, and settings controls. The built-in floating bar is available on other niri setups.

### Examples

**Correct the way a name is written.** In **Vocabulary → Corrections**, enter what it wrote and what it should write. The correction applies at once and appears below, where you can remove it. For an everyday word, enter the word beside it too, such as `grammar collection` and `grammar correction`, so the word stays the same everywhere else. Matching ignores case and uses whole words or phrases. In `config.toml`, `corrections` holds one literal correction per line:

```text
open ai => OpenAI
```

**Let it learn from your corrections.** Correct a misheard name in the text you dictated, then copy the corrected text. Your next dictation notices the change. Hype Flow then makes the replacement itself, also when it hears the name slightly differently. If every word it heard is on the built-in lists of English words and common names, as in “sales force”, it waits for a second correction. It then replaces the phrase only where a name fits: “send it to sales force” changes and “the sales force” stays. A single listed word is never replaced by itself, so add such a name under **Corrections**. When you change one everyday word to another that sounds like it, Hype Flow learns it together with the word beside it, after two such corrections: “grammar collection” becomes “grammar correction”, and “stamp collection” stays. To undo a replacement, change the word back in the pasted text and copy it. Learning needs **Paste the text for me**. See, remove, or switch off learned words in **Vocabulary → Learned words**.

Copy **Last dictation → As first heard** under **General** to recover text before cleanup. Default filler filtering removes `um`, `uh`, `erm`, `umm`, and `uhh`. Numbers are written as digits and repeated words are removed; turn either off under **Text cleanup**. Similar-word fixes and spoken punctuation are opt-in. Repeated-word removal also joins stutters such as “it will it will be” into “it will be”.

**Fix small grammar mistakes.** On by default; turn it off under **Text cleanup**. It corrects agreement, verb forms, plurals after a number, a/an, “should of”, and words that sound alike, such as “He don’t” to “He doesn’t” and “I know your busy” to “I know you’re busy”. It downloads 440 MB once, turns that into a 109 MB model, runs on this computer, and uses about 120 MB more memory while loaded. It never adds or removes words, and it leaves names, numbers, quotes, links, your own words, and dictations of five words or fewer alone. The check stops after about 100 ms, so pasting stays fast: a long dictation keeps the fixes found by then, and the rest is left as it is. It loads at the same time as the speech model, so it is normally ready for your first dictation. Grammar checking by [Proofbird](https://proofbird.app).

**Teach it a single word.** This is optional and only for a dictation of just one word. Add your names under **Your words**, save, then choose **Vocabulary → Single words → Start**. Record each word alone three times. If Hype Flow heard something else, it shows the pair and you choose. For everyday words the preselected answer is **No**, because an accepted pair always applies when you say only that. With “what's up” accepted for WhatsApp, a dictation of only “What's up?” becomes “WhatsApp”, and “What's up today?” stays. You can skip a word, start it again, or cancel at any time. Changing **Your words** starts the setup over. A pair ends when you twice change the name back to what you said and copy it, or use **Remove** under **Learned words**. Your own **Corrections** win over a pair.

**Switch speech models.** In **Speech model**, choose **Lighter** (110M TDT) or **Lighter and faster** (110M CTC) for lower memory and latency, then select **Download**. Dictation pauses until the new model is ready. If installation fails, your active model stays in use. **Most accurate** (Unified) also supports optional native vocabulary boosting under **Vocabulary → Listen for my words**.

## Configuration

Settings live at `~/.config/hype-flow/config.toml` by default. Every key is optional. Use the settings window for common options, including microphone selection, paste behavior, and start and stop sounds. Rare and experimental ones are under **Advanced**, including **Keep the microphone on for 30 seconds**. That last option keeps the microphone open for 30 seconds after a dictation and can include audio from up to half a second before the next shortcut.

```toml
model_variant = "unified"
dictation_shortcut = "Alt+Space"
unload_minutes = 10
```

See the [annotated config](docs/config.toml) for all options and defaults and the [niri snippet](docs/niri.kdl) for manual bindings.

### Environment variables

| Variable          | Effect                                                                       |
| :---------------- | :--------------------------------------------------------------------------- |
| `XDG_CONFIG_HOME` | Settings base directory. Defaults to `~/.config`.                            |
| `XDG_DATA_HOME`   | Models, native runtime, and launcher assets. Defaults to `~/.local/share`.   |
| `XDG_STATE_HOME`  | Root for opt-in recording retention. Defaults to `~/.local/state`.           |
| `XDG_RUNTIME_DIR` | Required by the desktop app for private runtime files. Your session sets it. |
| `NIRI_CONFIG`     | Override which niri config setup and shortcut changes modify.                |

### Files it creates

| Path                                    | Contents                                                                                                    |
| :-------------------------------------- | :---------------------------------------------------------------------------------------------------------- |
| `~/.config/hype-flow/config.toml`       | Preferences. Model activation saves the previous config as `config.toml.previous`.                          |
| `~/.config/niri/hype-flow.kdl`          | Managed bindings and autostart. Setup adds an include and saves timestamped backups beside the niri config. |
| `~/.local/share/hype-flow/`             | Speech models, inference runtime, and setup cache.                                                          |
| `~/.local/share/hype-flow/learned.json` | Learned words, misheard forms, pairs for single words, counts, last day used, and removed words.            |
| `$XDG_RUNTIME_DIR/hype-flow/`           | Latest original and cleaned transcripts and `backend.log`.                                                  |
| `~/.local/state/hype-flow/`             | Opt-in recovery and history audio. Each collection keeps its latest 20 recordings.                          |

## Privacy and safety

- Setup and the app download the models and check their checksums. The app sends nothing else over the network. Recognition runs locally. The worker uses a bubblewrap network namespace when available. Check `$XDG_RUNTIME_DIR/hype-flow/backend.log` for its sandbox status.
- The latest transcripts are stored in mode-0600 runtime files until app exit or replacement. The notch receives recording state and microphone levels over session D-Bus. Transcript text stays with Hype Flow.
- Hype Flow marks dictated text on the clipboard as sensitive. Clipboard managers may retain copied text. After automatic paste, Hype Flow waits 3 seconds and restores the previous clipboard and, for supported editors, the primary selection unless they changed. A copied password is cleared instead of being put back. A copied picture comes back too, and files copied in a file manager come back as files, without their path as text. Copy-only delivery leaves the transcript on the clipboard.
- When you paste a dictation, Hype Flow compares the text you had copied with your last five dictations, which it keeps in memory for this. It saves the misheard word, your correction, the word beside it when both are everyday words, a count, and the last day it was used, on this computer, even after one correction. Removed words stay on a blocked list until **Forget all…**. It skips text marked as a password. Recordings made for **Single words** are never saved, pasted, or passed to your transcript hook; only the pairs you accept are kept. Turn this off under **Vocabulary → Learned words**.
- Retrying a failed or saved recording under **Advanced → Saved recordings** copies the result for review. Switch off both options under **Advanced → Saved recordings** to stop saving audio. Use **Delete…** there to remove existing recordings.
- An optional executable at `~/.config/hype-flow/transcript-hook` receives cleaned text on standard input. Its output replaces the paste text. If it starts a background job, send the output of that job to `/dev/null`, or the paste waits for it. The file must belong to you and be writable only by you. A failure or 30-second timeout falls back to the cleaned text.

## How it works

```mermaid
flowchart LR
    A["PipeWire capture"] --> B["Pause-aware audio chunks"]
    B --> C["Parakeet CPU worker"]
    C --> D["Text cleanup"]
    D --> E["Wayland clipboard and paste"]
```

The app sends PCM audio to the Rust worker through anonymous pipes. It decodes completed pieces during capture and processes the final piece when you stop. A short pause also starts decoding the words so far and checking their grammar, so the text is often ready when you stop. If you go on speaking, that early result is dropped. Your `transcript-hook` runs only on the final text. The 110M CTC profile preserves internal pauses and uses a fixed 32 ms lead-in when silence cutting is enabled. After cleanup, Hype Flow returns focus to the original window and verifies it before pasting. If that window closed, Hype Flow copies the transcript.

## Tech stack

| Component                  | Tool                                                                                              |
| :------------------------- | :------------------------------------------------------------------------------------------------ |
| **Application and worker** | [Rust](https://www.rust-lang.org/)                                                                |
| **Desktop, floating bar**  | [GTK 4](https://www.gtk.org/) and [GTK4 layer shell](https://github.com/wmww/gtk4-layer-shell)    |
| **Capture**                | [PipeWire](https://pipewire.org/)                                                                 |
| **Inference**              | [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx)                                              |
| **Clipboard and typing**   | [wl-clipboard](https://github.com/bugaevc/wl-clipboard) and [wtype](https://github.com/atx/wtype) |

## Project structure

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

## Limitations

- The supplied speech profiles support English. The bundled inference runtime targets Linux x86_64.
- Recordings shorter than 300 ms are rejected. A muted microphone reports digital silence separately from speech detection.
- Entry into custom text fields and embedded terminals depends on their clipboard shortcuts. Supported editors use **Shift+Insert**, known terminals use **Ctrl+Shift+V**, and other apps use **Ctrl+V**. Disable automatic paste if your target needs a different route.
- Vocabulary boosting and the optional noise and confidence controls can affect accuracy and latency. Use your own recordings to compare settings. [Benchmark results](docs/eval-results/README.md)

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
