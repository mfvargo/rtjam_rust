//! Case-derived virtual audio fixture. The caller owns host and container isolation.
use crate::audio_pcm::{configure, Endpoint, Parameters};
use crate::evidence::{write_blob, RawEvidence};
use crate::signal::Cable;
use crate::{AudioCable, AudioInput, Case, Fixture};
use alsa::pcm::{Access, State, PCM};
use alsa::Direction;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const BLOCK: usize = 128;
const POLL: Duration = Duration::from_millis(1);
const CAPTURE_FILE: &str = "audio-capture.pcm";
pub const TRACE_FILE: &str = "audio-timing.json";
pub(crate) const TRACE_LIMIT: usize = 16384;

#[derive(Clone, Copy)]
pub struct StudyOptions {
    pub threshold: u16,
    pub offset_us: u16,
    pub stall_ms: u16,
    pub buffered: bool,
    pub long: bool,
}

#[derive(Clone, Copy, Default)]
pub struct ProbeOptions {
    pub feeder_prefill: bool,
    pub delay_after_first_write: bool,
    pub separate_clock: bool,
    pub delay_during_setup: bool,
    pub study: Option<StudyOptions>,
    pub disable_trace: bool,
}

#[derive(Serialize)]
struct TraceEvent {
    elapsed_ns: u128,
    call_started_ns: Option<u128>,
    operation: &'static str,
    state: Option<&'static str>,
    requested: usize,
    accepted: Option<usize>,
    error: Option<i32>,
    delay_frames: Option<i64>,
    delay_error: Option<i32>,
    gap_since_success_ns: Option<u128>,
}

#[derive(Serialize)]
struct Trace {
    events: VecDeque<TraceEvent>,
    overwritten: u64,
    clock_no_progress: u64,
    feeder_no_progress: u64,
    clock_successful: u64,
    clock_coalesced: u64,
    clock_max_gap_ns: u128,
    #[serde(skip)]
    origin: Instant,
    #[serde(skip)]
    clock_success: Option<Instant>,
    #[serde(skip)]
    feeder_success: Option<Instant>,
}

impl Trace {
    fn new() -> Self {
        Self {
            events: VecDeque::with_capacity(TRACE_LIMIT),
            overwritten: 0,
            clock_no_progress: 0,
            feeder_no_progress: 0,
            clock_successful: 0,
            clock_coalesced: 0,
            clock_max_gap_ns: 0,
            origin: Instant::now(),
            clock_success: None,
            feeder_success: None,
        }
    }

    fn mark(&mut self, operation: &'static str) {
        self.push(TraceEvent {
            elapsed_ns: self.origin.elapsed().as_nanos(),
            call_started_ns: None,
            operation,
            state: None,
            requested: 0,
            accepted: None,
            error: None,
            delay_frames: None,
            delay_error: None,
            gap_since_success_ns: None,
        });
    }

    fn stall_start(&mut self, queued: i64) {
        self.mark("running_stall_begin");
        if let Some(event) = self.events.back_mut() {
            event.state = Some("running");
            event.delay_frames = Some(queued);
        }
    }

    fn pcm(
        &mut self,
        operation: &'static str,
        pcm: &PCM,
        result: &Result<usize, alsa::Error>,
        started: Instant,
    ) {
        if matches!(result, Ok(0)) || matches!(result, Err(error) if error.errno() == libc::EAGAIN)
        {
            let count = if operation == "clock_write" {
                &mut self.clock_no_progress
            } else {
                &mut self.feeder_no_progress
            };
            *count += 1;
            return;
        }
        let now = Instant::now();
        let last = if operation == "clock_write" {
            &mut self.clock_success
        } else {
            &mut self.feeder_success
        };
        let gap = last.map(|at| now.duration_since(at).as_nanos());
        if matches!(result, Ok(frames) if *frames > 0) {
            *last = Some(now);
            if operation == "clock_write" {
                self.clock_successful += 1;
                self.clock_max_gap_ns = self.clock_max_gap_ns.max(gap.unwrap_or(0));
                if (self.clock_successful - 1) % 8 != 0 {
                    self.clock_coalesced += 1;
                    return;
                }
            }
        }
        let delay = pcm.delay();
        let state = match pcm.state() {
            State::Open => "open",
            State::Setup => "setup",
            State::Prepared => "prepared",
            State::Running => "running",
            State::XRun => "xrun",
            State::Draining => "draining",
            State::Paused => "paused",
            State::Suspended => "suspended",
            State::Disconnected => "disconnected",
        };
        self.push(TraceEvent {
            elapsed_ns: now.duration_since(self.origin).as_nanos(),
            call_started_ns: Some(started.duration_since(self.origin).as_nanos()),
            operation,
            state: Some(state),
            requested: BLOCK,
            accepted: result.as_ref().ok().copied(),
            error: result.as_ref().err().map(|error| error.errno()),
            delay_frames: delay.as_ref().ok().copied(),
            delay_error: delay.err().map(|e| e.errno()),
            gap_since_success_ns: gap,
        });
    }

    fn push(&mut self, event: TraceEvent) {
        if self.events.len() == TRACE_LIMIT {
            self.events.pop_front();
            self.overwritten += 1;
        }
        self.events.push_back(event);
    }

    fn merge(&mut self, other: Trace) {
        self.overwritten += other.overwritten;
        self.clock_no_progress += other.clock_no_progress;
        self.feeder_no_progress += other.feeder_no_progress;
        self.clock_successful += other.clock_successful;
        self.clock_coalesced += other.clock_coalesced;
        self.clock_max_gap_ns = self.clock_max_gap_ns.max(other.clock_max_gap_ns);
        self.events.extend(other.events);
        self.events
            .make_contiguous()
            .sort_by_key(|event| event.elapsed_ns);
        while self.events.len() > TRACE_LIMIT {
            self.events.pop_front();
            self.overwritten += 1;
        }
    }
}

struct Spec {
    feeder: &'static str,
    recorder: &'static str,
    cable: Cable,
    first_frame: u64,
    capture_id: String,
    capture_frames: u64,
}

impl Spec {
    fn from_case(case: &Case, actor: &str) -> io::Result<Self> {
        let Fixture::Audio {
            feeder_pcm,
            recorder_pcm,
            capture_id,
            capture_frames,
            input,
            ..
        } = case.fixture(actor).map_err(io::Error::other)?
        else {
            return Err(io::Error::other("not an audio fixture"));
        };
        let feeder = match feeder_pcm.as_str() {
            "hw:Loopback,0,0" => "hw:Loopback,0,0",
            "hw:Loopback,1,0" => "hw:Loopback,1,0",
            _ => return Err(io::Error::other("invalid feeder PCM")),
        };
        let recorder = match recorder_pcm.as_str() {
            "hw:Loopback,0,1" => "hw:Loopback,0,1",
            "hw:Loopback,1,1" => "hw:Loopback,1,1",
            _ => return Err(io::Error::other("invalid recorder PCM")),
        };
        let AudioInput::Sequence { cable, first_frame } = input;
        Ok(Self {
            feeder,
            recorder,
            cable: match cable {
                AudioCable::A => Cable::A,
                AudioCable::B => Cable::B,
            },
            first_frame: *first_frame,
            capture_id: capture_id.clone(),
            capture_frames: *capture_frames,
        })
    }
}

pub enum AudioEvent {
    Ready {
        parameters: Vec<Parameters>,
        clock_frames: u64,
        at: Instant,
    },
    Capture {
        capture_id: String,
        raw: RawEvidence,
        at: Instant,
    },
    Failure {
        reason: String,
        at: Instant,
    },
}

pub struct AudioFixture {
    ready: Arc<AtomicBool>,
    activate: Arc<AtomicBool>,
    capture: Arc<AtomicBool>,
    record: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    events: mpsc::Receiver<AudioEvent>,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl AudioFixture {
    #[cfg(test)]
    pub(crate) fn simulated_capture(output: &Path, fail: bool) -> io::Result<Self> {
        let output = output.to_path_buf();
        let ready = Arc::new(AtomicBool::new(true));
        let activate = Arc::new(AtomicBool::new(false));
        let capture = Arc::new(AtomicBool::new(false));
        let record = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (sender, events) = mpsc::channel();
        let worker_record = record.clone();
        let worker_stop = stop.clone();
        let worker = thread::spawn(move || {
            sender
                .send(AudioEvent::Ready {
                    parameters: Vec::new(),
                    clock_frames: 0,
                    at: Instant::now(),
                })
                .map_err(io::Error::other)?;
            while !worker_stop.load(Ordering::Acquire) {
                if worker_record.load(Ordering::Acquire) {
                    if fail {
                        let reason = "injected PCM capture failure";
                        sender
                            .send(AudioEvent::Failure {
                                reason: reason.into(),
                                at: Instant::now(),
                            })
                            .map_err(io::Error::other)?;
                        return Err(io::Error::other(reason));
                    }
                    let raw = write_blob(&output, CAPTURE_FILE, &vec![0; 48_000 * 4])?;
                    sender
                        .send(AudioEvent::Capture {
                            capture_id: "capture-1".into(),
                            raw,
                            at: Instant::now(),
                        })
                        .map_err(io::Error::other)?;
                    break;
                }
                thread::sleep(POLL);
            }
            while !worker_stop.load(Ordering::Acquire) {
                thread::sleep(POLL);
            }
            Ok(())
        });
        Ok(Self {
            ready,
            activate,
            capture,
            record,
            stop,
            events,
            worker: Some(worker),
        })
    }

    /// Open only declared virtual devices. The caller must establish the audio lease.
    pub fn start(case: &Case, actor: &str, output: &Path, timeout: Duration) -> io::Result<Self> {
        Self::start_inner(case, actor, output, timeout, None)
    }

    pub fn start_probe(
        case: &Case,
        actor: &str,
        output: &Path,
        timeout: Duration,
        options: ProbeOptions,
    ) -> io::Result<Self> {
        Self::start_inner(case, actor, output, timeout, Some(options))
    }

    fn start_inner(
        case: &Case,
        actor: &str,
        output: &Path,
        timeout: Duration,
        probe: Option<ProbeOptions>,
    ) -> io::Result<Self> {
        let mut spec = Spec::from_case(case, actor)?;
        if probe
            .and_then(|options| options.study)
            .is_some_and(|study| study.long)
        {
            spec.capture_frames = 48_000;
        }
        if !output.is_absolute() || timeout.is_zero() {
            return Err(io::Error::other("invalid audio output or deadline"));
        }
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| io::Error::other("audio deadline overflow"))?;
        let output = output.to_path_buf();
        let ready = Arc::new(AtomicBool::new(false));
        let activate = Arc::new(AtomicBool::new(false));
        let capture = Arc::new(AtomicBool::new(false));
        let record = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (sender, events) = mpsc::channel();
        let worker_activate = activate.clone();
        let worker_capture = capture.clone();
        let worker_record = record.clone();
        let worker_stop = stop.clone();
        let worker_ready = ready.clone();
        let worker = thread::Builder::new()
            .name("rtjam-case-audio".into())
            .spawn(move || {
                let mut trace = probe
                    .filter(|options| !options.disable_trace)
                    .map(|_| Trace::new());
                let result = run(
                    spec,
                    output.clone(),
                    deadline,
                    &worker_ready,
                    &worker_activate,
                    &worker_capture,
                    &worker_record,
                    &worker_stop,
                    &sender,
                    probe.unwrap_or_default(),
                    &mut trace,
                );
                let result = match trace {
                    Some(trace) => {
                        let recorded = serde_json::to_vec(&trace)
                            .map_err(io::Error::other)
                            .and_then(|bytes| write_blob(&output, TRACE_FILE, &bytes).map(|_| ()));
                        let recorded = recorded.and_then(|()| {
                            if trace.overwritten != 0 {
                                Err(io::Error::other(format!(
                                    "audio trace incomplete: {} events overwritten",
                                    trace.overwritten
                                )))
                            } else {
                                Ok(())
                            }
                        });
                        match (result, recorded) {
                            (result, Ok(())) => result,
                            (Ok(()), Err(error)) => {
                                Err(io::Error::other(format!("audio trace: {error}")))
                            }
                            (Err(error), Err(trace)) => {
                                Err(io::Error::other(format!("{error}; audio trace: {trace}")))
                            }
                        }
                    }
                    None => result,
                };
                worker_ready.store(false, Ordering::Release);
                if let Err(error) = &result {
                    if sender
                        .send(AudioEvent::Failure {
                            reason: error.to_string(),
                            at: Instant::now(),
                        })
                        .is_err()
                    {
                        eprintln!("audio fixture failure could not be reported: {error}");
                    }
                }
                result
            })?;
        Ok(Self {
            ready,
            activate,
            capture,
            record,
            stop,
            events,
            worker: Some(worker),
        })
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<AudioEvent, mpsc::RecvTimeoutError> {
        self.events.recv_timeout(timeout)
    }

    /// Begin feeding and capture together when both client endpoints are ready.
    pub fn activate(&self) -> io::Result<()> {
        self.activate_feeder()?;
        self.activate_capture()
    }

    /// Begin feeding once the client's capture endpoint is ready.
    pub fn activate_feeder(&self) -> io::Result<()> {
        if !self.ready.load(Ordering::Acquire) || self.stop.load(Ordering::Acquire) {
            return Err(io::Error::other("audio fixture is not ready"));
        }
        if self.activate.swap(true, Ordering::AcqRel) {
            return Err(io::Error::other("audio fixture already activated"));
        }
        Ok(())
    }

    /// Begin recording once the client's playback endpoint is ready.
    pub fn activate_capture(&self) -> io::Result<()> {
        self.activate_capture_drain()?;
        self.begin_recording()
    }

    pub fn activate_capture_drain(&self) -> io::Result<()> {
        if !self.ready.load(Ordering::Acquire)
            || self.stop.load(Ordering::Acquire)
            || !self.activate.load(Ordering::Acquire)
        {
            return Err(io::Error::other("audio feeder is not active"));
        }
        if self.capture.swap(true, Ordering::AcqRel) {
            return Err(io::Error::other("audio capture already activated"));
        }
        Ok(())
    }

    pub fn begin_recording(&self) -> io::Result<()> {
        if !self.ready.load(Ordering::Acquire)
            || self.stop.load(Ordering::Acquire)
            || !self.capture.load(Ordering::Acquire)
        {
            return Err(io::Error::other("audio capture drain is not active"));
        }
        if self.record.swap(true, Ordering::AcqRel) {
            return Err(io::Error::other("audio recording already started"));
        }
        Ok(())
    }

    pub fn shutdown(self, timeout: Duration) -> io::Result<()> {
        self.shutdown_checked(timeout)?
    }

    /// Distinguish a joined worker's failure from failure to verify its shutdown.
    pub fn shutdown_checked(mut self, timeout: Duration) -> io::Result<io::Result<()>> {
        self.stop.store(true, Ordering::Release);
        let end = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| io::Error::other("audio shutdown deadline overflow"))?;
        let worker = self
            .worker
            .take()
            .ok_or_else(|| io::Error::other("audio worker missing"))?;
        while !worker.is_finished() {
            if Instant::now() >= end {
                return Err(io::Error::other(
                    "audio fixture did not stop by its deadline",
                ));
            }
            thread::sleep(POLL.min(end.saturating_duration_since(Instant::now())));
        }
        Ok(worker
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("audio fixture worker panicked"))))
    }
}

impl Drop for AudioFixture {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.stop.store(true, Ordering::Release);
            eprintln!("audio fixture dropped without verified shutdown");
        }
    }
}

fn endpoint(
    role: &'static str,
    device: &'static str,
    direction: Direction,
    buffer: i64,
) -> Endpoint {
    Endpoint {
        role,
        device,
        direction,
        access: Access::RWInterleaved,
        buffer,
    }
}

fn open(spec: &Endpoint) -> io::Result<(PCM, Parameters)> {
    let (pcm, parameters) = configure(spec, true, true).map_err(io::Error::other)?;
    if parameters.actual.rate != 48_000 || parameters.actual.period != 128 {
        return Err(io::Error::other(format!(
            "{}: incompatible rate or period",
            spec.role
        )));
    }
    Ok((pcm, parameters))
}

fn sequence(cable: Cable, first: u64, written: u64, buffer: &mut [i16]) {
    for (index, frame) in buffer.chunks_exact_mut(2).enumerate() {
        let n = ((first % 8192 + written % 8192 + index as u64 % 8192) % 8192) as i16;
        let (left, right) = match cable {
            Cable::A => (10_000 + n, -10_000 - n),
            Cable::B => (-20_000 + n, 20_000 - n),
        };
        frame[0] = left;
        frame[1] = right;
    }
}

struct Capture {
    file: Option<File>,
    buffered: Option<Vec<u8>>,
    hash: Sha256,
    frames: u64,
    limit: u64,
}

impl Capture {
    fn create(output: &Path, limit: u64) -> io::Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(output.join(CAPTURE_FILE))?;
        Ok(Self {
            file: Some(file),
            buffered: None,
            hash: Sha256::new(),
            frames: 0,
            limit,
        })
    }

    fn in_memory(limit: u64) -> io::Result<Self> {
        let bytes = usize::try_from(
            limit
                .checked_mul(4)
                .ok_or_else(|| io::Error::other("capture size overflow"))?,
        )
        .map_err(io::Error::other)?;
        let mut buffered = Vec::new();
        buffered
            .try_reserve_exact(bytes)
            .map_err(io::Error::other)?;
        Ok(Self {
            file: None,
            buffered: Some(buffered),
            hash: Sha256::new(),
            frames: 0,
            limit,
        })
    }

    fn append(&mut self, samples: &[i16]) -> io::Result<bool> {
        if samples.len() > BLOCK * 2 || samples.len() % 2 != 0 {
            return Err(io::Error::other("invalid stereo capture block"));
        }
        let keep = (self.limit - self.frames).min((samples.len() / 2) as u64) as usize;
        let mut bytes = [0u8; BLOCK * 4];
        for (index, sample) in samples[..keep * 2].iter().enumerate() {
            bytes[index * 2..index * 2 + 2].copy_from_slice(&sample.to_le_bytes());
        }
        let data = &bytes[..keep * 4];
        if let Some(buffered) = &mut self.buffered {
            buffered.extend_from_slice(data);
        } else {
            self.file
                .as_mut()
                .ok_or_else(|| io::Error::other("capture file missing"))?
                .write_all(data)?;
            self.hash.update(data);
        }
        self.frames += keep as u64;
        Ok(self.frames == self.limit)
    }

    fn finish(self, output: &Path) -> io::Result<RawEvidence> {
        if self.frames != self.limit {
            return Err(io::Error::other("audio capture is incomplete"));
        }
        if let Some(bytes) = self.buffered {
            return write_blob(output, CAPTURE_FILE, &bytes);
        }
        self.file
            .ok_or_else(|| io::Error::other("capture file missing"))?
            .sync_all()?;
        File::open(output)?.sync_all()?;
        Ok(RawEvidence {
            id: CAPTURE_FILE.into(),
            sha256: format!("{:x}", self.hash.finalize()),
            byte_count: self
                .frames
                .checked_mul(4)
                .ok_or_else(|| io::Error::other("audio capture byte count overflow"))?,
        })
    }
}

fn send(sender: &mpsc::Sender<AudioEvent>, event: AudioEvent) -> io::Result<()> {
    sender
        .send(event)
        .map_err(|_| io::Error::other("audio event receiver closed"))
}

fn run(
    spec: Spec,
    output: PathBuf,
    deadline: Instant,
    ready: &AtomicBool,
    activate: &AtomicBool,
    capture: &AtomicBool,
    record: &AtomicBool,
    stop: &AtomicBool,
    sender: &mpsc::Sender<AudioEvent>,
    options: ProbeOptions,
    trace: &mut Option<Trace>,
) -> io::Result<()> {
    let (clock, mut clock_params) = open(&endpoint(
        "clock",
        "hw:Dummy,0,0",
        Direction::Playback,
        8192,
    ))?;
    if options.separate_clock {
        set_start_threshold(&clock, &mut clock_params, 2048)?;
    }
    let clock_io = clock.io_i16().map_err(io::Error::other)?;
    let mut clock_frames = 0u64;
    let silence = [0i16; BLOCK * 2];
    while clock_frames < 2048 || clock.state() != State::Running {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other("audio clock readiness deadline exceeded"));
        }
        let started = Instant::now();
        let write = clock_io.writei(&silence);
        if let Some(trace) = trace {
            trace.pcm("clock_write", &clock, &write, started);
        }
        match write {
            Ok(0) => thread::sleep(POLL),
            Ok(frames) => clock_frames += frames as u64,
            Err(error) if error.errno() == libc::EAGAIN => thread::sleep(POLL),
            Err(error) => return Err(io::Error::other(format!("clock write: {error}"))),
        }
    }
    if let Some(trace) = trace {
        trace.mark("clock_ready");
    }
    drop(clock_io);
    if options.separate_clock {
        let trace_enabled = trace.is_some();
        let origin = trace
            .as_ref()
            .map(|trace| trace.origin)
            .unwrap_or_else(Instant::now);
        let clock_stop = Arc::new(AtomicBool::new(false));
        let worker_stop = clock_stop.clone();
        let (failure_tx, failure_rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("rtjam-probe-clock".into())
            .spawn(move || {
                let mut clock_trace = trace_enabled.then(|| {
                    let mut trace = Trace::new();
                    trace.origin = origin;
                    trace
                });
                let result = (|| {
                    let io = clock.io_i16().map_err(io::Error::other)?;
                    while !worker_stop.load(Ordering::Acquire) {
                        if Instant::now() >= deadline {
                            return Err(io::Error::other("clock deadline exceeded"));
                        }
                        let started = Instant::now();
                        let write = io.writei(&silence);
                        if let Some(trace) = &mut clock_trace {
                            trace.pcm("clock_write", &clock, &write, started);
                        }
                        match write {
                            Ok(0) => thread::sleep(POLL),
                            Ok(_) => {}
                            Err(error) if error.errno() == libc::EAGAIN => thread::sleep(POLL),
                            Err(error) => {
                                return Err(io::Error::other(format!("clock write: {error}")))
                            }
                        }
                    }
                    Ok(())
                })();
                if let Err(error) = &result {
                    let _ = failure_tx.send(error.to_string());
                }
                if let Some(trace) = &mut clock_trace {
                    trace.mark("clock_worker_stopped");
                }
                (result, clock_trace)
            })?;
        let result = run_stream(
            spec,
            output,
            deadline,
            ready,
            activate,
            capture,
            record,
            stop,
            sender,
            options,
            trace,
            None,
            clock_params,
            clock_frames,
            Some(&failure_rx),
        );
        clock_stop.store(true, Ordering::Release);
        let joined = worker
            .join()
            .map_err(|_| io::Error::other("clock worker panicked"));
        let clock_result = match joined {
            Ok((result, clock_trace)) => {
                if let (Some(trace), Some(clock_trace)) = (trace, clock_trace) {
                    trace.merge(clock_trace);
                }
                result
            }
            Err(error) => Err(error),
        };
        return match (result, clock_result) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
            (Err(error), Err(clock)) => {
                Err(io::Error::other(format!("{error}; clock worker: {clock}")))
            }
        };
    }
    run_stream(
        spec,
        output,
        deadline,
        ready,
        activate,
        capture,
        record,
        stop,
        sender,
        options,
        trace,
        Some(&clock),
        clock_params,
        clock_frames,
        None,
    )
}

fn set_start_threshold(pcm: &PCM, parameters: &mut Parameters, threshold: i64) -> io::Result<()> {
    let sw = pcm.sw_params_current().map_err(io::Error::other)?;
    sw.set_start_threshold(threshold)
        .map_err(io::Error::other)?;
    pcm.sw_params(&sw).map_err(io::Error::other)?;
    let actual = pcm
        .sw_params_current()
        .map_err(io::Error::other)?
        .get_start_threshold()
        .map_err(io::Error::other)?;
    if actual != threshold {
        return Err(io::Error::other(format!(
            "start threshold {actual} differs from {threshold}"
        )));
    }
    parameters.actual.start_threshold = Some(actual);
    Ok(())
}

fn run_stream(
    spec: Spec,
    output: PathBuf,
    deadline: Instant,
    ready: &AtomicBool,
    activate: &AtomicBool,
    capture_active: &AtomicBool,
    recording: &AtomicBool,
    stop: &AtomicBool,
    sender: &mpsc::Sender<AudioEvent>,
    options: ProbeOptions,
    trace: &mut Option<Trace>,
    clock: Option<&PCM>,
    clock_params: Parameters,
    clock_frames: u64,
    clock_failure: Option<&mpsc::Receiver<String>>,
) -> io::Result<()> {
    let clock_io = clock
        .map(|clock| clock.io_i16().map_err(io::Error::other))
        .transpose()?;
    let silence = [0i16; BLOCK * 2];
    if let Some(trace) = trace {
        trace.mark("open_feeder_begin");
    }
    if options.delay_during_setup {
        if let Some(trace) = trace {
            trace.mark("setup_delay_begin");
        }
        thread::sleep(Duration::from_millis(200));
        if let Some(trace) = trace {
            trace.mark("setup_delay_end");
        }
    }
    let (feeder, mut feeder_params) =
        open(&endpoint("feeder", spec.feeder, Direction::Playback, 2048))?;
    if let Some(study) = options.study {
        set_start_threshold(&feeder, &mut feeder_params, i64::from(study.threshold))?;
    } else if options.feeder_prefill {
        set_start_threshold(&feeder, &mut feeder_params, 1024)?;
    }
    let (recorder, recorder_params) = open(&endpoint(
        "recorder",
        spec.recorder,
        Direction::Capture,
        2048,
    ))?;
    let feeder_io = feeder.io_i16().map_err(io::Error::other)?;
    let recorder_io = recorder.io_i16().map_err(io::Error::other)?;
    let mut buffered_capture = if options.study.is_some_and(|study| study.buffered) {
        Some(Capture::in_memory(spec.capture_frames)?)
    } else {
        None
    };
    let mut buffered_writer = if buffered_capture.is_some() {
        let (tx, rx) = mpsc::sync_channel::<Capture>(1);
        let destination = output.clone();
        let handle = thread::Builder::new()
            .name("rtjam-buffer-writer".into())
            .spawn(move || match rx.recv() {
                Ok(capture) => capture.finish(&destination).map(Some),
                Err(_) => Ok(None),
            })?;
        Some((tx, handle))
    } else {
        None
    };
    ready.store(true, Ordering::Release);
    if let Some(trace) = trace {
        trace.mark("fixture_ready");
    }
    send(
        sender,
        AudioEvent::Ready {
            parameters: vec![clock_params, feeder_params, recorder_params],
            clock_frames,
            at: Instant::now(),
        },
    )?;
    let mut written = 0u64;
    let mut capture: Option<Capture> = None;
    let mut capture_done = false;
    let mut finishing: Option<JoinHandle<io::Result<RawEvidence>>> = None;
    let mut samples = [0i16; BLOCK * 2];
    let mut input = [0i16; BLOCK * 2];
    let mut activated = false;
    let mut stalled = false;
    let result = (|| {
        while !stop.load(Ordering::Acquire) {
            let mut progress = false;
            if let Some(failure) = clock_failure.and_then(|receiver| receiver.try_recv().ok()) {
                return Err(io::Error::other(format!("clock worker: {failure}")));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other("audio fixture deadline exceeded"));
            }
            if let (Some(clock), Some(clock_io)) = (clock, &clock_io) {
                let started = Instant::now();
                let write = clock_io.writei(&silence);
                if let Some(trace) = trace {
                    trace.pcm("clock_write", clock, &write, started);
                }
                match write {
                    Ok(_) => {}
                    Err(error) if error.errno() == libc::EAGAIN => {}
                    Err(error) => return Err(io::Error::other(format!("clock write: {error}"))),
                }
            }
            if activate.load(Ordering::Acquire) {
                if !activated {
                    activated = true;
                    if let Some(trace) = trace {
                        trace.mark("activated");
                    }
                    if let Some(study) = options.study {
                        if let Some(trace) = trace {
                            trace.mark("activation_offset_begin");
                        }
                        thread::sleep(Duration::from_micros(study.offset_us.into()));
                        if let Some(trace) = trace {
                            trace.mark("activation_offset_end");
                        }
                    }
                }
                if recording.load(Ordering::Acquire) && capture.is_none() && !capture_done {
                    capture = Some(match buffered_capture.take() {
                        Some(capture) => capture,
                        None => Capture::create(&output, spec.capture_frames)?,
                    });
                }
                sequence(spec.cable, spec.first_frame, written, &mut samples);
                let started = Instant::now();
                let write = feeder_io.writei(&samples);
                if let Some(trace) = trace {
                    trace.pcm("feeder_write", &feeder, &write, started);
                }
                let first = written == 0 && matches!(write, Ok(frames) if frames > 0);
                match write {
                    Ok(frames) => {
                        progress |= frames > 0;
                        written = written.checked_add(frames as u64).ok_or_else(|| {
                            io::Error::other("audio feeder frame counter overflow")
                        })?
                    }
                    Err(error) if error.errno() == libc::EAGAIN => {}
                    Err(error) => return Err(io::Error::other(format!("feeder write: {error}"))),
                }
                if first && options.delay_after_first_write {
                    if let Some(trace) = trace {
                        trace.mark("injected_delay_begin");
                    }
                    thread::sleep(Duration::from_millis(8));
                    if let Some(trace) = trace {
                        trace.mark("injected_delay_end");
                    }
                }
                if let Some(study) = options.study {
                    if !stalled && study.stall_ms > 0 && feeder.state() == State::Running {
                        let queued = feeder.delay().map_err(io::Error::other)?;
                        if queued <= 0 {
                            return Err(io::Error::other(
                                "cannot inject stall with empty playback queue",
                            ));
                        }
                        stalled = true;
                        if let Some(trace) = trace {
                            trace.stall_start(queued);
                        }
                        thread::sleep(Duration::from_millis(study.stall_ms.into()));
                        if let Some(trace) = trace {
                            trace.mark("running_stall_end");
                        }
                    }
                }
                if capture_active.load(Ordering::Acquire) {
                    match recorder_io.readi(&mut input) {
                        Ok(frames) => {
                            progress |= frames > 0;
                            if let Some(active) = &mut capture {
                                if active.append(&input[..frames * 2])? {
                                    let completed = capture
                                        .take()
                                        .ok_or_else(|| io::Error::other("capture missing"))?;
                                    capture_done = true;
                                    if let Some(trace) = trace {
                                        trace.mark("capture_complete");
                                    }
                                    if let Some((tx, _)) = &buffered_writer {
                                        tx.try_send(completed).map_err(io::Error::other)?;
                                    } else {
                                        let destination = output.clone();
                                        finishing = Some(
                                            thread::Builder::new()
                                                .name("rtjam-audio-finalize".into())
                                                .spawn(move || completed.finish(&destination))?,
                                        );
                                    }
                                }
                            }
                        }
                        Err(error) if error.errno() == libc::EAGAIN => {}
                        Err(error) => {
                            return Err(io::Error::other(format!("recorder read: {error}")))
                        }
                    }
                }
            }
            if finishing.as_ref().is_some_and(JoinHandle::is_finished) {
                let raw = finishing
                    .take()
                    .ok_or_else(|| io::Error::other("capture finalizer missing"))?
                    .join()
                    .map_err(|_| io::Error::other("capture finalizer panicked"))??;
                send(
                    sender,
                    AudioEvent::Capture {
                        capture_id: spec.capture_id.clone(),
                        raw,
                        at: Instant::now(),
                    },
                )?;
            }
            if buffered_writer
                .as_ref()
                .is_some_and(|(_, worker)| worker.is_finished())
            {
                let (_, worker) = buffered_writer
                    .take()
                    .ok_or_else(|| io::Error::other("buffer writer missing"))?;
                let raw = worker
                    .join()
                    .map_err(|_| io::Error::other("buffer writer panicked"))??
                    .ok_or_else(|| io::Error::other("buffer writer stopped before capture"))?;
                send(
                    sender,
                    AudioEvent::Capture {
                        capture_id: spec.capture_id.clone(),
                        raw,
                        at: Instant::now(),
                    },
                )?;
            }
            if !options.study.is_some_and(|study| study.buffered) || !progress {
                thread::sleep(POLL);
            }
        }
        if options.study.is_some_and(|study| study.stall_ms > 0) && !stalled {
            return Err(io::Error::other(
                "requested running-stall injection was not reached",
            ));
        }
        Ok(())
    })();
    if let Some(trace) = trace {
        trace.mark("stream_stopped");
    }
    let finalization = match finishing {
        Some(worker) => worker
            .join()
            .map_err(|_| io::Error::other("capture finalizer panicked"))
            .and_then(|r| r.map(|_| ())),
        None => Ok(()),
    };
    let buffered_result = if let Some((tx, worker)) = buffered_writer {
        drop(tx);
        worker
            .join()
            .map_err(|_| io::Error::other("buffer writer panicked"))
            .and_then(|r| r.map(|_| ()))
    } else {
        Ok(())
    };
    let finalization = match (finalization, buffered_result) {
        (Ok(()), result) | (result, Ok(())) => result,
        (Err(first), Err(second)) => Err(io::Error::other(format!(
            "{first}; buffered writer: {second}"
        ))),
    };
    match (result, finalization) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(finalize)) => Err(io::Error::other(format!(
            "{error}; capture finalization: {finalize}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::verify_blob;
    use crate::signal::verify_sequence;
    use std::fs;
    use std::sync::atomic::AtomicU64;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn diagnostic_trace_keeps_most_recent_events_and_counts_overwrites() {
        let mut trace = Trace::new();
        trace.mark("discarded");
        for _ in 0..TRACE_LIMIT {
            trace.mark("retained");
        }
        assert_eq!(trace.overwritten, 1);
        assert_eq!(trace.events.len(), TRACE_LIMIT);
        assert!(trace
            .events
            .iter()
            .all(|event| event.operation == "retained"));
    }

    #[test]
    fn merges_clock_and_fixture_traces_in_time_order() {
        let mut fixture = Trace::new();
        fixture.mark("fixture");
        let mut clock = Trace::new();
        clock.origin = fixture.origin;
        clock.mark("clock");
        clock.overwritten = 3;
        fixture.merge(clock);
        assert_eq!(fixture.overwritten, 3);
        assert_eq!(fixture.events[0].operation, "fixture");
        assert_eq!(fixture.events[1].operation, "clock");
    }

    #[test]
    fn case_sequence_matches_independent_oracle_across_partial_writes_and_wrap() {
        let case =
            Case::from_json(include_bytes!("../examples/client-duration-hold.json")).unwrap();
        let spec = Spec::from_case(&case, "audio").unwrap();
        assert_eq!(spec.feeder, "hw:Loopback,0,0");
        assert_eq!(spec.recorder, "hw:Loopback,0,1");
        assert_eq!(spec.capture_id, "capture-1");
        assert_eq!(spec.capture_frames, 512);
        assert!(Spec::from_case(&case, "api").is_err());
        for cable in [Cable::A, Cable::B] {
            let mut first = [0i16; 6];
            let mut next = [0i16; 4];
            sequence(cable, 8190, 0, &mut first);
            sequence(cable, 8190, 3, &mut next);
            let bytes: Vec<u8> = first
                .into_iter()
                .chain(next)
                .flat_map(i16::to_le_bytes)
                .collect();
            assert!(verify_sequence(cable, &bytes, 8190, 5).is_ok());
        }
        let mut value = [0i16; 2];
        sequence(Cable::A, u64::MAX, u64::MAX, &mut value);
        let expected = ((u64::MAX % 8192 * 2) % 8192) as i16;
        assert_eq!(value, [10_000 + expected, -10_000 - expected]);
    }

    #[test]
    fn activation_requires_readiness_and_shutdown_stops_worker() {
        let ready = Arc::new(AtomicBool::new(false));
        let activate = Arc::new(AtomicBool::new(false));
        let capture = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let (_sender, events) = mpsc::channel();
        let worker = thread::spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                thread::sleep(POLL);
            }
            Ok(())
        });
        let fixture = AudioFixture {
            ready: ready.clone(),
            activate,
            capture: capture.clone(),
            record: Arc::new(AtomicBool::new(false)),
            stop,
            events,
            worker: Some(worker),
        };
        assert!(fixture.activate().is_err());
        ready.store(true, Ordering::Release);
        assert!(fixture.activate_capture().is_err());
        fixture.activate_feeder().unwrap();
        assert!(!capture.load(Ordering::Acquire));
        assert!(fixture.activate_feeder().is_err());
        fixture.activate_capture().unwrap();
        assert!(capture.load(Ordering::Acquire));
        assert!(fixture.activate_capture().is_err());
        assert!(fixture.activate().is_err());
        fixture.shutdown(Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn combined_activation_enables_feeding_and_capture() {
        let (_sender, events) = mpsc::channel();
        let fixture = AudioFixture {
            ready: Arc::new(AtomicBool::new(true)),
            activate: Arc::new(AtomicBool::new(false)),
            capture: Arc::new(AtomicBool::new(false)),
            record: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            events,
            worker: Some(thread::spawn(|| Ok(()))),
        };
        fixture.activate().unwrap();
        assert!(fixture.activate.load(Ordering::Acquire));
        assert!(fixture.capture.load(Ordering::Acquire));
        fixture.shutdown(Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn recorder_can_drain_before_the_capture_window() {
        let (_sender, events) = mpsc::channel();
        let fixture = AudioFixture {
            ready: Arc::new(AtomicBool::new(true)),
            activate: Arc::new(AtomicBool::new(false)),
            capture: Arc::new(AtomicBool::new(false)),
            record: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            events,
            worker: Some(thread::spawn(|| Ok(()))),
        };
        assert!(fixture.begin_recording().is_err());
        fixture.activate_feeder().unwrap();
        fixture.activate_capture_drain().unwrap();
        assert!(fixture.capture.load(Ordering::Acquire));
        assert!(!fixture.record.load(Ordering::Acquire));
        fixture.begin_recording().unwrap();
        assert!(fixture.record.load(Ordering::Acquire));
        assert!(fixture.begin_recording().is_err());
        fixture.shutdown(Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn shutdown_preserves_worker_failure() {
        let (_sender, events) = mpsc::channel();
        let fixture = AudioFixture {
            ready: Arc::new(AtomicBool::new(false)),
            activate: Arc::new(AtomicBool::new(false)),
            capture: Arc::new(AtomicBool::new(false)),
            record: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            events,
            worker: Some(thread::spawn(|| Err(io::Error::other("PCM failure")))),
        };
        assert!(fixture
            .shutdown_checked(Duration::from_secs(1))
            .expect("worker was joined")
            .unwrap_err()
            .to_string()
            .contains("PCM failure"));
    }

    #[test]
    fn capture_stops_at_declared_frame_count_and_hashes_raw_pcm() {
        let output = std::env::temp_dir().join(format!(
            "rtjam-case-capture-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&output).unwrap();
        let mut capture = Capture::create(&output, 3).unwrap();
        assert!(capture.append(&[1]).is_err());
        assert!(!capture.append(&[1, -2]).unwrap());
        assert!(capture.append(&[3, -4, 5, -6, 7, -8]).unwrap());
        let raw = capture.finish(&output).unwrap();
        assert_eq!(raw.byte_count, 12);
        assert_eq!(
            fs::read(output.join(CAPTURE_FILE)).unwrap(),
            [1, 0, 254, 255, 3, 0, 252, 255, 5, 0, 250, 255]
        );
        verify_blob(&output, &raw).unwrap();
        assert!(Capture::create(&output, 3).is_err());
        fs::remove_file(output.join(CAPTURE_FILE)).unwrap();
        let mut incomplete = Capture::create(&output, 2).unwrap();
        incomplete.append(&[1, 2]).unwrap();
        assert!(incomplete.finish(&output).is_err());
        fs::remove_file(output.join(CAPTURE_FILE)).unwrap();
        fs::remove_dir(output).unwrap();
    }

    #[test]
    fn buffered_capture_writes_exact_frames_only_on_finalization() {
        let output = std::env::temp_dir().join(format!(
            "rtjam-buffer-capture-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&output).unwrap();
        let mut capture = Capture::in_memory(2).unwrap();
        assert!(capture.append(&[1, -2, 3, -4, 5, -6]).unwrap());
        assert!(!output.join(CAPTURE_FILE).exists());
        let raw = capture.finish(&output).unwrap();
        assert_eq!(raw.byte_count, 8);
        verify_blob(&output, &raw).unwrap();
        assert_eq!(
            fs::read(output.join(CAPTURE_FILE)).unwrap(),
            [1, 0, 254, 255, 3, 0, 252, 255]
        );
        fs::remove_file(output.join(CAPTURE_FILE)).unwrap();
        fs::remove_dir(output).unwrap();
    }
}
