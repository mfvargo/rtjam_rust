use crate::evidence::{verify_blob, write_blob, RawEvidence};
use crate::http_fixture::{FixtureEvent, HttpFixture};
use crate::journal::{Cleanup, Journal, Outcome, TerminalResult};
use crate::schedule::{Decision, Scheduler};
use crate::{Action, Case, Event, EventKind, Expectation, Fixture, Release, ResultCode};
use rtjam_regression_peer::PeerExit;
use serde_json::json;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::RecvTimeoutError;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

struct Failure {
    code: ResultCode,
    reason: String,
}

pub(crate) trait Recorder {
    fn record(
        &mut self,
        actor: &str,
        event_type: &str,
        details: &serde_json::Value,
    ) -> io::Result<()>;
}

impl Recorder for Journal {
    fn record(
        &mut self,
        actor: &str,
        event_type: &str,
        details: &serde_json::Value,
    ) -> io::Result<()> {
        Journal::record(self, actor, event_type, details)
    }
}

enum Client {
    Thread(JoinHandle<io::Result<Vec<Vec<u8>>>>),
    Process(Child),
}

impl Failure {
    fn harness(reason: impl Into<String>) -> Self {
        Self {
            code: ResultCode::HarnessError,
            reason: reason.into(),
        }
    }

    fn outcome(self) -> Outcome {
        Outcome {
            code: self.code,
            reason: self.reason,
        }
    }
}

/// Exercise the local fixture with a synthetic client, not the product.
pub fn run(case: &Case, output: &Path) -> io::Result<TerminalResult> {
    let blockers = case.execution_blockers();
    if !blockers.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("blocked: {}", blockers.join("; ")),
        ));
    }
    let source_clock_start = Instant::now();
    fs::DirBuilder::new().mode(0o700).create(output)?;
    let mut journal = Journal::create(
        &output.join("journal.jsonl"),
        "fixture-selftest",
        &case.case_id,
        &case.attempt_id,
    )?;
    let (primary, cleanup) = execute(case, output, &mut journal, source_clock_start, false)?;
    journal.finish(primary, cleanup)
}

pub(crate) fn execute(
    case: &Case,
    output: &Path,
    journal: &mut dyn Recorder,
    source_clock_start: Instant,
    use_process: bool,
) -> io::Result<(Outcome, Cleanup)> {
    let Action::HoldHttpResponse { actor, .. } = &case.schedule.arm;
    let fixture = match HttpFixture::from_case(case) {
        Ok(fixture) => fixture,
        Err(error) => {
            return Ok((
                Failure::harness(format!("start HTTP fixture: {error}")).outcome(),
                Cleanup::NotAllocated,
            ))
        }
    };
    let mut client = None;
    let mut responses = Vec::new();
    let mut evidence = Vec::new();
    let active = exercise(
        case,
        &fixture,
        journal,
        output,
        &mut client,
        &mut responses,
        &mut evidence,
        source_clock_start,
        use_process,
    );
    let mut primary = match active {
        Ok(()) => Outcome {
            code: ResultCode::Passed,
            reason: "fixture-only observations matched; no product client was run".to_owned(),
        },
        Err(failure) => failure.outcome(),
    };
    let timeout = Duration::from_millis(case.deadlines_ms.teardown);
    let started = Instant::now();
    let mut cleanup_failure = None;
    let mut journal_failure = None;
    match fixture.shutdown(timeout) {
        Ok(PeerExit::Completed) => {}
        Ok(PeerExit::Failed(error)) => {
            if let Err(failure) =
                journal.record(actor, "fixture_exit", &json!({"error": error.to_string()}))
            {
                journal_failure = Some(failure);
            }
            if primary.code == ResultCode::Passed {
                primary = Failure::harness(format!("HTTP fixture failed: {error}")).outcome();
            }
        }
        Ok(PeerExit::Panicked) => {
            if let Err(failure) =
                journal.record(actor, "fixture_exit", &json!({"error": "worker panicked"}))
            {
                journal_failure = Some(failure);
            }
            if primary.code == ResultCode::Passed {
                primary = Failure::harness("HTTP fixture worker panicked").outcome();
            }
        }
        Err(error) => cleanup_failure = Some(format!("HTTP fixture cleanup: {error}")),
    }
    if let Some(client) = client {
        let remaining = timeout.saturating_sub(started.elapsed());
        let is_process = matches!(&client, Client::Process(_));
        let joined = join_client(client, remaining, output);
        if is_process {
            let status = match &joined {
                Ok(Ok(_)) => json!({"status": "succeeded"}),
                Ok(Err(error)) | Err(error) => {
                    json!({"status": "failed", "error": error.to_string()})
                }
            };
            if let Err(failure) = journal.record("driver", "synthetic_process_exit", &status) {
                if journal_failure.is_none() {
                    journal_failure = Some(failure);
                }
            }
        }
        match joined {
            Ok(Ok(actual)) if primary.code == ResultCode::Passed => {
                if responses != actual {
                    primary =
                        Failure::harness("synthetic client response differs from peer capture")
                            .outcome();
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                if let Err(failure) = journal.record(
                    "driver",
                    "client_exit",
                    &json!({"error": error.to_string()}),
                ) {
                    if journal_failure.is_none() {
                        journal_failure = Some(failure);
                    }
                }
                if primary.code == ResultCode::Passed {
                    primary = Failure::harness(format!("synthetic client: {error}")).outcome();
                }
            }
            Err(error) => {
                let message = format!("synthetic client cleanup: {error}");
                cleanup_failure = Some(match cleanup_failure {
                    Some(previous) => format!("{previous}; {message}"),
                    None => message,
                });
            }
        }
    }
    if let Some(error) = journal_failure {
        if primary.code == ResultCode::Passed {
            primary.code = ResultCode::HarnessError;
        }
        primary
            .reason
            .push_str(&format!("; evidence incomplete: {error}"));
    }
    for blob in &evidence {
        if let Err(error) = verify_blob(output, blob) {
            journal.record(
                "runner",
                "evidence_failure",
                &json!({"raw": blob, "error": error.to_string(), "prior_outcome": primary}),
            )?;
            primary = Failure::harness(format!("evidence verification failed: {error}")).outcome();
        }
    }
    Ok((
        primary,
        match cleanup_failure {
            Some(reason) => Cleanup::Failed { reason },
            None => Cleanup::Verified,
        },
    ))
}

fn exercise(
    case: &Case,
    fixture: &HttpFixture,
    journal: &mut dyn Recorder,
    output: &Path,
    client: &mut Option<Client>,
    responses: &mut Vec<Vec<u8>>,
    evidence: &mut Vec<RawEvidence>,
    source_clock_start: Instant,
    use_process: bool,
) -> Result<(), Failure> {
    let startup = Duration::from_millis(case.deadlines_ms.startup);
    let ready = fixture
        .recv_timeout(startup)
        .map_err(|error| Failure::harness(format!("fixture readiness: {error}")))?;
    let FixtureEvent::Observation(ready) = ready else {
        return Err(Failure::harness("HTTP fixture failed before readiness"));
    };
    if ready.event.kind != EventKind::HttpReady {
        return Err(Failure::harness("unexpected HTTP fixture readiness event"));
    }
    journal
        .record(
            &ready.event.actor,
            "http_ready",
            &json!({
                "address": fixture.address().to_string(),
                "source_monotonic_ns": ready.at.duration_since(source_clock_start).as_nanos()
            }),
        )
        .map_err(|error| Failure::harness(format!("journal readiness: {error}")))?;
    let mut observed = vec![ready.event];
    for fixture in &case.fixtures {
        if let Fixture::TestDriver { id, .. } = fixture {
            let event = Event {
                actor: id.clone(),
                kind: EventKind::TestDriverReady,
                correlation_id: None,
                peer_actor: None,
            };
            journal
                .record(id, "test_driver_ready", &json!({}))
                .map_err(|error| Failure::harness(format!("journal driver readiness: {error}")))?;
            observed.push(event);
        }
    }
    if case.readiness.iter().any(|event| !observed.contains(event)) {
        return Err(Failure::harness(
            "declared fixture readiness was not observed",
        ));
    }
    let mut scheduler = Scheduler::from_case(case, Instant::now()).map_err(Failure::harness)?;
    let Action::HoldHttpResponse { actor, .. } = &case.schedule.arm;
    let Fixture::Http {
        request,
        subsequent,
        ..
    } = case
        .fixture(actor)
        .map_err(|error| Failure::harness(error.to_string()))?
    else {
        return Err(Failure::harness("HTTP hold fixture is unavailable"));
    };
    let requests: Vec<Vec<u8>> = std::iter::once(request)
        .chain(subsequent.iter().map(|exchange| &exchange.request))
        .map(|request| {
            format!(
                "{} {} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{}",
                request.method,
                request.path,
                request.body.len(),
                request.body
            )
            .into_bytes()
        })
        .collect();
    let request_count = requests.len();
    let address = fixture.address();
    let client_timeout_ms = case
        .deadlines_ms
        .scenario
        .checked_add(case.deadlines_ms.observation)
        .ok_or_else(|| Failure::harness("synthetic client deadline overflow"))?;
    let client_timeout = Duration::from_millis(client_timeout_ms);
    let mut held_source_at = None;
    *client = Some(if use_process {
        let input = output.join("synthetic-request-input");
        fs::write(
            &input,
            serde_json::to_vec(&requests).map_err(|error| Failure::harness(error.to_string()))?,
        )
        .map_err(|error| Failure::harness(format!("write synthetic request: {error}")))?;
        let executable = std::env::current_exe()
            .map_err(|error| Failure::harness(format!("locate synthetic process: {error}")))?;
        Client::Process(
            Command::new(executable)
                .arg("internal-synthetic-client")
                .arg(address.to_string())
                .arg(client_timeout_ms.to_string())
                .arg(&input)
                .arg(output.join("synthetic-response"))
                .stdin(Stdio::null())
                .spawn()
                .map_err(|error| Failure::harness(format!("start synthetic process: {error}")))?,
        )
    } else {
        Client::Thread(
            thread::Builder::new()
                .name("rtjam-synthetic-client".to_owned())
                .spawn(move || synthetic_sequence(address, &requests, client_timeout))
                .map_err(|error| Failure::harness(format!("start synthetic client: {error}")))?,
        )
    });
    if let Some(Client::Process(process)) = client {
        journal
            .record(
                "driver",
                "synthetic_process_started",
                &json!({"pid": process.id()}),
            )
            .map_err(|error| Failure::harness(format!("journal synthetic process: {error}")))?;
    }
    let mut observation_deadline = None;
    let mut requests_seen = 0usize;
    loop {
        let deadline = match observation_deadline {
            Some(end) => end,
            None => scheduler
                .next_deadline()
                .ok_or_else(|| Failure::harness("scheduler became terminal without a result"))?,
        };
        if Instant::now() >= deadline && observation_deadline.is_some() {
            return Err(Failure {
                code: ResultCode::CaseTimeout,
                reason: "HTTP observation deadline expired".into(),
            });
        }
        if let Some(Client::Process(process)) = client {
            if let Some(status) = process
                .try_wait()
                .map_err(|error| Failure::harness(format!("check synthetic process: {error}")))?
            {
                if !status.success() {
                    return Err(Failure::harness(format!(
                        "synthetic process exited: {status}"
                    )));
                }
            }
        }
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(25));
        let decision = match fixture.recv_timeout(wait) {
            Ok(FixtureEvent::Observation(observation)) => {
                let receipt_at = Instant::now();
                let decision = if observation_deadline.is_none() {
                    scheduler.observe(&observation.event, receipt_at)
                } else {
                    None
                };
                let Action::HoldHttpResponse { request_id, .. } = &case.schedule.arm;
                let is_held_exchange =
                    observation.event.correlation_id.as_deref() == Some(request_id);
                if observation.event.kind == EventKind::HttpResponseHeld && is_held_exchange {
                    held_source_at = Some(observation.at);
                }
                let raw = match observation.raw {
                    Some(bytes) => {
                        let (prefix, index) = match observation.event.kind {
                            EventKind::HttpRequestReceived => {
                                requests_seen += 1;
                                ("request", requests_seen)
                            }
                            EventKind::HttpResponseReleased => {
                                responses.push(bytes.clone());
                                ("response", responses.len())
                            }
                            _ => return Err(Failure::harness("unexpected raw fixture event")),
                        };
                        let name = if request_count == 1 {
                            format!("{prefix}.bin")
                        } else {
                            format!("{prefix}-{index:02}.bin")
                        };
                        let blob = write_blob(output, &name, &bytes).map_err(|error| {
                            Failure::harness(format!("write raw evidence: {error}"))
                        })?;
                        evidence.push(blob);
                        evidence.last()
                    }
                    None => None,
                };
                journal
                    .record(
                        &observation.event.actor,
                        "fixture_event",
                        &json!({
                            "event": observation.event,
                            "raw": raw,
                            "source_monotonic_ns": observation.at.duration_since(source_clock_start).as_nanos()
                        }),
                    )
                    .map_err(|error| Failure::harness(format!("journal fixture event: {error}")))?;
                if observation.event.kind == EventKind::HttpResponseReleased && is_held_exchange {
                    if let Release::Elapsed {
                        milliseconds,
                        tolerance_ms,
                    } = case.schedule.release
                    {
                        let held_at = held_source_at
                            .ok_or_else(|| Failure::harness("release has no source hold time"))?;
                        let elapsed =
                            observation
                                .at
                                .checked_duration_since(held_at)
                                .ok_or_else(|| {
                                    Failure::harness("fixture source timestamps are out of order")
                                })?;
                        let minimum = Duration::from_millis(milliseconds);
                        if elapsed < minimum
                            || elapsed - minimum > Duration::from_millis(tolerance_ms)
                        {
                            return Err(Failure::harness(
                                "fixture source release was outside the declared timing window",
                            ));
                        }
                    }
                }
                observed.push(observation.event.clone());
                if decision.is_none() && observation.event.kind == EventKind::HttpResponseHeld {
                    if let Release::ObservedEvent { event, .. } = &case.schedule.release {
                        if event.kind == EventKind::TestDriverContinue
                            && case.fixtures.iter().any(|fixture| matches!(
                                fixture,
                                Fixture::TestDriver { id, emit_continue: true } if id == &event.actor
                            ))
                        {
                            let decision = scheduler.observe(event, Instant::now());
                            journal
                                .record(
                                    &event.actor,
                                    "test_driver_continue",
                                    &json!({"event": event}),
                                )
                                .map_err(|error| {
                                    Failure::harness(format!("journal trigger: {error}"))
                                })?;
                            observed.push(event.clone());
                            decision
                        } else {
                            decision
                        }
                    } else {
                        decision
                    }
                } else {
                    decision
                }
            }
            Ok(FixtureEvent::Unexpected { raw, reason, .. })
            | Ok(FixtureEvent::Failure { raw, reason, .. }) => {
                let blob = write_blob(output, "failed-request.bin", &raw)
                    .map_err(|error| Failure::harness(format!("write failed request: {error}")))?;
                journal
                    .record(
                        actor,
                        "fixture_failure",
                        &json!({"reason": reason, "raw": blob}),
                    )
                    .map_err(|error| {
                        Failure::harness(format!("journal fixture failure: {error}"))
                    })?;
                evidence.push(blob);
                return Err(Failure::harness(format!("HTTP fixture: {reason}")));
            }
            Err(RecvTimeoutError::Timeout) => {
                if observation_deadline.is_none() {
                    scheduler.poll(Instant::now())
                } else {
                    None
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Failure::harness("HTTP fixture event channel closed"))
            }
        };
        match decision {
            Some(Decision::Release { held_for }) => {
                journal
                    .record(
                        "runner",
                        "release_issued",
                        &json!({"held_for_ns": held_for.as_nanos()}),
                    )
                    .map_err(|error| Failure::harness(format!("journal release: {error}")))?;
                if let Some(Decision::Failed { code, reason }) = scheduler.poll(Instant::now()) {
                    return Err(Failure { code, reason });
                }
                fixture
                    .release()
                    .map_err(|error| Failure::harness(format!("release response: {error}")))?;
            }
            Some(Decision::Released { held_for }) => {
                journal
                    .record(
                        "runner",
                        "release_confirmed",
                        &json!({"held_for_ns": held_for.as_nanos()}),
                    )
                    .map_err(|error| {
                        Failure::harness(format!("journal release confirmation: {error}"))
                    })?;
                observation_deadline = Some(
                    Instant::now()
                        .checked_add(Duration::from_millis(case.deadlines_ms.observation))
                        .ok_or_else(|| Failure::harness("observation deadline overflow"))?,
                );
            }
            Some(Decision::Failed { code, reason }) => return Err(Failure { code, reason }),
            None => {}
        }
        if observation_deadline.is_some() && responses.len() == request_count {
            break;
        }
    }
    for expectation in &case.expectations {
        let Expectation::EventOccurs { event, .. } = expectation;
        if !observed.contains(event) {
            return Err(Failure::harness("expected fixture event was not observed"));
        }
    }
    Ok(())
}

pub(crate) fn synthetic_client(
    address: SocketAddr,
    request: &[u8],
    timeout: Duration,
) -> io::Result<Vec<u8>> {
    let mut socket = TcpStream::connect_timeout(&address, timeout)?;
    socket.set_read_timeout(Some(timeout))?;
    socket.set_write_timeout(Some(timeout))?;
    socket.write_all(request)?;
    let mut response = Vec::new();
    socket
        .take(1024 * 1024 + 16 * 1024 + 1)
        .read_to_end(&mut response)?;
    if response.len() > 1024 * 1024 + 16 * 1024 {
        return Err(io::Error::other("synthetic client response exceeded limit"));
    }

    Ok(response)
}

pub(crate) fn synthetic_sequence(
    address: SocketAddr,
    requests: &[Vec<u8>],
    timeout: Duration,
) -> io::Result<Vec<Vec<u8>>> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| io::Error::other("synthetic client deadline overflow"))?;
    requests
        .iter()
        .map(|request| {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::other("synthetic client deadline expired"));
            }
            synthetic_client(address, request, remaining)
        })
        .collect()
}

fn join_client(
    client: Client,
    timeout: Duration,
    output: &Path,
) -> io::Result<io::Result<Vec<Vec<u8>>>> {
    let end = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| io::Error::other("client cleanup deadline overflow"))?;
    let Client::Thread(client) = client else {
        let Client::Process(mut process) = client else {
            unreachable!()
        };
        loop {
            if let Some(status) = process.try_wait()? {
                return Ok(if status.success() {
                    fs::read(output.join("synthetic-response"))
                        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other))
                } else {
                    Err(io::Error::other(format!(
                        "synthetic process exited: {status}"
                    )))
                });
            }
            if Instant::now() >= end {
                process.kill()?;
                process.wait()?;
                return Err(io::Error::other(
                    "synthetic process exceeded cleanup deadline and was killed",
                ));
            }
            thread::sleep(
                Duration::from_millis(5).min(end.saturating_duration_since(Instant::now())),
            );
        }
    };
    while !client.is_finished() {
        if Instant::now() >= end {
            return Err(io::Error::other(
                "synthetic client did not stop by deadline",
            ));
        }
        thread::sleep(Duration::from_millis(5).min(end.saturating_duration_since(Instant::now())));
    }
    client
        .join()
        .map_err(|_| io::Error::other("synthetic client panicked"))
}
