# Hype Flow 0.2.0

Changes since 0.1.0.

## Before you update

1. Quit Hype Flow with **Ctrl+Q** in its settings window.
2. Check your speech model. If you never saved anything in the settings window, 0.1.0 did not record which model you use, and this version switches you to the new default (about 500 MB to download, and more memory). To keep the old one, put `model_variant = "parakeet-ctc"` in `~/.config/hype-flow/config.toml` first.
3. Run these commands in your checkout. The first setup may take a few minutes.

```bash
git fetch --tags
git checkout v0.2.0
make install
~/.local/bin/hype-flow --setup
~/.local/bin/hype-flow
```

- This version needs the new speech worker, so dictation is off until setup finishes.
- Setup keeps or upgrades a model that is saved in your `config.toml`, without downloading it again.
- Hype Flow downloads a grammar model (440 MB) once, in the background. It uses about 120 MB more memory while loaded. To avoid this, add `fix_grammar = false` to `config.toml` before you start it.
- `max_piece_seconds` now goes up to 30. A higher number in your `config.toml` counts as 30.
- It now needs GTK 4.14 or newer; 0.1.0 needed 4.12. The managed shortcuts still need niri 25.11 or newer.
- Hype Flow now runs as a systemd user service named `HypeFlow`. Opening the app or pressing a shortcut starts it. Without systemd, it runs as before.
- Your saved settings stay as they are. Grammar fixes and learned words are new, and start switched on.
- The option **Filter anomalous recognition** is gone. Its settings in `config.toml` are ignored.

To go back to 0.1.0, quit Hype Flow with **Ctrl+Q**, remove `fix_grammar` and `learn_words` from `config.toml`, then run `git checkout v0.1.0`, `make install` and `~/.local/bin/hype-flow --setup`. With the **Most accurate** model on processors with AVX-VNNI or AVX-512 VNNI, setup then downloads the speech model again (about 500 MB).

## New

- **More accurate by default.** New installs use Parakeet Unified English 0.6B. On 1,400 public clips it made 6.44% word errors, against 8.03% for the old default. It needs more memory and disk space. If your model is saved in `config.toml`, it stays: choose **Speech model → Most accurate** to switch.
- **Small grammar fixes.** “He don’t” becomes “He doesn’t”, and “I know your busy” becomes “I know you’re busy”. Everything runs on your computer. Grammar checking by [Proofbird](https://proofbird.app).
- **Learns from your corrections.** Fix a wrong word in the text you dictated, then copy the text. Hype Flow then fixes many names for you, some after a second time. See or remove learned words under **Vocabulary**.
- **Single words.** With **Listen for my words** on, a word from your list that you say on its own is written once, no longer doubled or dropped. If it keeps mishearing one, teach it under **Vocabulary → Single words**.
- **Missing full stops.** When the full stop is missing between two parts of a long dictation, or at a clear pause in a long stretch without one, Hype Flow can add it.
- **No wait between dictations.** Start the next dictation while the last one is still being written. The texts are pasted in the order you spoke them, each into its own window.
- **Paste again.** `gapplication action dev.hype.Flow paste-last` pastes the last text into the focused window. You can bind it to a key.
- **Stutters.** “it will it will be” becomes “it will be”.
- **New settings window.** A calm dark design with its own fonts, a new logo, clearer names, and everything about your words on the **Vocabulary** page. Corrections apply at once and are listed there. Closing the window saves your changes. Rare options are under **Advanced**.
- **Clearer messages.** A problem now shows at the top of the window with its next step, and messages that ask you to do something stay longer.

## Better

- **Starts again by itself.** If the connection to the desktop breaks, the service restarts Hype Flow instead of leaving it closed.
- **Quiet voices.** Quiet recordings are made louder before they are recognized, and quiet speech is no longer cut in the middle of a sentence.
- **Damaged models.** Setup recovers from a damaged model and keeps your own files in the model folder.
- **Less waiting.** Hype Flow starts writing down your words when you pause, so the text is often ready when you stop. On hybrid Intel processors, it uses the performance cores.
- **Less memory with the Most accurate model.** On processors with AVX-VNNI or AVX-512 VNNI, the whole app now peaks at about 1 GB with it, grammar check included.
- **Last words.** Recording goes on for up to 0.15 seconds when you stop in the middle of a word.
- **Soft speech.** A key click or cough no longer keeps a soft voice from being made louder, and missed soft speech gets a second try.
- **Failures.** If the microphone or the recognizer stops, Hype Flow tries to keep what you said and tells you when a recording ended early.
- **Fewer wrong names.** With **Listen for my words** on, when a word from your list fits the sound poorly, Hype Flow listens again without the list. It also writes fewer names on near-silent sound.
- **Right window.** Text goes to the window where you pressed the shortcut, and **Press Enter after pasting** waits until the text has arrived.
- **Repair.** **Repair the speech model** now replaces a damaged model instead of reusing it.
- **Clipboard.** Your old clipboard comes back after 3 seconds, so a slow app no longer pastes the wrong text. Pictures and copied files come back too. A copied password is cleared instead.

## New defaults

Unless your `config.toml` already sets them, numbers are written as digits, repeated words are removed, quiet recordings are made louder, and missed soft speech gets a second try. You can turn each one off. If you ever saved settings in 0.1.0, your file already sets all four, so they stay as they were.

## Good to know

- Hype Flow is now under the MIT License.
- English only, on Linux x86_64 with niri.
- The first setup needs about 2 GB of free disk space.
- On processors without AVX-VNNI or AVX-512 VNNI, the app needs more than 1 GB of memory with the default model.
