use crate::audio_pcm::{configure, Endpoint, Parameters};
use crate::signal::{verify_counter_sequence, verify_probe_markers, Cable};
use alsa::pcm::{Access, State, PCM};
use alsa::Direction;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const BLOCK: usize = 128;
const CAPTURE: usize = 512;
const TRACE_LIMIT: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Markers,
    Swapped,
    SilenceA,
    SilenceB,
    Sequence,
    ParametersExact,
    CaseFixture,
    CaseFixturePrefill,
    CaseFixtureDelay,
    CaseFixturePrefillDelay,
    CaseFixtureSetupDelay,
    CaseFixtureSeparateClock,
    CaseFixtureSeparateClockDelay,
    CaseFixtureOpenObservation,
    CaseStudy {
        threshold: u16,
        offset_us: u16,
        stall_ms: u16,
        buffered: bool,
        long: bool,
    },
}

impl Phase {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "markers" => Some(Self::Markers),
            "swapped" => Some(Self::Swapped),
            "silence-a" => Some(Self::SilenceA),
            "silence-b" => Some(Self::SilenceB),
            "sequence" => Some(Self::Sequence),
            "parameters-exact" => Some(Self::ParametersExact),
            "case-fixture" => Some(Self::CaseFixture),
            "case-fixture-prefill" => Some(Self::CaseFixturePrefill),
            "case-fixture-delay" => Some(Self::CaseFixtureDelay),
            "case-fixture-prefill-delay" => Some(Self::CaseFixturePrefillDelay),
            "case-fixture-setup-delay" => Some(Self::CaseFixtureSetupDelay),
            "case-fixture-separate-clock" => Some(Self::CaseFixtureSeparateClock),
            "case-fixture-separate-clock-delay" => Some(Self::CaseFixtureSeparateClockDelay),
            "case-fixture-open-observation" => Some(Self::CaseFixtureOpenObservation),
            _ => {
                let parts: Vec<_> = value.split('-').collect();
                if parts.len() != 6 || parts[0] != "case" || parts[1] != "study" {
                    return None;
                }
                let threshold = parts[2].parse().ok()?;
                let offset_us = parts[3].parse().ok()?;
                let stall_ms = parts[4].parse().ok()?;
                let (buffered, long) = match parts[5] {
                    "stream" => (false, false),
                    "buffer" => (true, false),
                    "longstream" => (false, true),
                    "longbuffer" => (true, true),
                    _ => return None,
                };
                if ![128, 256, 1024].contains(&threshold)
                    || ![0, 900, 1800].contains(&offset_us)
                    || ![0, 4, 30].contains(&stall_ms)
                {
                    return None;
                }
                Some(Self::CaseStudy {
                    threshold,
                    offset_us,
                    stall_ms,
                    buffered,
                    long,
                })
            }
        }
    }

    pub fn name(self) -> String {
        if let Self::CaseStudy {
            threshold,
            offset_us,
            stall_ms,
            buffered,
            long,
        } = self
        {
            return format!(
                "case-study-{threshold}-{offset_us}-{stall_ms}-{}",
                match (buffered, long) {
                    (false, false) => "stream",
                    (true, false) => "buffer",
                    (false, true) => "longstream",
                    (true, true) => "longbuffer",
                }
            );
        }
        match self {
            Self::Markers => "markers",
            Self::Swapped => "swapped",
            Self::SilenceA => "silence-a",
            Self::SilenceB => "silence-b",
            Self::Sequence => "sequence",
            Self::ParametersExact => "parameters-exact",
            Self::CaseFixture => "case-fixture",
            Self::CaseFixturePrefill => "case-fixture-prefill",
            Self::CaseFixtureDelay => "case-fixture-delay",
            Self::CaseFixturePrefillDelay => "case-fixture-prefill-delay",
            Self::CaseFixtureSetupDelay => "case-fixture-setup-delay",
            Self::CaseFixtureSeparateClock => "case-fixture-separate-clock",
            Self::CaseFixtureSeparateClockDelay => "case-fixture-separate-clock-delay",
            Self::CaseFixtureOpenObservation => "case-fixture-open-observation",
            Self::CaseStudy { .. } => unreachable!(),
        }
        .into()
    }

    fn pattern(self, cable: usize) -> Option<(i16, i16)> {
        match (self, cable) {
            (Self::Markers | Self::SilenceB, 0) => Some((16383, 0)),
            (Self::Markers | Self::SilenceA, 1) => Some((0, -8192)),
            (Self::Swapped, 0) => Some((0, 12000)),
            (Self::Swapped, 1) => Some((-12000, 0)),
            (Self::SilenceA, 0) | (Self::SilenceB, 1) => Some((0, 0)),
            (Self::Sequence, _) => None,
            (
                Self::ParametersExact
                | Self::CaseFixture
                | Self::CaseFixturePrefill
                | Self::CaseFixtureDelay
                | Self::CaseFixturePrefillDelay
                | Self::CaseFixtureSetupDelay
                | Self::CaseFixtureSeparateClock
                | Self::CaseFixtureSeparateClockDelay
                | Self::CaseFixtureOpenObservation
                | Self::CaseStudy { .. },
                _,
            ) => unreachable!(),
            _ => unreachable!(),
        }
    }
}

#[derive(Serialize)]
pub struct Trace {
    elapsed_ns: u128,
    operation: &'static str,
    result: usize,
}

pub struct WorkerReport {
    pub role: &'static str,
    pub frames: u64,
    pub capture: Vec<u8>,
    pub first_frame: Option<u32>,
    pub error: Option<String>,
    pub trace: Vec<Trace>,
    pub dropped_trace_events: u64,
}

pub struct ProbeReport {
    pub parameters: Vec<Parameters>,
    pub workers: Vec<WorkerReport>,
    pub clock_ready_frames: u64,
    pub clock_final_frames: u64,
    pub clock_ready_running: bool,
    pub clock_final_running: bool,
    pub errors: Vec<String>,
}

struct Shared {
    started: AtomicBool,
    stop_clock: AtomicBool,
    failed: AtomicBool,
    finished: AtomicUsize,
    written: [AtomicU64; 2],
    marker_seen: [AtomicBool; 2],
    clock_frames: AtomicU64,
    clock_running: AtomicBool,
    deadline: Instant,
    origin: Instant,
}

fn endpoint(role: &'static str) -> Endpoint {
    match role {
        "clock" => Endpoint {
            role,
            device: "hw:Dummy,0,0",
            direction: Direction::Playback,
            access: Access::RWInterleaved,
            buffer: 8192,
        },
        "feeder" => Endpoint {
            role,
            device: "hw:Loopback,0,0",
            direction: Direction::Playback,
            access: Access::RWInterleaved,
            buffer: 2048,
        },
        "client_capture" => Endpoint {
            role,
            device: "hw:Loopback,1,0",
            direction: Direction::Capture,
            access: Access::RWInterleaved,
            buffer: 256,
        },
        "client_playback" => Endpoint {
            role,
            device: "hw:Loopback,1,1",
            direction: Direction::Playback,
            access: Access::MMapInterleaved,
            buffer: 512,
        },
        "recorder" => Endpoint {
            role,
            device: "hw:Loopback,0,1",
            direction: Direction::Capture,
            access: Access::RWInterleaved,
            buffer: 2048,
        },
        _ => unreachable!(),
    }
}

fn trace(report: &mut WorkerReport, shared: &Shared, operation: &'static str, result: usize) {
    if report.trace.len() == TRACE_LIMIT {
        report.dropped_trace_events += 1;
    } else {
        report.trace.push(Trace {
            elapsed_ns: shared.origin.elapsed().as_nanos(),
            operation,
            result,
        });
    }
}

fn samples(phase: Phase, cable: usize, first: u64, buffer: &mut [i16]) {
    for (index, frame) in buffer.chunks_exact_mut(2).enumerate() {
        let value = if let Some(value) = phase.pattern(cable) {
            value
        } else {
            let counter = (first as u32).wrapping_add(index as u32);
            let masks = if cable == 0 {
                (0x1357u16, 0x2468u16)
            } else {
                (0xa5c3, 0x7e19)
            };
            let low = counter as u16;
            (
                (low ^ masks.0) as i16,
                (((counter >> 16) as u16) ^ low.rotate_left(7) ^ masks.1) as i16,
            )
        };
        frame[0] = value.0;
        frame[1] = value.1;
    }
}

fn worker(role: &'static str, pcm: PCM, shared: Arc<Shared>, phase: Phase) -> WorkerReport {
    let mut report = WorkerReport {
        role,
        frames: 0,
        capture: Vec::new(),
        first_frame: None,
        error: None,
        trace: Vec::new(),
        dropped_trace_events: 0,
    };
    let cable = usize::from(matches!(role, "client_playback" | "recorder"));
    let capture = matches!(role, "client_capture" | "recorder");
    let clock = role == "clock";
    let mut aligned = false;
    let mut buffer = [0i16; BLOCK * 2];
    let io = match pcm.io_i16() {
        Ok(io) => io,
        Err(error) => {
            report.error = Some(format!("{role}: create PCM IO: {error}"));
            shared.failed.store(true, Ordering::SeqCst);
            return report;
        }
    };
    while !clock && !shared.started.load(Ordering::SeqCst) && !shared.failed.load(Ordering::SeqCst)
    {
        thread::sleep(Duration::from_millis(1));
    }
    while !shared.failed.load(Ordering::SeqCst)
        && !(clock && shared.stop_clock.load(Ordering::SeqCst))
        && (clock || shared.finished.load(Ordering::SeqCst) < 2)
        && (!capture || report.capture.len() < CAPTURE * 4)
    {
        if Instant::now() >= shared.deadline {
            report.error = Some(format!("{role}: deadline exceeded"));
            break;
        }
        let result = if capture {
            io.readi(&mut buffer)
        } else if role == "client_playback" {
            match pcm.avail_update() {
                Ok(available) if available > 0 => io.mmap(BLOCK.min(available as usize), |dst| {
                    samples(phase, cable, report.frames, dst);
                    dst.len() / 2
                }),
                Ok(_) => Ok(0),
                Err(error) => Err(error),
            }
        } else {
            if clock {
                buffer.fill(0);
            } else {
                samples(phase, cable, report.frames, &mut buffer);
            }
            io.writei(&buffer)
        };
        match result {
            Ok(frames) if frames > 0 => {
                trace(
                    &mut report,
                    &shared,
                    if capture { "read" } else { "write" },
                    frames,
                );
                if capture {
                    let silent = phase.pattern(cable) == Some((0, 0));
                    for frame in buffer[..frames * 2].chunks_exact(2) {
                        if silent {
                            if frame != [0, 0] {
                                report.error =
                                    Some(format!("{role}: expected silence, got {frame:?}"));
                                break;
                            }
                            if shared.written[0].load(Ordering::SeqCst) < 512
                                || shared.written[1].load(Ordering::SeqCst) < 512
                                || !shared.marker_seen[1 - cable].load(Ordering::SeqCst)
                            {
                                continue;
                            }
                        } else if !aligned && frame == [0, 0] {
                            continue;
                        }
                        aligned = true;
                        if !silent {
                            shared.marker_seen[cable].store(true, Ordering::SeqCst);
                        }
                        report.capture.extend_from_slice(&frame[0].to_le_bytes());
                        report.capture.extend_from_slice(&frame[1].to_le_bytes());
                        if report.capture.len() == CAPTURE * 4 {
                            break;
                        }
                    }
                    report.frames = (report.capture.len() / 4) as u64;
                } else {
                    report.frames += frames as u64;
                    if clock {
                        shared.clock_frames.store(report.frames, Ordering::SeqCst);
                        shared
                            .clock_running
                            .store(pcm.state() == State::Running, Ordering::SeqCst);
                    } else {
                        shared.written[cable].store(report.frames, Ordering::SeqCst);
                        if role == "client_playback"
                            && report.frames >= 384
                            && pcm.state() == State::Prepared
                        {
                            if let Err(error) = pcm.start() {
                                report.error = Some(format!("{role}: start: {error}"));
                            } else {
                                trace(&mut report, &shared, "start", 0);
                            }
                        }
                    }
                }
            }
            Ok(_) => {
                if let Err(error) = pcm.wait(Some(50)) {
                    report.error = Some(format!("{role}: wait: {error}"));
                }
            }
            Err(error) if error.errno() == libc::EAGAIN => {
                if let Err(error) = pcm.wait(Some(50)) {
                    report.error = Some(format!("{role}: wait: {error}"));
                }
            }
            Err(error) => report.error = Some(format!("{role}: PCM IO: {error}")),
        }
        if report.error.is_some() {
            break;
        }
    }
    if report.error.is_some() {
        shared.failed.store(true, Ordering::SeqCst);
    }
    if capture && report.capture.len() == CAPTURE * 4 {
        shared.finished.fetch_add(1, Ordering::SeqCst);
    }
    report
}

fn join(handle: JoinHandle<WorkerReport>, errors: &mut Vec<String>) -> Option<WorkerReport> {
    match handle.join() {
        Ok(report) => {
            if let Some(error) = &report.error {
                errors.push(error.clone());
            }
            Some(report)
        }
        Err(_) => {
            errors.push("audio worker panicked".into());
            None
        }
    }
}

pub fn run(phase: Phase, timeout: Duration) -> ProbeReport {
    let origin = Instant::now();
    let mut result = ProbeReport {
        parameters: Vec::new(),
        workers: Vec::new(),
        clock_ready_frames: 0,
        clock_final_frames: 0,
        clock_ready_running: false,
        clock_final_running: false,
        errors: Vec::new(),
    };
    if matches!(
        phase,
        Phase::CaseFixture
            | Phase::CaseFixturePrefill
            | Phase::CaseFixtureDelay
            | Phase::CaseFixturePrefillDelay
            | Phase::CaseFixtureSetupDelay
            | Phase::CaseFixtureSeparateClock
            | Phase::CaseFixtureSeparateClockDelay
            | Phase::CaseFixtureOpenObservation
            | Phase::CaseStudy { .. }
    ) {
        result
            .errors
            .push("case-fixture requires its dedicated worker".into());
        return result;
    }
    if matches!(phase, Phase::ParametersExact) {
        let mut handles = Vec::new();
        for role in ["feeder", "client_capture", "client_playback", "recorder"] {
            let mut spec = endpoint(role);
            if role == "feeder" {
                spec.buffer = 512;
            } else if role == "recorder" {
                spec.buffer = 256;
            }
            match configure(&spec, false, false) {
                Ok((pcm, parameters)) => {
                    if parameters.actual.rate != 48_000 || parameters.actual.period != 128 {
                        result
                            .errors
                            .push(format!("{role}: incompatible rate or period"));
                    }
                    result.parameters.push(parameters);
                    handles.push(pcm);
                }
                Err(error) => {
                    result.errors.push(error);
                    break;
                }
            }
        }
        drop(handles);
        return result;
    }
    let Some(deadline) = origin.checked_add(timeout) else {
        result.errors.push("audio deadline overflow".into());
        return result;
    };
    let shared = Arc::new(Shared {
        started: AtomicBool::new(false),
        stop_clock: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        finished: AtomicUsize::new(0),
        written: [AtomicU64::new(0), AtomicU64::new(0)],
        marker_seen: [AtomicBool::new(false), AtomicBool::new(false)],
        clock_frames: AtomicU64::new(0),
        clock_running: AtomicBool::new(false),
        deadline,
        origin,
    });
    let (clock, parameters) = match configure(&endpoint("clock"), true, true) {
        Ok(value) => value,
        Err(error) => {
            result.errors.push(error);
            return result;
        }
    };
    if parameters.actual.rate != 48_000 || parameters.actual.period != 128 {
        result
            .errors
            .push("clock: incompatible rate or period".into());
        return result;
    }
    result.parameters.push(parameters);
    let clock_shared = shared.clone();
    let clock_thread = thread::spawn(move || worker("clock", clock, clock_shared, phase));
    while shared.clock_frames.load(Ordering::SeqCst) < 2048
        && !shared.failed.load(Ordering::SeqCst)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(1));
    }
    result.clock_ready_frames = shared.clock_frames.load(Ordering::SeqCst);
    result.clock_ready_running = shared.clock_running.load(Ordering::SeqCst);
    if result.clock_ready_frames < 2048 || !result.clock_ready_running {
        result
            .errors
            .push("clock did not reach running state".into());
        shared.failed.store(true, Ordering::SeqCst);
    }
    let mut endpoints = Vec::new();
    if !shared.failed.load(Ordering::SeqCst) {
        for role in ["feeder", "client_capture", "client_playback", "recorder"] {
            match configure(&endpoint(role), true, true) {
                Ok((pcm, parameters)) => {
                    if parameters.actual.rate != 48_000 || parameters.actual.period != 128 {
                        result
                            .errors
                            .push(format!("{role}: incompatible rate or period"));
                        shared.failed.store(true, Ordering::SeqCst);
                        break;
                    }
                    result.parameters.push(parameters);
                    endpoints.push((role, pcm));
                }
                Err(error) => {
                    result.errors.push(error);
                    shared.failed.store(true, Ordering::SeqCst);
                    break;
                }
            }
        }
    }
    let mut threads = Vec::new();
    if !shared.failed.load(Ordering::SeqCst) {
        for (role, pcm) in endpoints {
            let worker_shared = shared.clone();
            threads.push(thread::spawn(move || {
                worker(role, pcm, worker_shared, phase)
            }));
        }
        shared.started.store(true, Ordering::SeqCst);
    }
    for handle in threads {
        if let Some(report) = join(handle, &mut result.errors) {
            result.workers.push(report);
        }
    }
    result.clock_final_frames = shared.clock_frames.load(Ordering::SeqCst);
    result.clock_final_running = shared.clock_running.load(Ordering::SeqCst);
    if !result.clock_final_running || result.clock_final_frames <= result.clock_ready_frames {
        result
            .errors
            .push("clock did not remain running and advance".into());
    }
    shared.stop_clock.store(true, Ordering::SeqCst);
    if let Some(report) = join(clock_thread, &mut result.errors) {
        result.workers.push(report);
    }
    for report in &mut result.workers {
        if !matches!(report.role, "client_capture" | "recorder") {
            continue;
        }
        if report.capture.len() != CAPTURE * 4 {
            result
                .errors
                .push(format!("{}: incomplete capture", report.role));
            continue;
        }
        let cable = usize::from(report.role == "recorder");
        if phase.pattern(cable).is_some() {
            if let Err(error) = verify_probe_markers(
                &phase.name(),
                if cable == 0 { Cable::A } else { Cable::B },
                &report.capture,
                CAPTURE,
            ) {
                result.errors.push(format!("{}: {error}", report.role));
            }
        } else {
            let left = u16::from_le_bytes([report.capture[0], report.capture[1]]);
            let right = u16::from_le_bytes([report.capture[2], report.capture[3]]);
            let masks = if cable == 0 {
                (0x1357u16, 0x2468u16)
            } else {
                (0xa5c3, 0x7e19)
            };
            let low = left ^ masks.0;
            let high = right ^ masks.1 ^ low.rotate_left(7);
            let first = u32::from(low) | (u32::from(high) << 16);
            report.first_frame = Some(first);
            if u64::from(first) + CAPTURE as u64 > shared.written[cable].load(Ordering::SeqCst) {
                result.errors.push(format!(
                    "{}: sequence alignment is outside written frames",
                    report.role
                ));
            } else if let Err(error) = verify_counter_sequence(
                if cable == 0 { Cable::A } else { Cable::B },
                &report.capture,
                first,
                CAPTURE,
            ) {
                result.errors.push(format!("{}: {error}", report.role));
            }
        }
    }
    if shared.finished.load(Ordering::SeqCst) != 2 {
        result.errors.push("both captures did not complete".into());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_study_phase_round_trips_and_rejects_unbounded_parameters() {
        let name = "case-study-256-900-4-longbuffer";
        assert_eq!(Phase::parse(name).unwrap().name(), name);
        assert!(Phase::parse("case-study-257-900-4-buffer").is_none());
        assert!(Phase::parse("case-study-256-900-3000-buffer").is_none());
        assert!(Phase::parse("case-study-256-900-4-unknown").is_none());
    }

    #[test]
    fn sequence_changes_both_channels_and_accepts_a_partial_block_offset() {
        let mut buffer = [0i16; 4];
        samples(Phase::Sequence, 0, 0, &mut buffer);
        assert_eq!(buffer, [0x1357, 0x2468, 0x1356, 0x24e8]);
        samples(Phase::Sequence, 0, 1, &mut buffer);
        assert_eq!(buffer[..2], [0x1356, 0x24e8]);
    }
}
