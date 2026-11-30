use super::*;
use std::io::{Read, Write};
use std::net::TcpStream;

fn next(fixture: &WebsocketFixture, incoming: &mut Vec<u8>) -> Event {
    loop {
        match fixture.recv_timeout(Duration::from_secs(2)).unwrap() {
            FixtureEvent::Observation { event, .. } => return event,
            FixtureEvent::Wire {
                incoming: true,
                raw,
                ..
            } => incoming.extend(raw),
            FixtureEvent::Wire { .. } => {}
            FixtureEvent::Telemetry { .. } => panic!("unexpected telemetry"),
            FixtureEvent::Unexpected { reason, .. } | FixtureEvent::Failure { reason, .. } => {
                panic!("{reason}")
            }
        }
    }
}

fn send_text(client: &mut TcpStream, text: &str) -> Vec<u8> {
    assert!(text.len() < 126);
    let mask = [1, 2, 3, 4];
    let mut raw = vec![0x81, 0x80 | text.len() as u8];
    raw.extend_from_slice(&mask);
    raw.extend(text.bytes().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    client.write_all(&raw).unwrap();
    raw
}

#[test]
fn client_room_events_are_correlated_and_wire_is_preserved() {
    let case = Case::from_json(include_bytes!("../examples/client-duration-hold.json")).unwrap();
    let fixture = WebsocketFixture::from_case(
        &case,
        "ws",
        "client",
        "client-connection",
        Duration::from_secs(4),
    )
    .unwrap();
    let mut wire = Vec::new();
    assert_eq!(next(&fixture, &mut wire).kind, EventKind::WebsocketReady);
    let mut client = TcpStream::connect(fixture.address()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client.write_all(b"GET /primus HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
    let mut response = Vec::new();
    while !response.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        client.read_exact(&mut byte).unwrap();
        response.push(byte[0]);
    }
    let connected = next(&fixture, &mut wire);
    assert_eq!(connected.kind, EventKind::WebsocketConnected);
    assert_eq!(
        connected.correlation_id.as_deref(),
        Some("client-connection")
    );
    let frame = send_text(
        &mut client,
        r#"{"params":{"name":"synthetic","action":"createChatRoom"},"messageId":0,"event":"action"}"#,
    );
    let create = next(&fixture, &mut wire);
    assert_eq!(create.kind, EventKind::WebsocketMessageReceived);
    assert_eq!(create.correlation_id.as_deref(), Some("create-room"));
    assert_eq!(create.peer_actor.as_deref(), Some("client"));
    assert!(wire.ends_with(&frame));
    send_text(
        &mut client,
        r#"{"messageId":1,"room":"synthetic","event":"roomAdd"}"#,
    );
    assert_eq!(
        next(&fixture, &mut wire).correlation_id.as_deref(),
        Some("join-room")
    );
    assert!(matches!(
        fixture.shutdown(Duration::from_secs(1)).unwrap(),
        PeerExit::Completed
    ));
}

#[test]
fn multiple_actors_are_rejected_before_binding() {
    let case = Case::from_json(include_bytes!("../examples/client-event-hold.json")).unwrap();
    let error = match WebsocketFixture::from_case(
        &case,
        "ws",
        "client",
        "client-connection",
        Duration::from_secs(1),
    ) {
        Ok(_) => panic!("multi-connection case unexpectedly accepted"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
}
