use crate::{
    invalid, validate_digest, validate_id, validate_local_url_path, Capability, Case, CaseError,
    Event, Fixture,
};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Component, Path};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Actor {
    pub(super) id: String,
    role: Role,
    implementation: Implementation,
    readiness: Vec<Event>,
    #[serde(default)]
    endpoints: Vec<Endpoint>,
    #[serde(default)]
    connections: Vec<EndpointRef>,
    #[serde(default)]
    stimuli: Vec<Stimulus>,
    client: Option<ClientSettings>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Stimulus {
    WebsocketSend {
        endpoint: EndpointRef,
        message_id: String,
        after: Event,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Client,
    Server,
    Peer,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Implementation {
    RtjamSound { manifest_sha256: String },
    Nation2 { artifact_sha256: String },
    Browser { artifact_sha256: String },
    ScriptedPeer { script_sha256: String },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    id: String,
    protocol: Protocol,
    port: u16,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Protocol {
    Http,
    Websocket,
    Udp,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientSettings {
    working_directory: String,
    api: EndpointRef,
    api_base_path: String,
    websocket: EndpointRef,
    websocket_path: String,
    no_loopback: bool,
    audio: Audio,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EndpointRef {
    actor: String,
    endpoint: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Audio {
    fixture: String,
    capture: String,
    playback: String,
}

impl Case {
    pub(super) fn client_probe_no_loopback(&self) -> bool {
        self.actors.len() == 1
            && self.actors[0]
                .client
                .as_ref()
                .is_some_and(|settings| settings.no_loopback)
    }

    pub(crate) fn single_client_probe_info(&self) -> Result<(&str, &[Event]), &'static str> {
        if self.actors.len() != 1 {
            return Err("client probe requires exactly one actor");
        }
        let actor = &self.actors[0];
        if !matches!(actor.implementation, Implementation::RtjamSound { .. })
            || actor.client.is_none()
            || !actor.stimuli.is_empty()
            || !actor.connections.is_empty()
            || !actor.endpoints.is_empty()
        {
            return Err("client probe supports one unadorned rtjam_sound actor");
        }
        Ok((&actor.id, &actor.readiness))
    }

    /// Resolve a validated client's configured fixture endpoints for a future worker.
    pub fn client_launch(
        &self,
        endpoints: &HashMap<String, SocketAddr>,
    ) -> io::Result<crate::client_actor::ClientLaunch> {
        let mut clients = self.actors.iter().filter_map(|actor| {
            if matches!(actor.implementation, Implementation::RtjamSound { .. }) {
                actor.client.as_ref().map(|settings| (actor, settings))
            } else {
                None
            }
        });
        let (actor, client) = clients
            .next()
            .ok_or_else(|| io::Error::other("case has no rtjam client"))?;
        if clients.next().is_some() {
            return Err(io::Error::other("case has multiple rtjam clients"));
        }
        let address = |reference: &EndpointRef| -> io::Result<SocketAddr> {
            let address = *endpoints.get(&reference.actor).ok_or_else(|| {
                io::Error::other(format!("endpoint {} is not bound", reference.actor))
            })?;
            if address.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) || address.port() == 0 {
                return Err(io::Error::other(
                    "client endpoints must be bound IPv4 loopback",
                ));
            }
            Ok(address)
        };
        let api = address(&client.api)?;
        let websocket = address(&client.websocket)?;
        Ok(crate::client_actor::ClientLaunch {
            actor: actor.id.clone(),
            working_directory: client.working_directory.clone(),
            api_url: format!("http://{api}{}", client.api_base_path),
            websocket_url: format!("ws://{websocket}{}", client.websocket_path),
            no_loopback: client.no_loopback,
            capture: client.audio.capture.clone(),
            playback: client.audio.playback.clone(),
        })
    }

    pub(super) fn validate_actors(
        &self,
        capabilities: &HashSet<Capability>,
        fixture_ports: &HashSet<u16>,
    ) -> Result<(), CaseError> {
        if self.actors.is_empty() {
            return Ok(());
        }
        if !capabilities.contains(&Capability::LocalActorsV1) {
            return Err(invalid("actors require local_actors_v1"));
        }
        let mut ids: HashSet<&str> = self.fixtures.iter().map(Fixture::id).collect();
        let mut tcp_ports: HashMap<u16, &str> = fixture_ports
            .iter()
            .map(|port| (*port, "fixture"))
            .collect();
        let mut udp_ports = HashSet::new();
        let mut directories = Vec::new();
        let mut rtjam_clients = 0;
        for actor in &self.actors {
            validate_id("actor id", &actor.id)?;
            if !ids.insert(&actor.id) {
                return Err(invalid(format!("duplicate actor id: {}", actor.id)));
            }
            match (&actor.role, &actor.implementation, &actor.client) {
                (
                    Role::Client | Role::Peer,
                    Implementation::RtjamSound { manifest_sha256 },
                    Some(client),
                ) => {
                    validate_digest("actor manifest_sha256", manifest_sha256)?;
                    if manifest_sha256 != &self.artifact.manifest_sha256 {
                        return Err(invalid(
                            "rtjam actor manifest must match the selected artifact",
                        ));
                    }
                    if !capabilities.contains(&Capability::RtjamClientV1)
                        || !capabilities.contains(&Capability::VirtualAudioV1)
                    {
                        return Err(invalid(
                            "rtjam actor requires rtjam_client_v1 and virtual_audio_v1",
                        ));
                    }
                    rtjam_clients += 1;
                    validate_working_directory(&client.working_directory)?;
                    let directory = Path::new(&client.working_directory);
                    if directories.iter().any(|other: &&Path| {
                        directory.starts_with(other) || other.starts_with(directory)
                    }) {
                        return Err(invalid("client working directories overlap"));
                    }
                    directories.push(directory);
                    validate_local_url_path("API base path", &client.api_base_path, true)?;
                    validate_local_url_path("WebSocket path", &client.websocket_path, false)?;
                    let _ = client.no_loopback;
                    if !["hw:Loopback,0,0", "hw:Loopback,1,0"]
                        .contains(&client.audio.capture.as_str())
                        || !["hw:Loopback,0,1", "hw:Loopback,1,1"]
                            .contains(&client.audio.playback.as_str())
                    {
                        return Err(invalid(
                            "client audio must use named test-only Loopback endpoints",
                        ));
                    }
                    let Fixture::Audio {
                        feeder_pcm,
                        recorder_pcm,
                        ..
                    } = self.fixture(&client.audio.fixture)?
                    else {
                        return Err(invalid("client audio fixture is not an audio fixture"));
                    };
                    if Self::opposite_pcm(feeder_pcm) != Some(client.audio.capture.as_str())
                        || Self::opposite_pcm(recorder_pcm) != Some(client.audio.playback.as_str())
                    {
                        return Err(invalid("client and fixture PCM endpoints are not paired"));
                    }
                    if !self.endpoint_matches(&client.api, Protocol::Http)
                        || !self.endpoint_matches(&client.websocket, Protocol::Websocket)
                    {
                        return Err(invalid(
                            "client endpoint reference is missing or has the wrong protocol",
                        ));
                    }
                    if let Ok(Fixture::Websocket { path, .. }) =
                        self.fixture(&client.websocket.actor)
                    {
                        if path != &client.websocket_path {
                            return Err(invalid("client and fixture WebSocket paths differ"));
                        }
                    }
                }
                (Role::Server, Implementation::Nation2 { artifact_sha256 }, None)
                | (Role::Peer, Implementation::Browser { artifact_sha256 }, None) => {
                    validate_digest("actor artifact_sha256", artifact_sha256)?;
                }
                (
                    Role::Server | Role::Peer,
                    Implementation::ScriptedPeer { script_sha256 },
                    None,
                ) => {
                    validate_digest("actor script_sha256", script_sha256)?;
                }
                _ => {
                    return Err(invalid(
                        "actor role, implementation and client settings are incompatible",
                    ))
                }
            }
            if actor.readiness.is_empty() {
                return Err(invalid(format!(
                    "actor {} requires a readiness predicate",
                    actor.id
                )));
            }
            let mut endpoint_ids = HashSet::new();
            let mut websocket_count = 0;
            for endpoint in &actor.endpoints {
                validate_id("endpoint id", &endpoint.id)?;
                if !endpoint_ids.insert(&endpoint.id) {
                    return Err(invalid(format!(
                        "duplicate endpoint for actor {}",
                        actor.id
                    )));
                }
                if endpoint.protocol == Protocol::Websocket {
                    websocket_count += 1;
                }
                if endpoint.port == 0 {
                    continue;
                }
                if endpoint.protocol == Protocol::Udp {
                    if !udp_ports.insert(endpoint.port) {
                        return Err(invalid(format!("duplicate UDP port: {}", endpoint.port)));
                    }
                } else if let Some(owner) = tcp_ports.insert(endpoint.port, &actor.id) {
                    if owner != actor.id {
                        return Err(invalid(format!("duplicate TCP port: {}", endpoint.port)));
                    }
                }
            }
            if websocket_count > 1 {
                return Err(invalid("an actor may have only one WebSocket endpoint"));
            }
        }
        if rtjam_clients > 1 {
            return Err(invalid(
                "only one rtjam client may use UDP port 9991 in this namespace",
            ));
        }
        if rtjam_clients != 0 && udp_ports.contains(&9991) {
            return Err(invalid("UDP port 9991 is reserved for the rtjam client"));
        }
        for actor in &self.actors {
            let mut connections = HashSet::new();
            for connection in &actor.connections {
                if connection.actor == actor.id
                    || !connections.insert((&connection.actor, &connection.endpoint))
                    || ![Protocol::Http, Protocol::Websocket, Protocol::Udp]
                        .iter()
                        .any(|protocol| self.endpoint_matches(connection, *protocol))
                {
                    return Err(invalid(format!(
                        "invalid connection for actor {}",
                        actor.id
                    )));
                }
            }
            for event in &actor.readiness {
                self.validate_event(event)?;
            }
            let mut messages = HashSet::new();
            for stimulus in &actor.stimuli {
                let Stimulus::WebsocketSend {
                    endpoint,
                    message_id,
                    after,
                } = stimulus;
                validate_id("stimulus message_id", message_id)?;
                self.validate_event(after)?;
                if !messages.insert((&endpoint.actor, &endpoint.endpoint, message_id))
                    || !self.actor_connects_websocket(&actor.id, &endpoint.actor)
                    || !self.endpoint_matches(endpoint, Protocol::Websocket)
                {
                    return Err(invalid(format!(
                        "invalid WebSocket stimulus for actor {}",
                        actor.id
                    )));
                }
                let Fixture::Websocket { messages, .. } = self.fixture(&endpoint.actor)? else {
                    return Err(invalid(
                        "WebSocket stimulus currently requires a scripted fixture",
                    ));
                };
                if !messages.iter().any(|message| {
                    message.id == *message_id
                        && message.peer_actor == actor.id
                        && message.direction == crate::WebsocketDirection::Received
                }) {
                    return Err(invalid(
                        "WebSocket stimulus does not match a received fixture message",
                    ));
                }
                if let crate::Release::ObservedEvent { event, .. } = &self.schedule.release {
                    let crate::Action::HoldHttpResponse {
                        actor: hold_actor, ..
                    } = &self.schedule.arm;
                    if event.actor == endpoint.actor
                        && event.kind == crate::EventKind::WebsocketMessageReceived
                        && event.peer_actor.as_deref() == Some(&actor.id)
                        && event.correlation_id.as_deref() == Some(message_id)
                        && after.actor == *hold_actor
                        && after.kind == crate::EventKind::HttpResponseReleased
                    {
                        return Err(invalid(
                            "WebSocket stimulus depends on the response it releases",
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn endpoint_matches(&self, reference: &EndpointRef, protocol: Protocol) -> bool {
        self.fixtures.iter().any(|fixture| match fixture {
            Fixture::Http { id, .. } => {
                id == &reference.actor && reference.endpoint == "http" && protocol == Protocol::Http
            }
            Fixture::Websocket { id, .. } => {
                id == &reference.actor
                    && reference.endpoint == "websocket"
                    && protocol == Protocol::Websocket
            }
            Fixture::TestDriver { .. } | Fixture::Audio { .. } => false,
        }) || self.actors.iter().any(|actor| {
            actor.id == reference.actor
                && actor.endpoints.iter().any(|endpoint| {
                    endpoint.id == reference.endpoint && endpoint.protocol == protocol
                })
        })
    }

    fn opposite_pcm(pcm: &str) -> Option<&'static str> {
        match pcm {
            "hw:Loopback,0,0" => Some("hw:Loopback,1,0"),
            "hw:Loopback,1,0" => Some("hw:Loopback,0,0"),
            "hw:Loopback,0,1" => Some("hw:Loopback,1,1"),
            "hw:Loopback,1,1" => Some("hw:Loopback,0,1"),
            _ => None,
        }
    }

    pub(super) fn has_rtjam_client(&self) -> bool {
        self.actors
            .iter()
            .any(|actor| matches!(actor.implementation, Implementation::RtjamSound { .. }))
    }

    pub(super) fn actor_has_websocket(&self, id: &str) -> bool {
        self.actors.iter().any(|actor| {
            actor.id == id
                && actor
                    .endpoints
                    .iter()
                    .any(|endpoint| endpoint.protocol == Protocol::Websocket)
        })
    }

    pub(super) fn has_websocket_actor(&self) -> bool {
        self.actors.iter().any(|actor| {
            actor
                .endpoints
                .iter()
                .any(|endpoint| endpoint.protocol == Protocol::Websocket)
        })
    }

    pub(super) fn actor_connects_websocket(&self, actor_id: &str, server_id: &str) -> bool {
        self.actors
            .iter()
            .find(|actor| actor.id == actor_id)
            .is_some_and(|actor| {
                let configured_client = actor.client.as_ref().is_some_and(|client| {
                    client.websocket.actor == server_id
                        && self.endpoint_matches(&client.websocket, Protocol::Websocket)
                });
                configured_client
                    || actor.connections.iter().any(|connection| {
                        connection.actor == server_id
                            && self.endpoint_matches(connection, Protocol::Websocket)
                    })
            })
    }

    pub(super) fn websocket_depends_on_held_response(
        &self,
        event: &Event,
        http_actor: &str,
    ) -> bool {
        self.actors.iter().any(|actor| {
            let Some(client) = &actor.client else {
                return false;
            };
            if client.api.actor != http_actor
                || client.websocket.actor != event.actor
                || event.peer_actor.as_deref() != Some(actor.id.as_str())
            {
                return false;
            }
            let crate::Action::HoldHttpResponse { request_id, .. } = &self.schedule.arm;
            matches!(self.fixture(http_actor),
            Ok(Fixture::Http { request_id: initial_id, request, subsequent, .. })
            if {
                let registration = format!("{}jamUnit", client.api_base_path);
                let initial_id = initial_id.as_deref().unwrap_or(request_id);
                let held_index = std::iter::once(initial_id)
                    .chain(subsequent.iter().map(|exchange| exchange.request_id.as_str()))
                    .position(|id| id == request_id);
                let registration_index = std::iter::once(request.path.as_str())
                    .chain(subsequent.iter().map(|exchange| exchange.request.path.as_str()))
                    .position(|path| path == registration);
                matches!((held_index, registration_index),
                    (Some(held), Some(registration)) if registration >= held)
            })
        })
    }
}

fn validate_working_directory(value: &str) -> Result<(), CaseError> {
    let path = Path::new(value);
    if value.is_empty()
        || value
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b'\\')
        || !path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
        || value
            .split('/')
            .any(|component| component.is_empty() || component == ".")
    {
        return Err(invalid(
            "working_directory must be a case-relative directory",
        ));
    }
    Ok(())
}
