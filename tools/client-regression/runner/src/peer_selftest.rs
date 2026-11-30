//! Runner-owned synthetic lifecycle check, not a real-client case.
use crate::evidence::{verify_blob, write_blob, RawEvidence};
use crate::journal::{Cleanup, Journal, Outcome, TerminalResult};
use crate::ResultCode;
use rtjam_regression_peer::udp::{self, UdpPeer};
use rtjam_regression_peer::websocket::{self, WebSocketPeer};
use rtjam_regression_peer::{HttpBodyMatch, HttpPeer, HttpScript, HttpStep, PeerEvent, PeerExit};
use serde_json::json;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpStream, UdpSocket};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Peers {
    http: Option<HttpPeer>,
    websocket: Option<WebSocketPeer>,
    udp: Option<UdpPeer>,
    websocket_client: Option<TcpStream>,
}

pub fn run(output: &Path) -> io::Result<TerminalResult> {
    fs::DirBuilder::new().mode(0o700).create(output)?;
    let mut journal = Journal::create(
        &output.join("journal.jsonl"),
        "peer-self-test",
        "peers",
        "attempt-1",
    )?;
    let mut peers = Peers::default();
    let mut evidence = Vec::new();
    let start = Instant::now();
    let result = exercise(output, &mut journal, &mut peers, &mut evidence, start);
    let mut primary = match result {
        Ok(()) => Outcome {
            code: ResultCode::Passed,
            reason: "synthetic peer interfaces exercised".into(),
        },
        Err(error) => Outcome {
            code: ResultCode::HarnessError,
            reason: error.to_string(),
        },
    };
    let allocated = peers.http.is_some() || peers.websocket.is_some() || peers.udp.is_some();
    let mut cleanup_errors = Vec::new();
    let mut exits = Vec::new();
    if let Some(peer) = peers.http.take() {
        exits.push(("http", peer.shutdown(WAIT)));
    }
    if let Some(peer) = peers.websocket.take() {
        exits.push(("websocket", peer.shutdown(WAIT)));
    }
    if let Some(peer) = peers.udp.take() {
        exits.push(("udp", peer.shutdown(WAIT)));
    }
    for (actor, exit) in exits {
        match exit {
            Ok(PeerExit::Completed) => journal.record(actor, "peer_stopped", &json!({}))?,
            Ok(PeerExit::Failed(error)) => {
                journal.record(actor, "peer_failed", &json!({"reason": error.to_string()}))?;
                if primary.code == ResultCode::Passed {
                    primary = Outcome {
                        code: ResultCode::HarnessError,
                        reason: format!("{actor} peer failed: {error}"),
                    };
                }
            }
            Ok(PeerExit::Panicked) => cleanup_errors.push(format!("{actor} peer panicked")),
            Err(error) => cleanup_errors.push(format!("{actor} peer cleanup: {error}")),
        }
    }
    for blob in &evidence {
        if let Err(error) = verify_blob(output, blob) {
            primary = Outcome {
                code: ResultCode::HarnessError,
                reason: format!("evidence verification: {error}"),
            };
        }
    }
    let cleanup = if !cleanup_errors.is_empty() {
        Cleanup::Failed {
            reason: cleanup_errors.join("; "),
        }
    } else if allocated {
        Cleanup::Verified
    } else {
        Cleanup::NotAllocated
    };
    journal.finish(primary, cleanup)
}

fn record_raw(
    output: &Path,
    journal: &mut Journal,
    evidence: &mut Vec<RawEvidence>,
    actor: &str,
    kind: &str,
    correlation: Option<&str>,
    bytes: &[u8],
    at: Instant,
    start: Instant,
) -> io::Result<()> {
    let id = format!("{actor}-{:03}.bin", evidence.len());
    let blob = write_blob(output, &id, bytes)?;
    journal.record(actor, kind, &json!({"correlation_id": correlation, "raw": blob, "source_monotonic_ns": at.duration_since(start).as_nanos()}))?;
    evidence.push(blob);
    Ok(())
}

fn http_event(
    peer: &HttpPeer,
    output: &Path,
    journal: &mut Journal,
    evidence: &mut Vec<RawEvidence>,
    start: Instant,
) -> io::Result<PeerEvent> {
    let event = peer.recv_timeout(WAIT).map_err(io::Error::other)?;
    match &event {
        PeerEvent::Ready { address, .. } => {
            journal.record("http", "ready", &json!({"address": address.to_string()}))?
        }
        PeerEvent::RequestReceived {
            request_id,
            raw,
            at,
        } => record_raw(
            output,
            journal,
            evidence,
            "http",
            "request",
            Some(request_id),
            raw,
            *at,
            start,
        )?,
        PeerEvent::ResponseHeld { request_id, .. } => {
            journal.record("http", "held", &json!({"id": request_id}))?
        }
        PeerEvent::ResponseReleased {
            request_id,
            raw,
            at,
        } => record_raw(
            output,
            journal,
            evidence,
            "http",
            "response",
            Some(request_id),
            raw,
            *at,
            start,
        )?,
        PeerEvent::Unexpected { raw, reason, at } | PeerEvent::Failure { raw, reason, at } => {
            record_raw(
                output, journal, evidence, "http", "failure", None, raw, *at, start,
            )?;
            return Err(io::Error::other(reason.clone()));
        }
    }
    Ok(event)
}

fn ws_event(
    peer: &WebSocketPeer,
    output: &Path,
    journal: &mut Journal,
    evidence: &mut Vec<RawEvidence>,
    start: Instant,
) -> io::Result<websocket::Event> {
    loop {
        let event = peer.recv_timeout(WAIT).map_err(io::Error::other)?;
        match &event {
            websocket::Event::Wire { incoming, raw, at } => {
                record_raw(
                    output,
                    journal,
                    evidence,
                    "websocket",
                    if *incoming {
                        "wire_received"
                    } else {
                        "wire_sent"
                    },
                    None,
                    raw,
                    *at,
                    start,
                )?;
                continue;
            }
            websocket::Event::Ready { address, .. } => journal.record(
                "websocket",
                "ready",
                &json!({"address": address.to_string()}),
            )?,
            websocket::Event::Connected { .. } => {
                journal.record("websocket", "connected", &json!({}))?
            }
            websocket::Event::Received { id, text, .. } => {
                journal.record("websocket", "received", &json!({"id": id, "text": text}))?
            }
            websocket::Event::Sent { id, text, .. } => {
                journal.record("websocket", "sent", &json!({"id": id, "text": text}))?
            }
            websocket::Event::Telemetry { .. } => {
                return Err(io::Error::other("unexpected telemetry in peer self-test"));
            }
            websocket::Event::Unexpected { reason, .. }
            | websocket::Event::Failure { reason, .. } => {
                return Err(io::Error::other(reason.clone()))
            }
        }
        return Ok(event);
    }
}

fn udp_event(
    peer: &UdpPeer,
    output: &Path,
    journal: &mut Journal,
    evidence: &mut Vec<RawEvidence>,
    start: Instant,
) -> io::Result<udp::Event> {
    let event = peer.recv_timeout(WAIT).map_err(io::Error::other)?;
    match &event {
        udp::Event::Ready { address, .. } => {
            journal.record("udp", "ready", &json!({"address": address.to_string()}))?
        }
        udp::Event::Received { id, raw, at, .. } => record_raw(
            output,
            journal,
            evidence,
            "udp",
            "received",
            Some(id),
            raw,
            *at,
            start,
        )?,
        udp::Event::Sent { id, raw, at, .. } => record_raw(
            output,
            journal,
            evidence,
            "udp",
            "sent",
            Some(id),
            raw,
            *at,
            start,
        )?,
        udp::Event::Unexpected {
            raw, reason, at, ..
        } => {
            record_raw(
                output,
                journal,
                evidence,
                "udp",
                "unexpected",
                None,
                raw,
                *at,
                start,
            )?;
            return Err(io::Error::other(reason.clone()));
        }
        udp::Event::Failure { reason, .. } => return Err(io::Error::other(reason.clone())),
    }
    Ok(event)
}

fn require(value: bool, message: &str) -> io::Result<()> {
    if value {
        Ok(())
    } else {
        Err(io::Error::other(message))
    }
}

fn exercise(
    output: &Path,
    journal: &mut Journal,
    peers: &mut Peers,
    evidence: &mut Vec<RawEvidence>,
    start: Instant,
) -> io::Result<()> {
    let make_http =
        |id: &str, method: &str, path: &str, body: &[u8], response: &[u8], hold| HttpStep {
            request: HttpScript {
                request_id: id.into(),
                method: method.into(),
                path: path.into(),
                body: body.to_vec(),
                response_status: 200,
                response_body: response.to_vec(),
                deadline: WAIT,
            },
            body_match: HttpBodyMatch::Json,
            hold,
        };
    peers.http = Some(HttpPeer::start_script(
        0,
        vec![
            make_http(
                "registration",
                "POST",
                "/jamUnit",
                br#"{"token":"","lanIp":"10.0.0.0","macAddress":"02:00:00:00:00:01","gitHash":"test-build","canTalkOnWebsocket":"true"}"#,
                br#"{"jamUnit":{"token":"fixture-token"}}"#,
                true,
            ),
            make_http(
                "ping",
                "PUT",
                "/jamUnit/ping",
                br#"{"token":"fixture-token","lanIp":"10.0.0.0","macAddress":"02:00:00:00:00:01","gitHash":"test-build"}"#,
                br#"{"jamUnit":{"token":"fixture-token"}}"#,
                false,
            ),
        ],
    )?);
    let http = peers.http.as_ref().unwrap();
    require(
        matches!(
            http_event(http, output, journal, evidence, start)?,
            PeerEvent::Ready { .. }
        ),
        "HTTP not ready",
    )?;
    let mut registration = TcpStream::connect_timeout(&http.address(), WAIT)?;
    registration.set_read_timeout(Some(WAIT))?;
    let body = br#"{"gitHash":"test-build","canTalkOnWebsocket":"true","macAddress":"02:00:00:00:00:01","lanIp":"10.0.0.0","token":""}"#;
    write!(
        registration,
        "POST /jamUnit HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )?;
    registration.write_all(body)?;
    require(
        matches!(http_event(http, output, journal, evidence, start)?, PeerEvent::RequestReceived { ref request_id, .. } if request_id == "registration"),
        "missing registration",
    )?;
    require(
        matches!(
            http_event(http, output, journal, evidence, start)?,
            PeerEvent::ResponseHeld { .. }
        ),
        "missing HTTP hold",
    )?;
    http.release()?;
    require(
        matches!(
            http_event(http, output, journal, evidence, start)?,
            PeerEvent::ResponseReleased { .. }
        ),
        "missing HTTP release",
    )?;
    let mut response = Vec::new();
    registration.read_to_end(&mut response)?;
    require(
        response.ends_with(br#"{"jamUnit":{"token":"fixture-token"}}"#),
        "wrong registration response",
    )?;
    let mut ping = TcpStream::connect_timeout(&http.address(), WAIT)?;
    ping.set_read_timeout(Some(WAIT))?;
    let body = br#"{"gitHash":"test-build","macAddress":"02:00:00:00:00:01","lanIp":"10.0.0.0","token":"fixture-token"}"#;
    write!(
        ping,
        "PUT /jamUnit/ping HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )?;
    ping.write_all(body)?;
    require(
        matches!(http_event(http, output, journal, evidence, start)?, PeerEvent::RequestReceived { ref request_id, .. } if request_id == "ping"),
        "missing ping",
    )?;
    require(
        matches!(
            http_event(http, output, journal, evidence, start)?,
            PeerEvent::ResponseReleased { .. }
        ),
        "missing ping response",
    )?;
    let mut response = Vec::new();
    ping.read_to_end(&mut response)?;
    require(
        response.ends_with(br#"{"jamUnit":{"token":"fixture-token"}}"#),
        "wrong ping response",
    )?;

    peers.websocket = Some(WebSocketPeer::start(
        0,
        websocket::Script {
            path: "/primus".into(),
            expected: vec![websocket::Expectation {
                id: "client".into(),
                text: websocket::TextMatch::Json(json!({})),
            }],
            outbound: vec![websocket::Outbound {
                id: "server".into(),
                text: "primus::ping::123".into(),
            }],
            deadline: WAIT,
        },
    )?);
    let ws = peers.websocket.as_ref().unwrap();
    require(
        matches!(
            ws_event(ws, output, journal, evidence, start)?,
            websocket::Event::Ready { .. }
        ),
        "WebSocket not ready",
    )?;
    let mut client = TcpStream::connect_timeout(&ws.address(), WAIT)?;
    client.set_read_timeout(Some(WAIT))?;
    client.write_all(b"GET /primus HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n")?;
    let mut upgrade = Vec::new();
    while !upgrade.ends_with(b"\r\n\r\n") && upgrade.len() < 16384 {
        let mut byte = [0];
        client.read_exact(&mut byte)?;
        upgrade.push(byte[0]);
    }
    require(
        upgrade.starts_with(b"HTTP/1.1 101 "),
        "WebSocket upgrade failed",
    )?;
    require(
        matches!(
            ws_event(ws, output, journal, evidence, start)?,
            websocket::Event::Connected { .. }
        ),
        "WebSocket not connected",
    )?;
    client.write_all(b"\x81\x82\x01\x02\x03\x04z\x7f")?;
    require(
        matches!(ws_event(ws, output, journal, evidence, start)?, websocket::Event::Received { ref id, .. } if id == "client"),
        "missing WebSocket message",
    )?;
    ws.send("server")?;
    require(
        matches!(ws_event(ws, output, journal, evidence, start)?, websocket::Event::Sent { ref id, .. } if id == "server"),
        "missing WebSocket send",
    )?;
    let mut frame = [0; 19];
    client.read_exact(&mut frame)?;
    require(
        frame == *b"\x81\x11primus::ping::123",
        "wrong WebSocket frame",
    )?;
    peers.websocket_client = Some(client);

    let mut packet = [0u8; 540];
    packet[1] = 48;
    packet[2] = 16;
    for sample in packet[28..].chunks_exact_mut(2) {
        sample.copy_from_slice(&[0x7f, 0xfe]);
    }
    peers.udp = Some(UdpPeer::start(
        0,
        udp::Script {
            expected: vec![udp::Expectation {
                id: "client".into(),
                bytes: packet.to_vec(),
                mask: vec![0xff; packet.len()],
            }],
            outbound: vec![udp::Outbound {
                id: "server".into(),
                bytes: packet.to_vec(),
            }],
            deadline: WAIT,
        },
    )?);
    let udp = peers.udp.as_ref().unwrap();
    require(
        matches!(
            udp_event(udp, output, journal, evidence, start)?,
            udp::Event::Ready { .. }
        ),
        "UDP not ready",
    )?;
    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    client.set_read_timeout(Some(WAIT))?;
    client.send_to(&packet, udp.address())?;
    require(
        matches!(udp_event(udp, output, journal, evidence, start)?, udp::Event::Received { ref id, .. } if id == "client"),
        "missing UDP packet",
    )?;
    udp.send("server", client.local_addr()?)?;
    require(
        matches!(udp_event(udp, output, journal, evidence, start)?, udp::Event::Sent { ref id, .. } if id == "server"),
        "missing UDP send",
    )?;
    let mut received = [0; 1024];
    let (size, from) = client.recv_from(&mut received)?;
    require(
        size == packet.len() && received[..size] == packet && from == udp.address(),
        "wrong UDP response",
    )?;
    Ok(())
}
