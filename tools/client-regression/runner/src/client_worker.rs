//! Experimental single-client hold cases, run only inside the supervised container.
use crate::audio_fixture::{
    AudioEvent, AudioFixture, ProbeOptions, StudyOptions, TRACE_FILE, TRACE_LIMIT,
};
use crate::client_actor::{ClientLaunch, ClientProcess};
use crate::client_stream;
use crate::evidence::{write_blob, RawEvidence};
use crate::fixture_selftest::Recorder;
use crate::http_fixture::{FixtureEvent as HttpEvent, HttpFixture};
use crate::journal::{Cleanup, Outcome};
use crate::schedule::{Decision, Scheduler};
use crate::stream_schedule::{Action as StreamAction, StreamSchedule};
use crate::websocket_fixture::{FixtureEvent as WsEvent, WebsocketFixture};
use crate::{
    invalid, Action, Capability, Case, CaseError, Event, EventKind, Evidence, Expectation, Fixture,
    Release, ResultCode, WebsocketDirection,
};
use alsa::{ctl::Ctl, Direction};
use rtjam_regression_peer::udp_stream::{Config as UdpConfig, UdpStreamPeer};
use rtjam_regression_peer::PeerExit;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io;
use std::io::Read;
use std::net::SocketAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "client_worker_orchestration_tests.rs"]
mod orchestration_tests;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StatusProbe {
    pub room: String,
    pub message: String,
    pub initial_mute: bool,
    pub expected_mute: bool,
}

impl StatusProbe {
    pub fn validate(
        &self,
        case: &Case,
        capabilities: &HashSet<Capability>,
        evidence: &HashSet<Evidence>,
    ) -> Result<(), CaseError> {
        crate::validate_id("status room", &self.room)?;
        crate::validate_id("status command", &self.message)?;
        if self.initial_mute == self.expected_mute
            || case.stream_probe.is_some()
            || !matches!(case.schedule.release, Release::Elapsed { .. })
            || !capabilities.contains(&Capability::WebsocketPeerV1)
            || !evidence.contains(&Evidence::Websocket)
        {
            return Err(invalid("invalid metronome status probe"));
        }
        let command = case.fixtures.iter().find_map(|fixture| match fixture {
            Fixture::Websocket {
                messages,
                send_after_http_hold: Some(id),
                ..
            } if id == &self.message => messages.iter().find(|message| {
                message.id == self.message && message.direction == WebsocketDirection::Sent
            }),
            _ => None,
        });
        let envelope: Value = serde_json::from_str(
            &command
                .ok_or_else(|| invalid("status probe requires its scheduled command"))?
                .payload,
        )
        .map_err(|_| invalid("invalid status command envelope"))?;
        let command: Value = serde_json::from_str(
            envelope["message"]
                .as_str()
                .ok_or_else(|| invalid("status command requires nested JSON"))?,
        )
        .map_err(|_| invalid("invalid nested status command"))?;
        let room_matches = case.fixtures.iter().any(|fixture| match fixture {
            Fixture::Http { response, .. } => serde_json::from_str::<Value>(&response.body)
                .is_ok_and(|value| value["jamUnit"]["token"] == self.room),
            _ => false,
        });
        if envelope["context"] != "user"
            || command["param"] != 42
            || command["iValue1"] != u8::from(self.expected_mute)
            || !room_matches
        {
            return Err(invalid(
                "status probe requires the declared metronome command and room",
            ));
        }
        Ok(())
    }

    pub(crate) fn matches(&self, message: &Value, expected: bool) -> bool {
        message["speaker"] == "UnitChatRobot" && message["levelEvent"]["metronomeMute"] == expected
    }

    fn matches_after_command(&self, message: &Value, sent: Option<Instant>, at: Instant) -> bool {
        sent.is_some_and(|sent| at >= sent) && self.matches(message, self.expected_mute)
    }
}

struct Failure {
    code: ResultCode,
    reason: String,
}

impl Failure {
    fn harness(reason: impl Into<String>) -> Self {
        Self {
            code: ResultCode::HarnessError,
            reason: reason.into(),
        }
    }
}

#[derive(Default)]
struct Resources {
    http: Option<HttpFixture>,
    websocket: Option<WebsocketFixture>,
    audio: Option<AudioFixture>,
    client: Option<ClientProcess>,
    udp: Option<UdpStreamPeer>,
    audio_trace: bool,
    cleanup_errors: Vec<String>,
}

trait PcmControl {
    fn free_subdevices(&self, subdevice: u32, direction: Direction) -> Result<(u32, u32), Failure>;
}

trait ClientEnvironment {
    type Control: PcmControl;

    fn audio_trace(&self, case: &Case) -> bool {
        case.instrumentation.audio_trace
    }

    fn start_audio(
        &mut self,
        case: &Case,
        actor: &str,
        output: &Path,
        timeout: Duration,
    ) -> io::Result<AudioFixture>;
    fn udp_addresses(&self, port: u16) -> io::Result<(u16, SocketAddr)>;
    fn open_pcm(&mut self) -> Result<Self::Control, Failure>;
    fn start_client(
        &mut self,
        launch: &ClientLaunch,
        directory: &Path,
        http: SocketAddr,
        websocket: SocketAddr,
        udp: Option<SocketAddr>,
    ) -> io::Result<ClientProcess>;
}

struct HostEnvironment;

impl PcmControl for Ctl {
    fn free_subdevices(&self, subdevice: u32, direction: Direction) -> Result<(u32, u32), Failure> {
        let info = self
            .pcm_info(1, subdevice, direction)
            .map_err(|e| Failure::harness(format!("PCM control: {e}")))?;
        Ok((info.get_subdevices_count(), info.get_subdevices_avail()))
    }
}

impl ClientEnvironment for HostEnvironment {
    type Control = Ctl;

    fn start_audio(
        &mut self,
        case: &Case,
        actor: &str,
        output: &Path,
        timeout: Duration,
    ) -> io::Result<AudioFixture> {
        AudioFixture::start_probe(
            case,
            actor,
            output,
            timeout,
            ProbeOptions {
                feeder_prefill: true,
                separate_clock: true,
                disable_trace: !case.instrumentation.audio_trace,
                study: Some(StudyOptions {
                    threshold: 1024,
                    offset_us: 0,
                    stall_ms: 0,
                    buffered: true,
                    long: false,
                }),
                ..ProbeOptions::default()
            },
        )
    }

    fn udp_addresses(&self, port: u16) -> io::Result<(u16, SocketAddr)> {
        Ok((
            port,
            "127.0.0.1:9991"
                .parse()
                .map_err(|e| io::Error::other(format!("UDP client address: {e}")))?,
        ))
    }

    fn open_pcm(&mut self) -> Result<Self::Control, Failure> {
        Ctl::new("hw:Loopback", true)
            .map_err(|e| Failure::harness(format!("open ALSA control: {e}")))
    }

    fn start_client(
        &mut self,
        launch: &ClientLaunch,
        directory: &Path,
        _http: SocketAddr,
        _websocket: SocketAddr,
        _udp: Option<SocketAddr>,
    ) -> io::Result<ClientProcess> {
        launch.start(Path::new("/tmp/artifact.bin"), directory)
    }
}

pub(crate) fn execute(
    case: &Case,
    output: &Path,
    journal: &mut dyn Recorder,
    origin: Instant,
) -> io::Result<(Outcome, Cleanup)> {
    execute_with(case, output, journal, origin, &mut HostEnvironment)
}

fn execute_with(
    case: &Case,
    output: &Path,
    journal: &mut dyn Recorder,
    origin: Instant,
    environment: &mut impl ClientEnvironment,
) -> io::Result<(Outcome, Cleanup)> {
    let mut resources = Resources::default();
    let result = exercise(case, output, journal, origin, &mut resources, environment);
    let outcome = match result {
        Ok(()) => Outcome {
            code: ResultCode::Passed,
            reason: if case.stream_probe.is_some() {
                "experimental real-client streaming observations matched".into()
            } else {
                "experimental real-client observations matched; audio usability is not asserted"
                    .into()
            },
        },
        Err(error) => Outcome {
            code: error.code,
            reason: error.reason,
        },
    };
    cleanup_resources(
        resources,
        outcome,
        output,
        journal,
        origin,
        Duration::from_millis(case.deadlines_ms.teardown),
    )
}

fn cleanup_resources(
    mut resources: Resources,
    mut outcome: Outcome,
    output: &Path,
    journal: &mut dyn Recorder,
    origin: Instant,
    timeout: Duration,
) -> io::Result<(Outcome, Cleanup)> {
    let end = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| io::Error::other("teardown deadline overflow"))?;
    let mut cleanup_errors = std::mem::take(&mut resources.cleanup_errors);
    let mut recording_error = None;
    let remaining = || end.saturating_duration_since(Instant::now());
    if let Some(ws) = resources.websocket.take() {
        if let Err(error) = record_peer_exit(
            "websocket",
            ws.shutdown(remaining()),
            journal,
            &mut outcome,
            &mut cleanup_errors,
        ) {
            recording_error = Some(error);
        }
    }
    if let Some(http) = resources.http.take() {
        if let Err(error) = record_peer_exit(
            "http",
            http.shutdown(remaining()),
            journal,
            &mut outcome,
            &mut cleanup_errors,
        ) {
            if recording_error.is_none() {
                recording_error = Some(error);
            }
        }
    }
    if let Some(client) = resources.client.take() {
        match client.stop(remaining()) {
            Ok(exit) => {
                for (id, log) in [
                    ("client-stdout.bin", exit.stdout),
                    ("client-stderr.bin", exit.stderr),
                ] {
                    let recorded = write_blob(output, id, &log.bytes).and_then(|raw| {
                        journal.record(
                            "client",
                            "process_log",
                            &json!({"raw": raw, "dropped_bytes": log.dropped}),
                        )
                    });
                    if let Err(error) = recorded {
                        if recording_error.is_none() {
                            recording_error = Some(error);
                        }
                    }
                    if log.dropped != 0 && outcome.code == ResultCode::Passed {
                        outcome = Outcome {
                            code: ResultCode::HarnessError,
                            reason: "client process log exceeded its limit".into(),
                        };
                    }
                }
                if let Err(error) = journal.record(
                    "client",
                    "process_stopped",
                    &json!({"status": exit.status.to_string()}),
                ) {
                    if recording_error.is_none() {
                        recording_error = Some(error);
                    }
                }
            }
            Err(error) => cleanup_errors.push(format!("client cleanup: {error}")),
        }
    }
    if let Some(audio) = resources.audio.take() {
        let joined = match audio.shutdown_checked(remaining()) {
            Ok(Ok(())) => true,
            Ok(Err(error)) => {
                if let Err(record_error) = journal.record(
                    "audio",
                    "worker_failure",
                    &json!({"reason": error.to_string()}),
                ) {
                    if recording_error.is_none() {
                        recording_error = Some(record_error);
                    }
                }
                if outcome.code == ResultCode::Passed {
                    outcome = Outcome {
                        code: ResultCode::HarnessError,
                        reason: format!("audio worker: {error}"),
                    };
                }
                true
            }
            Err(error) => {
                cleanup_errors.push(format!("audio cleanup: {error}"));
                false
            }
        };
        if joined && resources.audio_trace {
            if let Err(error) = record_audio_trace(output, journal) {
                if recording_error.is_none() {
                    recording_error = Some(error);
                }
            }
        }
    }
    if let Some(udp) = resources.udp.take() {
        match udp.shutdown(remaining()) {
            Ok(report) => {
                if let Err(error) = client_stream::persist(&report, output, journal, origin) {
                    if recording_error.is_none() {
                        recording_error = Some(error);
                    }
                }
                if let Some(error) = report.failure {
                    if outcome.code == ResultCode::Passed {
                        outcome = Outcome {
                            code: ResultCode::HarnessError,
                            reason: format!("UDP stream peer: {error}"),
                        };
                    }
                }
            }
            Err(error) => cleanup_errors.push(format!("UDP cleanup: {error}")),
        }
    }
    if let Some(error) = recording_error {
        if outcome.code == ResultCode::Passed {
            outcome.code = ResultCode::HarnessError;
        }
        outcome
            .reason
            .push_str(&format!("; evidence incomplete: {error}"));
    }
    let cleanup = if cleanup_errors.is_empty() {
        Cleanup::Verified
    } else {
        Cleanup::Failed {
            reason: cleanup_errors.join("; "),
        }
    };
    Ok((outcome, cleanup))
}

fn record_audio_trace(output: &Path, journal: &mut dyn Recorder) -> io::Result<()> {
    const LIMIT: u64 = 8 * 1024 * 1024;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(output.join(TRACE_FILE))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return Err(io::Error::other(
            "audio trace is not a bounded regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != metadata.len() || bytes.len() as u64 > LIMIT {
        return Err(io::Error::other(
            "audio trace changed or exceeded its limit",
        ));
    }
    let trace: Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let overwritten = trace["overwritten"]
        .as_u64()
        .ok_or_else(|| io::Error::other("audio trace lacks overflow count"))?;
    let clock_no_progress = trace["clock_no_progress"]
        .as_u64()
        .ok_or_else(|| io::Error::other("audio trace lacks clock no-progress count"))?;
    let feeder_no_progress = trace["feeder_no_progress"]
        .as_u64()
        .ok_or_else(|| io::Error::other("audio trace lacks feeder no-progress count"))?;
    let clock_successful = trace["clock_successful"]
        .as_u64()
        .ok_or_else(|| io::Error::other("audio trace lacks clock success count"))?;
    let clock_coalesced = trace["clock_coalesced"]
        .as_u64()
        .ok_or_else(|| io::Error::other("audio trace lacks clock coalescing count"))?;
    if clock_coalesced > clock_successful {
        return Err(io::Error::other("audio trace has invalid coalescing count"));
    }
    let events = trace["events"]
        .as_array()
        .ok_or_else(|| io::Error::other("audio trace lacks events"))?;
    if events.len() > TRACE_LIMIT {
        return Err(io::Error::other("audio trace event limit exceeded"));
    }
    let mut previous = 0;
    for event in events {
        let elapsed = event["elapsed_ns"]
            .as_u64()
            .ok_or_else(|| io::Error::other("audio trace has invalid timestamp"))?;
        let started = event
            .get("call_started_ns")
            .ok_or_else(|| io::Error::other("audio trace lacks call timestamp"))?;
        if !started.is_null() && started.as_u64().is_none() {
            return Err(io::Error::other("audio trace has invalid call timestamp"));
        }
        if elapsed < previous || started.as_u64().is_some_and(|started| started > elapsed) {
            return Err(io::Error::other("audio trace timestamps are out of order"));
        }
        previous = elapsed;
    }
    let raw = RawEvidence {
        id: TRACE_FILE.into(),
        sha256: format!("{:x}", Sha256::digest(&bytes)),
        byte_count: bytes.len() as u64,
    };
    journal.record(
        "audio",
        "audio_trace",
        &json!({
            "raw": raw,
            "overwritten": overwritten,
            "clock_no_progress": clock_no_progress,
            "feeder_no_progress": feeder_no_progress,
            "clock_successful": clock_successful,
            "clock_coalesced": clock_coalesced,
        }),
    )?;
    if overwritten != 0 {
        return Err(io::Error::other(format!(
            "audio trace incomplete: {overwritten} events overwritten"
        )));
    }
    Ok(())
}

fn record_peer_exit(
    actor: &str,
    exit: io::Result<PeerExit>,
    journal: &mut dyn Recorder,
    outcome: &mut Outcome,
    errors: &mut Vec<String>,
) -> io::Result<()> {
    match exit {
        Ok(PeerExit::Completed) => journal.record(actor, "peer_stopped", &json!({}))?,
        Ok(PeerExit::Failed(error)) => {
            if outcome.code == ResultCode::Passed {
                *outcome = Outcome {
                    code: ResultCode::HarnessError,
                    reason: format!("{actor} peer: {error}"),
                };
            }
            journal.record(actor, "peer_failed", &json!({"reason": error.to_string()}))?;
        }
        Ok(PeerExit::Panicked) => errors.push(format!("{actor} peer panicked")),
        Err(error) => errors.push(format!("{actor} cleanup: {error}")),
    }
    Ok(())
}

fn exercise(
    case: &Case,
    output: &Path,
    journal: &mut dyn Recorder,
    origin: Instant,
    resources: &mut Resources,
    environment: &mut impl ClientEnvironment,
) -> Result<(), Failure> {
    let (client_id, client_readiness) =
        case.single_client_probe_info().map_err(Failure::harness)?;
    let Action::HoldHttpResponse {
        actor: http_id,
        request_id,
    } = &case.schedule.arm;
    let (ws_id, audio_id) = case
        .fixtures
        .iter()
        .fold((None, None), |(ws, audio), f| match f {
            Fixture::Websocket { id, .. } => (Some(id.as_str()), audio),
            Fixture::Audio { id, .. } => (ws, Some(id.as_str())),
            _ => (ws, audio),
        });
    let ws_id = ws_id.ok_or_else(|| Failure::harness("missing WebSocket fixture"))?;
    let audio_id = audio_id.ok_or_else(|| Failure::harness("missing audio fixture"))?;
    let stimulus_id = match case
        .fixture(ws_id)
        .map_err(|e| Failure::harness(e.to_string()))?
    {
        Fixture::Websocket {
            send_after_http_hold,
            ..
        } => send_after_http_hold.as_deref(),
        _ => return Err(Failure::harness("missing WebSocket fixture")),
    };
    let total_ms = case
        .deadlines_ms
        .startup
        .checked_add(case.deadlines_ms.scenario)
        .and_then(|v| v.checked_add(case.deadlines_ms.observation))
        .ok_or_else(|| Failure::harness("client probe deadline overflow"))?;
    let end = Instant::now()
        .checked_add(Duration::from_millis(total_ms))
        .ok_or_else(|| Failure::harness("client probe deadline overflow"))?;
    resources.http = Some(
        HttpFixture::from_case(case).map_err(|e| Failure::harness(format!("start HTTP: {e}")))?,
    );
    resources.websocket = Some(
        WebsocketFixture::from_case(
            case,
            ws_id,
            client_id,
            "client-connection",
            Duration::from_millis(total_ms),
        )
        .map_err(|e| Failure::harness(format!("start WebSocket: {e}")))?,
    );
    resources.audio = Some(
        environment
            .start_audio(case, audio_id, output, Duration::from_millis(total_ms))
            .map_err(|e| Failure::harness(format!("start audio: {e}")))?,
    );
    resources.audio_trace = environment.audio_trace(case);
    journal
        .record(
            "audio",
            "audio_trace_mode",
            &json!({"enabled": resources.audio_trace}),
        )
        .map_err(|e| Failure::harness(e.to_string()))?;
    if let Some(stream) = &case.stream_probe {
        let (port, expected_sender) = environment
            .udp_addresses(stream.udp_port)
            .map_err(|e| Failure::harness(format!("UDP client address: {e}")))?;
        let udp = UdpStreamPeer::start(
            port,
            UdpConfig {
                expected_sender,
                reply: Some(stream.reply()),
                max_records: 32_768,
                deadline: Duration::from_millis(total_ms),
            },
        )
        .map_err(|e| Failure::harness(format!("start UDP stream peer: {e}")))?;
        let address = udp.address();
        resources.udp = Some(udp);
        journal
            .record("udp", "ready", &json!({"address": address.to_string()}))
            .map_err(|e| Failure::harness(e.to_string()))?;
    }
    let http = resources.http.as_ref().unwrap();
    let ws = resources.websocket.as_ref().unwrap();
    let audio = resources.audio.as_ref().unwrap();
    let startup_end = Instant::now()
        .checked_add(Duration::from_millis(case.deadlines_ms.startup))
        .ok_or_else(|| Failure::harness("startup deadline overflow"))?
        .min(end);
    let mut observed = Vec::new();
    match http.recv_timeout(startup_end.saturating_duration_since(Instant::now())) {
        Ok(HttpEvent::Observation(o)) if o.event.kind == EventKind::HttpReady => {
            journal
                .record(
                    http_id,
                    "fixture_event",
                    &json!({"event": o.event, "address": http.address().to_string()}),
                )
                .map_err(|e| Failure::harness(e.to_string()))?;
            observed.push(o.event);
        }
        _ => return Err(Failure::harness("HTTP readiness was not observed")),
    }
    match ws.recv_timeout(startup_end.saturating_duration_since(Instant::now())) {
        Ok(WsEvent::Observation { event, .. }) if event.kind == EventKind::WebsocketReady => {
            journal
                .record(
                    ws_id,
                    "fixture_event",
                    &json!({"event": event, "address": ws.address().to_string()}),
                )
                .map_err(|e| Failure::harness(e.to_string()))?;
            observed.push(event);
        }
        _ => return Err(Failure::harness("WebSocket readiness was not observed")),
    }
    match audio.recv_timeout(startup_end.saturating_duration_since(Instant::now())) {
        Ok(AudioEvent::Ready {
            parameters,
            clock_frames,
            ..
        }) => {
            let event = Event {
                actor: audio_id.into(),
                kind: EventKind::AudioReady,
                correlation_id: None,
                peer_actor: None,
            };
            journal.record(audio_id, "fixture_event", &json!({"event": event, "parameters": parameters, "clock_frames": clock_frames}))
                .map_err(|e| Failure::harness(e.to_string()))?;
            observed.push(event);
        }
        Ok(AudioEvent::Failure { reason, .. }) => {
            return Err(Failure::harness(format!("audio readiness: {reason}")))
        }
        _ => return Err(Failure::harness("audio readiness was not observed")),
    }
    if case.readiness.iter().any(|e| !observed.contains(e)) {
        return Err(Failure::harness(
            "declared fixture readiness was not observed",
        ));
    }
    let endpoints = HashMap::from([
        (http_id.clone(), http.address()),
        (ws_id.to_owned(), ws.address()),
    ]);
    let launch = case
        .client_launch(&endpoints)
        .map_err(|e| Failure::harness(e.to_string()))?;
    if launch.capture != "hw:Loopback,1,0" || launch.playback != "hw:Loopback,1,1" {
        return Err(Failure {
            code: ResultCode::Blocked,
            reason: "client probe currently supports Loopback device 1 only".into(),
        });
    }
    let ctl = environment.open_pcm()?;
    let initial_capture = ctl.free_subdevices(0, Direction::Capture)?;
    let initial_playback = ctl.free_subdevices(1, Direction::Playback)?;
    if initial_capture.0 == 0
        || initial_capture.0 != initial_capture.1
        || initial_playback.0 == 0
        || initial_playback.0 != initial_playback.1
    {
        return Err(Failure::harness(
            "client PCM device directions are not initially free",
        ));
    }
    let directory = launch
        .prepare(output)
        .map_err(|e| Failure::harness(format!("prepare client: {e}")))?;
    let mut scheduler = Scheduler::from_case(case, Instant::now()).map_err(Failure::harness)?;
    let client = environment
        .start_client(
            &launch,
            &directory,
            http.address(),
            ws.address(),
            resources.udp.as_ref().map(UdpStreamPeer::address),
        )
        .map_err(|e| Failure::harness(format!("start client: {e}")))?;
    let pid = client.id();
    resources.client = Some(client);
    journal
        .record(
            client_id,
            "client_started",
            &json!({"pid": pid, "artifact": "/tmp/artifact.bin"}),
        )
        .map_err(|e| Failure::harness(e.to_string()))?;
    let mut feeder_started = false;
    let mut capture_started = false;
    let mut recording_started = false;
    let mut captured = false;
    let mut capture_at = None;
    let mut released = false;
    let mut held_at = None;
    let mut stimulus_at = None;
    let mut trigger_at = None;
    let mut observation_end = None;
    let mut raw_sequence = 0usize;
    let response_count = match case
        .fixture(http_id)
        .map_err(|e| Failure::harness(e.to_string()))?
    {
        Fixture::Http { subsequent, .. } => 1 + subsequent.len(),
        _ => return Err(Failure::harness("hold fixture is not HTTP")),
    };
    let mut http_closed = false;
    let mut stream_schedule = case.stream_probe.as_ref().map(StreamSchedule::new);
    let mut status_before: Option<Instant> = None;
    let mut status_issued = false;
    let mut status_verified = false;
    loop {
        if Instant::now() >= end {
            return Err(Failure {
                code: ResultCode::CaseTimeout,
                reason: "client probe deadline expired".into(),
            });
        }
        if observation_end.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(Failure {
                code: ResultCode::CaseTimeout,
                reason: "client observation deadline expired".into(),
            });
        }
        if resources
            .client
            .as_ref()
            .unwrap()
            .has_exited()
            .map_err(|e| Failure::harness(e.to_string()))?
        {
            return Err(Failure::harness(
                "client exited before observations completed",
            ));
        }
        let capture_free = ctl.free_subdevices(0, Direction::Capture)?;
        let playback_free = ctl.free_subdevices(1, Direction::Playback)?;
        if capture_free.0 != initial_capture.0
            || playback_free.0 != initial_playback.0
            || capture_free.1 < initial_capture.1 - 1
            || playback_free.1 < initial_playback.1 - 1
        {
            return Err(Failure::harness("unexpected competing PCM opens"));
        }
        if (feeder_started && capture_free.1 == initial_capture.1)
            || (capture_started && playback_free.1 == initial_playback.1)
        {
            return Err(Failure::harness(
                "client PCM device direction closed during observation",
            ));
        }
        if !feeder_started && capture_free.1 + 1 == initial_capture.1 {
            audio
                .activate_feeder()
                .map_err(|e| Failure::harness(e.to_string()))?;
            feeder_started = true;
            journal
                .record(
                    audio_id,
                    "feeder_activated",
                    &json!({"capture_free": capture_free.1, "capture_total": capture_free.0}),
                )
                .map_err(|e| Failure::harness(e.to_string()))?;
        }
        if feeder_started && !capture_started && playback_free.1 + 1 == initial_playback.1 {
            let activation = if case.stream_probe.is_some() {
                audio.activate_capture_drain()
            } else {
                audio.activate_capture()
            };
            activation.map_err(|e| Failure::harness(e.to_string()))?;
            capture_started = true;
            recording_started = case.stream_probe.is_none();
            journal
                .record(
                    audio_id,
                    "capture_activated",
                    &json!({"playback_free": playback_free.1, "playback_total": playback_free.0}),
                )
                .map_err(|e| Failure::harness(e.to_string()))?;
        }
        if let (Some(stream), Some(schedule)) = (&case.stream_probe, &mut stream_schedule) {
            let udp = resources
                .udp
                .as_ref()
                .ok_or_else(|| Failure::harness("UDP stream peer missing"))?;
            if udp.is_finished() {
                return Err(Failure::harness(
                    "UDP stream peer exited before observation completed",
                ));
            }
            if schedule.first().is_none() && udp.received_count() > 0 {
                let first = Instant::now();
                schedule.observe_first(first);
                journal
                    .record(
                        "udp",
                        "first_packet_observed",
                        &json!({"worker_monotonic_ns": first.duration_since(origin).as_nanos()}),
                    )
                    .map_err(|e| Failure::harness(e.to_string()))?;
            }
            if schedule.first().is_none()
                && stimulus_at.is_some_and(|sent| {
                    Instant::now().duration_since(sent)
                        >= Duration::from_millis(stream.connect_budget_ms)
                })
            {
                return Err(Failure {
                    code: ResultCode::BehaviorMismatch,
                    reason: "no client UDP packet within connect budget".into(),
                });
            }
            while let Some(action) = schedule
                .next_action(Instant::now(), capture_started, recording_started)
                .map_err(|reason| Failure {
                    code: ResultCode::BehaviorMismatch,
                    reason: reason.into(),
                })?
            {
                let at = match action {
                    StreamAction::BeginCapture => {
                        audio
                            .begin_recording()
                            .map_err(|e| Failure::harness(e.to_string()))?;
                        recording_started = true;
                        journal.record(audio_id, "steady_capture_issued", &json!({
                            "after_first_ms": schedule.first().unwrap().elapsed().as_millis()
                        })).map_err(|e| Failure::harness(e.to_string()))?;
                        Instant::now()
                    }
                    StreamAction::Mute => {
                        ws.send(&stream.mute_message)
                            .map_err(|e| Failure::harness(format!("send mute command: {e}")))?;
                        journal
                            .record(ws_id, "mute_issued", &json!({"id": stream.mute_message}))
                            .map_err(|e| Failure::harness(e.to_string()))?;
                        Instant::now()
                    }
                    StreamAction::Recover => {
                        let recovery = stream
                            .recovery
                            .as_ref()
                            .expect("recovery action requires configuration");
                        ws.send(&recovery.message)
                            .map_err(|e| Failure::harness(format!("send unmute command: {e}")))?;
                        journal
                            .record(ws_id, "recovery_issued", &json!({"id": recovery.message}))
                            .map_err(|e| Failure::harness(e.to_string()))?;
                        Instant::now()
                    }
                    StreamAction::Pause | StreamAction::Resume => {
                        let enabled = action == StreamAction::Resume;
                        let at = udp
                            .set_replies(enabled, Duration::from_secs(1))
                            .map_err(|e| {
                                Failure::harness(format!(
                                    "{} UDP replies: {e}",
                                    if enabled { "resume" } else { "pause" }
                                ))
                            })?;
                        journal.record("udp", if enabled { "replies_resumed" } else { "replies_paused" },
                            &json!({"source_monotonic_ns": at.duration_since(origin).as_nanos()}))
                            .map_err(|e| Failure::harness(e.to_string()))?;
                        at
                    }
                };
                schedule.issued(action, at);
            }
        }
        if let Some(status) = &case.status_probe {
            if !status_issued && held_at.is_some() && status_before.is_some() {
                ws.send(&status.message)
                    .map_err(|e| Failure::harness(format!("send status command: {e}")))?;
                status_issued = true;
                journal
                    .record(
                        ws_id,
                        "status_command_issued",
                        &json!({"id": status.message}),
                    )
                    .map_err(|e| Failure::harness(e.to_string()))?;
            }
        }
        if !http_closed {
            match http.recv_timeout(Duration::ZERO) {
                Ok(HttpEvent::Observation(o)) => {
                    let received = Instant::now();
                    let raw = if let Some(bytes) = o.raw {
                        raw_sequence += 1;
                        Some(
                            write_blob(output, &format!("http-{raw_sequence:04}.bin"), &bytes)
                                .map_err(|e| Failure::harness(e.to_string()))?,
                        )
                    } else {
                        None
                    };
                    journal.record(http_id, "fixture_event", &json!({"event": o.event, "raw": raw, "source_monotonic_ns": o.at.duration_since(origin).as_nanos(), "received_monotonic_ns": received.duration_since(origin).as_nanos()}))
                    .map_err(|e| Failure::harness(e.to_string()))?;
                    if o.event.correlation_id.as_deref() == Some(request_id) {
                        if o.event.kind == EventKind::HttpResponseHeld {
                            held_at = Some(o.at);
                            if let Some(id) = stimulus_id.filter(|_| case.status_probe.is_none()) {
                                ws.send(id).map_err(|e| {
                                    Failure::harness(format!("schedule WebSocket stimulus: {e}"))
                                })?;
                                journal
                                    .record(
                                        ws_id,
                                        "stimulus_issued",
                                        &json!({"id": id, "after": o.event}),
                                    )
                                    .map_err(|e| Failure::harness(e.to_string()))?;
                            }
                        }
                        if o.event.kind == EventKind::HttpResponseReleased {
                            let held =
                                held_at.ok_or_else(|| Failure::harness("release without hold"))?;
                            let elapsed = o
                                .at
                                .checked_duration_since(held)
                                .ok_or_else(|| Failure::harness("out-of-order HTTP timestamps"))?;
                            match &case.schedule.release {
                                Release::Elapsed {
                                    milliseconds,
                                    tolerance_ms,
                                } => {
                                    let min = Duration::from_millis(*milliseconds);
                                    if elapsed < min
                                        || elapsed - min > Duration::from_millis(*tolerance_ms)
                                    {
                                        return Err(Failure::harness(
                                            "source hold duration outside tolerance",
                                        ));
                                    }
                                }
                                Release::ObservedEvent { .. } => {
                                    let trigger = trigger_at.ok_or_else(|| {
                                        Failure::harness("release without observed trigger")
                                    })?;
                                    if o.at < trigger {
                                        return Err(Failure::harness(
                                            "HTTP response released before trigger",
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    let decision = scheduler.observe(&o.event, Instant::now());
                    observed.push(o.event);
                    handle_decision(decision, http, journal, &mut released)?;
                }
                Ok(event @ (HttpEvent::Unexpected { .. } | HttpEvent::Failure { .. })) => {
                    let (raw, reason, code) = match event {
                        HttpEvent::Unexpected { raw, reason, .. } => {
                            (raw, reason, ResultCode::BehaviorMismatch)
                        }
                        HttpEvent::Failure { raw, reason, .. } => {
                            (raw, reason, ResultCode::HarnessError)
                        }
                        HttpEvent::Observation(_) => unreachable!(),
                    };
                    let blob = write_blob(output, "http-failure.bin", &raw)
                        .map_err(|e| Failure::harness(e.to_string()))?;
                    journal
                        .record(
                            http_id,
                            "fixture_failure",
                            &json!({"reason": reason, "raw": blob}),
                        )
                        .map_err(|e| Failure::harness(e.to_string()))?;
                    return Err(Failure {
                        code,
                        reason: format!("HTTP fixture: {reason}"),
                    });
                }
                Err(RecvTimeoutError::Disconnected)
                    if completed_http_responses(&observed, http_id) == response_count =>
                {
                    http_closed = true;
                    journal
                        .record(
                            http_id,
                            "peer_events_complete",
                            &json!({"responses": response_count}),
                        )
                        .map_err(|e| Failure::harness(e.to_string()))?;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Failure::harness(
                        "HTTP event channel closed before all responses",
                    ))
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        match ws.recv_timeout(Duration::ZERO) {
            Ok(WsEvent::Observation { event, at }) => {
                let received = Instant::now();
                journal.record(ws_id, "fixture_event", &json!({"event": event, "source_monotonic_ns": at.duration_since(origin).as_nanos(), "received_monotonic_ns": received.duration_since(origin).as_nanos()}))
                    .map_err(|e| Failure::harness(e.to_string()))?;
                if event.kind == EventKind::WebsocketMessageSent
                    && event.correlation_id.as_deref() == stimulus_id
                {
                    if held_at.is_none_or(|held| at < held) {
                        return Err(Failure::harness("WebSocket stimulus sent before HTTP hold"));
                    }
                    if case.status_probe.is_some()
                        && (!status_issued || status_before.is_none_or(|before| at < before))
                    {
                        return Err(Failure::harness("status command sent before baseline"));
                    }
                    stimulus_at = Some(at);
                }
                if event.kind == EventKind::WebsocketMessageSent {
                    if let (Some(schedule), Some(id)) =
                        (&mut stream_schedule, event.correlation_id.as_deref())
                    {
                        schedule.observe_send(id, at).map_err(Failure::harness)?;
                    }
                }
                if matches!(&case.schedule.release, Release::ObservedEvent { event: trigger, .. } if trigger == &event)
                {
                    if stimulus_at.is_none_or(|sent| at < sent) {
                        return Err(Failure::harness(
                            "WebSocket trigger observed before stimulus",
                        ));
                    }
                    trigger_at = Some(at);
                }
                let decision = scheduler.observe(&event, Instant::now());
                observed.push(event);
                handle_decision(decision, http, journal, &mut released)?;
            }
            Ok(WsEvent::Wire { incoming, raw, at }) => {
                let received = Instant::now();
                raw_sequence += 1;
                let blob = write_blob(output, &format!("websocket-{raw_sequence:04}.bin"), &raw)
                    .map_err(|e| Failure::harness(e.to_string()))?;
                journal.record(ws_id, "websocket_wire", &json!({"incoming": incoming, "raw": blob, "source_monotonic_ns": at.duration_since(origin).as_nanos(), "received_monotonic_ns": received.duration_since(origin).as_nanos()}))
                    .map_err(|e| Failure::harness(e.to_string()))?;
            }
            Ok(WsEvent::Telemetry { text, at }) => {
                let received = Instant::now();
                let envelope: serde_json::Value = serde_json::from_str(&text)
                    .map_err(|e| Failure::harness(format!("parse telemetry envelope: {e}")))?;
                let message: serde_json::Value = serde_json::from_str(
                    envelope["message"]
                        .as_str()
                        .ok_or_else(|| Failure::harness("telemetry message missing"))?,
                )
                .map_err(|e| Failure::harness(format!("parse telemetry message: {e}")))?;
                journal.record(ws_id, "telemetry", &json!({"message": message, "source_monotonic_ns": at.duration_since(origin).as_nanos(), "received_monotonic_ns": received.duration_since(origin).as_nanos()}))
                    .map_err(|e| Failure::harness(e.to_string()))?;
                if let Some(status) = &case.status_probe {
                    if !status_issued && status.matches(&message, status.initial_mute) {
                        status_before = Some(at);
                    }
                    if !status_verified && status.matches_after_command(&message, stimulus_at, at) {
                        let before = status_before
                            .ok_or_else(|| Failure::harness("missing baseline status"))?;
                        let sent = stimulus_at
                            .ok_or_else(|| Failure::harness("missing status command send"))?;
                        status_verified = true;
                        journal
                            .record(ws_id, "status_verified", &json!({
                                "field": "metronomeMute",
                                "initial": status.initial_mute,
                                "expected": status.expected_mute,
                                "baseline_source_monotonic_ns": before.duration_since(origin).as_nanos(),
                                "command_source_monotonic_ns": sent.duration_since(origin).as_nanos(),
                                "status_source_monotonic_ns": at.duration_since(origin).as_nanos()
                            }))
                            .map_err(|e| Failure::harness(e.to_string()))?;
                    }
                }
                if let Some(schedule) = &mut stream_schedule {
                    for kind in schedule.observe_status(&message, at) {
                        journal
                            .record(
                                ws_id,
                                kind,
                                &json!({
                                    "source_monotonic_ns": at.duration_since(origin).as_nanos()
                                }),
                            )
                            .map_err(|e| Failure::harness(e.to_string()))?;
                    }
                }
            }
            Ok(WsEvent::Unexpected { reason, .. }) => {
                return Err(Failure {
                    code: ResultCode::BehaviorMismatch,
                    reason: format!("WebSocket fixture: {reason}"),
                })
            }
            Ok(WsEvent::Failure { reason, .. }) => {
                return Err(Failure::harness(format!("WebSocket fixture: {reason}")))
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Failure::harness("WebSocket event channel closed"))
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        match audio.recv_timeout(Duration::ZERO) {
            Ok(AudioEvent::Capture {
                capture_id,
                raw,
                at,
            }) => {
                let received = Instant::now();
                let bytes = std::fs::read(output.join(&raw.id))
                    .map_err(|e| Failure::harness(format!("read audio capture: {e}")))?;
                if bytes.len() as u64 != raw.byte_count || bytes.len() % 4 != 0 {
                    return Err(Failure::harness("audio capture has an invalid byte count"));
                }
                let nonzero_samples = bytes
                    .chunks_exact(2)
                    .filter(|sample| sample[0] != 0 || sample[1] != 0)
                    .count();
                let event = Event {
                    actor: audio_id.into(),
                    kind: EventKind::AudioCaptureRecorded,
                    correlation_id: Some(capture_id),
                    peer_actor: None,
                };
                journal.record(audio_id, "fixture_event", &json!({"event": event, "raw": raw, "nonzero_samples": nonzero_samples, "source_monotonic_ns": at.duration_since(origin).as_nanos(), "received_monotonic_ns": received.duration_since(origin).as_nanos()}))
                    .map_err(|e| Failure::harness(e.to_string()))?;
                observed.push(event);
                captured = true;
                capture_at = Some(at);
            }
            Ok(AudioEvent::Failure { reason, .. }) => {
                return Err(Failure::harness(format!("audio fixture: {reason}")))
            }
            Ok(AudioEvent::Ready { .. }) => {
                return Err(Failure::harness("duplicate audio readiness"))
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Failure::harness("audio event channel closed"))
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        let decision = scheduler.poll(Instant::now());
        handle_decision(decision, http, journal, &mut released)?;
        if released && observation_end.is_none() {
            observation_end = Some(
                Instant::now()
                    .checked_add(Duration::from_millis(case.deadlines_ms.observation))
                    .ok_or_else(|| Failure::harness("observation deadline overflow"))?,
            );
        }
        if released
            && captured
            && (case.status_probe.is_none() || status_verified)
            && client_readiness.iter().all(|e| observed.contains(e))
            && case.expectations.iter().all(|e| match e {
                Expectation::EventOccurs { event, .. } => observed.contains(event),
            })
            && stream_schedule
                .as_ref()
                .is_none_or(|schedule| schedule.complete(Instant::now()))
        {
            if let Some(stream) = &case.stream_probe {
                let schedule = stream_schedule
                    .as_ref()
                    .ok_or_else(|| Failure::harness("missing stream schedule"))?;
                let first = schedule
                    .first()
                    .ok_or_else(|| Failure::harness("missing first UDP observation"))?;
                let mute = schedule
                    .mute_sent()
                    .ok_or_else(|| Failure::harness("missing mute send"))?;
                let connect =
                    stimulus_at.ok_or_else(|| Failure::harness("missing connect send"))?;
                let playback =
                    capture_at.ok_or_else(|| Failure::harness("missing playback capture time"))?;
                if !client_stream::within_connect_budget(
                    connect,
                    playback,
                    stream.connect_budget_ms,
                ) {
                    return Err(Failure {
                        code: ResultCode::BehaviorMismatch,
                        reason: "usable playback was not captured within the connect budget".into(),
                    });
                }
                let udp = resources
                    .udp
                    .take()
                    .ok_or_else(|| Failure::harness("missing UDP peer"))?;
                let report = match udp.shutdown(Duration::from_millis(case.deadlines_ms.teardown)) {
                    Ok(report) => report,
                    Err(error) => {
                        resources
                            .cleanup_errors
                            .push(format!("UDP cleanup: {error}"));
                        return Err(Failure::harness(format!("finish UDP: {error}")));
                    }
                };
                client_stream::persist(&report, output, journal, origin)
                    .map_err(|e| Failure::harness(format!("UDP evidence incomplete: {e}")))?;
                if let Some(error) = &report.failure {
                    return Err(Failure::harness(format!("UDP peer: {error}")));
                }
                let first_packet = report
                    .records
                    .iter()
                    .find(|r| r.direction == rtjam_regression_peer::udp_stream::Direction::Received)
                    .ok_or_else(|| Failure::harness("missing recorded UDP packet"))?;
                if !client_stream::within_connect_budget(
                    connect,
                    first_packet.at,
                    stream.connect_budget_ms,
                ) {
                    return Err(Failure {
                        code: ResultCode::BehaviorMismatch,
                        reason: "client UDP connect budget exceeded".into(),
                    });
                }
                let summary =
                    client_stream::verify_udp(&report, stream, first, mute).map_err(|reason| {
                        Failure {
                            code: ResultCode::BehaviorMismatch,
                            reason,
                        }
                    })?;
                let recovery_summary = match &stream.recovery {
                    Some(_) => Some(
                        client_stream::verify_recovery(
                            &report,
                            stream,
                            schedule
                                .recovery_sent()
                                .ok_or_else(|| Failure::harness("missing unmute send"))?,
                        )
                        .map_err(|reason| Failure {
                            code: ResultCode::BehaviorMismatch,
                            reason,
                        })?,
                    ),
                    None => None,
                };
                let interruption_summary = match &stream.interruption {
                    Some(_) => Some(
                        client_stream::verify_interruption(
                            &report,
                            stream,
                            schedule
                                .interruption_times()
                                .0
                                .ok_or_else(|| Failure::harness("missing UDP pause"))?,
                            schedule
                                .interruption_times()
                                .1
                                .ok_or_else(|| Failure::harness("missing UDP resume"))?,
                        )
                        .map_err(|reason| Failure {
                            code: ResultCode::BehaviorMismatch,
                            reason,
                        })?,
                    ),
                    None => None,
                };
                let pcm = std::fs::read(output.join("audio-capture.pcm"))
                    .map_err(|e| Failure::harness(format!("read steady PCM: {e}")))?;
                client_stream::verify_pcm(&pcm, &stream.criteria).map_err(|reason| Failure {
                    code: ResultCode::BehaviorMismatch,
                    reason,
                })?;
                let (remote_absent, remote_returned) = schedule.remote_observations();
                journal.record("runner", "stream_verified", &json!({"udp": summary, "recovery": recovery_summary, "interruption": interruption_summary, "remote_absent": remote_absent, "remote_returned": remote_returned, "connect_ms": first_packet.at.duration_since(connect).as_millis(), "playback_ready_ms": playback.duration_since(connect).as_millis(), "status_after_mute": true, "status_after_recovery": schedule.recovery_observed()}))
                    .map_err(|e| Failure::harness(e.to_string()))?;
            }
            return Ok(());
        }
        thread::sleep(Duration::from_millis(1));
    }
}

fn completed_http_responses(observed: &[Event], actor: &str) -> usize {
    observed
        .iter()
        .filter(|event| event.actor == actor && event.kind == EventKind::HttpResponseReleased)
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, UdpSocket};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct TestRecorder {
        events: Vec<String>,
        fail: bool,
    }

    impl Recorder for TestRecorder {
        fn record(&mut self, _: &str, event: &str, _: &serde_json::Value) -> io::Result<()> {
            if self.fail {
                return Err(io::Error::other("injected journal failure"));
            }
            self.events.push(event.into());
            Ok(())
        }
    }

    #[test]
    fn early_failures_stop_udp_and_preserve_evidence_or_report_write_failure() {
        for (fail_recording, fail_evidence) in [(false, false), (true, false), (false, true)] {
            let root = std::env::temp_dir().join(format!(
                "client-cleanup-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&root).unwrap();
            let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let peer = UdpStreamPeer::start(
                0,
                UdpConfig {
                    expected_sender: sender.local_addr().unwrap(),
                    reply: None,
                    max_records: 16,
                    deadline: Duration::from_secs(5),
                },
            )
            .unwrap();
            let address = peer.address();
            let packet = [0u8; 28];
            sender.send_to(&packet, address).unwrap();
            let end = Instant::now() + Duration::from_secs(1);
            while peer.received_count() == 0 && !peer.is_finished() && Instant::now() < end {
                thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(peer.received_count(), 1);
            let mut command = std::process::Command::new("/bin/sh");
            command.args(["-c", "printf client-output; exit 17"]);
            let client = ClientProcess::start(command).unwrap();
            let end = Instant::now() + Duration::from_secs(2);
            while !client.has_exited().unwrap() && Instant::now() < end {
                thread::sleep(Duration::from_millis(1));
            }
            assert!(client.has_exited().unwrap());
            if fail_evidence {
                std::fs::write(root.join("client-stdout.bin"), b"existing").unwrap();
            }
            let mut recorder = TestRecorder {
                events: Vec::new(),
                fail: fail_recording,
            };
            let (outcome, cleanup) = cleanup_resources(
                Resources {
                    udp: Some(peer),
                    client: Some(client),
                    ..Resources::default()
                },
                Outcome {
                    code: ResultCode::CaseTimeout,
                    reason: "missing status".into(),
                },
                &root,
                &mut recorder,
                Instant::now() - Duration::from_secs(1),
                Duration::from_secs(2),
            )
            .unwrap();
            assert_eq!(outcome.code, ResultCode::CaseTimeout);
            assert!(matches!(cleanup, Cleanup::Verified));
            assert!(UdpSocket::bind(address).is_ok());
            assert!(root.join("udp-datagrams.bin").exists());
            if fail_recording || fail_evidence {
                assert!(outcome.reason.contains("evidence incomplete"));
            }
            if !fail_recording {
                assert!(root.join("udp-index.json").exists());
                assert!(recorder
                    .events
                    .iter()
                    .any(|event| event == "datagram_index"));
            }
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn http_completion_counts_held_and_unheld_responses() {
        let response = |actor: &str, id: &str, kind| Event {
            actor: actor.into(),
            kind,
            correlation_id: Some(id.into()),
            peer_actor: None,
        };
        let events = [
            response("api", "registration", EventKind::HttpResponseHeld),
            response("api", "registration", EventKind::HttpResponseReleased),
            response("api", "ping", EventKind::HttpResponseReleased),
            response("other", "ping", EventKind::HttpResponseReleased),
        ];
        assert_eq!(completed_http_responses(&events, "api"), 2);
    }

    #[test]
    fn audio_trace_evidence_rejects_loss_and_reordered_times() {
        let root = std::env::temp_dir().join(format!(
            "client-trace-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        let path = root.join(TRACE_FILE);
        let mut trace = json!({
            "events": [{"elapsed_ns": 10, "call_started_ns": 9}, {"elapsed_ns": 20, "call_started_ns": null}],
            "overwritten": 0, "clock_no_progress": 4, "feeder_no_progress": 6,
            "clock_successful": 9, "clock_coalesced": 7
        });
        let mut recorder = TestRecorder {
            events: Vec::new(),
            fail: false,
        };
        std::fs::write(&path, serde_json::to_vec(&trace).unwrap()).unwrap();
        assert!(record_audio_trace(&root, &mut recorder).is_ok());
        assert!(recorder.events.iter().any(|event| event == "audio_trace"));
        trace["overwritten"] = json!(1);
        std::fs::write(&path, serde_json::to_vec(&trace).unwrap()).unwrap();
        assert!(record_audio_trace(&root, &mut recorder)
            .unwrap_err()
            .to_string()
            .contains("overwritten"));
        trace["overwritten"] = json!(0);
        trace["events"][1]["elapsed_ns"] = json!(5);
        std::fs::write(&path, serde_json::to_vec(&trace).unwrap()).unwrap();
        assert!(record_audio_trace(&root, &mut recorder)
            .unwrap_err()
            .to_string()
            .contains("out of order"));
        trace["events"][1]["elapsed_ns"] = json!(20);
        trace["events"][1]["call_started_ns"] = json!("invalid");
        std::fs::write(&path, serde_json::to_vec(&trace).unwrap()).unwrap();
        assert!(record_audio_trace(&root, &mut recorder)
            .unwrap_err()
            .to_string()
            .contains("invalid call timestamp"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn metronome_status_case_rejects_wrong_command_and_status() {
        let input = include_bytes!("../examples/client-metronome-status.json");
        let case = Case::from_json(input).unwrap();
        assert!(case.client_probe_blockers().is_empty());
        let probe = case.status_probe.as_ref().unwrap();
        let mut status = json!({
            "speaker": "UnitChatRobot",
            "levelEvent": {"metronomeMute": true}
        });
        assert!(probe.matches(&status, probe.initial_mute));
        assert!(!probe.matches(&status, probe.expected_mute));
        status["levelEvent"]["metronomeMute"] = json!(false);
        assert!(probe.matches(&status, probe.expected_mute));
        let sent = Instant::now();
        assert!(!probe.matches_after_command(&status, None, sent));
        assert!(!probe.matches_after_command(&status, Some(sent), sent - Duration::from_millis(1)));
        assert!(probe.matches_after_command(&status, Some(sent), sent));
        status["speaker"] = json!("other");
        assert!(!probe.matches(&status, probe.expected_mute));

        let mut value: Value = serde_json::from_slice(input).unwrap();
        value["fixtures"][1]["messages"][2]["payload"] =
            json!(r#"{"context":"user","message":"{\"param\":41,\"iValue1\":0}"}"#);
        assert!(Case::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
        value = serde_json::from_slice(input).unwrap();
        value["status_probe"]["expected_mute"] = json!(true);
        assert!(Case::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[test]
    fn peer_failure_survives_journal_failure() {
        let mut recorder = TestRecorder {
            events: Vec::new(),
            fail: true,
        };
        let mut outcome = Outcome {
            code: ResultCode::Passed,
            reason: "matched".into(),
        };
        let mut errors = Vec::new();
        let result = record_peer_exit(
            "http",
            Ok(PeerExit::Failed(io::Error::other("peer failed"))),
            &mut recorder,
            &mut outcome,
            &mut errors,
        );
        assert!(result.is_err());
        assert_eq!(outcome.code, ResultCode::HarnessError);
        assert!(outcome.reason.contains("peer failed"));
        assert!(errors.is_empty());
    }

    #[test]
    fn failed_udp_peer_is_joined_and_its_report_is_saved() {
        let root = std::env::temp_dir().join(format!(
            "udp-peer-failure-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        let expected = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let other = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let peer = UdpStreamPeer::start(
            0,
            UdpConfig {
                expected_sender: expected.local_addr().unwrap(),
                reply: None,
                max_records: 16,
                deadline: Duration::from_secs(5),
            },
        )
        .unwrap();
        let address = peer.address();
        other.send_to(&[0u8; 28], address).unwrap();
        let end = Instant::now() + Duration::from_secs(1);
        while !peer.is_finished() && Instant::now() < end {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(peer.is_finished());
        let mut recorder = TestRecorder {
            events: Vec::new(),
            fail: false,
        };
        let (outcome, cleanup) = cleanup_resources(
            Resources {
                udp: Some(peer),
                ..Resources::default()
            },
            Outcome {
                code: ResultCode::Passed,
                reason: "matched".into(),
            },
            &root,
            &mut recorder,
            Instant::now() - Duration::from_secs(1),
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(outcome.code, ResultCode::HarnessError);
        assert!(outcome.reason.contains("unexpected UDP sender"));
        assert!(matches!(cleanup, Cleanup::Verified));
        assert!(root.join("udp-index.json").exists());
        assert!(UdpSocket::bind(address).is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }
}

fn handle_decision(
    decision: Option<Decision>,
    http: &HttpFixture,
    journal: &mut dyn Recorder,
    released: &mut bool,
) -> Result<(), Failure> {
    match decision {
        Some(Decision::Release { held_for }) => {
            journal
                .record(
                    "runner",
                    "release_issued",
                    &json!({"held_for_ns": held_for.as_nanos()}),
                )
                .map_err(|e| Failure::harness(e.to_string()))?;
            http.release()
                .map_err(|e| Failure::harness(format!("release HTTP response: {e}")))?;
        }
        Some(Decision::Released { held_for }) => {
            *released = true;
            journal
                .record(
                    "runner",
                    "release_confirmed",
                    &json!({"held_for_ns": held_for.as_nanos()}),
                )
                .map_err(|e| Failure::harness(e.to_string()))?;
        }
        Some(Decision::Failed { code, reason }) => return Err(Failure { code, reason }),
        None => {}
    }
    Ok(())
}
