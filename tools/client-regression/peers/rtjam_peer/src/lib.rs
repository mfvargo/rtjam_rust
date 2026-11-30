use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub mod udp;
pub mod udp_stream;
pub mod websocket;

const MAX_HEADER: usize = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;
const POLL: Duration = Duration::from_millis(5);

#[derive(Debug)]
pub struct HttpScript {
    pub request_id: String,
    pub method: String,
    pub path: String,
    pub body: Vec<u8>,
    pub response_status: u16,
    pub response_body: Vec<u8>,
    pub deadline: Duration,
}

#[derive(Clone, Copy, Debug)]
pub enum HttpBodyMatch {
    Exact,
    Json,
}

#[derive(Debug)]
pub struct HttpStep {
    pub request: HttpScript,
    pub body_match: HttpBodyMatch,
    pub hold: bool,
}

#[derive(Debug)]
pub enum PeerEvent {
    Ready {
        address: SocketAddr,
        at: Instant,
    },
    RequestReceived {
        request_id: String,
        raw: Vec<u8>,
        at: Instant,
    },
    ResponseHeld {
        request_id: String,
        at: Instant,
    },
    ResponseReleased {
        request_id: String,
        raw: Vec<u8>,
        at: Instant,
    },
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

#[derive(Debug)]
pub enum PeerExit {
    Completed,
    Failed(io::Error),
    Panicked,
}

enum Control {
    Release,
}

pub struct HttpPeer {
    address: SocketAddr,
    control: SyncSender<Control>,
    events: Receiver<PeerEvent>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl HttpPeer {
    /// Bind locally and install the single request rule before accepting traffic.
    pub fn start(port: u16, script: HttpScript) -> io::Result<Self> {
        Self::start_script(
            port,
            vec![HttpStep {
                request: script,
                body_match: HttpBodyMatch::Exact,
                hold: true,
            }],
        )
    }

    /// Install ordered request rules before binding. Each rule has its own deadline.
    pub fn start_script(port: u16, steps: Vec<HttpStep>) -> io::Result<Self> {
        if steps.is_empty() || steps.len() > 64 {
            return Err(io::Error::other("invalid HTTP peer script length"));
        }
        let mut ids = std::collections::HashSet::new();
        for step in &steps {
            let script = &step.request;
            if script.request_id.is_empty()
                || !ids.insert(&script.request_id)
                || script.method.is_empty()
                || !script.method.bytes().all(|byte| byte.is_ascii_uppercase())
                || !script.path.starts_with('/')
                || script
                    .path
                    .bytes()
                    .any(|byte| byte.is_ascii_control() || byte == b' ')
                || script.body.len() > MAX_BODY
                || script.response_body.len() > MAX_BODY
                || !(200..=599).contains(&script.response_status)
                || script.deadline.is_zero()
                || Instant::now().checked_add(script.deadline).is_none()
                || matches!(step.body_match, HttpBodyMatch::Json)
                    && serde_json::from_slice::<serde_json::Value>(&script.body).is_err()
            {
                return Err(io::Error::other("invalid HTTP peer script"));
            }
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let (control, commands) = mpsc::sync_channel(64);
        let (events, receiver) = mpsc::sync_channel(256);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker = thread::Builder::new()
            .name("rtjam-http-peer".to_owned())
            .spawn(move || {
                emit(
                    &events,
                    PeerEvent::Ready {
                        address,
                        at: Instant::now(),
                    },
                )?;
                for step in steps {
                    if !serve(&listener, step, &commands, &events, &worker_stop)? {
                        break;
                    }
                }
                Ok(())
            })?;
        Ok(Self {
            address,
            control,
            events: receiver,
            stop,
            worker: Some(worker),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<PeerEvent, mpsc::RecvTimeoutError> {
        self.events.recv_timeout(timeout)
    }

    pub fn release(&self) -> io::Result<()> {
        self.control
            .try_send(Control::Release)
            .map_err(|error| io::Error::other(format!("HTTP peer unavailable: {error}")))
    }

    /// Stop and join the fixture; a timeout must be classified as cleanup failure.
    pub fn shutdown(mut self, deadline: Duration) -> io::Result<PeerExit> {
        self.stop.store(true, Ordering::Release);
        let Some(worker) = self.worker.take() else {
            return Err(io::Error::other("HTTP peer worker is missing"));
        };
        let end = Instant::now()
            .checked_add(deadline)
            .ok_or_else(|| io::Error::other("peer shutdown deadline overflow"))?;
        while !worker.is_finished() {
            if Instant::now() >= end {
                return Err(io::Error::other("HTTP peer did not stop by its deadline"));
            }
            thread::sleep(POLL.min(end.saturating_duration_since(Instant::now())));
        }
        let exit = match worker.join() {
            Ok(Ok(())) => PeerExit::Completed,
            Ok(Err(error)) => PeerExit::Failed(error),
            Err(_) => PeerExit::Panicked,
        };
        Ok(exit)
    }
}

impl Drop for HttpPeer {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.stop.store(true, Ordering::Release);
            eprintln!("HTTP peer dropped without verified shutdown");
        }
    }
}

fn emit(events: &SyncSender<PeerEvent>, event: PeerEvent) -> io::Result<()> {
    events
        .try_send(event)
        .map_err(|error| io::Error::other(format!("HTTP peer event receiver unavailable: {error}")))
}

fn control(commands: &Receiver<Control>) -> io::Result<Option<Control>> {
    match commands.try_recv() {
        Ok(command) => Ok(Some(command)),
        Err(TryRecvError::Empty) => Ok(None),
        Err(TryRecvError::Disconnected) => Err(io::Error::other("HTTP peer control disconnected")),
    }
}

fn serve(
    listener: &TcpListener,
    step: HttpStep,
    commands: &Receiver<Control>,
    events: &SyncSender<PeerEvent>,
    stop: &AtomicBool,
) -> io::Result<bool> {
    let script = step.request;
    let end = Instant::now()
        .checked_add(script.deadline)
        .ok_or_else(|| io::Error::other("HTTP peer deadline overflow"))?;
    let mut stream = loop {
        if stop.load(Ordering::Acquire) {
            return Ok(false);
        }
        if Instant::now() >= end {
            emit(
                &events,
                PeerEvent::Failure {
                    raw: Vec::new(),
                    reason: "HTTP peer request deadline".to_owned(),
                    at: Instant::now(),
                },
            )?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTP peer request deadline",
            ));
        }
        match control(commands)? {
            Some(Control::Release) => return Err(io::Error::other("release before request")),
            None => {}
        }
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
            Err(error) => {
                emit(
                    &events,
                    PeerEvent::Failure {
                        raw: Vec::new(),
                        reason: format!("HTTP accept: {error}"),
                        at: Instant::now(),
                    },
                )?;
                return Err(error);
            }
        }
    };
    stream.set_nonblocking(true)?;
    let mut raw = Vec::new();
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(false);
        }
        if Instant::now() >= end {
            emit(
                &events,
                PeerEvent::Failure {
                    raw,
                    reason: "HTTP peer request deadline".to_owned(),
                    at: Instant::now(),
                },
            )?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTP peer request deadline",
            ));
        }
        match control(commands)? {
            Some(Control::Release) => return Err(io::Error::other("release before request")),
            None => {}
        }
        let mut buf = [0; 4096];
        match stream.read(&mut buf) {
            Ok(0) => {
                emit(
                    &events,
                    PeerEvent::Failure {
                        raw,
                        reason: "HTTP request ended early".to_owned(),
                        at: Instant::now(),
                    },
                )?;
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "HTTP request ended early",
                ));
            }
            Ok(count) => raw.extend_from_slice(&buf[..count]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(POLL);
                continue;
            }
            Err(error) => {
                emit(
                    &events,
                    PeerEvent::Failure {
                        raw,
                        reason: format!("HTTP request read: {error}"),
                        at: Instant::now(),
                    },
                )?;
                return Err(error);
            }
        }
        match request_matches(&raw, &script, step.body_match) {
            Ok(false) => continue,
            Ok(true) => break,
            Err(reason) => {
                emit(
                    &events,
                    PeerEvent::Unexpected {
                        raw,
                        reason,
                        at: Instant::now(),
                    },
                )?;
                return Err(io::Error::other("unexpected HTTP request"));
            }
        }
    }
    emit(
        &events,
        PeerEvent::RequestReceived {
            request_id: script.request_id.clone(),
            raw,
            at: Instant::now(),
        },
    )?;
    if step.hold {
        emit(
            events,
            PeerEvent::ResponseHeld {
                request_id: script.request_id.clone(),
                at: Instant::now(),
            },
        )?;
        loop {
            if stop.load(Ordering::Acquire) {
                return Ok(false);
            }
            let remaining = end.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                emit(
                    &events,
                    PeerEvent::Failure {
                        raw: Vec::new(),
                        reason: "HTTP peer hold deadline".to_owned(),
                        at: Instant::now(),
                    },
                )?;
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "HTTP peer hold deadline",
                ));
            }
            match commands.recv_timeout(remaining.min(POLL)) {
                Ok(Control::Release) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("HTTP peer control disconnected"))
                }
            }
        }
    }
    let mut response = format!(
        "HTTP/1.1 {} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        script.response_status,
        script.response_body.len()
    )
    .into_bytes();
    response.extend_from_slice(&script.response_body);
    if let Err(error) = write_bounded(&mut stream, &response, end, stop) {
        if error.kind() == io::ErrorKind::Interrupted && stop.load(Ordering::Acquire) {
            return Ok(false);
        }
        emit(
            events,
            PeerEvent::Failure {
                raw: Vec::new(),
                reason: format!("HTTP response write: {error}"),
                at: Instant::now(),
            },
        )?;
        return Err(error);
    }
    emit(
        &events,
        PeerEvent::ResponseReleased {
            request_id: script.request_id,
            raw: response,
            at: Instant::now(),
        },
    )?;
    Ok(true)
}

fn request_matches(
    raw: &[u8],
    script: &HttpScript,
    body_match: HttpBodyMatch,
) -> Result<bool, String> {
    let Some(header_end) = raw.windows(4).position(|bytes| bytes == b"\r\n\r\n") else {
        if raw.len() > MAX_HEADER {
            return Err("HTTP header limit exceeded".to_owned());
        }
        return Ok(false);
    };
    if header_end + 4 > MAX_HEADER {
        return Err("HTTP header limit exceeded".to_owned());
    }
    let header = std::str::from_utf8(&raw[..header_end]).map_err(|_| "non-UTF-8 HTTP header")?;
    let mut lines = header.split("\r\n");
    let request = lines.next().ok_or("missing request line")?;
    if request != format!("{} {} HTTP/1.1", script.method, script.path) {
        return Err("unexpected method, path, or HTTP version".to_owned());
    }
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or("malformed HTTP header")?;
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err("transfer encoding is not supported".to_owned());
        }
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err("duplicate content length".to_owned());
            }
            length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| "invalid content length")?,
            );
        }
    }
    let length = length.unwrap_or(0);
    if length > MAX_BODY {
        return Err("HTTP body limit exceeded".to_owned());
    }
    let body = &raw[header_end + 4..];
    if body.len() < length {
        return Ok(false);
    }
    if body.len() != length {
        return Err("unexpected HTTP request body".to_owned());
    }
    let matches = match body_match {
        HttpBodyMatch::Exact => body == script.body,
        HttpBodyMatch::Json => {
            let actual: serde_json::Value = serde_json::from_slice(body)
                .map_err(|error| format!("invalid HTTP request JSON: {error}"))?;
            let expected: serde_json::Value = serde_json::from_slice(&script.body)
                .map_err(|error| format!("invalid HTTP script JSON: {error}"))?;
            actual == expected
        }
    };
    if !matches {
        return Err("unexpected HTTP request body".to_owned());
    }
    Ok(true)
}

fn write_bounded(
    stream: &mut TcpStream,
    mut bytes: &[u8],
    end: Instant,
    stop: &AtomicBool,
) -> io::Result<()> {
    while !bytes.is_empty() {
        if stop.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "HTTP peer stopped",
            ));
        }
        if Instant::now() >= end {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTP response write deadline",
            ));
        }
        match stream.write(bytes) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "HTTP response write",
                ))
            }
            Ok(count) => bytes = &bytes[count..],
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script() -> HttpScript {
        HttpScript {
            request_id: "request-1".into(),
            method: "POST".into(),
            path: "/jamUnit".into(),
            body: b"{}".to_vec(),
            response_status: 200,
            response_body: b"ok".to_vec(),
            deadline: Duration::from_secs(3),
        }
    }

    #[test]
    fn peer_holds_until_release_and_reports_raw_wire_bytes() {
        let peer = HttpPeer::start(0, script()).unwrap();
        assert!(matches!(
            peer.recv_timeout(Duration::from_secs(1)).unwrap(),
            PeerEvent::Ready { .. }
        ));
        let mut client = TcpStream::connect(peer.address()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let request = b"POST /jamUnit HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}";
        client.write_all(request).unwrap();
        match peer.recv_timeout(Duration::from_secs(1)).unwrap() {
            PeerEvent::RequestReceived { raw, .. } => assert_eq!(raw, request),
            event => panic!("unexpected peer event: {event:?}"),
        }
        assert!(matches!(
            peer.recv_timeout(Duration::from_secs(1)).unwrap(),
            PeerEvent::ResponseHeld { .. }
        ));
        let mut byte = [0];
        let error = client.read(&mut byte).unwrap_err();
        assert!(matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ));
        peer.release().unwrap();
        match peer.recv_timeout(Duration::from_secs(1)).unwrap() {
            PeerEvent::ResponseReleased { raw, .. } => {
                let mut received = Vec::new();
                client.read_to_end(&mut received).unwrap();
                assert_eq!(received, raw);
                assert!(received.ends_with(b"\r\n\r\nok"));
            }
            event => panic!("unexpected peer event: {event:?}"),
        }
        assert!(matches!(
            peer.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Completed
        ));
    }

    #[test]
    fn undeclared_request_is_reported_and_not_answered_as_success() {
        let peer = HttpPeer::start(0, script()).unwrap();
        peer.recv_timeout(Duration::from_secs(1)).unwrap();
        let mut client = TcpStream::connect(peer.address()).unwrap();
        client.write_all(b"GET /wrong HTTP/1.1\r\n\r\n").unwrap();
        assert!(matches!(
            peer.recv_timeout(Duration::from_secs(1)).unwrap(),
            PeerEvent::Unexpected { .. }
        ));
        assert!(matches!(
            peer.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Failed(_)
        ));
    }

    #[test]
    fn parser_rejects_ambiguous_lengths_and_accepts_fragmented_body() {
        let script = script();
        assert_eq!(
            request_matches(
                b"POST /jamUnit HTTP/1.1\r\nContent-Length: 2\r\n\r\n{",
                &script,
                HttpBodyMatch::Exact
            ),
            Ok(false)
        );
        assert!(request_matches(
            b"POST /jamUnit HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
            &script,
            HttpBodyMatch::Exact
        )
        .is_err());
        assert!(request_matches(
            b"POST /jamUnit HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
            &script,
            HttpBodyMatch::Exact
        )
        .is_err());
    }

    #[test]
    fn incomplete_request_preserves_partial_raw_evidence() {
        let peer = HttpPeer::start(0, script()).unwrap();
        peer.recv_timeout(Duration::from_secs(1)).unwrap();
        let mut client = TcpStream::connect(peer.address()).unwrap();
        client.write_all(b"POST /jamUnit HTTP/1.1\r\n").unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        match peer.recv_timeout(Duration::from_secs(1)).unwrap() {
            PeerEvent::Failure { raw, .. } => {
                assert_eq!(raw, b"POST /jamUnit HTTP/1.1\r\n");
            }
            event => panic!("unexpected peer event: {event:?}"),
        }
        assert!(matches!(
            peer.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Failed(_)
        ));
    }

    #[test]
    fn ordered_json_registration_and_ping_hold_and_release() {
        let mut registration = script();
        registration.body = br#"{"token":"","lanIp":"10.0.0.0","macAddress":"02:00:00:00:00:01","gitHash":"test-build","canTalkOnWebsocket":"true"}"#.to_vec();
        registration.response_body = br#"{"jamUnit":{"token":"fixture-token"}}"#.to_vec();
        let mut ping = script();
        ping.request_id = "ping".into();
        ping.method = "PUT".into();
        ping.path = "/jamUnit/ping".into();
        ping.body = br#"{"token":"fixture-token","lanIp":"10.0.0.0","macAddress":"02:00:00:00:00:01","gitHash":"test-build"}"#.to_vec();
        let peer = HttpPeer::start_script(
            0,
            vec![
                HttpStep {
                    request: registration,
                    body_match: HttpBodyMatch::Json,
                    hold: true,
                },
                HttpStep {
                    request: ping,
                    body_match: HttpBodyMatch::Json,
                    hold: false,
                },
            ],
        )
        .unwrap();
        peer.recv_timeout(Duration::from_secs(1)).unwrap();
        let body = br#"{"gitHash":"test-build","canTalkOnWebsocket":"true","macAddress":"02:00:00:00:00:01","lanIp":"10.0.0.0","token":""}"#;
        let mut client = TcpStream::connect(peer.address()).unwrap();
        write!(
            client,
            "POST /jamUnit HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .unwrap();
        client.write_all(body).unwrap();
        assert!(
            matches!(peer.recv_timeout(Duration::from_secs(1)).unwrap(), PeerEvent::RequestReceived { request_id, raw, .. } if request_id == "request-1" && raw.ends_with(body))
        );
        assert!(matches!(
            peer.recv_timeout(Duration::from_secs(1)).unwrap(),
            PeerEvent::ResponseHeld { .. }
        ));
        peer.release().unwrap();
        assert!(matches!(
            peer.recv_timeout(Duration::from_secs(1)).unwrap(),
            PeerEvent::ResponseReleased { .. }
        ));
        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        assert!(response.ends_with(br#"{"jamUnit":{"token":"fixture-token"}}"#));

        let mut client = TcpStream::connect(peer.address()).unwrap();
        let body = br#"{"gitHash":"test-build","macAddress":"02:00:00:00:00:01","lanIp":"10.0.0.0","token":"fixture-token"}"#;
        write!(
            client,
            "PUT /jamUnit/ping HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .unwrap();
        client.write_all(body).unwrap();
        assert!(
            matches!(peer.recv_timeout(Duration::from_secs(1)).unwrap(), PeerEvent::RequestReceived { request_id, .. } if request_id == "ping")
        );
        assert!(
            matches!(peer.recv_timeout(Duration::from_secs(1)).unwrap(), PeerEvent::ResponseReleased { request_id, .. } if request_id == "ping")
        );
        assert!(matches!(
            peer.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Completed
        ));
    }

    #[test]
    fn json_matching_rejects_malformed_and_wrong_values() {
        let mut expected = script();
        expected.body = br#"{"a":1,"b":2}"#.to_vec();
        assert_eq!(
            request_matches(
                b"POST /jamUnit HTTP/1.1\r\nContent-Length: 13\r\n\r\n{\"b\":2,\"a\":1}",
                &expected,
                HttpBodyMatch::Json
            ),
            Ok(true)
        );
        assert!(request_matches(
            b"POST /jamUnit HTTP/1.1\r\nContent-Length: 7\r\n\r\n{\"a\":2}",
            &expected,
            HttpBodyMatch::Json
        )
        .is_err());
        assert!(request_matches(
            b"POST /jamUnit HTTP/1.1\r\nContent-Length: 2\r\n\r\n{x",
            &expected,
            HttpBodyMatch::Json
        )
        .is_err());
    }

    #[test]
    fn missing_request_and_unreleased_hold_have_deadlines() {
        for hold in [false, true] {
            let mut short = script();
            short.deadline = Duration::from_millis(100);
            let peer = HttpPeer::start(0, short).unwrap();
            peer.recv_timeout(Duration::from_secs(1)).unwrap();
            let _client = if hold {
                let mut client = TcpStream::connect(peer.address()).unwrap();
                client
                    .write_all(b"POST /jamUnit HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}")
                    .unwrap();
                assert!(matches!(
                    peer.recv_timeout(Duration::from_secs(1)).unwrap(),
                    PeerEvent::RequestReceived { .. }
                ));
                assert!(matches!(
                    peer.recv_timeout(Duration::from_secs(1)).unwrap(),
                    PeerEvent::ResponseHeld { .. }
                ));
                Some(client)
            } else {
                None
            };
            assert!(
                matches!(peer.recv_timeout(Duration::from_secs(1)).unwrap(), PeerEvent::Failure { reason, .. } if reason.contains("deadline"))
            );
            assert!(matches!(
                peer.shutdown(Duration::from_secs(1)).unwrap(),
                PeerExit::Failed(_)
            ));
        }
    }
}
