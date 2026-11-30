use super::*;
use crate::evidence::{verify_blob, RawEvidence};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream, UdpSocket};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

static NEXT: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
enum Scenario {
    EarlyExit,
    MissingStatus,
    CaptureFailure,
}

struct TestEnvironment {
    scenario: Scenario,
    socket: Option<UdpSocket>,
    sender: SocketAddr,
    started: Arc<AtomicBool>,
    driver: Option<JoinHandle<io::Result<()>>>,
    requests: [(String, String, String); 2],
}

impl ClientEnvironment for TestEnvironment {
    type Control = SimulatedPcm;

    fn audio_trace(&self, _: &Case) -> bool {
        false
    }

    fn start_audio(
        &mut self,
        _: &Case,
        _: &str,
        output: &Path,
        _: Duration,
    ) -> io::Result<AudioFixture> {
        AudioFixture::simulated_capture(output, matches!(self.scenario, Scenario::CaptureFailure))
    }

    fn udp_addresses(&self, _: u16) -> io::Result<(u16, SocketAddr)> {
        Ok((0, self.sender))
    }

    fn open_pcm(&mut self) -> Result<Self::Control, Failure> {
        Ok(SimulatedPcm(self.started.clone()))
    }

    fn start_client(
        &mut self,
        _: &ClientLaunch,
        _: &Path,
        http: SocketAddr,
        websocket: SocketAddr,
        udp: Option<SocketAddr>,
    ) -> io::Result<ClientProcess> {
        let udp = udp.ok_or_else(|| io::Error::other("missing test UDP peer"))?;
        let socket = self
            .socket
            .take()
            .ok_or_else(|| io::Error::other("missing test socket"))?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        if matches!(self.scenario, Scenario::EarlyExit) {
            send_udp(&socket, udp)?;
        } else {
            let requests = self.requests.clone();
            self.driver = Some(thread::spawn(move || {
                drive_client(http, websocket, udp, socket, requests)
            }));
        }
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            if matches!(self.scenario, Scenario::EarlyExit) {
                "printf early-exit; exit 17"
            } else {
                "printf running-client; exec /bin/sleep 15"
            },
        ]);
        let process = ClientProcess::start(command)?;
        self.started.store(true, Ordering::Release);
        Ok(process)
    }
}

struct SimulatedPcm(Arc<AtomicBool>);

impl PcmControl for SimulatedPcm {
    fn free_subdevices(&self, _: u32, _: Direction) -> Result<(u32, u32), Failure> {
        Ok((1, u32::from(!self.0.load(Ordering::Acquire))))
    }
}

fn send_udp(socket: &UdpSocket, peer: SocketAddr) -> io::Result<()> {
    socket.send_to(&[0; 28], peer)?;
    let mut reply = [0; 1024];
    socket.recv_from(&mut reply)?;
    Ok(())
}

fn request(address: SocketAddr, spec: &(String, String, String)) -> io::Result<TcpStream> {
    let mut socket = TcpStream::connect(address)?;
    socket.set_read_timeout(Some(Duration::from_secs(8)))?;
    write!(
        socket,
        "{} {} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{}",
        spec.0,
        spec.1,
        spec.2.len(),
        spec.2
    )?;
    Ok(socket)
}

fn send_text(socket: &mut TcpStream, text: &str) -> io::Result<()> {
    assert!(text.len() < 126);
    let mask = [1, 2, 3, 4];
    let mut frame = vec![0x81, 0x80 | text.len() as u8];
    frame.extend_from_slice(&mask);
    frame.extend(text.bytes().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    socket.write_all(&frame)
}

fn drive_client(
    http: SocketAddr,
    websocket: SocketAddr,
    udp: SocketAddr,
    sender: UdpSocket,
    requests: [(String, String, String); 2],
) -> io::Result<()> {
    let mut registration = request(http, &requests[0])?;
    let mut response = Vec::new();
    registration.read_to_end(&mut response)?;
    if !response.starts_with(b"HTTP/1.1 200") {
        return Err(io::Error::other("registration did not succeed"));
    }

    let mut ws = TcpStream::connect(websocket)?;
    ws.set_read_timeout(Some(Duration::from_secs(8)))?;
    ws.write_all(b"GET /primus HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n")?;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        ws.read_exact(&mut byte)?;
        header.push(byte[0]);
    }
    if !header.starts_with(b"HTTP/1.1 101") {
        return Err(io::Error::other("WebSocket upgrade failed"));
    }
    send_text(
        &mut ws,
        r#"{"event":"action","messageId":0,"params":{"action":"createChatRoom","name":"synthetic"}}"#,
    )?;
    send_text(
        &mut ws,
        r#"{"event":"roomAdd","room":"synthetic","messageId":1}"#,
    )?;
    let _ping = request(http, &requests[1])?;

    let mut first_frame = [0; 2];
    ws.read_exact(&mut first_frame)?;
    if first_frame[0] != 0x81 || first_frame[1] >= 126 {
        return Err(io::Error::other("unexpected connect command frame"));
    }
    let mut payload = vec![0; first_frame[1] as usize];
    ws.read_exact(&mut payload)?;
    send_udp(&sender, udp)?;

    let mut remaining = Vec::new();
    match ws.read_to_end(&mut remaining) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => Ok(()),
        Err(error) => Err(error),
    }
}

#[derive(Default)]
struct TestRecorder {
    events: Vec<(String, String, Value)>,
}

impl Recorder for TestRecorder {
    fn record(&mut self, actor: &str, event: &str, details: &Value) -> io::Result<()> {
        self.events
            .push((actor.into(), event.into(), details.clone()));
        Ok(())
    }
}

impl TestRecorder {
    fn has(&self, actor: &str, event: &str) -> bool {
        self.events.iter().any(|(a, e, _)| a == actor && e == event)
    }

    fn fixture_event(&self, kind: &str, id: &str) -> bool {
        self.events.iter().any(|(_, event, details)| {
            event == "fixture_event"
                && details["event"]["kind"] == kind
                && details["event"]["correlation_id"] == id
        })
    }

    fn verify_raw(&self, output: &Path, event: &str) {
        let details = &self.events.iter().find(|(_, e, _)| e == event).unwrap().2;
        let raw: RawEvidence = serde_json::from_value(details["raw"].clone()).unwrap();
        verify_blob(output, &raw).unwrap();
    }
}

fn run_failure(scenario: Scenario) {
    let mut descriptor: Value =
        serde_json::from_slice(include_bytes!("../examples/client-stream.json")).unwrap();
    descriptor["deadlines_ms"] =
        json!({"startup": 5000, "scenario": 8000, "observation": 4000, "teardown": 3000});
    descriptor["schedule"]["release"]["milliseconds"] = json!(50);
    descriptor["schedule"]["release"]["tolerance_ms"] = json!(1000);
    descriptor["stream_probe"]["connect_budget_ms"] = json!(3000);
    descriptor["stream_probe"]["warmup_ms"] = json!(500);
    descriptor["stream_probe"]["baseline_ms"] = json!(1700);
    descriptor["stream_probe"]["settle_ms"] = json!(500);
    descriptor["stream_probe"]["muted_ms"] = json!(1000);
    let request = |value: &Value| {
        (
            value["method"].as_str().unwrap().to_owned(),
            value["path"].as_str().unwrap().to_owned(),
            value["body"].as_str().unwrap().to_owned(),
        )
    };
    let requests = [
        request(&descriptor["fixtures"][0]["request"]),
        request(&descriptor["fixtures"][0]["subsequent"][0]["request"]),
    ];
    let case = Case::from_json(&serde_json::to_vec(&descriptor).unwrap()).unwrap();
    let output = std::env::temp_dir().join(format!(
        "client-orchestration-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&output).unwrap();
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let sender = socket.local_addr().unwrap();
    let mut environment = TestEnvironment {
        scenario,
        socket: Some(socket),
        sender,
        started: Arc::new(AtomicBool::new(false)),
        driver: None,
        requests,
    };
    let mut recorder = TestRecorder::default();
    let (outcome, cleanup) = execute_with(
        &case,
        &output,
        &mut recorder,
        Instant::now(),
        &mut environment,
    )
    .unwrap();
    if let Some(driver) = environment.driver.take() {
        driver.join().unwrap().unwrap();
    }
    assert!(matches!(cleanup, Cleanup::Verified));
    assert!(recorder.has("client", "process_stopped"));
    assert!(recorder.has("http", "peer_stopped"));
    assert!(recorder.has("websocket", "peer_stopped"));
    recorder.verify_raw(&output, "datagrams");
    recorder.verify_raw(&output, "datagram_index");
    let index: Value =
        serde_json::from_slice(&std::fs::read(output.join("udp-index.json")).unwrap()).unwrap();
    assert!(index
        .as_array()
        .unwrap()
        .iter()
        .any(|record| record["direction"] == "received"));
    let address: SocketAddr = recorder
        .events
        .iter()
        .find(|(actor, event, _)| actor == "udp" && event == "ready")
        .unwrap()
        .2["address"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(UdpSocket::bind(address).is_ok());
    match scenario {
        Scenario::EarlyExit => {
            assert_eq!(outcome.code, ResultCode::HarnessError);
            assert!(outcome
                .reason
                .contains("client exited before observations completed"));
            assert_eq!(
                std::fs::read(output.join("client-stdout.bin")).unwrap(),
                b"early-exit"
            );
        }
        Scenario::CaptureFailure => {
            assert_eq!(outcome.code, ResultCode::HarnessError);
            assert!(outcome
                .reason
                .contains("audio fixture: injected PCM capture failure"));
            assert!(recorder.has("audio", "worker_failure"));
            assert!(recorder.has("udp", "first_packet_observed"));
            assert!(recorder.has("audio", "steady_capture_issued"));
        }
        Scenario::MissingStatus => {
            assert_eq!(outcome.code, ResultCode::CaseTimeout);
            assert!(outcome
                .reason
                .contains("client observation deadline expired"));
            assert!(recorder.fixture_event("http_response_released", "ping-1"));
            assert!(recorder.fixture_event("websocket_message_sent", "mute"));
            assert!(recorder.fixture_event("audio_capture_recorded", "capture-1"));
            assert!(!recorder.has("ws", "telemetry"));
            for expectation in &case.expectations {
                let Expectation::EventOccurs { event, .. } = expectation;
                assert!(recorder.events.iter().any(|(_, kind, details)| {
                    kind == "fixture_event"
                        && serde_json::from_value::<Event>(details["event"].clone())
                            .ok()
                            .as_ref()
                            == Some(event)
                }));
            }
            let capture = recorder
                .events
                .iter()
                .find(|(_, kind, details)| {
                    kind == "fixture_event" && details["event"]["kind"] == "audio_capture_recorded"
                })
                .unwrap();
            let raw: RawEvidence = serde_json::from_value(capture.2["raw"].clone()).unwrap();
            verify_blob(&output, &raw).unwrap();
        }
    }
    std::fs::remove_dir_all(output).unwrap();
}

#[test]
fn early_client_exit_tears_down_acquired_resources() {
    run_failure(Scenario::EarlyExit);
}

#[test]
fn missing_post_mute_status_times_out_and_tears_down() {
    run_failure(Scenario::MissingStatus);
}

#[test]
fn capture_failure_tears_down_and_preserves_udp_evidence() {
    run_failure(Scenario::CaptureFailure);
}
