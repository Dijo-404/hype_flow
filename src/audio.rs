use crate::backend::{Engine, PCM_LIMIT, RATE, Transcription};
use crate::process::{CHILD_GRACE, ChildGroup, POLL_INTERVAL, nonblocking, poll, run_command};
use crate::segments::{eager_cut, pause, power, quiet_tail, quietest};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use unicode_casefold::UnicodeCaseFold;

const CHUNK: usize = 1600;
const PREROLL_BYTES: usize = RATE;
const HOLD_TIME: Duration = Duration::from_secs(30);
const FIRST_AUDIO_TIMEOUT: Duration = Duration::from_secs(5);
const LAST_WORD: Duration = Duration::from_millis(150);
const DIAGNOSTIC_LIMIT: usize = 400;
const TRIAL_TIME: f64 = 0.9;
const TRIAL_PAUSE: usize = RATE * 3 / 5;
const TRIAL_MINIMUM: usize = RATE * 2;
pub(crate) const MIN_RECORDING_BYTES: usize = RATE * 2 * 3 / 10;

type FrameCallback = Arc<dyn Fn(f64, f64) + Send + Sync>;
type EndCallback = Arc<dyn Fn() + Send + Sync>;
type FrameNotice = (FrameCallback, f64, f64);

pub fn sources() -> Vec<(String, String)> {
    let Ok(output) = run_command(&mut Command::new("pw-dump"), None, Duration::from_secs(3)) else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let Ok(nodes) = serde_json::from_slice::<Vec<Value>>(&output.stdout) else {
        return Vec::new();
    };
    let mut found: Vec<(String, String)> = Vec::new();
    for node in nodes {
        let props = &node["info"]["props"];
        if node["type"] != "PipeWire:Interface:Node"
            || !matches!(
                props["media.class"].as_str(),
                Some("Audio/Source" | "Audio/Source/Virtual")
            )
        {
            continue;
        }
        if let Some(name) = props["node.name"].as_str().filter(|name| !name.is_empty()) {
            let description = props["node.description"]
                .as_str()
                .filter(|description| !description.is_empty())
                .unwrap_or(name)
                .to_owned();
            if let Some((_, previous)) = found.iter_mut().find(|(existing, _)| existing == name) {
                *previous = description;
            } else {
                found.push((name.to_owned(), description));
            }
        }
    }
    found.sort_by_cached_key(|(_, description)| description.case_fold().collect::<String>());
    found
}

struct Trial {
    length: usize,
    limit: f64,
    heard: Transcription,
}

#[derive(Default)]
pub struct Committed {
    pub transcript: Transcription,
    limit: f64,
    trial: Option<Trial>,
    cleaned: String,
    checked: usize,
}

impl Committed {
    fn push(&mut self, piece: &[u8], decoded: Transcription) {
        let offset = self.transcript.audio_seconds;
        self.transcript.append(decoded, offset);
        self.limit = 0.01 * power(piece);
    }

    fn receive(
        &mut self,
        engine: &Engine,
        piece: Piece,
        epoch: u64,
        cancelled: &impl Fn() -> bool,
        clean: &impl Fn(&Transcription) -> Option<String>,
    ) -> Result<()> {
        let trial = self.trial.take();
        if let Some(limit) = piece.trial {
            let length = piece.pcm.len();
            if engine.expected_decode(length) <= TRIAL_TIME {
                match engine.transcribe_once(&piece.pcm, epoch, &|| false) {
                    Ok(heard) if heard.text.is_empty() => {}
                    Ok(heard) => {
                        self.trial = Some(Trial {
                            length,
                            limit,
                            heard,
                        });
                    }
                    Err(_) => engine.revive(epoch, cancelled),
                }
            }
        } else {
            let heard = match trial.filter(|trial| trial.length == piece.pcm.len()) {
                Some(trial) => trial.heard,
                None => engine.transcribe_detailed_scoped(&piece.pcm, epoch, &|| false)?,
            };
            self.push(&piece.pcm, heard);
        }
        let mut heard = self.transcript.clone();
        if let Some(trial) = &self.trial {
            let offset = heard.audio_seconds;
            heard.append(trial.heard.clone(), offset);
        }
        let cleaned = clean(&heard).unwrap_or_default();
        let same = self.cleaned.bytes().zip(cleaned.bytes());
        self.checked = self
            .checked
            .min(same.take_while(|(old, new)| old == new).count());
        self.cleaned = cleaned;
        Ok(())
    }

    fn check_sentence(
        &mut self,
        engine: &Engine,
        epoch: u64,
        cancelled: &impl Fn() -> bool,
    ) -> bool {
        let spaces = self.cleaned.match_indices(char::is_whitespace);
        let end = spaces
            .map(|(index, _)| index)
            .filter(|index| self.cleaned[..*index].ends_with(['.', '!', '?']))
            .chain([self.cleaned.len()])
            .find(|end| *end > self.checked);
        if let Some(end) = end {
            engine.grammar_edits(&self.cleaned[..end], &|| false);
            engine.revive(epoch, cancelled);
            self.checked = end;
        }
        end.is_some()
    }

    pub fn finish(
        mut self,
        tail: &[u8],
        decode: impl FnOnce(&[u8]) -> Result<Transcription>,
    ) -> Result<(Transcription, bool)> {
        let skipped = !self.transcript.text.is_empty() && quiet_tail(tail, self.limit);
        if !skipped {
            let trial = self.trial.take().filter(|trial| {
                let end = tail.len().saturating_sub(RATE / 5).max(trial.length);
                tail.get(trial.length..end).is_some_and(|rest| {
                    let floor = 3.0 * quietest(&tail[..end]);
                    quiet_tail(rest, trial.limit.min(floor.max(1e-6)))
                })
            });
            let heard = match trial {
                Some(trial) => trial.heard,
                None => decode(tail)?,
            };
            let offset = self.transcript.audio_seconds;
            self.transcript.append(heard, offset);
        }
        Ok((self.transcript, skipped))
    }
}

pub fn transcribe_eager(
    engine: &Engine,
    pcm: &[u8],
    maximum_seconds: usize,
    clean: impl Fn(&Transcription) -> Option<String>,
) -> Result<(Transcription, bool)> {
    let (sender, receiver) = mpsc::sync_channel(1);
    let mut session = Session::new(Arc::new(|_, _| {}), Arc::new(|| {}));
    session.pieces = Some(PieceQueue::new(sender, maximum_seconds, engine));
    let epoch = engine.recording_epoch();
    let mut committed = Committed::default();
    for chunk in pcm.chunks(CHUNK) {
        session.feed(chunk);
        if let Ok(piece) = receiver.try_recv() {
            committed.receive(engine, piece, epoch, &|| false, &clean)?;
            while committed.check_sentence(engine, epoch, &|| false) {}
        }
    }
    committed.finish(session.pcm.make_contiguous(), |tail| {
        engine.transcribe_detailed(tail)
    })
}

struct Piece {
    pcm: Vec<u8>,
    trial: Option<f64>,
    _busy: Arc<()>,
}

struct PieceQueue {
    sender: mpsc::SyncSender<Piece>,
    maximum_seconds: usize,
    ctc: bool,
    trial: Option<(usize, f64)>,
    earliest: usize,
    busy: Arc<()>,
}

impl PieceQueue {
    fn new(sender: mpsc::SyncSender<Piece>, maximum_seconds: usize, engine: &Engine) -> Self {
        Self {
            sender,
            maximum_seconds,
            ctc: engine.normalizes_ctc_preroll(),
            trial: None,
            earliest: TRIAL_MINIMUM,
            busy: Arc::new(()),
        }
    }

    fn next(&mut self, pcm: &[u8]) -> Option<(usize, Option<f64>)> {
        let latest = pcm.len().saturating_sub(RATE / 5);
        if let Some((end, limit)) = self.trial
            && latest >= end
            && power(&pcm[latest..]) > limit
        {
            self.trial = None;
            self.earliest = pcm.len() + TRIAL_PAUSE;
        }
        if let Some(cut) = eager_cut(pcm, self.maximum_seconds, self.ctc) {
            return Some((self.trial.map_or(cut, |(end, _)| end), None));
        }
        if self.ctc
            || self.trial.is_some()
            || Arc::strong_count(&self.busy) > 1
            || pcm.len() < self.earliest
        {
            return None;
        }
        pause(pcm, TRIAL_PAUSE).map(|limit| (pcm.len(), Some(limit)))
    }
}

struct Session {
    pcm: VecDeque<u8>,
    started: Instant,
    ended: bool,
    recorded: usize,
    frame_bytes: usize,
    squares: u64,
    on_frame: FrameCallback,
    on_end: EndCallback,
    pieces: Option<PieceQueue>,
    spool: Option<File>,
}

impl Session {
    fn new(on_frame: FrameCallback, on_end: EndCallback) -> Self {
        Self {
            pcm: VecDeque::new(),
            started: Instant::now(),
            ended: false,
            recorded: 0,
            frame_bytes: 0,
            squares: 0,
            on_frame,
            on_end,
            pieces: None,
            spool: None,
        }
    }

    fn spool_failed(&mut self, error: io::Error) {
        eprintln!("Could not save recovery audio: {error}");
        if let Some(spool) = self.spool.take()
            && let Err(error) = spool.set_len(0)
        {
            eprintln!("Could not discard partial recovery audio: {error}");
        }
    }

    fn speaking(&mut self) -> bool {
        let pcm = &*self.pcm.make_contiguous();
        let limit = (0.02 * power(pcm)).max(3.0 * quietest(pcm));
        let latest = pcm.rchunks(CHUNK).take(2);
        !self.ended
            && pcm.len() >= TRIAL_PAUSE
            && latest.filter(|step| power(step) > limit).count() == 2
    }

    fn end(&mut self) -> Option<EndCallback> {
        (!std::mem::replace(&mut self.ended, true)).then(|| Arc::clone(&self.on_end))
    }

    fn feed(&mut self, data: &[u8]) -> (Option<FrameNotice>, Option<EndCallback>) {
        if self.ended {
            return (None, None);
        }
        let accepted = data.len().min(PCM_LIMIT - self.recorded);
        let data = &data[..accepted];
        if let Some(spool) = &mut self.spool
            && let Err(error) = spool.write_all(data)
        {
            self.spool_failed(error);
        }
        self.recorded += accepted;
        let overflow = (self.pcm.len() + accepted).saturating_sub(PCM_LIMIT);
        self.pcm.drain(..overflow);
        self.pcm.extend(data);
        if let Some(queue) = &mut self.pieces
            && let Some((length, trial)) = queue.next(self.pcm.make_contiguous())
        {
            let piece = Piece {
                pcm: self.pcm.range(..length).copied().collect(),
                trial,
                _busy: Arc::clone(&queue.busy),
            };
            match queue.sender.try_send(piece) {
                Ok(()) => {
                    queue.trial = trial.map(|limit| (length, limit));
                    if trial.is_none() {
                        queue.earliest = TRIAL_MINIMUM;
                        self.pcm.drain(..length);
                    }
                }
                Err(mpsc::TrySendError::Disconnected(_)) => self.pieces = None,
                Err(mpsc::TrySendError::Full(_)) => {}
            }
        }

        let (first, tail) = data.split_at((CHUNK - self.frame_bytes).min(accepted));
        self.squares += squares(first);
        self.frame_bytes += first.len();
        let frame = if self.frame_bytes == CHUNK {
            let rms = (self.squares as f64 / (CHUNK / 2) as f64).sqrt() / 32768.0;
            let duration = (self.recorded - tail.len()) as f64 / (RATE * 2) as f64;
            self.frame_bytes = tail.len();
            self.squares = squares(tail);
            Some((Arc::clone(&self.on_frame), (rms * 8.0).min(1.0), duration))
        } else {
            None
        };
        let end = if self.recorded == PCM_LIMIT {
            self.end()
        } else {
            None
        };
        (frame, end)
    }
}

fn squares(data: &[u8]) -> u64 {
    data.as_chunks::<2>()
        .0
        .iter()
        .map(|sample| {
            let value = i64::from(i16::from_le_bytes(*sample));
            (value * value) as u64
        })
        .sum()
}

struct CaptureState {
    session: Option<Session>,
    ring: VecDeque<u8>,
    expires: Option<Instant>,
    closed: bool,
    failure: Option<String>,
}

struct Capture {
    target: String,
    state: Arc<Mutex<CaptureState>>,
    closing: Arc<AtomicBool>,
    input: Option<JoinHandle<()>>,
}

struct IdleCapture {
    capture: Option<Capture>,
    epoch: u64,
}

static IDLE: Mutex<IdleCapture> = Mutex::new(IdleCapture {
    capture: None,
    epoch: 0,
});

impl Capture {
    fn open(target: &str, session: Session) -> Result<Self> {
        let mut command = Command::new("stdbuf");
        command.args([
            "-o0",
            "pw-record",
            "--raw",
            "--format",
            "s16",
            "--rate",
            &RATE.to_string(),
            "--channels",
            "1",
            "--quality",
            "10",
            "--latency",
            "50ms",
            "--target",
            target,
            "--properties",
            "{ application.name = HypeFlow media.role = Communication }",
            "-",
        ]);
        let mut child = ChildGroup::spawn(
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )?;
        let stdout = child.child.stdout.take().expect("stdout is piped");
        let stderr = child.child.stderr.take().expect("stderr is piped");
        nonblocking(&stdout)?;
        nonblocking(&stderr)?;
        let state = Arc::new(Mutex::new(CaptureState {
            session: Some(session),
            ring: VecDeque::with_capacity(PREROLL_BYTES),
            expires: None,
            closed: false,
            failure: None,
        }));
        let closing = Arc::new(AtomicBool::new(false));
        let input = thread::Builder::new()
            .name("hype-flow-audio".into())
            .spawn({
                let state = Arc::clone(&state);
                let closing = Arc::clone(&closing);
                move || {
                    let error = read_capture(&mut child, stdout, stderr, &state, &closing).err();
                    let ended = {
                        let mut state = state.lock().unwrap();
                        state.closed = true;
                        state.ring.clear();
                        state.failure = error.map(|failure| format!("{failure:#}"));
                        if closing.load(Ordering::Acquire) {
                            None
                        } else {
                            state.session.as_mut().and_then(Session::end)
                        }
                    };
                    if let Some(ended) = ended {
                        ended();
                    }
                    child.terminate(CHILD_GRACE);
                }
            })?;
        Ok(Self {
            target: target.to_owned(),
            state,
            closing,
            input: Some(input),
        })
    }

    fn close(&mut self) -> Result<()> {
        self.closing.store(true, Ordering::Release);
        if let Some(input) = self.input.take()
            && input.thread().id() != thread::current().id()
            && input.join().is_err()
        {
            bail!("Microphone capture thread failed");
        }
        Ok(())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn feed_capture(state: &Mutex<CaptureState>, data: &[u8]) {
    let (frame, ended) = {
        let mut state = state.lock().unwrap();
        if let Some(session) = &mut state.session {
            session.feed(data)
        } else {
            let overflow = (state.ring.len() + data.len()).saturating_sub(PREROLL_BYTES);
            state.ring.drain(..overflow);
            state.ring.extend(data);
            (None, None)
        }
    };
    if let Some((callback, volume, duration)) = frame {
        callback(volume, duration);
    }
    if let Some(callback) = ended {
        callback();
    }
}

fn read_available(pipe: &mut Option<impl Read>, buffer: &mut [u8]) -> io::Result<usize> {
    match pipe.as_mut().expect("polled pipe is open").read(buffer) {
        Ok(0) => {
            *pipe = None;
            Ok(0)
        }
        Ok(count) => Ok(count),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(0)
        }
        Err(error) => Err(error),
    }
}

fn read_capture(
    child: &mut ChildGroup,
    stdout: impl Read + AsRawFd,
    stderr: impl Read + AsRawFd,
    state: &Mutex<CaptureState>,
    closing: &AtomicBool,
) -> Result<()> {
    let mut stdout = Some(stdout);
    let mut stderr = Some(stderr);
    let mut diagnostics = VecDeque::new();
    let mut chunk = [0; CHUNK];
    let mut pending = 0;
    let mut eof_deadline = None;
    while !closing.load(Ordering::Acquire) {
        {
            let state = state.lock().unwrap();
            let now = Instant::now();
            if state.expires.is_some_and(|expiry| now >= expiry) {
                return Ok(());
            }
            if state.session.as_ref().is_some_and(|session| {
                session.recorded == 0 && session.started.elapsed() >= FIRST_AUDIO_TIMEOUT
            }) {
                bail!("No microphone audio. Check the selected input device and PipeWire.");
            }
        }
        if stdout.is_none() {
            let deadline =
                *eof_deadline.get_or_insert_with(|| Instant::now() + Duration::from_millis(300));
            if (stderr.is_none() || Instant::now() >= deadline)
                && let Some(status) = child.reap_exited()?
            {
                if !status.success() && status.signal() != Some(libc::SIGTERM) {
                    let detail = String::from_utf8_lossy(diagnostics.make_contiguous());
                    bail!("Microphone capture failed: {}", detail.trim());
                }
                if pending != 0 {
                    bail!("Microphone capture ended with an incomplete PCM16 sample");
                }
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!("Microphone capture closed its audio stream");
            }
        }

        let mut fds = [
            libc::pollfd {
                fd: stdout.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: stderr.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        poll(&mut fds, POLL_INTERVAL)?;
        if closing.load(Ordering::Acquire) {
            break;
        }
        if fds[1].revents != 0 {
            let mut message = [0; 4096];
            let count = read_available(&mut stderr, &mut message)?;
            diagnostics.extend(&message[..count]);
            let overflow = diagnostics.len().saturating_sub(DIAGNOSTIC_LIMIT);
            diagnostics.drain(..overflow);
        }
        if fds[0].revents != 0 {
            let length = pending + read_available(&mut stdout, &mut chunk[pending..CHUNK])?;
            let complete = length & !1;
            if complete != 0 {
                feed_capture(state, &chunk[..complete]);
            }
            pending = length - complete;
            if pending != 0 {
                chunk[0] = chunk[complete];
            }
        }
    }
    Ok(())
}

struct EagerInference {
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<Committed>>>,
}

impl Drop for EagerInference {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

pub struct Recorder {
    capture: Capture,
    hold: bool,
    idle_epoch: u64,
    eager: Option<EagerInference>,
}

impl Recorder {
    pub fn start(
        target: &str,
        hold: bool,
        on_frame: impl Fn(f64, f64) + Send + Sync + 'static,
        on_end: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::start_session(
            target,
            hold,
            Session::new(Arc::new(on_frame), Arc::new(on_end)),
        )
    }

    fn start_session(target: &str, hold: bool, mut session: Session) -> Result<Self> {
        let (idle, idle_epoch) = {
            let mut idle = IDLE.lock().unwrap();
            (idle.capture.take(), idle.epoch)
        };
        if let Some(capture) = idle {
            if capture.target == target {
                let mut state = capture.state.lock().unwrap();
                if !state.closed && state.expires.is_some_and(|expiry| expiry > Instant::now()) {
                    session.pcm.extend(state.ring.drain(..));
                    if let Some(spool) = &mut session.spool
                        && let Err(error) = spool.write_all(session.pcm.make_contiguous())
                    {
                        session.spool_failed(error);
                    }
                    state.session = Some(session);
                    state.expires = None;
                    drop(state);
                    return Ok(Self {
                        capture,
                        hold,
                        idle_epoch,
                        eager: None,
                    });
                }
            }
            drop(capture);
        }
        let capture = Capture::open(target, session).context("Could not open microphone")?;
        Ok(Self {
            capture,
            hold,
            idle_epoch,
            eager: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_eager(
        target: &str,
        hold: bool,
        on_frame: impl Fn(f64, f64) + Send + Sync + 'static,
        on_end: impl Fn() + Send + Sync + 'static,
        engine: Arc<Engine>,
        maximum_seconds: usize,
        spool: Option<&Path>,
        clean: impl Fn(&Transcription) -> Option<String> + Send + 'static,
    ) -> Result<Self> {
        let epoch = engine.recording_epoch();
        let (sender, receiver) = mpsc::sync_channel(64);
        let mut session = Session::new(Arc::new(on_frame), Arc::new(on_end));
        let queue = PieceQueue::new(sender, maximum_seconds, &engine);
        let loading = Arc::clone(&queue.busy);
        session.pieces = Some(queue);
        session.spool = spool
            .map(|path| {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(path)
                    .context(crate::recovery::SPOOL_FAILED)
            })
            .transpose()?;
        let mut recorder = Self::start_session(target, hold, session)?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let interrupted = Arc::clone(&cancelled);
        let worker = thread::spawn(move || {
            let cancelled = || interrupted.load(Ordering::Acquire);
            let _ = engine.ensure_scoped(epoch, &|| false);
            drop(loading);
            let mut committed = Committed::default();
            loop {
                let piece = match receiver.try_recv() {
                    Ok(piece) => piece,
                    Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => {
                        if committed.check_sentence(&engine, epoch, &cancelled) {
                            continue;
                        }
                        let Ok(piece) = receiver.recv() else { break };
                        piece
                    }
                };
                anyhow::ensure!(!cancelled(), "Speech inference cancelled");
                committed.receive(&engine, piece, epoch, &cancelled, &clean)?;
            }
            anyhow::ensure!(!cancelled(), "Speech inference cancelled");
            Ok(committed)
        });
        recorder.eager = Some(EagerInference {
            cancelled,
            thread: Some(worker),
        });
        Ok(recorder)
    }

    pub fn cancel_eager(&self) {
        if let Some(eager) = &self.eager {
            eager.cancelled.store(true, Ordering::Release);
        }
    }

    pub fn stop_eager(mut self, after_stop: impl FnOnce()) -> Result<(Vec<u8>, Committed, usize)> {
        let eager = self.eager.take();
        let deadline = Instant::now() + LAST_WORD;
        let recorded = loop {
            let mut state = self.capture.state.lock().unwrap();
            let session = state.session.as_mut();
            let recorded = session.as_ref().map_or(0, |session| session.recorded);
            if Instant::now() >= deadline || !session.is_some_and(Session::speaking) {
                break recorded;
            }
            drop(state);
            thread::sleep(Duration::from_millis(5));
        };
        let pcm = self.stop()?;
        after_stop();
        let text = match eager {
            Some(mut worker) if recorded >= MIN_RECORDING_BYTES => worker
                .thread
                .take()
                .expect("eager thread is present")
                .join()
                .map_err(|_| anyhow::anyhow!("Speech inference thread failed"))??,
            _ => Committed::default(),
        };
        Ok((pcm, text, recorded))
    }

    pub fn stop(self) -> Result<Vec<u8>> {
        let Self {
            capture,
            hold,
            idle_epoch,
            eager: _,
        } = self;
        let (session, parked, old_error) = {
            let mut state = capture.state.lock().unwrap();
            let mut session = state
                .session
                .take()
                .context("Microphone is not recording")?;
            if let Some(Err(error)) = session.spool.as_ref().map(File::sync_data) {
                session.spool_failed(error);
            }
            let parked = hold && !state.closed;
            if parked {
                state.expires = Some(Instant::now() + HOLD_TIME);
            }
            (session, parked, state.failure.take())
        };
        if parked {
            let mut idle = IDLE.lock().unwrap();
            if idle.epoch == idle_epoch {
                let previous = idle.capture.replace(capture);
                drop(idle);
                drop(previous);
                return Ok(Vec::from(session.pcm));
            }
        }
        thread::spawn(move || drop(capture));
        match old_error {
            Some(error) if session.recorded < RATE => bail!(error),
            Some(error) => eprintln!("{error}"),
            None => {}
        }
        Ok(Vec::from(session.pcm))
    }
}

pub fn release() {
    let capture = {
        let mut idle = IDLE.lock().unwrap();
        idle.epoch = idle.epoch.wrapping_add(1);
        idle.capture.take()
    };
    drop(capture);
}

#[cfg(test)]
mod session_tests {
    use super::*;
    use std::os::fd::FromRawFd;

    fn session() -> Session {
        Session::new(Arc::new(|_, _| {}), Arc::new(|| {}))
    }

    #[test]
    fn stopped_eager_decoder_stops_piece_copies_and_keeps_pcm() {
        let mut session = session();
        let (sender, receiver) = mpsc::sync_channel(1);
        drop(receiver);
        session.pieces = Some(PieceQueue {
            sender,
            maximum_seconds: 5,
            ctc: false,
            trial: None,
            earliest: TRIAL_MINIMUM,
            busy: Arc::new(()),
        });
        for _ in 0..7 * RATE * 2 / CHUNK {
            session.feed(&[0; CHUNK]);
        }
        assert!(session.pieces.is_none());
        assert_eq!(session.pcm.len(), 7 * RATE * 2);
    }

    #[test]
    fn quiet_tail_is_skipped_and_a_late_soft_word_is_decoded() {
        let tone = |amplitude: i16, bytes: usize| -> Vec<u8> {
            [amplitude, -amplitude]
                .repeat(bytes / 4)
                .into_iter()
                .flat_map(i16::to_le_bytes)
                .collect()
        };
        let heard = |text: &str| Transcription {
            text: text.into(),
            ..Default::default()
        };
        let committed = || {
            let mut committed = Committed::default();
            committed.push(&tone(8000, 6 * RATE * 2), heard("words"));
            committed
        };
        let mut tail = tone(40, RATE * 2);
        let (transcript, skipped) = committed()
            .finish(&tail, |_| panic!("quiet tail decoded"))
            .unwrap();
        assert!(skipped);
        assert_eq!(transcript.text, "words");
        let (transcript, skipped) = Committed::default()
            .finish(&tail, |_| Ok(heard("Mm.")))
            .unwrap();
        assert!(!skipped);
        assert_eq!(transcript.text, "Mm.");

        tail.extend(tone(1600, RATE / 5));
        tail.extend(tone(40, RATE));
        assert!(power(&tail) <= 0.01 * power(&tone(8000, 6 * RATE * 2)));
        let (transcript, skipped) = committed().finish(&tail, |_| Ok(heard("late"))).unwrap();
        assert!(!skipped);
        assert_eq!(transcript.text, "words late");
    }

    #[test]
    fn stop_waits_for_the_end_of_a_word_only_while_someone_speaks() {
        let tone = |level: i16| level.to_le_bytes().repeat(CHUNK / 2);
        let recorder = |levels: &[(i16, usize)]| {
            let mut session = session();
            for (level, chunks) in levels {
                (0..*chunks).for_each(|_| drop(session.feed(&tone(*level))));
            }
            let state = CaptureState {
                session: Some(session),
                ring: VecDeque::new(),
                expires: None,
                closed: false,
                failure: None,
            };
            let capture = Capture {
                target: String::new(),
                state: Arc::new(Mutex::new(state)),
                closing: Arc::default(),
                input: None,
            };
            Recorder {
                capture,
                hold: false,
                idle_epoch: 0,
                eager: None,
            }
        };
        let speaking = |levels: &[(i16, usize)]| {
            let recorder = recorder(levels);
            let mut state = recorder.capture.state.lock().unwrap();
            state.session.as_mut().unwrap().speaking()
        };
        assert!(speaking(&[(100, 10), (3000, 20)]));
        assert!(speaking(&[(1000, 10), (3000, 20)]));
        assert!(!speaking(&[(3000, 20), (100, 2)]));
        assert!(!speaking(&[(2000, 20), (1000, 10)]));
        assert!(!speaking(&[(3000, 20), (100, 4), (20000, 1)]));
        assert!(!speaking(&[(1000, 10), (1500, 10)]));
        assert!(!speaking(&[(1000, 4)]));
        assert!(!speaking(&[(0, 20)]));
        assert!(!speaking(&[]));

        let spoken = recorder(&[(100, 10), (3000, 20)]);
        let state = Arc::clone(&spoken.capture.state);
        let word = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            let rest = [tone(3000), tone(100), tone(100)].concat();
            feed_capture(&state, &rest);
        });
        let (pcm, _, recorded) = spoken.stop_eager(|| {}).unwrap();
        word.join().unwrap();
        assert_eq!((pcm.len(), recorded), (33 * CHUNK, 33 * CHUNK));

        let endless = recorder(&[(100, 10), (3000, 20)]);
        let started = Instant::now();
        endless.stop_eager(|| {}).unwrap();
        assert!(started.elapsed() < Duration::from_millis(400));
    }

    #[test]
    fn spool_failure_keeps_recording_and_empties_the_spool() {
        let mut session = session();
        let fd = unsafe { libc::memfd_create(c"spool".as_ptr(), libc::MFD_ALLOW_SEALING) };
        assert!(fd >= 0);
        let mut spool = unsafe { File::from_raw_fd(fd) };
        spool.write_all(&[1; 4]).unwrap();
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, libc::F_SEAL_GROW) },
            0
        );
        session.spool = Some(spool.try_clone().unwrap());
        let (_, ended) = session.feed(&[0; CHUNK]);
        assert!(ended.is_none() && !session.ended);
        assert!(session.spool.is_none());
        assert_eq!(spool.metadata().unwrap().len(), 0);
        session.feed(&[0; CHUNK]);
        assert_eq!(session.pcm.len(), 2 * CHUNK);
    }
}
