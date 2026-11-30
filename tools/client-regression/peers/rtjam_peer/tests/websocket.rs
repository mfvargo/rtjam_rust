use rtjam_regression_peer::websocket::{
    Event, Expectation, Outbound, Script, TextMatch, WebSocketPeer,
};
use rtjam_regression_peer::PeerExit;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

fn script() -> Script {
    Script {
        path: "/primus".into(),
        expected: vec![
            Expectation {
                id: "create".into(),
                text: TextMatch::Json(
                    serde_json::json!({"event":"action","messageId":0,"params":{"action":"createChatRoom","name":"fixture-token"}}),
                ),
            },
            Expectation {
                id: "pong".into(),
                text: TextMatch::Exact("\"primus::pong::123".into()),
            },
        ],
        outbound: vec![Outbound {
            id: "ping".into(),
            text: "primus::ping::123".into(),
        }],
        deadline: Duration::from_secs(2),
    }
}

fn connect(peer: &WebSocketPeer, path: &str) -> TcpStream {
    let mut client = TcpStream::connect(peer.address()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    write!(client, "GET {path} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
    client
}

fn read_upgrade(client: &mut TcpStream) -> Vec<u8> {
    let mut raw = Vec::new();
    while !raw.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        client.read_exact(&mut byte).unwrap();
        raw.push(byte[0]);
    }
    raw
}

fn masked(text: &str) -> Vec<u8> {
    assert!(text.len() < 126);
    let key = [1, 2, 3, 4];
    let mut wire = vec![0x81, 0x80 | text.len() as u8];
    wire.extend_from_slice(&key);
    wire.extend(text.bytes().enumerate().map(|(i, b)| b ^ key[i % 4]));
    wire
}

fn event(peer: &WebSocketPeer, wire: &mut Vec<u8>) -> Event {
    loop {
        match peer.recv_timeout(Duration::from_secs(1)).unwrap() {
            Event::Wire {
                incoming: true,
                raw,
                ..
            } => wire.extend(raw),
            Event::Wire { .. } => {}
            other => return other,
        }
    }
}

#[test]
fn upgrade_literal_text_and_primus_frames_preserve_wire() {
    let peer = WebSocketPeer::start(0, script()).unwrap();
    let mut wire = Vec::new();
    assert!(matches!(event(&peer, &mut wire), Event::Ready { .. }));
    let mut client = connect(&peer, "/primus");
    let response = read_upgrade(&mut client);
    assert!(String::from_utf8_lossy(&response).contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
    assert!(matches!(event(&peer, &mut wire), Event::Connected { .. }));
    let create = r#"{"params":{"name":"fixture-token","action":"createChatRoom"},"messageId":0,"event":"action"}"#;
    let frame = masked(create);
    client.write_all(&frame).unwrap();
    assert!(
        matches!(event(&peer, &mut wire), Event::Received { id, text, .. } if id == "create" && text == create)
    );
    assert!(wire.ends_with(&frame));
    peer.send("ping").unwrap();
    assert!(
        matches!(event(&peer, &mut wire), Event::Sent { id, text, .. } if id == "ping" && text == "primus::ping::123")
    );
    let mut sent = [0; 19];
    client.read_exact(&mut sent).unwrap();
    assert_eq!(&sent[..2], &[0x81, 17]);
    assert_eq!(&sent[2..], b"primus::ping::123");
    client.write_all(&masked("\"primus::pong::123")).unwrap();
    assert!(
        matches!(event(&peer, &mut wire), Event::Received { id, text, .. } if id == "pong" && text == "\"primus::pong::123")
    );
    assert!(matches!(
        peer.shutdown(Duration::from_secs(1)).unwrap(),
        PeerExit::Completed
    ));
}

#[test]
fn wrong_path_and_unmasked_frame_are_unexpected_with_wire_evidence() {
    for bad_path in [true, false] {
        let peer = WebSocketPeer::start(0, script()).unwrap();
        let mut wire = Vec::new();
        event(&peer, &mut wire);
        let mut client = connect(&peer, if bad_path { "/wrong" } else { "/primus" });
        let _response = read_upgrade(&mut client);
        if !bad_path {
            assert!(matches!(event(&peer, &mut wire), Event::Connected { .. }));
            client.write_all(b"\x81\x02{}").unwrap();
        }
        assert!(matches!(event(&peer, &mut wire), Event::Unexpected { .. }));
        assert!(wire.starts_with(b"GET "));
        if !bad_path {
            assert!(wire.ends_with(b"\x81\x02{}"));
        }
        assert!(matches!(
            peer.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Failed(_)
        ));
    }
}

#[test]
fn missing_message_and_partial_upgrade_are_bounded() {
    let mut deadline_script = script();
    deadline_script.deadline = Duration::from_millis(100);
    let peer = WebSocketPeer::start(0, deadline_script).unwrap();
    let mut wire = Vec::new();
    event(&peer, &mut wire);
    let mut client = connect(&peer, "/primus");
    read_upgrade(&mut client);
    assert!(matches!(event(&peer, &mut wire), Event::Connected { .. }));
    assert!(
        matches!(event(&peer, &mut wire), Event::Failure { reason, .. } if reason.contains("create"))
    );
    assert!(matches!(
        peer.shutdown(Duration::from_secs(1)).unwrap(),
        PeerExit::Failed(_)
    ));
    let peer = WebSocketPeer::start(0, script()).unwrap();
    let mut client = TcpStream::connect(peer.address()).unwrap();
    client.write_all(b"GET /primus HTTP/1.1\r\n").unwrap();
    assert!(matches!(
        peer.shutdown(Duration::from_secs(1)).unwrap(),
        PeerExit::Completed
    ));
}

#[test]
fn mismatched_or_invalid_json_is_reported_as_unexpected() {
    for text in [r#"{"event":"wrong"}"#, "{"] {
        let peer = WebSocketPeer::start(0, script()).unwrap();
        let mut wire = Vec::new();
        event(&peer, &mut wire);
        let mut client = connect(&peer, "/primus");
        read_upgrade(&mut client);
        assert!(matches!(event(&peer, &mut wire), Event::Connected { .. }));
        let frame = masked(text);
        client.write_all(&frame).unwrap();
        assert!(
            matches!(event(&peer, &mut wire), Event::Unexpected { reason, .. } if reason.contains("create"))
        );
        assert!(wire.ends_with(&frame));
        assert!(matches!(
            peer.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Failed(_)
        ));
    }
}
