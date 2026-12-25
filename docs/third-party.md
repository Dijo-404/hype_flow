# Reuse and provenance

Hype Flow uses sherpa-onnx with NVIDIA Parakeet Unified English 0.6B INT8. The native
GTK desktop also supports the 110M CTC and transducer exports.

## Licenses at a glance

Hype Flow is published as source code only. Setup and the app download the models and the runtime from the addresses below, so Hype Flow does not redistribute them.

| Part                                       | How it reaches you                                                     | License                   | Text                                                                                                            |
| ------------------------------------------ | ---------------------------------------------------------------------- | ------------------------- | --------------------------------------------------------------------------------------------------------------- |
| Parakeet Unified EN 0.6B and its tokenizer | Downloaded. Float weights of 29 convolutions are in the encoder recipe | NVIDIA Open Model License | [nvidia-open-model.txt](licenses/nvidia-open-model.txt)                                                         |
| Parakeet TDT-CTC 110M                      | Downloaded if you choose it                                            | CC BY 4.0                 | [creativecommons.org](https://creativecommons.org/licenses/by/4.0/legalcode)                                    |
| sherpa-onnx 1.13.8                         | Downloaded. The bindings derive from its C header                      | Apache 2.0                | [sherpa-onnx.txt](licenses/sherpa-onnx.txt)                                                                     |
| ONNX Runtime 1.28.2                        | Downloaded with sherpa-onnx                                            | MIT                       | [onnxruntime.txt](licenses/onnxruntime.txt)                                                                     |
| Silero VAD, the voice detector             | Downloaded                                                             | MIT                       | [silero-vad.txt](licenses/silero-vad.txt)                                                                       |
| GTCRN, for noise suppression               | Downloaded                                                             | MIT                       | [gtcrn.txt](licenses/gtcrn.txt)                                                                                 |
| Edge-Punct-Casing, the punctuation model   | Downloaded                                                             | Apache 2.0                | [sherpa-onnx.txt](licenses/sherpa-onnx.txt)                                                                     |
| gector-bert-en, the grammar model          | Downloaded. The grammar recipe derives from it                         | Apache 2.0                | [notice](licenses/gector-bert-en.txt), [sherpa-onnx.txt](licenses/sherpa-onnx.txt)                              |
| SCOWL word list                            | In the binary                                                          | SCOWL terms               | [english_words.LICENSE](../assets/english_words.LICENSE)                                                        |
| Common-word list                           | In the binary                                                          | MIT                       | [common_words.LICENSE](../assets/common_words.LICENSE)                                                          |
| Code from OpenWhispr, Handy and Voxtype    | In the binary                                                          | MIT                       | [openwhispr.txt](licenses/openwhispr.txt), [handy.txt](licenses/handy.txt), [voxtype.txt](licenses/voxtype.txt) |
| DM Sans and Montserrat, the fonts          | In the binary                                                          | SIL OFL 1.1               | [dm-sans.txt](licenses/dm-sans.txt), [montserrat.txt](licenses/montserrat.txt)                                  |
| Whisper English normalizer                 | In the evaluator only                                                  | MIT                       | [LICENSE](../tools/normalizers/LICENSE)                                                                         |
| GTK4 Layer Shell                           | `make install` copies the library from your system                     | MIT                       | [gtk4-layer-shell.txt](licenses/gtk4-layer-shell.txt)                                                           |

sherpa-onnx.txt holds the unchanged Apache License 2.0 text, so it also serves the two Apache models.

If you give someone a built binary, also ship [NOTICE](../NOTICE), the files above that say "In the binary" or "recipe", and the notices of the Rust crates in `Cargo.lock`, which are linked in. According to their metadata, all crates used on Linux x86_64 have permissive licenses (MIT, Apache 2.0, BSD, ISC, Zlib, Unicode, Unlicense, CDLA-Permissive 2.0). If you also pass on the runtime libraries, add ONNX Runtime's [third-party notices](https://github.com/microsoft/onnxruntime/blob/v1.28.2/ThirdPartyNotices.txt) and those of the libraries inside sherpa-onnx. The runtime archive contains none of them.

## OpenWhispr reference

Reference checkout: `007826d936af15e89291c1106042f1b280a75933`.

The Unified profile and its four required model files follow `src/models/modelRegistryData.json`, `src/helpers/parakeetModelInfo.js`, and `scripts/download-sherpa-onnx.js`. The CPU runtime remains version **1.13.8**, using the upstream `shared-no-tts` archive.

`src/segments.rs` adapts `src/helpers/parakeetSegmentation.js` to PCM16. It prefers pauses when choosing chunk boundaries and caps each piece at the configured duration. The native SDK handles inference, and Hype Flow's Rust worker exchanges PCM and results over anonymous pipes.

The reference disables hotword boosting for Parakeet Unified because its benefit has not been validated and high scores damaged recognition (`src/utils/sherpaHotwords.js`). Hype Flow exposes it at the user's request, using the [documented transducer hotword path](https://k2-fsa.github.io/sherpa/onnx/hotwords/index.html): `modified_beam_search`, four active paths, BPE encoding, and a bounded score of 0.5–3.0 (default 1.5). An empty list or disabled boost keeps greedy decoding. This is native decoder biasing, not a guarantee that Unified recognizes a listed term more accurately.

The optional similar-word matching in `src/cleanup.rs` started as a port of Handy's `apply_custom_words`. The Rust cleanup code ports the previous Python implementation's configured corrections, vocabulary capitalization, explicit word filters, and adjacent repeated-word removal. Corrections, default filler filtering and repeated-word removal are enabled by default. The original recognition remains recoverable.

Linux paste routing also follows `src/helpers/clipboard.js` at the reference commit above: VS Code and Cursor use Shift+Insert with the transcript available in both clipboard selections. Hype Flow restores each selection independently and retains its cancellation and focus checks. This route also covers VSCodium.

The settings window adapts `src/index.css`, `ControlPanelSidebar.tsx`, and `ui/SettingsSection.tsx`: sidebar navigation, dark surfaces, and grouped panels. The colours, sizes and fonts are its own.

OpenWhispr's MIT license: [licenses/openwhispr.txt](licenses/openwhispr.txt).

## Parakeet model

Base model: [NVIDIA Parakeet Unified EN 0.6B](https://huggingface.co/nvidia/parakeet-unified-en-0.6b). The upstream model card links its governing NVIDIA Open Model License terms. Recognition is English only, with punctuation and capitalization.

The quantized export comes from the official [sherpa-onnx ASR model release](https://github.com/k2-fsa/sherpa-onnx/releases/tag/asr-models):

- Archive: `sherpa-onnx-nemo-parakeet-unified-en-0.6b-int8-non-streaming.tar.bz2`.
- Archive size: **501,350,460 bytes**.
- Archive SHA-256: `99f63605b3a85a54c250c0869670a687b7d6598a47bf2421515e1f839a76e150`.
- Installed model files: **663,043,117 bytes** total (663 MB decimal, approximately 632 MiB).
- Encoder: 654,040,552 bytes; decoder: 7,257,753 bytes; joiner: 1,735,860 bytes; tokens: 8,952 bytes.

On CPUs with AVX-VNNI or AVX-512 VNNI, setup rebuilds the encoder from the verified archive, using `assets/unified-encoder.recipe.bz2`. It writes `encoder.int8.onnx` (526,091 bytes) and `encoder.weights` (653,524,992 bytes), and checks the two files, read one after the other, against SHA-256 `f7d0656c02a3f673f7da3eeb90054c29343b7d2e16b0fc628a77422afaae8558`. Other CPUs keep the published file, because signed INT8 weights lose accuracy there. `tools/rebuild-encoder.py` writes the recipe:

- The 217 matrix products and 48 pointwise convolutions keep the published INT8 weights, moved from uint8 to int8 for the VNNI kernels. The query, key and value products of each layer share one quantized input.
- The padding masks are gone. They are always true for one recording that fills the whole input, which is how the worker calls the model.
- The convolution modules stay channel-last, so each needs two transposes instead of six.
- The 120 layer normalizations use `InstanceNormalization`, `Mul` and `Add`, because ONNX Runtime 1.28.2 has no vector code for `LayerNormalization` on x86. Unlike the edits above, this changes the output slightly: by about 0.004 on average and at most 0.26, on values up to about 3, over 12 clips of 13 to 15 s.
- The 24 depthwise and 5 subsampling convolutions use the original float32 weights. Upstream makes the same change for [Parakeet TDT v3](https://github.com/k2-fsa/sherpa-onnx/pull/4510) and [Ultra](https://github.com/k2-fsa/sherpa-onnx/pull/4179). The recipe embeds these weights from the [float export](https://huggingface.co/csukuangfj2/sherpa-onnx-nemo-parakeet-unified-en-0.6b-non-streaming) at revision `e69c9fb5322532e9995b116b6f1e4b34ab0c4b13`. They remain under the [NVIDIA Open Model License](licenses/nvidia-open-model.txt). Ship that file and [NOTICE](../NOTICE) with any copy of the recipe or the `hype-flow` binary.
- Tensor shapes are constants or come from one frame count, and the main tensors name their dimensions. The output stays bit-identical, and the encoder loads in less than half the time, because ONNX Runtime no longer compares every buffer with every other one.
- Weights and the positional table stay in `encoder.weights`, which ONNX Runtime maps from disk. Setup also writes `setup-session.cfg` in the model folder to turn off the memory arena and to let waiting threads spin for at most 100 µs. In tests this cut recognizer CPU time by 20–25% without adding delay; no spinning at all cut it by about 45% but was 4–9% slower. The app uses it while `provider = "cpu"`; a `provider = "cpu:<file>"` setting takes priority.

Setup upgrades a published encoder, or the 654,756,023-byte signed INT8 encoder of earlier builds, without a download. When the weights are already current and only the graph is older, it replaces just `encoder.int8.onnx`, after checking both files. Setup checks free disk space first, replaces the model only after the checksum passes, then deletes the old encoder. If the download fails, the old model files are kept, but this version does not dictate until setup succeeds, because it needs the new speech worker.

Vocabulary support additionally downloads a 251,056-byte [SentencePiece tokenizer](https://huggingface.co/eschmidbauer/parakeet-unified-en-0.6b-onnx/blob/7a16ff98b72e5b0beba6f182a5357c704d977b15/onnx_int8/tokenizer.model) from the community ONNX export at revision `7a16ff98b72e5b0beba6f182a5357c704d977b15`. Its SHA-256 is `07d4e5a63840a53ab2d4d106d2874768143fb3fbdd47938b3910d2da05bfb0a9`. The export names the same NVIDIA Open Model License. Setup verifies the checksum and checks its complete piece inventory against the installed `tokens.txt`, excluding the transducer blank. A bounded protobuf reader extracts the original SentencePiece scores into a 9,961-byte `bpe.vocab`. Total installed model files remain below 1 GB at **663,053,078 bytes**, or **663,063,609 bytes** with the rebuilt encoder; the tokenizer download stays in the setup cache. The resource comes from the same Parakeet model family; governing model terms remain linked above.

NVIDIA's reported 5.91% offline WER describes its upstream model evaluation, not a separately established accuracy guarantee for this INT8 export or the user's speech. [Handy's English recommendations](https://models.handy.computer/recommendations/) also select Unified for their English accuracy/speed targets. These support the model choice, not a universal claim that it beats every model on every workload.

## Runtime

Upstream: [sherpa-onnx v1.13.8](https://github.com/k2-fsa/sherpa-onnx/releases/tag/v1.13.8).

- Archive: `sherpa-onnx-v1.13.8-linux-x64-shared-no-tts.tar.bz2`.
- SHA-256: `d0f96c8b65c6cd0974fada22737e337de81bc8cd2abbec2e39caf358b1eec5fc`.
- Only the two native libraries are installed; the C header and the bundled command-line programs are not copied.
- The Rust worker uses checked-in dynamic API bindings generated from the pinned C header. First-use setup stages the shipped worker; it does not compile C. No Python model framework, Torch, CUDA toolkit, or WebSocket dependency is needed.

Sherpa-onnx's Apache 2.0 license: [licenses/sherpa-onnx.txt](licenses/sherpa-onnx.txt). ONNX Runtime's MIT notice is retained at [licenses/onnxruntime.txt](licenses/onnxruntime.txt), from its [upstream license](https://github.com/microsoft/onnxruntime/blob/main/LICENSE).

## Voice detector and noise suppression

Setup downloads both models from the sherpa-onnx releases and checks them against the SHA-256 values in `src/setup.rs`:

- [Silero VAD](https://github.com/snakers4/silero-vad), `silero_vad.onnx`, 643,854 bytes. It finds speech when `cut_silence` is on, which is the default. Copyright 2020-present Silero Team, MIT: [licenses/silero-vad.txt](licenses/silero-vad.txt).
- [GTCRN](https://github.com/Xiaobin-Rong/gtcrn), `gtcrn_simple.onnx`, 535,638 bytes. It runs only when `noise_suppression` is on; the default is off. Copyright 2024 Rong Xiaobin, MIT: [licenses/gtcrn.txt](licenses/gtcrn.txt).

## Punctuation model

The speech worker uses [Edge-Punct-Casing](https://huggingface.co/frankyoujian/Edge-Punct-Casing), a small English punctuation model under the Apache License 2.0, to find a full stop or question mark that is missing between two pieces of a dictation or at a clear pause inside one. Setup downloads the [sherpa-onnx export](https://github.com/k2-fsa/sherpa-onnx/releases/tag/punctuation-models) with the speech model:

- Archive: `sherpa-onnx-online-punct-en-2024-08-06.tar.bz2`, 30,667,839 bytes.
- SHA-256: `9f5e5a72c7d2829635bd074fce92b6bbd5b78da8a52e7ad8ed1be933f366b99d`.
- Installed files: `model.int8.onnx` (7,490,500 bytes) and `bpe.vocab` (149,430 bytes), in `punct-en-int8` beside the speech model.

The Apache License 2.0 text is in [licenses/sherpa-onnx.txt](licenses/sherpa-onnx.txt).

## Grammar model

**Fix small grammar mistakes** uses [proofbird/gector-bert-en](https://huggingface.co/proofbird/gector-bert-en) 2.5.0 at revision `354551555cd94befefccfabe3f77abc3a7641ca6`, an edit tagger under the Apache License 2.0.

- The setting is on by default. Once the speech model is installed, the app downloads the float `model.onnx` (433,118,060 bytes, SHA-256 `fe80ee10aa344b9aa3ffd8a11e1c8b7bc5fefca79df0e03d1599629b7cb47af3`), its vocabulary, labels, verb table and NOTICE. `src/setup.rs` pins every checksum.
- The app turns the float file into `model.int8.onnx` (109,064,963 bytes, SHA-256 `0a3bf00159dc25254221eda9b3eae22046be822a3cc8ada2ecef04e8e8c69e01`) with `assets/grammar.recipe.bz2`, then deletes it. `tools/rebuild-grammar.py` writes the recipe.
- The speech worker runs the model through the bundled ONNX Runtime C API. `worker/src/grammar.rs` declares only the API entries it calls, with offsets taken from `onnxruntime_c_api.h` 1.28.2.
- `RULES` in `src/grammar.rs` is the fixed list of allowed edits, each with its confidence limit and guards.

The author asks for a visible credit, which the setting and the README carry. Its training text includes Wikipedia (© Wikipedia contributors, CC BY-SA 4.0), Tatoeba (CC BY 2.0 FR) and European Parliament proceedings, as the [model page](https://huggingface.co/proofbird/gector-bert-en) states. The upstream notice is kept in [licenses/gector-bert-en.txt](licenses/gector-bert-en.txt). The Apache License 2.0 text is in [licenses/sherpa-onnx.txt](licenses/sherpa-onnx.txt).

## Fonts

The settings window and the floating bar use two fonts under the [SIL Open Font License 1.1](https://openfontlicense.org), taken from the [google/fonts](https://github.com/google/fonts) repository. `src/ui/style.rs` hands them to fontconfig for the running app only. Nothing is installed, and letters they lack come from the system fonts.

| Font                                                               | Version | Source file, SHA-256                                               | Shipped file, SHA-256                                              |
| ------------------------------------------------------------------ | ------- | ------------------------------------------------------------------ | ------------------------------------------------------------------ |
| [DM Sans](https://github.com/googlefonts/dm-fonts), for all text   | 4.004   | `8cd08d97e89c24d0aa92edd2f0f4c8ee6195eee9b7c9f154865a58b02f0c1c0d` | `17850575a870ba37a2c8cfef26106818d7ad79fb029650838ef76157d1a3fe60` |
| [Montserrat](https://github.com/JulietaUla/Montserrat), for titles | 9.000   | `0f7b311b2f3279e4eef9b2f968bcdbab6e28f4daeb1f049f4f278a902bcd82f7` | `4ebfbecb54758dc37d6a01f7a6bace3d5ff74c7a900a30606921917f92312b1a` |

The shipped files in `assets/fonts` are smaller: DM Sans keeps the weights 400 to 500 at optical size 14, Montserrat keeps the weight 400, and both keep Latin, Latin Extended, punctuation, currency signs and arrows. Neither licence names a Reserved Font Name, so the changed files keep their names. With fontTools:

```sh
letters="U+0020-007E,U+00A0-024F,U+0259,U+02BB-02BC,U+02C6-02DD,U+1E00-1EFF,U+2000-206F,U+20A0-20BF,U+2122,U+2190-2199,U+2212,U+FB01-FB02,U+FFFD"
fonttools varLib.instancer DMSans.ttf opsz=14 wght=400:500 -o dm.ttf
fonttools varLib.instancer Montserrat.ttf wght=400 -o mo.ttf
for font in dm mo; do
    pyftsubset $font.ttf --unicodes="$letters" --layout-features=kern,mark,mkmk,ccmp,locl --no-hinting --name-IDs='*'
done
```

Ship [dm-sans.txt](licenses/dm-sans.txt) and [montserrat.txt](licenses/montserrat.txt) with the fonts or the binary.

## Handy and earlier Whisper backend

Handy reference checkout: `4807c21a7bb9a3bf2d52578a9b541e165b6bc8b9`. The recording capsule follows `src-tauri/src/overlay.rs`: a layer-shell surface without keyboard focus or an exclusive zone. Handy's MIT license: [licenses/handy.txt](licenses/handy.txt).

The initial prototype used OpenWhispr's whisper.cpp release `0.0.11` with full large-v3 weights. Parakeet replaces that runtime as the default. Existing model downloads are left intact, and previous default config paths migrate in memory while custom paths and preferences are preserved. The earlier whisper.cpp MIT notice is retained at [licenses/whisper-cpp.txt](licenses/whisper-cpp.txt).

## Rust application migration

The application and its speech worker have been ported to Rust, with GTK4 for
the desktop interface. `Cargo.lock` records the
exact Rust dependency versions. GTK4 and GTK4 layer-shell replace the prior
GTK3 bindings; model and inference-runtime provenance above remains unchanged.
The Rust worker uses the same pinned sherpa-onnx API and ONNX Runtime native
libraries as the previous C worker. [Migration results](migration.md)
record verification and the revision containing the original source.

Clipboard sensitivity uses `wl-copy --sensitive` from wl-clipboard 2.3 or
later. Existing model notices and reference-project credits remain applicable.

### Reproducing the worker bindings

The C API header SHA-256 is
`2a1b95084be8fd1deb3228fcad2fd3f7f0258b64582f7402281ec174c7b7f4ce`.
All 35 concrete generated struct sizes/alignments and 161 field offsets were
compared independently to a C compiler using this header. Normal builds use
the checked-in bindings and require neither a generator nor installed model files.

```sh
cargo install bindgen-cli --version 0.72.1 --locked
sh tools/bindings.sh /path/to/sherpa-onnx/c-api/c-api.h
```

The script verifies the header digest, derives the 25-function allowlist from
the Rust worker's API calls, and runs bindgen.
Regeneration was verified byte-for-byte against the checked-in output.

## Evaluation-only Whisper English normalizer

`tools/normalizers/english.py`, `basic.py` and `english.json` derive from
`whisper.cpp/tests/librispeech/normalizers` at commit
`5eaee0cc9024eb9e9a99469199920c8b7f5cb9ec`. The code originates in OpenAI
Whisper, copyright 2022 OpenAI, under the MIT license retained in
[`tools/normalizers/LICENSE`](../tools/normalizers/LICENSE).
The English number and spelling logic is retained; the three-element sliding
window uses standard-library `zip`, and unused grapheme-splitting helpers are
omitted, avoiding Python package dependencies. Rust evaluation embeds these
sources and runs them through Python only for benchmark scoring.

## Common-word vocabulary guard

`assets/common_words.txt` contains the first 5,000 entries of
[high-frequency-vocabulary](https://github.com/arstgit/high-frequency-vocabulary)'s
`10k.txt`, derived from Peter Norvig's word frequency compilation. Rust embeds
the list for vocabulary cleanup. See the [MIT license](../assets/common_words.LICENSE)
and [source details](../assets/common_words.SOURCE).
Norvig's [page](https://norvig.com/ngrams/) puts his code under the MIT License. It
says that the data files are derived from the Google Web Trillion Word Corpus, and
names no license for them.

The conservative fuzzy gate and legitimate repeated-word exceptions follow
Voxtype's design. Exact matches, unique-target matching, bounded spelling
edits, Soundex, and an exact consonant-skeleton check preserve known split-name
and vowel-heavy-name cases. Soundex no longer reduces the edit-distance score.
Fuzzy matching remains opt-in; no measured corpus-wide accuracy gain is claimed.

## English word list for learned words

`assets/english_words.txt.bz2` contains 80,138 English words and names from
[SCOWL](http://wordlist.aspell.net/) 2020.12.07 by Kevin Atkinson. Rust embeds it
and unpacks it only while judging a possible correction, so that a single
everyday word is never replaced. See the [license](../assets/english_words.LICENSE) and
[source details](../assets/english_words.SOURCE). Ship the license with any copy
of the list or the `hype-flow` binary. `assets/known_names.txt` is a list of common
first names, software names, and newer words written for Hype Flow.

## Conservative English number and restart processing

`src/itn.rs` and `src/restarts.rs` adapt Voxtype's guarded processing at commit
`4d26c1f40a71f4e9dbcedf13f1f2a887feefd96c`. Copyright 2025 Peter Jackson; the MIT license is retained in
[licenses/voxtype.txt](licenses/voxtype.txt). They retain bounded restart anchors,
function-word exclusions and ordinary-word guards. Numbers are read and written by
`src/itn.rs` itself, with no extra library or model. Restart editing is
opt-in, and protected URLs, addresses, quotes and inline code bypass them.

## Parakeet 110M profiles

The 110M profiles use [NVIDIA and Suno's Parakeet TDT-CTC 110M English
model](https://huggingface.co/nvidia/parakeet-tdt_ctc-110m), licensed under
[Creative Commons Attribution 4.0](https://creativecommons.org/licenses/by/4.0/).
Sherpa-onnx exports the CTC and transducer branches to ONNX and quantizes
them to INT8. The same attribution applies to both exports.

The CTC profile uses the [official sherpa-onnx CTC archive](https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet_tdt_ctc_110m-en-36000-int8.tar.bz2).
The 104,337,827-byte download has SHA-256
`17f945007b52ccd8b7200ffc7c5652e9e8e961dfdf479cefcabd06cf5703630b`,
verified against the upstream release asset digest. The installed model and
token table total 131,662,124 bytes.

The TDT profile uses the transducer export.

- Official asset: [sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8.tar.bz2](https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8.tar.bz2).
- Download size: **108,035,095 bytes**.
- Archive SHA-256: `f628312e9fdf8686374cb01a69425c41732529d540860311f16f37cbc32cfe9b`, checked against the upstream GitHub release asset digest.
- Installed encoder, decoder, joiner and tokens: **136,490,421 bytes**.
- Both 110M profiles use 80 features. Unified uses 128.

Both 110M profiles use greedy decoding. Configured literal corrections and
spelling and capitalization preferences apply after recognition.
