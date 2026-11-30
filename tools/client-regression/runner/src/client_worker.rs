//! Experimental single-client hold cases, run only inside the supervised container.
use crate::audio_fixture::{AudioEvent, AudioFixture, ProbeOptions, StudyOptions};
use crate::client_actor::ClientProcess;
use crate::client_stream;
use crate::evidence::write_blob;
use crate::fixture_selftest::Recorder;
use crate::http_fixture::{FixtureEvent as HttpEvent, HttpFixture};
use crate::journal::{Cleanup, Outcome};
use crate::schedule::{Decision, Scheduler};
use crate::websocket_fixture::{FixtureEvent as WsEvent, WebsocketFixture};
use crate::{Action, Case, Event, EventKind, Expectation, Fixture, Release, ResultCode};
use alsa::{ctl::Ctl, Direction};
use rtjam_regression_peer::udp_stream::{Config as UdpConfig, Report as UdpReport, UdpStreamPeer};
use rtjam_regression_peer::PeerExit;
use serde_json::json;
use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::{Duration, Instant};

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
}

pub(crate) fn execute(
    case: &Case,
    output: &Path,
    journal: &mut dyn Recorder,
    origin: Instant,
) -> io::Result<(Outcome, Cleanup)> {
    let mut resources = Resources::default();
    let result = exercise(case, output, journal, origin, &mut resources);
    let mut outcome = match result {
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
    let end = Instant::now()
        .checked_add(Duration::from_millis(case.deadlines_ms.teardown))
        .ok_or_else(|| io::Error::other("teardown deadline overflow"))?;
    let mut cleanup_errors = Vec::new();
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
                        if let Some(udp) = resources.udp.take() {
                            match finish_udp(udp, output, journal, origin, remaining()) {
                                Ok(report) => {
                                    if let Some(error) = report.failure {
                                        if outcome.code == ResultCode::Passed {
                                            outcome = Outcome {
                                                code: ResultCode::HarnessError,
                                                reason: format!("UDP stream peer: {error}"),
                                            };
                                        }
                                    }
                                }
                                Err(error) => {
                                    cleanup_errors.push(format!("UDP cleanup/evidence: {error}"))
                                }
                            }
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
    if let Some(error) = recording_error {
        return Err(error);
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

fn finish_udp(
    udp: UdpStreamPeer,
    output: &Path,
    journal: &mut dyn Recorder,
    origin: Instant,
    timeout: Duration,
) -> io::Result<UdpReport> {
    let report = udp.shutdown(timeout)?;
    client_stream::persist(&report, output, journal, origin)?;
    Ok(report)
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
            journal.record(actor, "peer_failed", &json!({"reason": error.to_string()}))?;
            if outcome.code == ResultCode::Passed {
                *outcome = Outcome {
                    code: ResultCode::HarnessError,
                    reason: format!("{actor} peer: {error}"),
                };
            }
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
        AudioFixture::start_probe(
            case,
            audio_id,
            output,
            Duration::from_millis(total_ms),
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
        .map_err(|e| Failure::harness(format!("start audio: {e}")))?,
    );
    if let Some(stream) = &case.stream_probe {
        let udp = UdpStreamPeer::start(
            stream.udp_port,
            UdpConfig {
                expected_sender: "127.0.0.1:9991"
                    .parse()
                    .map_err(|e| Failure::harness(format!("UDP client address: {e}")))?,
                reply: Some(stream.reply()),
                max_records: 32_768,
                deadline: Duration::from_millis(total_ms),
            },
        )
        .map_err(|e| Failure::harness(format!("start UDP stream peer: {e}")))?;
        journal
            .record(
                "udp",
                "ready",
                &json!({"address": udp.address().to_string()}),
            )
            .map_err(|e| Failure::harness(e.to_string()))?;
        resources.udp = Some(udp);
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
    let ctl = Ctl::new("hw:Loopback", true)
        .map_err(|e| Failure::harness(format!("open ALSA control: {e}")))?;
    let initial_capture = free_subdevices(&ctl, 0, Direction::Capture)?;
    let initial_playback = free_subdevices(&ctl, 1, Direction::Playback)?;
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
    let client = launch
        .start(Path::new("/tmp/artifact.bin"), &directory)
        .map_err(|e| Failure::harness(format!("start client: {e}")))?;
    journal
        .record(
            client_id,
            "client_started",
            &json!({"pid": client.id(), "artifact": "/tmp/artifact.bin"}),
        )
        .map_err(|e| Failure::harness(e.to_string()))?;
    resources.client = Some(client);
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
    let mut mute_sent = None;
    let mut status_after_mute = false;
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
        let capture_free = free_subdevices(&ctl, 0, Direction::Capture)?;
        let playback_free = free_subdevices(&ctl, 1, Direction::Playback)?;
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
                            if let Some(id) = stimulus_id {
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
                if let Some(stream) = &case.stream_probe {
                    if mute_sent.is_some_and(|sent| at >= sent)
                        && client_stream::is_post_mute_status(&message, stream.remote_id)
                    {
                        status_after_mute = true;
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
                let report = finish_udp(
                    udp,
                    output,
                    journal,
                    origin,
                    Duration::from_millis(case.deadlines_ms.teardown),
                )
                .map_err(|e| Failure::harness(format!("finish UDP: {e}")))?;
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
                let pcm = std::fs::read(output.join("audio-capture.pcm"))
                    .map_err(|e| Failure::harness(format!("read steady PCM: {e}")))?;
                client_stream::verify_pcm(&pcm).map_err(|reason| Failure {
                    code: ResultCode::BehaviorMismatch,
                    reason,
                })?;
                journal.record("runner", "stream_verified", &json!({"udp": summary, "connect_ms": first_packet.at.duration_since(connect).as_millis(), "playback_ready_ms": playback.duration_since(connect).as_millis(), "status_after_mute": true}))
                    .map_err(|e| Failure::harness(e.to_string()))?;
            }
            return Ok(());
        }
        thread::sleep(Duration::from_millis(1));
    }
}

fn free_subdevices(ctl: &Ctl, subdevice: u32, direction: Direction) -> Result<(u32, u32), Failure> {
    let info = ctl
        .pcm_info(1, subdevice, direction)
        .map_err(|e| Failure::harness(format!("PCM control: {e}")))?;
    Ok((info.get_subdevices_count(), info.get_subdevices_avail()))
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
