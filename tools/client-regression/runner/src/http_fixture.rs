use crate::{Action, Case, Event, EventKind, Fixture, HttpBodyMatch};
use rtjam_regression_peer::{HttpPeer, HttpScript, HttpStep, PeerEvent, PeerExit};
use std::io;
use std::net::SocketAddr;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

pub struct Observation {
    pub event: Event,
    pub at: Instant,
    pub raw: Option<Vec<u8>>,
}

pub enum FixtureEvent {
    Observation(Observation),
    Unexpected {
        raw: Vec<u8>,
        reason: String,
        at: Instant,
    },
    Failure {
        raw: Vec<u8>,
        reason: String,
        at: Instant,
    },
}

pub struct HttpFixture {
    peer: HttpPeer,
    actor: String,
}

impl HttpFixture {
    /// Starts only the named loopback fixture; this is not environment preflight.
    pub fn from_case(case: &Case) -> io::Result<Self> {
        let Action::HoldHttpResponse { actor, request_id } = &case.schedule.arm;
        let fixture = case
            .fixture(actor)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let Fixture::Http {
            port,
            request_id: initial_id,
            request,
            response,
            subsequent,
            ..
        } = fixture
        else {
            return Err(io::Error::other("hold actor is not an HTTP fixture"));
        };
        let deadline = case
            .deadlines_ms
            .startup
            .checked_add(case.deadlines_ms.scenario)
            .and_then(|total| total.checked_add(case.deadlines_ms.observation))
            .ok_or_else(|| io::Error::other("fixture deadline overflow"))?;
        let step = |request_id: &str,
                    request: &crate::HttpRequest,
                    response: &crate::HttpResponse,
                    hold| HttpStep {
            request: HttpScript {
                request_id: request_id.to_owned(),
                method: request.method.clone(),
                path: request.path.clone(),
                body: request.body.as_bytes().to_vec(),
                response_status: response.status,
                response_body: response.body.as_bytes().to_vec(),
                deadline: Duration::from_millis(deadline),
            },
            body_match: match request.body_match {
                HttpBodyMatch::Exact => rtjam_regression_peer::HttpBodyMatch::Exact,
                HttpBodyMatch::Json => rtjam_regression_peer::HttpBodyMatch::Json,
            },
            hold,
        };
        let initial_id = initial_id.as_deref().unwrap_or(request_id);
        let mut steps = vec![step(
            initial_id,
            request,
            response,
            initial_id == request_id,
        )];
        steps.extend(subsequent.iter().map(|exchange| {
            step(
                &exchange.request_id,
                &exchange.request,
                &exchange.response,
                exchange.request_id == *request_id,
            )
        }));
        let peer = HttpPeer::start_script(*port, steps)?;
        Ok(Self {
            peer,
            actor: actor.clone(),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.peer.address()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<FixtureEvent, RecvTimeoutError> {
        let observation = match self.peer.recv_timeout(timeout)? {
            PeerEvent::Ready { at, .. } => self.event(EventKind::HttpReady, None, at, None),
            PeerEvent::RequestReceived {
                request_id,
                raw,
                at,
            } => self.event(
                EventKind::HttpRequestReceived,
                Some(request_id),
                at,
                Some(raw),
            ),
            PeerEvent::ResponseHeld { request_id, at } => {
                self.event(EventKind::HttpResponseHeld, Some(request_id), at, None)
            }
            PeerEvent::ResponseReleased {
                request_id,
                raw,
                at,
            } => self.event(
                EventKind::HttpResponseReleased,
                Some(request_id),
                at,
                Some(raw),
            ),
            PeerEvent::Unexpected { raw, reason, at } => {
                return Ok(FixtureEvent::Unexpected { raw, reason, at })
            }
            PeerEvent::Failure { raw, reason, at } => {
                return Ok(FixtureEvent::Failure { raw, reason, at })
            }
        };
        Ok(FixtureEvent::Observation(observation))
    }

    pub fn release(&self) -> io::Result<()> {
        self.peer.release()
    }

    pub fn shutdown(self, timeout: Duration) -> io::Result<PeerExit> {
        self.peer.shutdown(timeout)
    }

    fn event(
        &self,
        kind: EventKind,
        correlation_id: Option<String>,
        at: Instant,
        raw: Option<Vec<u8>>,
    ) -> Observation {
        Observation {
            event: Event {
                actor: self.actor.clone(),
                kind,
                correlation_id,
                peer_actor: None,
            },
            at,
            raw,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{verify_blob, write_blob};
    use crate::journal::{Cleanup, Journal, Outcome};
    use crate::schedule::{Decision, Scheduler};
    use serde_json::{json, Value};
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn observation(fixture: &HttpFixture) -> Observation {
        match fixture.recv_timeout(Duration::from_secs(2)).unwrap() {
            FixtureEvent::Observation(event) => event,
            FixtureEvent::Unexpected { reason, .. } => panic!("unexpected request: {reason}"),
            FixtureEvent::Failure { reason, .. } => panic!("fixture failure: {reason}"),
        }
    }

    fn exercise(input: &str, trigger: bool) {
        let mut data: Value = serde_json::from_str(input).unwrap();
        if !trigger {
            data["schedule"]["release"]["milliseconds"] = 20.into();
            data["schedule"]["release"]["tolerance_ms"] = 500.into();
        }
        let case = Case::from_json(&serde_json::to_vec(&data).unwrap()).unwrap();
        let directory = std::env::temp_dir().join(format!(
            "rtjam-http-integration-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&directory).unwrap();
        let mut journal = Journal::create(
            &directory.join("journal.jsonl"),
            "run-1",
            case.case_id(),
            "attempt-1",
        )
        .unwrap();
        let fixture = HttpFixture::from_case(&case).unwrap();
        assert_eq!(observation(&fixture).event.kind, EventKind::HttpReady);
        journal.record("api", "http_ready", &json!({})).unwrap();
        let mut scheduler = Scheduler::from_case(&case, Instant::now()).unwrap();
        let address = fixture.address();
        let client = thread::spawn(move || {
            let mut socket = TcpStream::connect(address).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            socket
                .write_all(b"POST /jamUnit HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}")
                .unwrap();
            let mut response = Vec::new();
            socket.read_to_end(&mut response).unwrap();
            response
        });
        let request = observation(&fixture);
        assert_eq!(request.event.kind, EventKind::HttpRequestReceived);
        let request_raw = request.raw.unwrap();
        assert!(request_raw.ends_with(b"\r\n\r\n{}"));
        let request_blob = write_blob(&directory, "request.bin", &request_raw).unwrap();
        journal
            .record(
                "api",
                "http_request_received",
                &json!({"raw": request_blob}),
            )
            .unwrap();
        assert_eq!(scheduler.observe(&request.event, request.at), None);
        let held = observation(&fixture);
        assert_eq!(held.event.kind, EventKind::HttpResponseHeld);
        journal
            .record("api", "http_response_held", &json!({}))
            .unwrap();
        assert_eq!(scheduler.observe(&held.event, held.at), None);
        let decision = if trigger {
            journal
                .record(
                    "driver",
                    "test_driver_continue",
                    &json!({"request_id": "request-1"}),
                )
                .unwrap();
            scheduler.observe(
                &Event {
                    actor: "driver".into(),
                    kind: EventKind::TestDriverContinue,
                    correlation_id: Some("request-1".into()),
                    peer_actor: None,
                },
                Instant::now(),
            )
        } else {
            let deadline = scheduler.next_deadline().unwrap();
            thread::sleep(deadline.saturating_duration_since(Instant::now()));
            scheduler.poll(Instant::now())
        };
        let held_for = match decision {
            Some(Decision::Release { held_for }) => held_for,
            other => panic!("expected release, got {other:?}"),
        };
        journal
            .record(
                "runner",
                "release_issued",
                &json!({"held_for_ns": held_for.as_nanos()}),
            )
            .unwrap();
        fixture.release().unwrap();
        let released = observation(&fixture);
        let held_for = match scheduler.observe(&released.event, released.at) {
            Some(Decision::Released { held_for }) => held_for,
            other => panic!("expected release confirmation, got {other:?}"),
        };
        let raw = released.raw.unwrap();
        assert!(raw.ends_with(b"{\"jamUnit\":{\"token\":\"synthetic\"}}"));
        assert_eq!(client.join().unwrap(), raw);
        let response_blob = write_blob(&directory, "response.bin", &raw).unwrap();
        journal
            .record(
                "api",
                "http_response_released",
                &json!({
                    "held_for_ns": held_for.as_nanos(), "raw": response_blob
                }),
            )
            .unwrap();
        assert!(matches!(
            fixture.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Completed
        ));
        verify_blob(&directory, &request_blob).unwrap();
        verify_blob(&directory, &response_blob).unwrap();
        journal
            .finish(
                Outcome {
                    code: crate::ResultCode::Passed,
                    reason: "fixture self-test completed".into(),
                },
                Cleanup::Verified,
            )
            .unwrap();
        drop(journal);
        for name in ["journal.jsonl", "request.bin", "response.bin"] {
            fs::remove_file(directory.join(name)).unwrap();
        }
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn duration_case_holds_and_releases_a_real_local_http_response() {
        exercise(include_str!("../examples/duration-hold.json"), false);
    }

    #[test]
    fn correlated_driver_event_releases_a_real_local_http_response() {
        exercise(include_str!("../examples/event-hold.json"), true);
    }

    #[test]
    fn missing_driver_event_times_out_and_closes_the_held_connection() {
        let mut data: Value =
            serde_json::from_str(include_str!("../examples/event-hold.json")).unwrap();
        data["schedule"]["release"]["wait_deadline_ms"] = 20.into();
        let case = Case::from_json(&serde_json::to_vec(&data).unwrap()).unwrap();
        let fixture = HttpFixture::from_case(&case).unwrap();
        observation(&fixture);
        let mut scheduler = Scheduler::from_case(&case, Instant::now()).unwrap();
        let mut client = TcpStream::connect(fixture.address()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(b"POST /jamUnit HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}")
            .unwrap();
        let request = observation(&fixture);
        scheduler.observe(&request.event, request.at);
        let held = observation(&fixture);
        scheduler.observe(&held.event, held.at);
        let deadline = scheduler.next_deadline().unwrap();
        thread::sleep(deadline.saturating_duration_since(Instant::now()));
        assert!(matches!(
            scheduler.poll(Instant::now()),
            Some(Decision::Failed {
                code: crate::ResultCode::CaseTimeout,
                ..
            })
        ));
        assert!(matches!(
            fixture.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Completed
        ));
        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        assert!(response.is_empty());
    }

    #[test]
    fn adapter_correlates_registration_and_subsequent_ping() {
        let case =
            Case::from_json(include_bytes!("../examples/client-duration-hold.json")).unwrap();
        let fixture = HttpFixture::from_case(&case).unwrap();
        observation(&fixture);
        let Fixture::Http {
            request,
            subsequent,
            ..
        } = case.fixture("api").unwrap()
        else {
            panic!("missing HTTP fixture")
        };
        let connect = |request: &crate::HttpRequest| {
            let mut socket = TcpStream::connect(fixture.address()).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            write!(
                socket,
                "{} {} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{}",
                request.method,
                request.path,
                request.body.len(),
                request.body
            )
            .unwrap();
            socket
        };
        let mut registration = connect(request);
        assert_eq!(
            observation(&fixture).event.correlation_id.as_deref(),
            Some("registration-1")
        );
        assert_eq!(
            observation(&fixture).event.kind,
            EventKind::HttpResponseHeld
        );
        fixture.release().unwrap();
        assert_eq!(
            observation(&fixture).event.correlation_id.as_deref(),
            Some("registration-1")
        );
        let mut response = Vec::new();
        registration.read_to_end(&mut response).unwrap();
        let mut ping = connect(&subsequent[0].request);
        let request = observation(&fixture);
        assert_eq!(request.event.kind, EventKind::HttpRequestReceived);
        assert_eq!(request.event.correlation_id.as_deref(), Some("ping-1"));
        assert!(request
            .raw
            .unwrap()
            .ends_with(subsequent[0].request.body.as_bytes()));
        let response = observation(&fixture);
        assert_eq!(response.event.kind, EventKind::HttpResponseReleased);
        assert_eq!(response.event.correlation_id.as_deref(), Some("ping-1"));
        let mut raw = Vec::new();
        ping.read_to_end(&mut raw).unwrap();
        assert_eq!(response.raw.unwrap(), raw);
        assert!(matches!(
            fixture.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Completed
        ));
    }

    #[test]
    fn adapter_can_hold_a_later_exchange_without_holding_registration() {
        let mut data: Value =
            serde_json::from_str(include_str!("../examples/client-duration-hold.json")).unwrap();
        data["fixtures"][0]["request_id"] = "registration-1".into();
        data["schedule"]["arm"]["request_id"] = "ping-1".into();
        let case = Case::from_json(&serde_json::to_vec(&data).unwrap()).unwrap();
        let fixture = HttpFixture::from_case(&case).unwrap();
        observation(&fixture);
        let Fixture::Http {
            request,
            subsequent,
            ..
        } = case.fixture("api").unwrap()
        else {
            panic!("missing HTTP fixture")
        };
        let connect = |request: &crate::HttpRequest| {
            let mut socket = TcpStream::connect(fixture.address()).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            write!(
                socket,
                "{} {} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{}",
                request.method,
                request.path,
                request.body.len(),
                request.body
            )
            .unwrap();
            socket
        };
        let mut registration = connect(request);
        let received = observation(&fixture);
        assert_eq!(received.event.kind, EventKind::HttpRequestReceived);
        assert_eq!(
            received.event.correlation_id.as_deref(),
            Some("registration-1")
        );
        let released = observation(&fixture);
        assert_eq!(released.event.kind, EventKind::HttpResponseReleased);
        assert_eq!(
            released.event.correlation_id.as_deref(),
            Some("registration-1")
        );
        let mut raw = Vec::new();
        registration.read_to_end(&mut raw).unwrap();
        assert_eq!(released.raw.unwrap(), raw);

        let mut ping = connect(&subsequent[0].request);
        let received = observation(&fixture);
        assert_eq!(received.event.kind, EventKind::HttpRequestReceived);
        assert_eq!(received.event.correlation_id.as_deref(), Some("ping-1"));
        let held = observation(&fixture);
        assert_eq!(held.event.kind, EventKind::HttpResponseHeld);
        assert_eq!(held.event.correlation_id.as_deref(), Some("ping-1"));
        fixture.release().unwrap();
        let released = observation(&fixture);
        assert_eq!(released.event.kind, EventKind::HttpResponseReleased);
        assert_eq!(released.event.correlation_id.as_deref(), Some("ping-1"));
        let mut raw = Vec::new();
        ping.read_to_end(&mut raw).unwrap();
        assert_eq!(released.raw.unwrap(), raw);
        assert!(matches!(
            fixture.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Completed
        ));
    }
}
