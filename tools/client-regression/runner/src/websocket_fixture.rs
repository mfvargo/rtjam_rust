use crate::{Case, Event, EventKind, Fixture, HttpBodyMatch, WebsocketDirection};
use rtjam_regression_peer::websocket::{self, WebSocketPeer};
use rtjam_regression_peer::PeerExit;
use std::io;
use std::net::SocketAddr;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

pub enum FixtureEvent {
    Observation {
        event: Event,
        at: Instant,
    },
    Wire {
        incoming: bool,
        raw: Vec<u8>,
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

pub struct WebsocketFixture {
    peer: WebSocketPeer,
    actor: String,
    peer_actor: String,
    connection_id: String,
}

impl WebsocketFixture {
    /// A single connection only; cases requiring multiple actors remain unsupported.
    pub fn from_case(
        case: &Case,
        actor: &str,
        peer_actor: &str,
        connection_id: &str,
        timeout: Duration,
    ) -> io::Result<Self> {
        let connection = Event {
            actor: actor.to_owned(),
            kind: EventKind::WebsocketConnected,
            correlation_id: Some(connection_id.to_owned()),
            peer_actor: Some(peer_actor.to_owned()),
        };
        case.validate_event(&connection).map_err(io::Error::other)?;
        let Fixture::Websocket {
            port,
            path,
            messages,
            ..
        } = case.fixture(actor).map_err(io::Error::other)?
        else {
            return Err(io::Error::other("not a WebSocket fixture"));
        };
        if messages
            .iter()
            .any(|message| message.peer_actor != peer_actor)
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "multiple WebSocket actors require a multi-connection fixture",
            ));
        }
        let mut expected = Vec::new();
        let mut outbound = Vec::new();
        for message in messages {
            match message.direction {
                WebsocketDirection::Received => {
                    let text = match message.body_match {
                        HttpBodyMatch::Exact => {
                            websocket::TextMatch::Exact(message.payload.clone())
                        }
                        HttpBodyMatch::Json => websocket::TextMatch::Json(
                            serde_json::from_str(&message.payload).map_err(io::Error::other)?,
                        ),
                    };
                    expected.push(websocket::Expectation {
                        id: message.id.clone(),
                        text,
                    });
                }
                WebsocketDirection::Sent => outbound.push(websocket::Outbound {
                    id: message.id.clone(),
                    text: message.payload.clone(),
                }),
            }
        }
        let script = websocket::Script {
            path: path.clone(),
            expected,
            outbound,
            deadline: timeout,
        };
        let peer = WebSocketPeer::start_with_telemetry(
            *port,
            script,
            case.stream_probe
                .as_ref()
                .map(|stream| stream.room.clone())
                .or_else(|| case.status_probe.as_ref().map(|status| status.room.clone())),
        )?;
        Ok(Self {
            peer,
            actor: actor.to_owned(),
            peer_actor: peer_actor.to_owned(),
            connection_id: connection_id.to_owned(),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.peer.address()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<FixtureEvent, RecvTimeoutError> {
        let event = match self.peer.recv_timeout(timeout)? {
            websocket::Event::Ready { at, .. } => {
                self.event(EventKind::WebsocketReady, None, None, at)
            }
            websocket::Event::Connected { at } => self.event(
                EventKind::WebsocketConnected,
                Some(self.connection_id.clone()),
                Some(self.peer_actor.clone()),
                at,
            ),
            websocket::Event::Received { id, at, .. } => self.event(
                EventKind::WebsocketMessageReceived,
                Some(id),
                Some(self.peer_actor.clone()),
                at,
            ),
            websocket::Event::Sent { id, at, .. } => self.event(
                EventKind::WebsocketMessageSent,
                Some(id),
                Some(self.peer_actor.clone()),
                at,
            ),
            websocket::Event::Wire { incoming, raw, at } => {
                FixtureEvent::Wire { incoming, raw, at }
            }
            websocket::Event::Telemetry { text, at } => FixtureEvent::Telemetry { text, at },
            websocket::Event::Unexpected { reason, at } => FixtureEvent::Unexpected { reason, at },
            websocket::Event::Failure { reason, at } => FixtureEvent::Failure { reason, at },
        };
        Ok(event)
    }

    pub fn send(&self, id: &str) -> io::Result<()> {
        self.peer.send(id)
    }

    pub fn shutdown(self, timeout: Duration) -> io::Result<PeerExit> {
        self.peer.shutdown(timeout)
    }

    fn event(
        &self,
        kind: EventKind,
        correlation_id: Option<String>,
        peer_actor: Option<String>,
        at: Instant,
    ) -> FixtureEvent {
        FixtureEvent::Observation {
            event: Event {
                actor: self.actor.clone(),
                kind,
                correlation_id,
                peer_actor,
            },
            at,
        }
    }
}

#[cfg(test)]
#[path = "websocket_fixture_tests.rs"]
mod tests;
