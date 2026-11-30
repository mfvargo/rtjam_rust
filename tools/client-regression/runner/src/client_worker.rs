//! Experimental single-client hold cases, run only inside the supervised container.
use crate::audio_fixture::{AudioEvent, AudioFixture, ProbeOptions, StudyOptions};
use crate::client_actor::ClientProcess;
use crate::evidence::write_blob;
use crate::fixture_selftest::Recorder;
use crate::http_fixture::{FixtureEvent as HttpEvent, HttpFixture};
use crate::journal::{Cleanup, Outcome};
use crate::schedule::{Decision, Scheduler};
use crate::websocket_fixture::{FixtureEvent as WsEvent, WebsocketFixture};
use crate::{Action, Case, Event, EventKind, Expectation, Fixture, Release, ResultCode};
use alsa::{ctl::Ctl, Direction};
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
            reason:
                "experimental real-client observations matched; audio usability is not asserted"
                    .into(),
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
    let mut captured = false;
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
            audio
                .activate_capture()
                .map_err(|e| Failure::harness(e.to_string()))?;
            capture_started = true;
            journal
                .record(
                    audio_id,
                    "capture_activated",
                    &json!({"playback_free": playback_free.1, "playback_total": playback_free.0}),
                )
                .map_err(|e| Failure::harness(e.to_string()))?;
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
        {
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
