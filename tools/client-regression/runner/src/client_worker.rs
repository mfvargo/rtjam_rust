//! Experimental single-client hold cases, run only inside the supervised container.
use crate::audio_fixture::{AudioEvent, AudioFixture, ProbeOptions, StudyOptions};
use crate::client_actor::{ClientLaunch, ClientProcess};
use crate::client_stream;
use crate::evidence::write_blob;
use crate::fixture_selftest::Recorder;
use crate::http_fixture::{FixtureEvent as HttpEvent, HttpFixture};
use crate::journal::{Cleanup, Outcome};
use crate::schedule::{Decision, Scheduler};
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
use std::collections::{HashMap, HashSet};
use std::io;
use std::net::SocketAddr;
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
    cleanup_errors: Vec<String>,
}

trait PcmControl {
    fn free_subdevices(&self, subdevice: u32, direction: Direction) -> Result<(u32, u32), Failure>;
}

trait ClientEnvironment {
    type Control: PcmControl;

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
        match audio.shutdown_checked(remaining()) {
            Ok(Ok(())) => {}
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
            }
            Err(error) => cleanup_errors.push(format!("audio cleanup: {error}")),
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
    let mut stream_first = None;
    let mut mute_issued = false;
    let mut mute_sent: Option<Instant> = None;
    let mut status_after_mute = false;
    let mut recovery_issued = false;
    let mut recovery_sent: Option<Instant> = None;
    let mut status_after_recovery = false;
    let mut status_before: Option<Instant> = None;
    let mut status_issued = false;
    let mut status_verified = false;
    let mut replies_paused: Option<Instant> = None;
    let mut replies_resumed: Option<Instant> = None;
    let mut remote_absent = false;
    let mut remote_returned = false;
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
        if let Some(stream) = &case.stream_probe {
            let udp = resources
                .udp
                .as_ref()
                .ok_or_else(|| Failure::harness("UDP stream peer missing"))?;
            if udp.is_finished() {
                return Err(Failure::harness(
                    "UDP stream peer exited before observation completed",
                ));
            }
            if stream_first.is_none() && udp.received_count() > 0 {
                let first = Instant::now();
                stream_first = Some(first);
                journal
                    .record(
                        "udp",
                        "first_packet_observed",
                        &json!({"worker_monotonic_ns": first.duration_since(origin).as_nanos()}),
                    )
                    .map_err(|e| Failure::harness(e.to_string()))?;
            }
            if stream_first.is_none()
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
            if let Some(first) = stream_first {
                if capture_started
                    && !recording_started
                    && Instant::now().duration_since(first)
                        >= Duration::from_millis(stream.warmup_ms)
                {
                    audio
                        .begin_recording()
                        .map_err(|e| Failure::harness(e.to_string()))?;
                    recording_started = true;
                    journal
                        .record(
                            audio_id,
                            "steady_capture_issued",
                            &json!({"after_first_ms": first.elapsed().as_millis()}),
                        )
                        .map_err(|e| Failure::harness(e.to_string()))?;
                }
                if !mute_issued
                    && Instant::now().duration_since(first)
                        >= Duration::from_millis(stream.baseline_ms)
                {
                    ws.send(&stream.mute_message)
                        .map_err(|e| Failure::harness(format!("send mute command: {e}")))?;
                    mute_issued = true;
                    journal
                        .record(ws_id, "mute_issued", &json!({"id": stream.mute_message}))
                        .map_err(|e| Failure::harness(e.to_string()))?;
                }
                if let Some(recovery) = &stream.recovery {
                    if !recovery_issued
                        && status_after_mute
                        && mute_sent.is_some_and(|sent| {
                            sent.elapsed()
                                >= Duration::from_millis(stream.settle_ms + stream.muted_ms)
                        })
                    {
                        ws.send(&recovery.message)
                            .map_err(|e| Failure::harness(format!("send unmute command: {e}")))?;
                        recovery_issued = true;
                        journal
                            .record(ws_id, "recovery_issued", &json!({"id": recovery.message}))
                            .map_err(|e| Failure::harness(e.to_string()))?;
                    }
                }
                if let Some(interruption) = &stream.interruption {
                    if replies_paused.is_none()
                        && status_after_mute
                        && mute_sent.is_some_and(|sent| {
                            sent.elapsed()
                                >= Duration::from_millis(stream.settle_ms + stream.muted_ms)
                        })
                    {
                        let at = udp
                            .set_replies(false, Duration::from_secs(1))
                            .map_err(|e| Failure::harness(format!("pause UDP replies: {e}")))?;
                        replies_paused = Some(at);
                        journal
                            .record(
                                "udp",
                                "replies_paused",
                                &json!({
                                    "source_monotonic_ns": at.duration_since(origin).as_nanos()
                                }),
                            )
                            .map_err(|e| Failure::harness(e.to_string()))?;
                    }
                    if let Some(paused) = replies_paused.filter(|_| replies_resumed.is_none()) {
                        if paused.elapsed() > Duration::from_millis(interruption.max_pause_ms) {
                            return Err(Failure {
                                code: ResultCode::BehaviorMismatch,
                                reason: "remote player did not disappear within the UDP pause"
                                    .into(),
                            });
                        }
                        if remote_absent
                            && paused.elapsed() >= Duration::from_millis(interruption.min_pause_ms)
                        {
                            let at =
                                udp.set_replies(true, Duration::from_secs(1)).map_err(|e| {
                                    Failure::harness(format!("resume UDP replies: {e}"))
                                })?;
                            replies_resumed = Some(at);
                            journal
                                .record(
                                    "udp",
                                    "replies_resumed",
                                    &json!({
                                        "source_monotonic_ns": at.duration_since(origin).as_nanos()
                                    }),
                                )
                                .map_err(|e| Failure::harness(e.to_string()))?;
                        }
                    }
                }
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
                    let raw = if let Some(bytes) = o.raw {
                        raw_sequence += 1;
                        Some(
                            write_blob(output, &format!("http-{raw_sequence:04}.bin"), &bytes)
                                .map_err(|e| Failure::harness(e.to_string()))?,
                        )
                    } else {
                        None
                    };
                    journal.record(http_id, "fixture_event", &json!({"event": o.event, "raw": raw, "source_monotonic_ns": o.at.duration_since(origin).as_nanos()}))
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
                journal.record(ws_id, "fixture_event", &json!({"event": event, "source_monotonic_ns": at.duration_since(origin).as_nanos()}))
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
                if case.stream_probe.as_ref().is_some_and(|stream| {
                    event.kind == EventKind::WebsocketMessageSent
                        && event.correlation_id.as_deref() == Some(stream.mute_message.as_str())
                }) {
                    if !mute_issued || stream_first.is_none_or(|first| at < first) {
                        return Err(Failure::harness("mute sent before streaming"));
                    }
                    mute_sent = Some(at);
                }
                if case
                    .stream_probe
                    .as_ref()
                    .and_then(|stream| stream.recovery.as_ref())
                    .is_some_and(|recovery| {
                        event.kind == EventKind::WebsocketMessageSent
                            && event.correlation_id.as_deref() == Some(recovery.message.as_str())
                    })
                {
                    if !recovery_issued || mute_sent.is_none_or(|mute| at < mute) {
                        return Err(Failure::harness("unmute sent before mute"));
                    }
                    recovery_sent = Some(at);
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
                raw_sequence += 1;
                let blob = write_blob(output, &format!("websocket-{raw_sequence:04}.bin"), &raw)
                    .map_err(|e| Failure::harness(e.to_string()))?;
                journal.record(ws_id, "websocket_wire", &json!({"incoming": incoming, "raw": blob, "source_monotonic_ns": at.duration_since(origin).as_nanos()}))
                    .map_err(|e| Failure::harness(e.to_string()))?;
            }
            Ok(WsEvent::Telemetry { text, at }) => {
                let envelope: serde_json::Value = serde_json::from_str(&text)
                    .map_err(|e| Failure::harness(format!("parse telemetry envelope: {e}")))?;
                let message: serde_json::Value = serde_json::from_str(
                    envelope["message"]
                        .as_str()
                        .ok_or_else(|| Failure::harness("telemetry message missing"))?,
                )
                .map_err(|e| Failure::harness(format!("parse telemetry message: {e}")))?;
                journal.record(ws_id, "telemetry", &json!({"message": message, "source_monotonic_ns": at.duration_since(origin).as_nanos()}))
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
                if let Some(stream) = &case.stream_probe {
                    if !status_after_mute
                        && mute_sent.is_some_and(|sent| at >= sent)
                        && client_stream::is_post_mute_status(
                            &message,
                            stream.remote_id,
                            stream.mute_channel,
                        )
                    {
                        status_after_mute = true;
                        journal
                            .record(
                                ws_id,
                                "mute_status",
                                &json!({
                                    "source_monotonic_ns": at.duration_since(origin).as_nanos()
                                }),
                            )
                            .map_err(|e| Failure::harness(e.to_string()))?;
                    }
                    if !status_after_recovery
                        && recovery_sent.is_some_and(|sent| at >= sent)
                        && client_stream::is_recovered_status(&message, stream.remote_id)
                    {
                        status_after_recovery = true;
                        journal
                            .record(
                                ws_id,
                                "recovery_status",
                                &json!({
                                    "source_monotonic_ns": at.duration_since(origin).as_nanos()
                                }),
                            )
                            .map_err(|e| Failure::harness(e.to_string()))?;
                    }
                    if !remote_absent
                        && replies_paused.is_some_and(|paused| at >= paused)
                        && replies_resumed.is_none()
                        && client_stream::is_remote_absent_status(
                            &message,
                            stream.remote_id,
                            stream.mute_channel,
                        )
                    {
                        remote_absent = true;
                        journal
                            .record(
                                ws_id,
                                "remote_absent",
                                &json!({
                                    "source_monotonic_ns": at.duration_since(origin).as_nanos()
                                }),
                            )
                            .map_err(|e| Failure::harness(e.to_string()))?;
                    }
                    if !remote_returned
                        && replies_resumed.is_some_and(|resumed| at >= resumed)
                        && client_stream::is_post_mute_status(
                            &message,
                            stream.remote_id,
                            stream.mute_channel,
                        )
                    {
                        remote_returned = true;
                        journal
                            .record(
                                ws_id,
                                "remote_returned",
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
                journal.record(audio_id, "fixture_event", &json!({"event": event, "raw": raw, "nonzero_samples": nonzero_samples, "source_monotonic_ns": at.duration_since(origin).as_nanos()}))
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
            && case.stream_probe.as_ref().is_none_or(|stream| {
                status_after_mute
                    && mute_sent.is_some_and(|sent| {
                        Instant::now().duration_since(sent)
                            >= Duration::from_millis(stream.settle_ms + stream.muted_ms)
                    })
                    && stream.recovery.as_ref().is_none_or(|recovery| {
                        status_after_recovery
                            && recovery_sent.is_some_and(|sent| {
                                sent.elapsed()
                                    >= Duration::from_millis(
                                        recovery.settle_ms + recovery.active_ms,
                                    )
                            })
                    })
                    && stream.interruption.as_ref().is_none_or(|interruption| {
                        remote_absent
                            && remote_returned
                            && replies_resumed.is_some_and(|resumed| {
                                resumed.elapsed() >= Duration::from_millis(interruption.resumed_ms)
                            })
                    })
            })
        {
            if let Some(stream) = &case.stream_probe {
                let first = stream_first
                    .ok_or_else(|| Failure::harness("missing first UDP observation"))?;
                let mute = mute_sent.ok_or_else(|| Failure::harness("missing mute send"))?;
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
                            recovery_sent.ok_or_else(|| Failure::harness("missing unmute send"))?,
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
                            replies_paused.ok_or_else(|| Failure::harness("missing UDP pause"))?,
                            replies_resumed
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
                journal.record("runner", "stream_verified", &json!({"udp": summary, "recovery": recovery_summary, "interruption": interruption_summary, "remote_absent": remote_absent, "remote_returned": remote_returned, "connect_ms": first_packet.at.duration_since(connect).as_millis(), "playback_ready_ms": playback.duration_since(connect).as_millis(), "status_after_mute": true, "status_after_recovery": status_after_recovery}))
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
