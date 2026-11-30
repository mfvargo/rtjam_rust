use crate::{PeerExit, POLL};
use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::handshake::HandshakeError;
use tungstenite::protocol::{Message, WebSocketConfig};

const MAX_RULES: usize = 64;
const MAX_TEXT: usize = 1024 * 1024;
const EVENT_CAPACITY: usize = 256;

#[derive(Debug)]
pub enum TextMatch {
    Exact(String),
    Json(serde_json::Value),
}

#[derive(Debug)]
pub struct Expectation {
    pub id: String,
    pub text: TextMatch,
}

#[derive(Debug)]
pub struct Outbound {
    pub id: String,
    pub text: String,
}

#[derive(Debug)]
pub struct Script {
    pub path: String,
    pub expected: Vec<Expectation>,
    pub outbound: Vec<Outbound>,
    pub deadline: Duration,
}

#[derive(Debug)]
pub enum Event {
    Ready {
        address: SocketAddr,
        at: Instant,
    },
    Connected {
        at: Instant,
    },
    /// Ordered TCP chunks, including the upgrade. Chunks need not align with frames.
    Wire {
        incoming: bool,
        raw: Vec<u8>,
        at: Instant,
    },
    Received {
        id: String,
        text: String,
        at: Instant,
    },
    Sent {
        id: String,
        text: String,
        at: Instant,
    },
    Telemetry {
        text: String,
        at: Instant,
    },
    Unexpected {
        reason: String,
        at: Instant,
    },
    Failure {
        reason: String,
        at: Instant,
    },
}

pub struct WebSocketPeer {
    address: SocketAddr,
    commands: SyncSender<String>,
    events: Receiver<Event>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl WebSocketPeer {
    pub fn start(port: u16, script: Script) -> io::Result<Self> {
        Self::start_with_telemetry(port, script, None)
    }

    pub fn start_with_telemetry(
        port: u16,
        script: Script,
        telemetry_room: Option<String>,
    ) -> io::Result<Self> {
        let mut ids = HashSet::new();
        if !script.path.starts_with('/')
            || script
                .path
                .bytes()
                .any(|b| b.is_ascii_control() || b == b' ')
            || script.deadline.is_zero()
            || telemetry_room
                .as_ref()
                .is_some_and(|room| room.is_empty() || room.len() > 256)
            || Instant::now().checked_add(script.deadline).is_none()
            || script.expected.len() + script.outbound.len() > MAX_RULES
            || script.expected.iter().any(|rule| {
                rule.id.is_empty()
                    || !ids.insert(rule.id.clone())
                    || match &rule.text {
                        TextMatch::Exact(value) => value.len() > MAX_TEXT,
                        TextMatch::Json(value) => value.to_string().len() > MAX_TEXT,
                    }
            })
            || script.outbound.iter().any(|rule| {
                rule.id.is_empty() || !ids.insert(rule.id.clone()) || rule.text.len() > MAX_TEXT
            })
        {
            return Err(io::Error::other("invalid WebSocket peer script"));
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let (commands, receiver) = mpsc::sync_channel(MAX_RULES);
        let (sender, events) = mpsc::sync_channel(EVENT_CAPACITY);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker = thread::Builder::new()
            .name("rtjam-websocket-peer".into())
            .spawn(move || {
                emit(
                    &sender,
                    Event::Ready {
                        address,
                        at: Instant::now(),
                    },
                )?;
                serve(
                    listener,
                    script,
                    receiver,
                    sender,
                    worker_stop,
                    telemetry_room,
                )
            })?;
        Ok(Self {
            address,
            commands,
            events,
            stop,
            worker: Some(worker),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Event, mpsc::RecvTimeoutError> {
        self.events.recv_timeout(timeout)
    }

    /// Queue a previously declared literal. The Sent event confirms actual transmission.
    pub fn send(&self, id: &str) -> io::Result<()> {
        self.commands
            .try_send(id.into())
            .map_err(|error| io::Error::other(format!("WebSocket control unavailable: {error}")))
    }

    pub fn shutdown(mut self, deadline: Duration) -> io::Result<PeerExit> {
        self.stop.store(true, Ordering::Release);
        let worker = self
            .worker
            .take()
            .ok_or_else(|| io::Error::other("WebSocket peer worker missing"))?;
        let end = Instant::now()
            .checked_add(deadline)
            .ok_or_else(|| io::Error::other("WebSocket shutdown deadline overflow"))?;
        while !worker.is_finished() {
            if Instant::now() >= end {
                return Err(io::Error::other(
                    "WebSocket peer did not stop by its deadline",
                ));
            }
            thread::sleep(POLL.min(end.saturating_duration_since(Instant::now())));
        }
        Ok(match worker.join() {
            Ok(Ok(())) => PeerExit::Completed,
            Ok(Err(error)) => PeerExit::Failed(error),
            Err(_) => PeerExit::Panicked,
        })
    }
}

impl Drop for WebSocketPeer {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.stop.store(true, Ordering::Release);
            eprintln!("WebSocket peer dropped without verified shutdown");
        }
    }
}

fn emit(events: &SyncSender<Event>, event: Event) -> io::Result<()> {
    events
        .try_send(event)
        .map_err(|error| io::Error::other(format!("WebSocket event queue unavailable: {error}")))
}

struct WireStream {
    stream: TcpStream,
    events: SyncSender<Event>,
}

impl Read for WireStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.stream.read(buf)?;
        if n != 0 {
            emit(
                &self.events,
                Event::Wire {
                    incoming: true,
                    raw: buf[..n].to_vec(),
                    at: Instant::now(),
                },
            )?;
        }
        Ok(n)
    }
}

impl Write for WireStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.stream.write(buf)?;
        if n != 0 {
            emit(
                &self.events,
                Event::Wire {
                    incoming: false,
                    raw: buf[..n].to_vec(),
                    at: Instant::now(),
                },
            )?;
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn failure(events: &SyncSender<Event>, reason: String, unexpected: bool) -> io::Result<()> {
    let event = if unexpected {
        Event::Unexpected {
            reason: reason.clone(),
            at: Instant::now(),
        }
    } else {
        Event::Failure {
            reason: reason.clone(),
            at: Instant::now(),
        }
    };
    emit(events, event)?;
    Err(io::Error::other(reason))
}

fn serve(
    listener: TcpListener,
    script: Script,
    commands: Receiver<String>,
    events: SyncSender<Event>,
    stop: Arc<AtomicBool>,
    telemetry_room: Option<String>,
) -> io::Result<()> {
    let end = Instant::now()
        .checked_add(script.deadline)
        .ok_or_else(|| io::Error::other("WebSocket deadline overflow"))?;
    let stream = loop {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if Instant::now() >= end {
            return failure(&events, "WebSocket connection deadline".into(), false);
        }

        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
            Err(error) => return failure(&events, format!("WebSocket accept: {error}"), false),
        }
    };
    stream.set_nonblocking(true)?;
    let stream = WireStream {
        stream,
        events: events.clone(),
    };
    let path = script.path.clone();
    let callback =
        move |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
            if request.uri().path_and_query().map(|p| p.as_str()) != Some(path.as_str()) {
                return Err(Response::builder()
                    .status(404)
                    .body(Some("unexpected WebSocket path".into()))
                    .unwrap());
            }
            Ok(response)
        };
    let config = WebSocketConfig {
        max_send_queue: Some(1),
        max_message_size: Some(MAX_TEXT),
        max_frame_size: Some(MAX_TEXT),
        accept_unmasked_frames: false,
    };
    let mut handshake = tungstenite::accept_hdr_with_config(stream, callback, Some(config));
    let mut socket = loop {
        match handshake {
            Ok(socket) => break socket,
            Err(HandshakeError::Interrupted(mid)) => {
                if stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                if Instant::now() >= end {
                    return failure(&events, "WebSocket upgrade deadline".into(), false);
                }
                thread::sleep(POLL);
                handshake = mid.handshake();
            }
            Err(HandshakeError::Failure(error)) => {
                let unexpected = !matches!(error, tungstenite::Error::Io(_));
                return failure(&events, format!("WebSocket upgrade: {error}"), unexpected);
            }
        }
    };
    emit(&events, Event::Connected { at: Instant::now() })?;
    let mut next = 0;
    let mut pending: Option<(String, String)> = None;
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if Instant::now() >= end {
            if next != script.expected.len() {
                return failure(
                    &events,
                    format!(
                        "WebSocket deadline waiting for {}",
                        script.expected[next].id
                    ),
                    false,
                );
            }
            if pending.is_some() {
                return failure(&events, "WebSocket send deadline".into(), false);
            }
            return Ok(());
        }
        if let Some((id, text)) = pending.take() {
            match socket.write_pending() {
                Ok(()) => emit(
                    &events,
                    Event::Sent {
                        id,
                        text,
                        at: Instant::now(),
                    },
                )?,
                Err(tungstenite::Error::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {
                    pending = Some((id, text));
                    thread::sleep(POLL);
                    continue;
                }
                Err(error) => return failure(&events, format!("WebSocket send: {error}"), false),
            }
        }
        match commands.try_recv() {
            Ok(id) => {
                let Some(rule) = script.outbound.iter().find(|rule| rule.id == id) else {
                    return failure(&events, format!("unknown WebSocket outbound {id}"), false);
                };
                let text = rule.text.clone();
                match socket.write_message(Message::Text(text.clone())) {
                    Ok(()) => emit(
                        &events,
                        Event::Sent {
                            id,
                            text,
                            at: Instant::now(),
                        },
                    )?,
                    Err(tungstenite::Error::Io(error))
                        if error.kind() == io::ErrorKind::WouldBlock =>
                    {
                        pending = Some((id, text));
                        continue;
                    }
                    Err(error) => {
                        return failure(&events, format!("WebSocket send: {error}"), false)
                    }
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                return failure(&events, "WebSocket control disconnected".into(), false)
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        match socket.read_message() {
            Ok(Message::Text(text)) => {
                if telemetry_room
                    .as_ref()
                    .is_some_and(|room| is_telemetry(&text, room))
                {
                    emit(
                        &events,
                        Event::Telemetry {
                            text,
                            at: Instant::now(),
                        },
                    )?;
                    continue;
                }
                let Some(rule) = script.expected.get(next) else {
                    return failure(&events, "undeclared WebSocket text".into(), true);
                };
                let matches = match &rule.text {
                    TextMatch::Exact(expected) => text == *expected,
                    TextMatch::Json(expected) => serde_json::from_str::<serde_json::Value>(&text)
                        .is_ok_and(|value| value == *expected),
                };
                if !matches {
                    return failure(
                        &events,
                        format!("unexpected WebSocket text for {}", rule.id),
                        true,
                    );
                }

                emit(
                    &events,
                    Event::Received {
                        id: rule.id.clone(),
                        text,
                        at: Instant::now(),
                    },
                )?;
                next += 1;
            }
            Ok(message) => {
                return failure(
                    &events,
                    format!("unexpected WebSocket message: {message:?}"),
                    true,
                )
            }
            Err(tungstenite::Error::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(POLL)
            }
            Err(error) => {
                let unexpected = !matches!(error, tungstenite::Error::Io(_));
                return failure(&events, format!("WebSocket read: {error}"), unexpected);
            }
        }
    }
}

fn is_telemetry(text: &str, room: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return false;
    };
    if value["event"] != "say" || value["room"] != room {
        return false;
    }
    let Some(message) = value["message"].as_str() else {
        return false;
    };
    let Ok(message) = serde_json::from_str::<serde_json::Value>(message) else {
        return false;
    };
    message["speaker"] == "UnitChatRobot"
        && (message["levelEvent"].is_object() || message["websockPing"].is_object())
}

#[cfg(test)]
mod telemetry_tests {
    use super::*;

    #[test]
    fn telemetry_is_limited_to_the_named_room_and_known_messages() {
        let valid = r#"{"event":"say","room":"synthetic","message":"{\"speaker\":\"UnitChatRobot\",\"levelEvent\":{\"connected\":true}}"}"#;
        assert!(is_telemetry(valid, "synthetic"));
        assert!(!is_telemetry(valid, "other"));
        assert!(!is_telemetry(
            &valid.replace("UnitChatRobot", "other"),
            "synthetic"
        ));
        assert!(!is_telemetry(
            &valid.replace("levelEvent", "unrecognized"),
            "synthetic"
        ));
        assert!(!is_telemetry("{", "synthetic"));
    }
}
