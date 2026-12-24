# Release notes (draft)

Changes since commit `bad9e3b`. Not published.

## Before you update

Run these commands. The first setup after the update may take a few minutes.

```bash
git pull --ff-only
make install
~/.local/bin/hype-flow --setup
```

Then quit Hype Flow with **Ctrl+Q** in its settings window and open it again.

- This version needs the new speech worker. Dictation is off until setup finishes and you reopen Hype Flow.
- Most installs keep their speech model. An install with the 4-bit encoder of earlier test builds downloads 501 MB again.
- Hype Flow downloads a grammar model (440 MB) once, in the background. To avoid this, add `fix_grammar = false` to `config.toml` before you start it.
- `max_piece_seconds` now goes up to 30. A higher number in your `config.toml` counts as 30.
- Your saved settings stay as they are. Settings that are new in this version, such as grammar fixes and learned words, start switched on.

## New

- **Small grammar fixes.** “He don’t” becomes “He doesn’t”, and “I know your busy” becomes “I know you’re busy”. Everything runs on your computer. Grammar checking by [Proofbird](https://proofbird.app).
- **Learns from your corrections.** Fix a wrong word in the text you dictated, then copy the text. After three times, Hype Flow fixes it for you. See or remove learned words under **Vocabulary**.
- **Missing full stops.** When the full stop between two parts of a long dictation is missing, Hype Flow can add it.
- **Stutters.** “it will it will be” becomes “it will be”.
- **Simpler settings.** Clearer names, and rare options are now under **Advanced**.

## Better

- **Less waiting.** Hype Flow starts writing down your words when you pause, so the text is often ready when you stop.
- **Less memory.** On processors with AVX-VNNI or AVX-512 VNNI, the whole app peaks at about 1 GB, with the grammar check on.
- **Last words.** Recording goes on for up to 0.15 seconds when you stop in the middle of a word.
- **Soft speech.** A key click or cough no longer keeps a soft voice from being made louder, and missed soft speech gets a second try.
- **Failures.** If the microphone or the recognizer stops, Hype Flow tries to keep what you said and tells you when a recording ended early.
- **Clipboard.** Your old clipboard comes back after 3 seconds, so a slow app no longer pastes the wrong text. Pictures and copied files come back too. A copied password is cleared instead.

## New defaults

Unless your `config.toml` already sets them, numbers are written as digits, repeated words are removed, and missed soft speech gets a second try. You can turn each one off.

## Good to know

- English only, on Linux x86_64 with niri.
- The first setup needs about 2 GB of free disk space.
- On processors without AVX-VNNI or AVX-512 VNNI, the app needs more than 1 GB of memory with the default model.
