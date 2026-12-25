# Accuracy, latency and memory implementation status

Updated: 2026-12-23. This records the implementation of
[plan.md](plan.md) and
[comparison.md](comparison.md). The original recommendations
remain intact; this document distinguishes implemented code, evidence, open gates
and work that still needs a representative corpus or a separate product change.

Verification uses staged builds and isolated desktop sessions.

## Implemented

| Plan item       | Reference item | Result                                                                                                                                                                                                                                                                                                   |
| --------------- | -------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Step 0, A8      | 9              | Pinned TOML configuration, strict/Whisper/formatted raw and cleaned WER, S/I/D counts, vocabulary precision/recall/F1, tags, length buckets, processing p50/p95, minimum-of-N repeats, startup time, audio/processing ratio and worker `VmHWM`. JSONL cases and aggregate summary JSON remain available. |
| Step 0 datasets | 9              | Reproducible external corpus preparation: seven Open ASR datasets, immutable dataset revision, fixed seed, resumable downloads, noise/boundary-silence augmentation, whole-clip long-form stitching with checkpoints, and no-vocabulary controls. Personal audio is not collected automatically.         |
| A1              | 1              | Conservative, unambiguous fuzzy matching; exact short terms; common-word list; protected addresses/paths; true-positive fixtures and false-positive regressions in Rust and Python. Fuzzy correction now defaults off; existing explicit preferences remain respected.                                   |
| A5              | —              | Capped gain normalization before VAD, prompted by the quiet-input measurement below; the default is on.                                                                                                                                                                                                  |
| A3 safeguards   | 11             | Generated hotword entries are capped at 100, including case variants. Boosting remains opt-in; no winning score is claimed.                                                                                                                                                                              |
| A4              | 2              | Strip `<unk>`/known noise tags; reject punctuation-only output; write a repeated vocabulary word once when boosting is enabled. Preserve intentional doubles such as “had had”, “very very” and “no no”.                                                                                                                  |
| A2, M1          | 6, 11          | Configurable quiet-window cuts bound both app requests and worker decodes. Production and pinned evaluation defaults use 15 seconds; earlier exploratory runs used 20 seconds. Noncontiguous padded VAD ranges receive a 100 ms zero gap.                                                                |
| L1              | 12             | Decode completed pieces during capture through a bounded queue using the existing worker request protocol. Keep ordered text and a final tail; preserve cancellation epochs and retain pending audio when the eager queue is full.                                                                       |
| L2              | 15             | Opt-in modifier-release polling; unreadable keyboards retain the existing 180 ms fallback. No permission/group changes. Existing safe selection restoration and focus checks remain in place.                                                                                                            |
| M2              | —              | Idle unload adds 1 minute, 2 minutes and “after each dictation”.                                                                                                                                                                                                                                         |
| —               | 2              | App ignores recordings shorter than 300 ms. With VAD enabled, no detected speech returns empty text instead of decoding all input.                                                                                                                                                                       |
| —               | 3, 4           | Explicit `nemo_transducer` model type and an app-requested warm-up decode before ready.                                                                                                                                                                                                                  |
| —               | 5              | Worker calls allocator trimming after inference. Global allocator policy and app-side trimming are not enabled without measurement.                                                                                                                                                                      |
| —               | 6              | VAD buffer shrinks from 300 seconds to the piece limit plus 5 seconds, paired with a maximum speech segment of one piece. A buffer shorter than the maximum speech segment would be inconsistent.                                                                                                        |
| —               | 7              | Stop capture before playing the stop cue.                                                                                                                                                                                                                                                                |
| A8              | 9              | Model-free CI workflow plus opt-in real-worker invariance/golden/checkpoint runner. Exact transcript invariance remains a failing acoustic gate on some cases below.                                                                                                                                     |

## Deliberate differences from the proposals

The published Whisper English normalizer is embedded from pinned upstream
MIT-licensed source and invoked through an evaluation-only Python standard-library
helper. This preserves its complete number/contraction/spelling grammar instead
of shipping an approximate Rust port. Dictation and inference remain native
Rust. Scoring/Python startup is outside reported processing latency. Provenance
and license are in [third-party.md](third-party.md).

The existing framed PCM worker protocol is reused for eager decoding rather
than introducing chunk/end messages. Each completed bounded piece is already
a valid request. This retains the established cancellation and process lifecycle.

The fuzzy rules reconcile conflicting recommendations: exact short terms are
preserved, longer common words are protected, and multiple matching targets are
rejected. The narrow consonant-skeleton exception preserves known name fixtures.
No claim of calibrated word confidence is made.

## Verification and measurements

Model-free Rust tests cover edit-distance breakdown, Unicode handling,
formatted tokens, exact Whisper number/contraction/spelling normalization,
keyword boundaries, repeated keyword insertions, buckets and percentiles. Pinned
configuration tests cover overrides, invalid values and unknown settings.
Python tests verify deterministic augmentation, achieved SNR, silence durations,
long-form checkpoint positions and golden/checkpoint scoring helpers.

Real-model smoke testing uses the existing public JFK clip, its repeated
longer clip and pure silence. These contain 88 reference words in total.
Aggregate summaries live in [eval-results](eval-results/README.md); audio,
per-case transcripts and private mismatch details remain outside committed docs.
This smoke set is too small and repetitive to estimate general accuracy or
choose a decoder/VAD/thread setting. Debug-build inference measurements are
smoke evidence, not release performance claims.

The three-case smoke evaluator reported **0 strict WER**, **0 Whisper WER**
and **8.65% formatted WER**. Formatting differences remain visible instead of
being hidden by normalization. A separate direct-worker before/after probe
found VAD-loaded PSS of 1,458,297 versus 956,040 KiB, and post-long-decode PSS
of 1,898,049 versus 905,188 KiB. These are single-run samples, not medians;
allocator trimming and model-type selection changed together, so effects cannot
be attributed individually. Peak RSS and retained PSS measure different things.

Stitched JFK fixtures of at least 60/120/180 seconds (390.38 seconds total)
report 0 strict/Whisper WER, 8.81% formatted WER and keyword precision/recall/F1
of 1.0 (93 true-positive occurrences for Americans/country). This establishes
word preservation for repeated public speech under those cuts, not general
long-form accuracy. Worker peak RSS was 1,107,388 KiB in the final debug-worker run.

The exact real-model invariance gate currently **fails** four comparisons:
JFK with an interior gap, and repeated JFK with trailing silence, a trailing
click, or an interior gap. All four differ only in case or punctuation; normalized
word sequences match exactly (word-LCS 1.0). The test remains strict and exits
nonzero. Short trailing silence, the 20 ms half-scale click, short leading
silence and pure silence pass. These results do not establish exact formatting
invariance across chunk/VAD boundaries.

Quiet-input A/B testing found 6/22 word errors at −40 dBFS with VAD enabled,
versus zero with VAD disabled or opt-in gain enabled. Original and −30 dBFS
versions had zero word errors in all three configurations. This supports the
opt-in control for this clip, not a general noisy-speech accuracy claim.

An earlier isolated nested-niri capture/paste smoke passed with a release build.
One measured sample after warm-up took 1,161 ms from capture end to paste,
with 990,050 KiB loaded process-tree PSS. This replay uses a PipeWire capture
shim and a controlled GTK input; it does not establish microphone latency or
a statistically significant speed improvement. The earlier debug sample took
809 ms, illustrating why single-run timings should not select defaults.
The isolated desktop suite passed settings, delivery, clipboard
restoration, raw-text recovery, cancellation, pending-open and shutdown checks.
Its fixture now waits for at least 350 ms of captured audio before expecting
delivery, satisfying the new 300 ms production minimum.
Release compilation also passed. CI builds GTK4 layer-shell from pinned commit
`69ad9a02a8c31ac2d3db6710f43b3d8434559e46`, because the selected Ubuntu 24.04
image lacks that GTK4 package. The source-build commands passed locally; the
hosted workflow has not been run.

## Public benchmark

The pinned public baseline scored 1,400 clips and 10,529.44 seconds of audio.
Unified reported 6.44% Whisper-normalized micro WER and 6.86% macro WER across
seven equally sampled sets. Strict WER was 8.28% and formatted WER was 21.87%.
Decode and cleanup took 406 ms at p50 and 973 ms at p95, with a worker peak RSS
of 1,202,944 KiB. These timings use one inference per case and include desktop
load on the test host. The baseline includes 69 clips below the 300 ms app
capture minimum. Published Sayso numbers use different sampling and short-clip
padding. The user selected public speech for this pass.

Full scores and asset fingerprints are in [public/unified.json](eval-results/public/unified.json).
Corpus counts, revision, and sampling are in [public/corpus.json](eval-results/public/corpus.json).

The 35-configuration sweep used the same 21 clips for each comparison. Six
threads reached 643 ms p95 versus 790 ms at four threads, with identical WER.
The arena-off CPU session lowered sampled peak process-tree PSS from 999,224
to 953,349 KiB in this run. These samples are too small to select production
thread or allocator settings.

No boost score improved keyword F1 beyond the greedy baseline of 97.44%.
At 3.0, boosting inserted seven keywords into ten control clips. The public
sample supports leaving boosting opt-in. Giving the decoder the reference
words at boost 1.5 increased raw errors from 15 to 29 across 120 reference
words. The [hotword sanity gate](eval-results/public/hotword-sanity.json) failed.

The full Unified run wrote digits in 43 clips and adjacent spoken number words
in 54 clips. These counts are a proxy for formatting opportunities. In the
sweep, number formatting lowered formatted WER from 25.77% to 25.21%
while increasing Whisper WER from 7.77% to 8.09%.

Low Memory and Unified each scored 7.77% WER on the 21 matched clips. Low
Memory reached 318,432 KiB peak worker RSS versus 998,100 KiB for Unified.
Its p95 was 329 ms versus 790 ms. Staged activation verified the archive
checksum and model settings and preserved prior preferences and backup.

On the full matched corpus, Low Memory scored 7.48% micro WER and 8.25%
macro WER. Unified scored 6.44% and 6.86% respectively. Low Memory's peak
worker RSS was 470,892 KiB, 61% below Unified's 1,202,944 KiB. Low Memory had
the largest WER increase on AMI, from 9.99% to 15.43%. The full Low Memory run
overlapped other evaluations, so use the small serial sweep for an exploratory
latency comparison. Unified was the default at the time of that comparison.
[Full Low Memory results](eval-results/public/low-memory/full.json),
[matched sweep](eval-results/public/sweep.json),
[Low Memory sample](eval-results/public/low-memory/sample.json).

From seven public clips, 35 silence/noise variants scored 15.19% WER with
the baseline, 15.06% with capped gain, 15.68% with VAD off, 18.64% with
denoising, and 18.15% with VAD off and denoising on. Denoising also increased
p95 processing time from 1.35 to 3.39 seconds with VAD enabled. These results
support retaining the current denoiser default. On the same seven source clips,
28 speed and codec variants scored 10.03% WER overall.
[Noise and silence results](eval-results/public/augmented/baseline.json),
[media results](eval-results/public/media.json).

The 64-, 124-, and 186-second fixtures used 40 distinct LibriSpeech clean clips.
All 40 checkpoint phrases survived in order. Word-LCS exceeded 99.6% across
all three recordings. Worker high-water RSS stayed at 1,091,548 KiB after
the shortest fixture. This checks boundaries on individually decoded clean
clips. [Long-form scores](eval-results/public/long/boundary.json),
[checkpoint and memory results](eval-results/public/long/checkpoints.json).

Paced replay in isolated niri pasted the 11-second clip at 776 ms p50 and
783 ms p95 across three runs after warm-up. The 34.5-second replay completed
with 489–502 ms of post-capture decoding and cleanup. Its two stop-to-paste
samples took 7.70–8.33 seconds, with most of that time in delivery. Clipboard
tracing found reads returning the correct bytes after more than two seconds.
A three-second read deadline, matching writes, resolved the copy-only fallback
in the rerun. The focus and clipboard equality checks still gated paste.
The longer test includes tracing overhead and nested compositor stalls.
[Short replay](eval-results/desktop/paced-short.json),
[long replay](eval-results/desktop/paced-long.json).

Final local checks passed `make check`, `make check-python` (88 discovered,
three skipped), `make release`, the isolated desktop driver, and a staged
installation and rollback check. A short real PipeWire probe received its first
frame after 336 ms and discarded the audio. It did not exercise sustained
microphone capture under inference load.

## Default model update

Parakeet Unified English 0.6B INT8 is the first-run default again. On the same
1,400 public clips, it scored 6.44% Whisper WER versus 8.03% for 110M CTC, with
787 versus 1,219 substitutions. On AMI meeting audio, it scored 9.99% versus
15.77%. It costs a 663 MB download, about 1.2 GB peak worker RSS, and 973 ms
p95 versus 260 ms. Existing installations keep their saved model. CTC and TDT
remain selectable for lower memory and latency.
[Unified results](eval-results/public/unified.json),
[CTC results](eval-results/public/ctc/pauses.json).

Quiet-input gain is now on by default. With Unified on the same 1,400 clips,
it lowered Whisper WER from 6.44% to 6.26% and deletions from 777 to 728.
Earnings22 rose from 12.24% to 12.37%; the other sets held or improved. A quiet
set took the first 20 clips of each public set and scaled their peaks to −30
and −40 dBFS. On those 280 cases, gain lowered macro WER from 10.16% to 7.29%.
At −40 dBFS, WER fell from 10.49% to 6.36% and deletions from 162 to 69.
[Public gain results](eval-results/public/gain.json),
[quiet baseline](eval-results/public/quiet/baseline.json),
[quiet gain](eval-results/public/quiet/gain.json).

A key click or cough no longer blocks that gain for a soft voice. On 168 test clips of
soft speech with a click or cough mixed in, errors fell from 8.75% to 5.96% (paired
difference 1.0 to 4.9 points). Only loud sounds of
up to 0.3 seconds are ignored, so a short reply after a long wait is not mistaken for one. On 1,120 other clips they went from 10.60% to 10.58%.
These are synthetic mixes. No denoiser that was tried lowered errors within the
memory and time limits, so noise suppression stays off.

While someone speaks, a pause ends a piece once 8 seconds are waiting, instead of 5.
On 191 public clips with such pauses (10,377 words), Whisper errors fell from 415 to
394 and errors that count punctuation and capitals from 1,666 to 1,607. Waiting for 11
seconds gave 396 and 1,599. Over all 834 public clips of the live comparison, this build
made 1,448 Whisper errors against 1,467 before.

A pause of 0.3 seconds also starts an early decode of the words so far. It is used only
if everything after it stays 20 dB below the voice and near the quietest moment of the
piece, so a soft last phrase is decoded again. In a simulation with 301 clips, the mean
wait after stopping went from 0.38 to 0.43 s when stopping 0.3 s after the last word,
from 0.34 to 0.16 s at 0.7 s, and from 0.12 to 0.02 s at 1.2 s. In noise or with a very
soft voice it is rarely used.

Speech that ended in the last 80 ms step of the encoder often lost its last word or full
stop, and some short clips came out empty. Such audio now gets 20 ms of silence at the end,
except with the CTC model, which lost its final full stops that way. When a piece still has
no text although a voice was heard, only the voice is decoded once more, between two bits
of silence, and the text is kept only if the recognizer is sure of it. The CTC model gives
no such score, so there the second text is always kept. A vocabulary word that is the whole
text of a decode needs the same score, because the added silence turned "Thanks." and one
noise recording into "Claude.".

With this, missing words fell from 163 to 140 on 350 public clips, from 111 to 109 on 152
longer clips, from 258 to 234 on 260 noisy clips and from 338 to 297 on 647 other public
clips. They stayed at 99 on 72 very soft clips. Whisper errors fell from 366 to 349, from
527 to 513 on the noisy clips and from 797 to 763 on the other clips, and stayed at 248 on
the very soft ones. They rose from 309 to 310 on the longer clips. The 20 clips of silence
or noise stayed empty. Of 320 recordings of rooms, streets and distant talk, one that was
empty now gives a single wrong word and three no longer give a wrong phrase. A single
vocabulary name cut out of a sentence is rarely recognized alone, and a little less often
than before: 1 of 241 against 4 with silence around it, 12 against 38 without.

`pw-record` held back up to 128 ms of sound, so stopping during the last word cut it off.
Its output is now unbuffered. After a stop, recording goes on for up to 150 ms, but only
while the last 100 ms still sound like speech. With 68 quiet public clips played in real
time and stopped 0.1 s before the last word ended, errors fell from 51 to 25 and stopping
took 72 ms longer. Stopped 0.3 s after the last word, it took no longer. With noise 10 dB
below the voice, 2 of 24 such stops waited, 65 ms at most and 5 ms on average. In a
simulation with office or meeting noise at that level, about one stop in five waited.

A piece that fails because the recognizer stopped is decoded once more. Sound recorded
before the microphone failed is kept, and the final message says that the recording ended
early.

The beam search sometimes returns nothing for a clear sentence, mostly after a very soft or
noisy start: it rates silence for the whole piece above the words. When both decodes are
empty and the voice is longer than about 5.5 seconds, it is now decoded once more in pieces
of at most 6 seconds. The text is kept only if at least two pieces have words and the
average word score, without the vocabulary bonus, is at least -0.15. The CTC model gives no
such scores and skips this step.

On the seven sets of the live comparison (1,039 clips), on 450 soft short replies and on
520 noise recordings this step added no text. A few clips differed in punctuation or a word,
which also happens between two runs of the same build. The 20 clips of silence or noise stayed
empty. The gain is rare: 6 pieces came back in 824 made-up clips, 4 of them with a few wrong
or extra words. On the 328 hard clips among them, Whisper errors fell from 557 to 520. On 60
clips with a second person talking in the room they stayed at 541. On 140 new clips with a
soft first sentence they fell from 721 to 634. When nobody dictates, clear speech of other
people can still come back this way. The step takes about 0.6 seconds, up to about 1.4 on a
busy machine, and only runs when both decodes were empty, so ordinary dictation does not
wait for it. Peak worker memory was the same as before, at most 865 MiB on these sets.

A soft phrase at the start or end of a recording is still often lost while the rest is
written. A last phrase 24 dB or more below the rest of the sentence lost 51 of 190 words at
24 dB and 107 of 220 at 28 dB in made-up clips. On the 140 clips with a soft first sentence,
16 to 28 dB below the second, 393 of 5,402 words are missing.
Decoding a soft last phrase alone, with its own gain, was tried and left out. On 336 made-up
clips with a soft phrase it cut errors from 1,258 to 1,048, but it also wrote down a second
person talking softly in the room: on the 60 clips above, errors rose from 541 to 591,
measured while the score still included the vocabulary bonus. It added "mm" to 2 of 152
public clips.

The earlier CTC default is recorded below.

Parakeet 110M CTC INT8 was the first-run default. On 1,400 matched public clips,
it reached 276 ms p95 decode and cleanup, down from 498 ms for 110M TDT.
Peak worker RSS was 477 MB. Whisper WER was 8.08% versus 7.48% for TDT. On the
70-clip standalone screening run, Canary 180M Flash scored 8.13% WER at
1.69 seconds p95, versus 6.60% at 220 ms for CTC.
[Full CTC results](eval-results/public/ctc/full.json).

First-run setup verified and activated the CTC archive in an isolated desktop
session. The app keeps the saved model on existing installations. TDT and
Unified remain selectable.

Before pause preservation, the default-model check failed both interior-silence speech
comparisons, with word-LCS of 97.7% and 99.2%. Five other comparisons differed
only in case or punctuation. Pure silence passed. On the three stitched
long-form fixtures, CTC matched 36 of 40 checkpoint phrases in order. The
public benchmark and staged activation passed. The remaining checks are
listed in the [accuracy plan](plan.md#remaining-work)
and [reference comparison](comparison.md#remaining-work).

### CTC pause preservation

Worker revision 8 keeps the original PCM between VAD speech ranges in each
bounded CTC decode. It still trims leading and trailing silence and returns
empty text when VAD finds no speech. The worker update fixed both original
interior-silence word comparisons.

On 56 variants of 14 additional public clips, word mismatches fell from
eight to five. Interior-silence word mismatches fell from five to two.
A separate 35-case noise and silence sample held at 21.60% Whisper WER.

Across the same 1,400 public clips, Whisper WER changed from 8.08% to 8.03%.
Peak worker RSS was 477 MB. The separate full runs measured 276 ms and 260 ms
at p95. The paired 70-clip test measured 238 ms and 250 ms at p95 and
one additional word error. These measurements show a small runtime trade-off
across the samples. [Updated public scores](eval-results/public/ctc/pauses.json).

Hype Flow now normalizes the leading all-zero PCM to one 32 ms Silero VAD
window before splitting CTC audio. The eager capture path accounts for the
same lead-in when choosing cuts. Word timestamps and duration use the
original recording timeline, and recovery still keeps the original PCM.

All 17 public leading-silence comparisons matched exactly with denoising
off and again with it on. With denoising off, all 12 word comparisons in
the original fixture set pass. Four still differ in case or punctuation.
The expanded set of 56 comparisons has seven word differences, up from
five before preroll normalization, and 13 format-only differences, down
from 30. With denoising on, one original interior-pause comparison and
eight expanded comparisons still differ in words. The long-form fixtures
still match 36 of 40 checkpoint phrases in order.

In an isolated niri session, the release pasted the expected words from a
37.5-second paced clip with three seconds of leading silence. The measured
run took 544 ms from end of capture to paste after warm-up.

The same 1,400 public clips produced 8.06% Whisper WER after preroll
normalization, up from 8.03%. Decode and cleanup took 256 ms at p95, and
peak worker RSS was 474 MB. [Public preroll scores](eval-results/public/ctc/preroll.json).

The live Wayland app reached Ready after switching to CTC. The installed
recognizer passed the three original leading-silence checks with the saved
denoising setting enabled.

## Grammar fixes

`fix_grammar` is on by default. It uses proofbird/gector-bert-en 2.5.0 with the
rules in `src/grammar.rs`. These results come from the speech worker's own edits:

| Text                                      | Result                   |
| ----------------------------------------- | ------------------------ |
| 178 held-out sentences with mistakes      | 118 fully corrected      |
| 255 held-out correct sentences            | none changed             |
| 120 tricky correct sentences              | none changed             |
| 128 sentences such as “the team are”      | 4 changed                |
| 1,319 public transcripts (28,322 words)   | 9 changed, 1 known wrong |
| 791 correct sentences aimed at weak spots | 16 changed               |

The sentences with mistakes were written for this test. The previous model and
rules corrected 46 of the same 178. The last row is not an everyday error rate,
and the rules were adjusted after an earlier run on it changed 89.

A review on 2026-12-23 added five guards, and the table shows the results after
them. A sound-alike word is no longer swapped when it is the last word of a
sentence or of a dictated piece, because a pause in the middle of a sentence left
“let me check their” as “let me check there”. A word after before, after, on,
upon, at, during, for or by no longer gets “-ing”, because “before merge” became
“before merging”. “Are what we need” stays, a noun after a spoken year stays
singular, and “I am lead on this” and “we are go for launch” stay. The cost is
that mistakes such as “Put the box over their” and “She is good at solve problems”
are no longer fixed: three fewer of the 178. On the reviewer's own sentences the
guards left 156 of 170 mistakes fully corrected, against 157 before, and changed
none of 520 correct sentences, 1 of 237 tricky ones, and none of 60 cut-off pieces,
against 1, 11 and 17 before.

A later review stopped “we have merge conflicts” from becoming “merged conflicts”,
“merge ready” from becoming “merging ready”, and the filler “you know” from becoming
“you no”. Only named pairs are left alone, so “I have update docs” and “there is
know reason” are still fixed. On 546 sentences with noun pairs, 56 fewer were changed.

Known wrong edits: “Your going first is fine” becomes “You’re going first is
fine”, and lowercase names that end in “s” can count as plurals, as in “I think
slack threads is a mess”. When the recognizer drops a word, a swap can look right:
“in all your born not to remember him” becomes “in all you’re born”. “Then”
becomes “than” only before words that finish a comparison, so “more then ten”
stays. “You are write” also stays, because “write” is a common noun in software.

It adds 101 to 114 MiB to the worker at its peak. With the rebuilt Unified encoder,
the worker peaked at 819 to 827 MiB with the check on, in 16 runs of 15 s pieces
that are all speech, and at 720 to 733 MiB without it. It peaked at 824 to 870 MiB
while the grammar model still loaded after the speech model. A longer session
levels that out: after 124 public clips in one process the peak was 863 MiB, and
848 MiB before. With 76 MiB for the app and 12 MiB for its helpers, the whole app
peaks at 907 to 951 MiB, which is 0.89 to 0.93 GiB or 0.95 to 1.00 GB. With 30 s
pieces the worker peaked at 902 to 905 MiB and the whole app at about 993 MiB
(0.97 GiB, 1.04 GB). The punctuation model below came later and adds about
10 MiB.

The service limits of `tools/install.sh`, `MemoryHigh=1G` and `MemoryMax=1200M`,
also count the disk cache. This encoder keeps about 620 MiB of weights in the
worker's own memory, so its 623 MiB weights file must not stay in the cache of
the same service. The worker drops the file from the cache while it loads. In a
test scope with these limits, five interleaved runs each, loading again after an
unload took 3.4 to 4.9 s, against 5.7 to 9.7 s and about 330 MiB of swap before
that change. Naming the dimensions in the encoder graph and loading the grammar
model in parallel then cut it from 2.3 to 3.1 s to 1.6 to 2.1 s, again in five
interleaved runs each. All of it comes from a busy computer.

The timings come from an unpublished 4-bit encoder that this one replaced: on a computer at
several times its CPU capacity, the check took 24 ms at the median, 55 ms at p95
and 77 ms at most, the same as the previous model. It does not start a sentence
that it expects to finish later than about 100 ms after the check began, and it
keeps the fixes found by then. The grammar model loads beside the speech model.
That makes the speech model ready 0.1 to 0.5 s later at the median, but the check
was ready for a 3 s dictation sent as soon as the speech model was, in 19 of 19
runs, against 22 of 35 when it loaded afterwards. Until it is ready, text is left
unchanged. The check uses no CPU after its reply. An idle computer has not been
measured.

## Full stops between pieces

A dictation is recognized in pieces, and the recognizer often leaves out the full
stop at the end of a piece: in saved public speech it was missing at 32% of the
sentence ends that fell between two pieces, against 13% inside a piece. The worker
now asks a small punctuation model about such a join, only when the earlier piece
ends without a mark and the next one starts with a capital that is not “I” or a
word such as “and” or “which”. It adds “.” or “?” before number formatting, the
grammar check and capitals run, so they treat it like the recognizer's own mark.

Old and new builds decoded the same clips with the same settings. These errors are
counted before cleanup. Many references of the 152 clips have no punctuation:

| Set                                  | Words  | Stops added | Formatted errors | Whisper errors |
| ------------------------------------ | ------ | ----------- | ---------------- | -------------- |
| 117 long readings, held out          | 12,748 | 50          | 1,143 to 1,084   | 204 to 204     |
| 152 public clips                     | 5,366  | 9           | 1,193 to 1,194   | 318 to 318     |
| 682 short, noisy and very soft clips | 12,304 | 0           | 3,334 to 3,334   | 1,139 to 1,139 |

Of the 59 stops, 44 are sentence ends in the reference or the book, 4 stand where
the book has a semicolon or a dash, 1 where it has a comma, and 10 could not be
checked; 7 of those 10 read as right. In the readings, 38 of about 134 missing stops
came back. A stop missing at the end of a dictation stays missing. The next section is
about stops missing inside a piece.
A wrong stop also splits the sentence for the grammar check: in two clips the added
stop led to “it were better” becoming “it was better” and “I never seen” becoming
“I never saw”. The rule was measured with Unified only.

The model adds 9 to 10 MiB to the worker: over 8 runs each, in turn, the peak was 836
to 863 MiB with it and 832 to 849 MiB without. Added to the numbers above, the whole
app peaks at up to about 1.02 GB; that sum was not measured. A run takes 10 ms of processor time at the median and 15 ms at most. On a
computer at several times its CPU capacity that was 27 ms at the median and 146 ms
at p95. Most runs happen while you still speak. A dictation that follows one without
a final mark can pay for one run that is then ignored.

## Full stops inside a piece

When someone talks on, the recognizer can write 40 or more words without a full stop.
The punctuation model finds many of these sentence ends but also invents some, so the
worker takes a stop from it only where all of this holds:

- The stretch has at least 20 words without a sentence end, 8 of them before the place
  and 3 after it. Words such as “um” do not count.
- The pause before the next word is one of the two longest in the stretch. It lasts at
  least 0.7 s before a linking word such as “so” or “now”, and 1.5 s before others.
- The recognizer wrote no comma there, the word before can end a sentence (not “the” or
  “is”), and the next word is not one such as “and”, “which” or “yeah”.

Only the “.” or “?” and the capital of the next word are used. The stop is part of the
text as first heard, so numbers, the grammar check and capitals treat it like the
recognizer's own. With spoken commands on, a mark said after a pause replaces the added
stop, so “after the match. Full stop” does not end in two. The 110M CTC model, any model
without the punctuation model, and pieces that the worker splits again keep their text.
On the 110M CTC model the rule was tried on 11,997 words: it added nothing to real speech
and cut a name in two in a synthetic clip with a long pause.

The limits were chosen on public meetings (AMI), earnings calls and readings with
shortened pauses, whose references have punctuation. The last row was decoded after the
limits were fixed, with speakers that are in no other row. The row above it had helped
to choose the 1.5 s:

| Set                              | Words  | Missing inside pieces | Added, right | Comma in the reference | No mark there |
| -------------------------------- | ------ | --------------------- | ------------ | ---------------------- | ------------- |
| Meetings, tuning                 | 80,379 | 2,174                 | 79           | 3                      | 6             |
| Readings and calls, tuning       | 54,592 | 236                   | 1            | 1                      | 0             |
| Meetings, new speakers, 1st look | 33,447 | 807                   | 24           | 7                      | 6             |
| Meetings, unseen                 | 24,839 | 753                   | 17           | 2                      | 3             |

A second check used podcasts and show monologues, about 75,800 words from sources in no
row above. The rule added 7 stops. Six stand at a sentence end, one of them as “?” where
the reference has a full stop, and one stands where the reference has a comma.

On the unseen meetings that is about 6 right stops for each one where the reference has
no mark, below the aim of 9, and 2% of the missing stops. The numbers are small. Lower
pause limits found more stops but added wrong ones faster: without a clear pause, a
sentence that runs into the next one stays as it was. On the 1,039 clips of the seven
regular sets the rule added one stop, a right one, and no word changed. It is a small
gain, not a cure for long sentences without a stop.

A model run took 9 ms at the median, 16 ms at p95 and 34 ms at most on a busy computer,
and most pieces need none. In four runs each, in turn, the worker peaked at 818 to
827 MiB with the change and 819 to 821 MiB without it. These numbers are for
Unified. With the 110M TDT model, on 48,900 words of the meetings, the rule added 31
stops: 22 right, 2 at a comma, 6 where the reference has no mark and 1 not aligned.

## Repeated phrases and cut-off words

`remove_repetitions` also removes a repeated phrase of two to four small words that
cannot end there, such as “it will it will be” or “in the in the”, and a cut-off
start before the whole word, such as “th the” or “to l lose”. A comma or full stop
between the copies keeps both. In 94 million words of correct English with their
punctuation, every phrase it removed was a real duplicate. It changed 10 of the 834
public clips, all rightly; they are 7 different passages.

When the recognizer leaves out a full stop, two sentences can meet and look like a
stutter: “the only shoes I have I have to clean them” loses “I have”. The phrase stays
when its second copy starts with a capital other than “I”, or when a word such as
“what” or “how” stands within four words before it. With the full stop between every
two sentences removed, words were lost at 7 of 428,589 joins in TED talks, or 36 when
the second sentence also lost its capital. In film subtitles it was 405 of 3,000,000,
or 761; many of those are a speaker who repeats himself. In a simulation on marked
telephone speech the rule removed 2,098 stutters and 54 phrases not marked as one.

A single cut-off letter is removed only after a small word such as “the”, “to” or
“but”, so “the value of m must be positive” and “vitamin b boosts” stay.

Public references spell stutters out, so the measured strict errors rose from 1,862
to 1,874 in 17,670 words, 11 of them from these removals. Against references with
their own stutters removed, Whisper errors on all changed clips fell from 67 to 62.

## Names heard as other words

No rule names a word. A name is fixed only from what the user corrected and copied, or
from the vocabulary list.

- One correction now starts the replacement; it took three. The sound matching used for the
  vocabulary also finds other misheard forms, only where the text has a word that is not in
  the built-in lists.
- A misheard phrase of everyday words is replaced only where a name fits. Short lists of
  English function words decide this. After “what’s up” was corrected to a name once, “Tell
  me what’s up” and “That is what’s up” stay, and “on what’s up” changes.
- A name is also learned when the word beside it was corrected in the same copy.
- Learned names are no longer given to the recognizer. Ten extra names at the default score
  changed 50 of 833 general clips and raised simple word errors from 1,736 to 1,767.
- A vocabulary word that the recognizer writes several times in a row is written once, also
  when it is the whole text; see “Names said alone”.

The names below were spoken by a synthetic American English voice in clean audio. The first
two rows teach one or two corrections and count the name in the same speaker's other
sentences. “Before” after two corrections includes the recognizer hint that was removed.
The first four rows replay recognizer text through the learning and cleanup code. In the
last two, “before” is the installed version, and the lost name came from a different
recognizer text.

| Held-out names                                    | Before | After |
| ------------------------------------------------- | ------ | ----- |
| Right after one correction, of 192                | 92.0   | 122.9 |
| Right after two corrections, of 111               | 65.9   | 72.0  |
| Ordinary clips changed, all names taught, of 136  | 0      | 0     |
| Written sentences changed, all taught, of 12,000  | 0      | 1     |
| Right with the name in the vocabulary, of 306     | 267    | 266   |
| Doubled with the name in the vocabulary, of 442   | 8      | 0     |

On the 834 general clips Whisper errors were 1,432 and 1,431 in two runs, against 1,432
and 1,431 for the installed version. The texts differed only where the recognizer itself
gave another text. The 20 clips of silence or noise stayed empty. The worker is unchanged.
With 341 corrections taught, cleanup takes 0.5 to 0.7 ms of processor time per dictation, up
from 0.4 ms. Memory and delay of the whole app were not measured; a text-only test program
peaked at 16 MiB, up from 12.

Not solved: a name heard as one everyday word or as a very different word, a name that is
also an everyday word, and “What’s up?” against a similar name in the vocabulary, which
turned into the name in 5 or 6 of 120 clips, as before. “An update on what’s up with the
build” is changed wrongly after such a correction.

Two other methods were measured and left out. Reading the audio a second time with a boost
for the names that sound close lost 15 of 267 held-out vocabulary names. Used only for
learned names, it wrote the name into 18 to 20 of 136 ordinary tuning clips. Choosing by
sentence context turned 40 of 120 “what’s up” clips into a name.

## Names said alone

With boosting on, a short vocabulary word dictated on its own is often written several times:
“Sheila sheila sheila.” Three or more copies were dropped as an echo, so the dictation was
lost, and “Marvin. Marvin.” stayed doubled. The word is now written once. On 20 clips of
silence or noise with each of two vocabularies nothing was written, before or after. On 148
clips of real background noise with each of three vocabularies the old and new text were equal.

The copies must be the same word apart from `. , ! ?`, so “C, C++, C#.” stays, and the rule is
off when removing repetitions is off. A real double name in the vocabulary, such as “New York,
New York.” said alone, is also written once.

**Vocabulary > Single words** in the settings window is optional and helps with words that are regularly
misheard. The user says each vocabulary word alone three times. What the recognizer wrote
instead is shown as a pair, and the user accepts or refuses it. An accepted pair changes a
dictation only when it is the whole text. A form is not offered when it contains a vocabulary
word or the left side of a rule under **Corrections**, is a spoken command, or already stands for another
word. A form made only of the 300 most common words is offered when it was heard twice, with
“No” as the focused answer. A word keeps at most three forms. The pairs are stored in
`learned.json`; older files load unchanged, but an older version of the app cannot read a file
with pairs and turns its word learning off. Audio and sentences are not stored.

Corrections never add a pair, because an everyday phrase could then become a name without a
question. Putting the heard words back twice ends an accepted pair.

The numbers replay recognizer text through the final learning and cleanup code. “Right” means
that the text is the word, written once. Three readings teach and the speaker's other clips
count. The first three rows are one-second clips of real speakers from Speech Commands (CC BY
4.0), averaged over five random choices of the readings; the words stand in for names. An
earlier study chose the rule and its limit on common words after seeing the second and last
rows; the third row was made after the rule was fixed. The last row uses two sets of synthetic
voices. “Everyday refused” accepts every pair except those where “No” is focused.

| Word said alone, later clips              | Before | Written once | Everyday refused | All accepted |
| ----------------------------------------- | ------ | ------------ | ---------------- | ------------ |
| Marvin, Sheila, Visual, 151 speakers, 188 | 85.4   | 154.8        | 162.0            | 162.0        |
| Learn, Follow, 195 speakers, 513          | 306.0  | 354.8        | 395.2            | 411.8        |
| Backward, Forward, Bird, Tree, 47, 73     | 51.0   | 66.0         | 71.0             | 71.0         |
| 21 hard names, 12 synthetic voices, 528   | 176    | 176          | 271              | 292          |

- For real speakers the setup gain rests on few words: Learn and Follow, which were seen before
  the rule was chosen, and in the fresh third row only Forward. Backward, Bird and Tree gained
  nothing, and neither did Happy, House and Cat from 64 other speakers (71.4 of 72 with and
  without). Writing the word once holds in all of these sets.
- 14 other names from 8 synthetic voices: 92 of 336 right without setup, 151 with everyday pairs
  refused, 199 with all accepted. Accepting all turned 47 of 544 short ordinary clips into a
  name, 24 of them right before, mostly “No.” for Noor and “One.” for Bun. With everyday pairs
  refused it was 14, 1 of them right before.
- Over all clips of a word alone, 192 of 285 were right before and 256 after for the third
  row, and 421 and 897 of 1,029 for the first. These need no setup.
- The gain is partly personal: with the pairs of another speaker the second row reached
  376.8 and the third 66.0.
- Of 2,280 clips of other single words by the real speakers, the pairs changed none. Of 1,188
  synthetic ordinary clips they changed 3, each “What’s up?” said alone, and none with
  everyday pairs refused.
- Adding pairs from corrections was removed. It did nothing for the real speakers, raised the
  synthetic voices from 184.6 to 204.0 of 528 without setup and added 2 after it, and cost 2.6
  of 27 right ordinary clips.
- Cleanup takes about 0.03 ms longer with 100 words and 300 pairs. The worker is unchanged.
- On the 834 general clips Whisper errors were 1,432 before and after. One of the 1,039 clips
  of the seven regular sets changed, a capital that came from the recognizer itself. The
  worker peaked at 836 MiB on a busy computer.

Left out after two studies: reading whole sentences, which made 3 of 1,024 names right that
were wrong on held-out real readers, no more than the existing learning; replacing every
misheard form inside sentences, which gained 11 but raised invented names from 4 to 24; a boost
per word; boosting the misheard forms; and personal settings for level, pauses or speed. The
owner's voice, real product names said by real people and a real microphone were not tested.

## Ordinary words written as vocabulary words

With "Claude" in the vocabulary, "Proceed." or "Cloud storage" was sometimes written with
that name. The recognizer adds the vocabulary bonus to every piece of a word, and it adds it
twice, so a short name that is cut into five pieces gets 15 points at the default score and
one with two pieces gets 6. That is enough to win against a clearly heard ordinary word.

A vocabulary word in the text is now checked when its own score without the bonus is -7.5 or
lower. The same audio is then read once more without the vocabulary, and the words in that
place are taken from this plain reading if all of this holds:

- the plain reading is surer than one half (a summed score of at least -0.7);
- it scores at least 7.5 better than the vocabulary word without the bonus;
- it is not longer in words than the vocabulary word, and does not spell it in parts;
- the words directly before and after that place are the same in both readings.

The rest of the text stays as it was. No word is named in the code. The limits were chosen on
2,026 synthetic clips with 76 other names and ordinary sentences with similar words. A
vocabulary with a slash in a term is not checked, because the recognizer splits it there.

All voices below are synthetic except in part of the general clips. The clips of the last
eleven rows were not used to choose the limits. The last four use British voices from a second
speech model.

| Clips                                                           | Before | After |
| --------------------------------------------------------------- | ------ | ----- |
| Tuning, 2,026 clips: vocabulary word right                      | 722    | 712   |
| Tuning, 2,026 clips: vocabulary word invented                   | 43     | 33    |
| “Claude” said, right, of 80                                     | 75     | 74    |
| “Proceed”, “cloud” and similar: name invented, of 224           | 30     | 9     |
| The same 224 clips, word errors                                 | 81     | 60    |
| Held-out names, each alone in the vocabulary, right, of 306     | 267    | 266   |
| Held-out names, 34 in the vocabulary, right, of 306             | 260    | 259   |
| Held-out ordinary clips with an invented name, of 136           | 24     | 23    |
| Whisper errors on the 834 general clips                         | 1,432  | 1,432 |
| New voices, “Claude” said, right, of 264                        | 183    | 167   |
| New voices, 18 other names, right, of 216                       | 137    | 134   |
| New voices, ordinary clips: name invented, of 376               | 81     | 51    |
| New voices, word errors on 712 clips with names and without     | 572    | 561   |

The gain is large only for a name like “Claude”, and it has a price: with the new voices about
one correct “Claude” in eleven became another word, such as “cord” or “God”. No limit separates
the two cases. A plain “God” for a spoken “Claude” scored -0.02, and a correct “Proceed.”
scored -0.44. A stricter -0.35 would nearly halve the lost names, but it would also remove
about a third fewer wrong ones. In 15 of the 24 held-out ordinary clips the name is itself the
everyday word, such as “linear”, which this check cannot tell apart. The 20 clips of silence or
noise stayed empty. With the “WhatsApp” clips, 172 of 174 names stayed right.

A dictation without a doubtful vocabulary word takes as long as before. A doubtful one is read
twice, which nearly doubles the recognition time of that piece: on a busy machine the median
went from 0.13 to 0.22 seconds for clips of about 2 seconds, and from 0.62 to 1.13 seconds for
clips of 11 to 15 seconds. When “Claude” was said and written, 29 of 75 and 115 of 183 texts
were read twice. Peak worker memory in the evaluator was at most 860 MiB. The owner's voice and
the whole app were not measured.

On sound without words the vocabulary bonus could still win, sometimes many times: near-silent
speech and distant voices became “Claude Claude Claude”. Three or more repeats of one word were
already dropped as an echo, but “Claude Claude.” was pasted as “Claude.” and “Claude found” as it
was. When the reading without the vocabulary is empty and the average score of the reading with it,
bonus included, is below -0.5, the piece now stays empty.

| Clips, with the owner's ten vocabulary words                         | Before | After |
| -------------------------------------------------------------------- | ------ | ----- |
| Silence, noise, distant or near-silent speech, 2,848: name invented  | 23     | 12    |
| The same clips: name invented by the recognizer, before the cleanup  | 46     | 12    |
| Names said once, loud, soft or in noise, right, of 480               | 280    | 280   |
| Names said two or three times, right, of 480                         | 239    | 237   |
| Whisper errors on the seven regular sets, 1,039 clips                | 1,646  | 1,646 |

Digital silence, steady noise and hum gave no name. The 12 names left come from real voices in
the background or almost inaudible speech, where the recognizer is sure enough or also hears other
words. Of 728 synthetic clips with names or similar words, one text in loud noise, “Give Claude
file.”, was lost. A vocabulary with a slash in a term does not get this check. The echo rule has a
price that is not solved: “Claude” said once was written three times and dropped in 7 of 48 clips.

A second check used other voices, partly real recordings. On 660 new near-silent or distant
clips the pasted names fell from 26 to 17. The price is a few short texts that vanish: 2 of 1,200
synthetic short commands with a name (“Claude, please.” almost inaudible, “Open Dijo.” in noise as
loud as the voice) and 6 of 1,500 names cut out of real sentences, mostly in loud noise. The
rule never acted in 396 whole real sentences or 240 long dictations ending with a name. An extra
limit on the name's own score would keep more real names, but also more invented ones such as
“Philip Philippe”, so it was not added.

## Missing small words

Nothing was changed. A small word missing from otherwise correct text occurs about
once in 300 words, and no tested setting or text model restored more words than it
broke. `blank_penalty` from 0.2 to 1.0 traded dropped words for invented ones.

## Follow-through against both plans

| Plan           | Reference | Follow-through                                                                                                                                                                                                                                                                                                                                                       |
| -------------- | --------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Step 0, A8     | 9         | Prepared 1,400 public clips, 200 per set, with pinned revision and fixed seed. Added speed, MP3 and Opus transforms, per-set macro WER, confidence counts and a sweep runner. Personal recordings require a supplied corpus.                                                                                                                                         |
| A1, A3, A4     | 1, 10, 11 | Conservative fuzzy matching and echo filter, plus opt-in confidence gating. Added a reference-hotword sanity gate and keyword/control sweeps. Keep boosting opt-in until it improves recall on representative jargon without hurting controls.                                                                                                                       |
| A2, L1, M1, M4 | 6, 12     | Bounded pieces release audio after decode. Cancellation discards queued pieces. Typed results preserve total input duration, including skipped silent chunks. Real microphone contention and allocator peak comparisons remain hardware measurements.                                                                                                                |
| A5, A6, L3     | 2, 11     | Capped gain and one energy-gated retry, both on by default. The retry cut Whisper errors from 267 to 248 on 72 very soft clips and wrote nothing on 20 clips of silence or noise. The harness compares gain, VAD, denoise, thread count, blank penalty, beam paths, piece length and model-local ORT options. Production defaults require larger paired comparisons. |
| A7             | 13        | Number formatting, on by default. Every number follows one rule; prose number words and protected spans stay.                                                                                                                                                                                                                                                        |
| A8             | 9         | Exact invariance remains available and reports punctuation differences. `--word-invariance` separately checks normalized word sequences while recording exact-format differences.                                                                                                                                                                                    |
| L2             | 15        | Tested the fallback and held-modifier behavior. Live modifier polling needs readable keyboard devices.                                                                                                                                                                                                                                                               |
| M2, M3         | 20        | Added shorter idle unload options and checksum-pinned Parakeet 110M exports. Both use 80 features and greedy decoding. CTC was the first-run default until Unified returned.                                                                                                                                                                                         |
| A9             | 10        | Parse word confidence and remap timestamps to source audio. A word without native duration data ends at the next token.                                                                                                                                                                                                                                              |
| —              | 8, 19     | Opt-in private spool, crash recovery, failed recordings and history. Retry copies the result. Retain 20 WAVs per collection. Deletion is explicit, and recovery resumes safely after a crash during WAV promotion.                                                                                                                                                   |
| A9             | 14, 16    | Added opt-in spoken punctuation, bounded restarts and filler capitalization. Exact whole-utterance commands preserve literal phrases within ordinary speech.                                                                                                                                                                                                         |
| —              | 18        | Hold mode generates native press/release bindings and validates them before saving. Installed niri 26.04 rejects those bindings, so existing shortcuts stay active. Evdev support remains open. The test account has no readable evdev event devices for verification.                                                                                               |
| A9             | 17        | Learns from corrected text that you copy, without accessibility access. Accuracy in real use has not been measured.                                                                                                                                                                                                                                                  |
| M5, A9         | 5, 20–24  | Worker allocator trimming ships. Global allocator changes, alternative GPU/NPU engines, sherpa 2.x, LLM cleanup, personalized fine-tuning and batch decoding remain experiments. The documents condition these on evidence or label them optional.                                                                                              |

See [eval-results/README.md](eval-results/README.md) for repeatable commands and measurement details.
