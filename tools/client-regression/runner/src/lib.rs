use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;

mod actors;
pub mod audio_fixture;
pub mod audio_fixture_probe;
pub mod audio_host;
pub mod audio_pcm;
pub mod audio_probe;
pub mod client_actor;
mod client_evidence;
mod client_stream;
mod client_worker;
pub mod evidence;
pub mod fixture_selftest;
pub mod host_audio;
pub mod http_fixture;
pub mod journal;
pub mod lease;
pub mod network_identity;
pub mod peer_selftest;
mod report;
pub mod schedule;
pub mod signal;
mod stream_schedule;
pub mod supervisor;
pub mod websocket_fixture;
pub mod worker;

#[derive(Debug)]
pub struct CaseError(String);

impl fmt::Display for CaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CaseError {}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultCode {
    Passed,
    BehaviorMismatch,
    ReferenceUnstable,
    Blocked,
    HarnessError,
    CaseTimeout,
    CleanupFailure,
}

fn invalid(message: impl Into<String>) -> CaseError {
    CaseError(message.into())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    schema_version: u32,
    case_id: String,
    attempt_id: String,
    area: String,
    tier: Tier,
    priority: Priority,
    artifact: Artifact,
    environment: Environment,
    requires: Vec<Capability>,
    fixtures: Vec<Fixture>,
    #[serde(default)]
    actors: Vec<actors::Actor>,
    readiness: Vec<Event>,
    schedule: Schedule,
    expectations: Vec<Expectation>,
    evidence: Vec<Evidence>,
    cleanup: Cleanup,
    deadlines_ms: Deadlines,
    #[serde(default)]
    stream_probe: Option<client_stream::StreamProbe>,
    #[serde(default)]
    status_probe: Option<client_worker::StatusProbe>,
    #[serde(default)]
    instrumentation: Instrumentation,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Instrumentation {
    audio_trace: bool,
}

impl Default for Instrumentation {
    fn default() -> Self {
        Self { audio_trace: true }
    }
}

#[derive(Debug, Deserialize)]
enum Tier {
    R1,
    R2,
    R3,
    R4,
}

#[derive(Debug, Deserialize)]
enum Priority {
    P0,
    P1,
    P2,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    role: ArtifactRole,
    manifest_sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ArtifactRole {
    Reference,
    Candidate,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Environment {
    image_sha256: String,
    network: Network,
    filesystem: Filesystem,
    synthetic_mac: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Network {
    LoopbackOnly,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Filesystem {
    CaseOwned,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Capability {
    HttpResponseHoldV1,
    TestDriverEventsV1,
    LocalActorsV1,
    RtjamClientV1,
    VirtualAudioV1,
    WebsocketPeerV1,
    HttpJsonMatchingV1,
    UdpStreamingV1,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Fixture {
    Http {
        id: String,
        port: u16,
        #[serde(default)]
        request_id: Option<String>,
        request: HttpRequest,
        response: HttpResponse,
        #[serde(default)]
        subsequent: Vec<HttpExchange>,
    },
    TestDriver {
        id: String,
        #[serde(default = "default_true")]
        emit_continue: bool,
    },
    Websocket {
        id: String,
        port: u16,
        path: String,
        messages: Vec<WebsocketMessage>,
        #[serde(default)]
        send_after_http_hold: Option<String>,
    },
    Audio {
        id: String,
        feeder_pcm: String,
        recorder_pcm: String,
        capture_id: String,
        capture_frames: u64,
        input: AudioInput,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum AudioInput {
    Sequence { cable: AudioCable, first_frame: u64 },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AudioCable {
    A,
    B,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WebsocketMessage {
    id: String,
    direction: WebsocketDirection,
    peer_actor: String,
    payload: String,
    #[serde(default)]
    body_match: HttpBodyMatch,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum WebsocketDirection {
    Received,
    Sent,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HttpRequest {
    method: String,
    path: String,
    body: String,
    #[serde(default)]
    body_match: HttpBodyMatch,
}

#[derive(Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum HttpBodyMatch {
    #[default]
    Exact,
    Json,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HttpResponse {
    status: u16,
    body: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HttpExchange {
    request_id: String,
    request: HttpRequest,
    response: HttpResponse,
}

impl Fixture {
    fn id(&self) -> &str {
        match self {
            Self::Http { id, .. }
            | Self::TestDriver { id, .. }
            | Self::Websocket { id, .. }
            | Self::Audio { id, .. } => id,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub actor: String,
    pub kind: EventKind,
    pub correlation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_actor: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    HttpReady,
    HttpRequestReceived,
    HttpResponseHeld,
    HttpResponseReleased,
    TestDriverReady,
    TestDriverContinue,
    ActorReady,
    ActorExited,
    WebsocketReady,
    WebsocketConnected,
    WebsocketMessageReceived,
    WebsocketMessageSent,
    AudioReady,
    AudioCaptureRecorded,
}

impl EventKind {
    fn needs_correlation(self) -> bool {
        !matches!(
            self,
            Self::HttpReady
                | Self::TestDriverReady
                | Self::ActorReady
                | Self::ActorExited
                | Self::WebsocketReady
                | Self::AudioReady
        )
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Schedule {
    arm: Action,
    release: Release,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    HoldHttpResponse { actor: String, request_id: String },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Release {
    Elapsed {
        milliseconds: u64,
        tolerance_ms: u64,
    },
    ObservedEvent {
        event: Event,
        wait_deadline_ms: u64,
        on_missing: MissingEvent,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum MissingEvent {
    CaseTimeout,
    HarnessError,
    BehaviorMismatch,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Expectation {
    EventOccurs { event: Event, oracle_id: String },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Evidence {
    Journal,
    Http,
    Websocket,
    Process,
    Audio,
    Udp,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cleanup {
    owner: CleanupOwner,
    held_response: HeldResponseCleanup,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CleanupOwner {
    Runner,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum HeldResponseCleanup {
    Close,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Deadlines {
    startup: u64,
    scenario: u64,
    observation: u64,
    teardown: u64,
}

impl Case {
    /// Parse and validate a case without touching host resources or launching processes.
    pub fn from_json(input: &[u8]) -> Result<Self, CaseError> {
        let case: Self = serde_json::from_slice(input)
            .map_err(|error| invalid(format!("invalid JSON case: {error}")))?;
        case.validate()?;
        Ok(case)
    }

    pub fn case_id(&self) -> &str {
        &self.case_id
    }

    /// Requirements understood by the descriptor but not executable by the current tool.
    pub fn execution_blockers(&self) -> Vec<&'static str> {
        let mut blockers = Vec::new();
        for capability in &self.requires {
            let reason = match capability {
                Capability::HttpResponseHoldV1
                | Capability::TestDriverEventsV1
                | Capability::HttpJsonMatchingV1 => continue,
                Capability::LocalActorsV1 => "local actor supervision is not implemented",
                Capability::RtjamClientV1 => "real client execution is not implemented",
                Capability::VirtualAudioV1 => "virtual audio fixtures are not implemented",
                Capability::WebsocketPeerV1 => "WebSocket fixtures are not implemented",
                Capability::UdpStreamingV1 => {
                    "UDP streaming is not implemented by the general runner"
                }
            };
            blockers.push(reason);
        }
        let Action::HoldHttpResponse { actor, .. } = &self.schedule.arm;
        if self
            .fixtures
            .iter()
            .any(|fixture| matches!(fixture, Fixture::Http { id, .. } if id != actor))
        {
            blockers.push("multiple HTTP fixtures are not implemented");
        }
        blockers
    }

    /// The experimental client probe supports a single client and bounded hold cases.
    pub fn client_probe_blockers(&self) -> Vec<&'static str> {
        let mut blockers = Vec::new();
        let client_id = match self.single_client_probe_info() {
            Ok((id, _)) => Some(id),
            Err(reason) => {
                blockers.push(reason);
                None
            }
        };
        let scheduled_ws = self.fixtures.iter().find_map(|fixture| match fixture {
            Fixture::Websocket {
                send_after_http_hold: Some(id),
                ..
            } => Some(id.as_str()),
            _ => None,
        });
        match &self.schedule.release {
            Release::Elapsed { .. }
                if scheduled_ws.is_some()
                    && self.stream_probe.is_none()
                    && self.status_probe.is_none() =>
            {
                blockers
                    .push("client probe WebSocket stimulus requires an observed WebSocket release");
            }
            Release::ObservedEvent { event, .. }
                if scheduled_ws.is_none()
                    || event.kind != EventKind::WebsocketMessageReceived
                    || event.peer_actor.as_deref() != client_id
                    || !matches!(
                        self.fixture(&event.actor),
                        Ok(Fixture::Websocket {
                            send_after_http_hold: Some(_),
                            ..
                        })
                    ) =>
            {
                blockers.push("client probe event release requires a scheduled WebSocket stimulus and client message");
            }
            _ => {}
        }
        for capability in &self.requires {
            if matches!(capability, Capability::TestDriverEventsV1) {
                blockers.push("client probe does not run test drivers");
            }
            if matches!(capability, Capability::UdpStreamingV1) && self.stream_probe.is_none() {
                blockers.push("UDP streaming requires a stream probe");
            }
        }
        if self.fixtures.len() != 3
            || self
                .fixtures
                .iter()
                .filter(|f| matches!(f, Fixture::Http { .. }))
                .count()
                != 1
            || self
                .fixtures
                .iter()
                .filter(|f| matches!(f, Fixture::Websocket { .. }))
                .count()
                != 1
            || self
                .fixtures
                .iter()
                .filter(|f| matches!(f, Fixture::Audio { .. }))
                .count()
                != 1
        {
            blockers.push("client probe requires one HTTP, WebSocket and audio fixture");
        }
        if self.fixtures.iter().any(|fixture| match fixture {
            Fixture::Websocket {
                messages,
                send_after_http_hold,
                ..
            } => messages.iter().any(|message| {
                Some(message.peer_actor.as_str()) != client_id
                    || (message.direction == WebsocketDirection::Sent
                        && Some(message.id.as_str()) != send_after_http_hold.as_deref()
                        && self.stream_probe.as_ref().is_none_or(|stream| {
                            message.id != stream.mute_message
                                && stream
                                    .recovery
                                    .as_ref()
                                    .is_none_or(|recovery| message.id != recovery.message)
                        }))
            }),
            _ => false,
        }) {
            blockers.push("client probe supports only its single client's messages and one scheduled outbound message");
        }
        blockers
    }

    fn validate(&self) -> Result<(), CaseError> {
        if self.schema_version != 1 {
            return Err(invalid(format!(
                "unsupported schema_version: {}",
                self.schema_version
            )));
        }
        for (label, value) in [
            ("case_id", self.case_id.as_str()),
            ("attempt_id", self.attempt_id.as_str()),
            ("area", self.area.as_str()),
        ] {
            validate_id(label, value)?;
        }
        let _ = (&self.tier, &self.priority, &self.artifact.role);
        validate_digest("artifact.manifest_sha256", &self.artifact.manifest_sha256)?;
        validate_digest("environment.image_sha256", &self.environment.image_sha256)?;
        let _ = (&self.environment.network, &self.environment.filesystem);
        let _ = (&self.cleanup.owner, &self.cleanup.held_response);
        validate_mac(&self.environment.synthetic_mac)?;
        for (name, value) in [
            ("startup", self.deadlines_ms.startup),
            ("scenario", self.deadlines_ms.scenario),
            ("observation", self.deadlines_ms.observation),
            ("teardown", self.deadlines_ms.teardown),
        ] {
            if value == 0 {
                return Err(invalid(format!("deadline {name} must be positive")));
            }
        }
        self.deadlines_ms
            .startup
            .checked_add(self.deadlines_ms.scenario)
            .and_then(|total| total.checked_add(self.deadlines_ms.observation))
            .ok_or_else(|| invalid("combined fixture deadlines overflow"))?;

        let mut capabilities = HashSet::new();
        for capability in &self.requires {
            if !capabilities.insert(*capability) {
                return Err(invalid("duplicate capability"));
            }
        }
        let mut fixture_ids = HashSet::new();
        let mut fixed_tcp_ports = HashSet::new();
        let mut audio_feeders = HashSet::new();
        let mut audio_recorders = HashSet::new();
        for fixture in &self.fixtures {
            validate_id("fixture id", fixture.id())?;
            if !fixture_ids.insert(fixture.id()) {
                return Err(invalid(format!("duplicate fixture id: {}", fixture.id())));
            }
            if let Fixture::Http { port, .. } | Fixture::Websocket { port, .. } = fixture {
                if *port != 0 && !fixed_tcp_ports.insert(*port) {
                    return Err(invalid(format!("duplicate TCP fixture port: {port}")));
                }
            }
            if let Fixture::Http {
                id,
                request_id: initial_id,
                request,
                response,
                subsequent,
                ..
            } = fixture
            {
                if subsequent.len() > 63 {
                    return Err(invalid("too many HTTP exchanges"));
                }
                let mut ids = HashSet::new();
                let Action::HoldHttpResponse { actor, request_id } = &self.schedule.arm;
                if let Some(initial_id) = initial_id {
                    validate_id("HTTP request_id", initial_id)?;
                    ids.insert(initial_id.as_str());
                } else if actor == id {
                    ids.insert(request_id.as_str());
                }
                validate_http_exchange(request, response, &capabilities)?;
                for exchange in subsequent {
                    validate_id("HTTP request_id", &exchange.request_id)?;
                    if !ids.insert(&exchange.request_id) {
                        return Err(invalid("duplicate HTTP request_id"));
                    }
                    validate_http_exchange(&exchange.request, &exchange.response, &capabilities)?;
                }
                if actor == id && !ids.contains(request_id.as_str()) {
                    return Err(invalid("HTTP hold request_id is not a scripted exchange"));
                }
            }
            match fixture {
                Fixture::TestDriver { .. }
                    if !capabilities.contains(&Capability::TestDriverEventsV1) =>
                {
                    return Err(invalid("test driver requires test_driver_events_v1"));
                }
                Fixture::Websocket {
                    path,
                    messages,
                    send_after_http_hold,
                    ..
                } => {
                    if !capabilities.contains(&Capability::WebsocketPeerV1) {
                        return Err(invalid("WebSocket fixture requires websocket_peer_v1"));
                    }
                    validate_local_url_path("WebSocket path", path, false)?;
                    let mut ids = HashSet::new();
                    for message in messages {
                        validate_id("WebSocket message id", &message.id)?;
                        validate_id("WebSocket message peer_actor", &message.peer_actor)?;
                        if !ids.insert(&message.id) {
                            return Err(invalid("duplicate WebSocket message id"));
                        }
                        if let Some(id) = send_after_http_hold {
                            validate_id("WebSocket scheduled message id", id)?;
                            if !messages.iter().any(|message| {
                                message.id == *id && message.direction == WebsocketDirection::Sent
                            }) {
                                return Err(invalid(
                                    "WebSocket scheduled message must name a declared sent message",
                                ));
                            }
                        }
                        if message.payload.len() > 1024 * 1024 {
                            return Err(invalid("WebSocket message exceeds size limit"));
                        }
                        if message.body_match == HttpBodyMatch::Json {
                            serde_json::from_str::<serde_json::Value>(&message.payload).map_err(
                                |error| invalid(format!("invalid WebSocket message JSON: {error}")),
                            )?;
                        }
                    }
                }
                Fixture::Audio {
                    feeder_pcm,
                    recorder_pcm,
                    capture_id,
                    capture_frames,
                    input,
                    ..
                } => {
                    if !capabilities.contains(&Capability::VirtualAudioV1) {
                        return Err(invalid("audio fixture requires virtual_audio_v1"));
                    }
                    if !["hw:Loopback,0,0", "hw:Loopback,1,0"].contains(&feeder_pcm.as_str())
                        || !["hw:Loopback,0,1", "hw:Loopback,1,1"].contains(&recorder_pcm.as_str())
                        || !audio_feeders.insert(feeder_pcm)
                        || !audio_recorders.insert(recorder_pcm)
                    {
                        return Err(invalid("invalid or conflicting audio fixture endpoints"));
                    }
                    validate_id("audio capture_id", capture_id)?;
                    let AudioInput::Sequence { cable, first_frame } = input;
                    let _ = cable;
                    if *capture_frames == 0
                        || capture_frames.checked_mul(4).is_none()
                        || first_frame.checked_add(*capture_frames).is_none()
                    {
                        return Err(invalid("invalid audio sequence frame interval"));
                    }
                }
                _ => {}
            }
        }
        self.validate_actors(&capabilities, &fixed_tcp_ports)?;
        for fixture in &self.fixtures {
            if let Fixture::Websocket { id, messages, .. } = fixture {
                for message in messages {
                    if !self.actor_connects_websocket(&message.peer_actor, id) {
                        return Err(invalid(format!(
                            "WebSocket message actor has no declared connection: {}",
                            message.peer_actor
                        )));
                    }
                }
            }
        }

        let Action::HoldHttpResponse { actor, request_id } = &self.schedule.arm;
        validate_id("request_id", request_id)?;
        if !matches!(self.fixture(actor)?, Fixture::Http { .. }) {
            return Err(invalid("HTTP hold actor must be an HTTP fixture"));
        }
        if !capabilities.contains(&Capability::HttpResponseHoldV1) {
            return Err(invalid("HTTP hold requires http_response_hold_v1"));
        }

        match &self.schedule.release {
            Release::Elapsed {
                milliseconds,
                tolerance_ms,
            } => {
                if *milliseconds == 0
                    || milliseconds
                        .checked_add(*tolerance_ms)
                        .is_none_or(|end| end >= self.deadlines_ms.scenario)
                {
                    return Err(invalid(
                        "elapsed hold and tolerance must fit within the scenario deadline",
                    ));
                }
            }
            Release::ObservedEvent {
                event,
                wait_deadline_ms,
                on_missing,
            } => {
                let _ = on_missing;
                self.validate_event(event)?;
                match event.kind {
                    EventKind::TestDriverContinue => {}
                    EventKind::HttpRequestReceived | EventKind::HttpResponseHeld
                        if event.actor == *actor
                            && event.correlation_id.as_deref() == Some(request_id) => {}
                    EventKind::WebsocketMessageReceived | EventKind::WebsocketConnected => {
                        if self.websocket_depends_on_held_response(event, actor) {
                            return Err(invalid(
                                "WebSocket trigger depends on an unavailable registration response",
                            ));
                        }
                    }
                    _ => return Err(invalid("unsupported or circular event-release trigger")),
                }
                if *wait_deadline_ms == 0 || *wait_deadline_ms >= self.deadlines_ms.scenario {
                    return Err(invalid("event wait must fit within the scenario deadline"));
                }
            }
        }

        for event in &self.readiness {
            self.validate_event(event)?;
            if !matches!(
                event.kind,
                EventKind::HttpReady
                    | EventKind::TestDriverReady
                    | EventKind::WebsocketReady
                    | EventKind::AudioReady
            ) {
                return Err(invalid("fixture readiness must use a fixture-ready event"));
            }
        }
        for fixture in &self.fixtures {
            let expected = match fixture {
                Fixture::Http { .. } => EventKind::HttpReady,
                Fixture::TestDriver { .. } => EventKind::TestDriverReady,
                Fixture::Websocket { .. } => EventKind::WebsocketReady,
                Fixture::Audio { .. } => EventKind::AudioReady,
            };
            if !self
                .readiness
                .iter()
                .any(|event| event.actor == fixture.id() && event.kind == expected)
            {
                return Err(invalid(format!(
                    "missing readiness event for {}",
                    fixture.id()
                )));
            }
        }
        if self.expectations.is_empty() {
            return Err(invalid("at least one expectation is required"));
        }
        for expectation in &self.expectations {
            let Expectation::EventOccurs { event, oracle_id } = expectation;
            self.validate_event(event)?;
            match oracle_id.as_str() {
                "event-occurs-v1" => {}
                "response-release-v1" if event.kind == EventKind::HttpResponseReleased => {}
                "response-release-v1" => {
                    return Err(invalid(
                        "response-release-v1 requires an HTTP response release event",
                    ))
                }
                _ => return Err(invalid(format!("unsupported oracle: {oracle_id}"))),
            }
        }
        let evidence: HashSet<_> = self.evidence.iter().copied().collect();
        if evidence.len() != self.evidence.len() {
            return Err(invalid("duplicate evidence type"));
        }
        if let Some(stream) = &self.stream_probe {
            stream.validate(self, &capabilities, &evidence)?;
        }
        if let Some(status) = &self.status_probe {
            status.validate(self, &capabilities, &evidence)?;
        }
        if !evidence.contains(&Evidence::Journal) || !evidence.contains(&Evidence::Http) {
            return Err(invalid("HTTP hold requires journal and http evidence"));
        }
        if (self
            .fixtures
            .iter()
            .any(|fixture| matches!(fixture, Fixture::Websocket { .. }))
            || self.has_websocket_actor())
            && !evidence.contains(&Evidence::Websocket)
        {
            return Err(invalid("WebSocket fixture requires websocket evidence"));
        }
        if !self.actors.is_empty() && !evidence.contains(&Evidence::Process) {
            return Err(invalid("actors require process evidence"));
        }
        if self.has_rtjam_client() && !evidence.contains(&Evidence::Audio) {
            return Err(invalid("rtjam client requires audio evidence"));
        }
        if self
            .fixtures
            .iter()
            .any(|fixture| matches!(fixture, Fixture::Audio { .. }))
            && !evidence.contains(&Evidence::Audio)
        {
            return Err(invalid("audio fixture requires audio evidence"));
        }
        Ok(())
    }

    fn fixture(&self, id: &str) -> Result<&Fixture, CaseError> {
        self.fixtures
            .iter()
            .find(|fixture| fixture.id() == id)
            .ok_or_else(|| invalid(format!("unknown fixture: {id}")))
    }

    fn validate_event(&self, event: &Event) -> Result<(), CaseError> {
        let fixture = self
            .fixtures
            .iter()
            .find(|fixture| fixture.id() == event.actor);
        let compatible = match (event.kind, fixture) {
            (
                EventKind::HttpReady
                | EventKind::HttpRequestReceived
                | EventKind::HttpResponseHeld
                | EventKind::HttpResponseReleased,
                Some(Fixture::Http { .. }),
            ) => true,
            (
                EventKind::TestDriverReady | EventKind::TestDriverContinue,
                Some(Fixture::TestDriver { .. }),
            ) => true,
            (
                EventKind::WebsocketReady | EventKind::WebsocketConnected,
                Some(Fixture::Websocket { .. }),
            ) => true,
            (EventKind::AudioReady, Some(Fixture::Audio { .. })) => true,
            (EventKind::AudioCaptureRecorded, Some(Fixture::Audio { capture_id, .. })) => {
                Some(capture_id.as_str()) == event.correlation_id.as_deref()
            }
            (
                EventKind::WebsocketMessageReceived | EventKind::WebsocketMessageSent,
                Some(Fixture::Websocket { messages, .. }),
            ) => messages.iter().any(|message| {
                Some(message.id.as_str()) == event.correlation_id.as_deref()
                    && Some(message.peer_actor.as_str()) == event.peer_actor.as_deref()
                    && message.direction
                        == if event.kind == EventKind::WebsocketMessageReceived {
                            WebsocketDirection::Received
                        } else {
                            WebsocketDirection::Sent
                        }
            }),
            (EventKind::ActorReady | EventKind::ActorExited, None) => {
                self.actors.iter().any(|actor| actor.id == event.actor)
            }
            (
                EventKind::WebsocketConnected
                | EventKind::WebsocketMessageReceived
                | EventKind::WebsocketMessageSent,
                None,
            ) => self.actor_has_websocket(&event.actor),
            _ => false,
        };
        if !compatible {
            return Err(invalid(format!(
                "unknown actor or incompatible event: {}",
                event.actor
            )));
        }
        if matches!(
            event.kind,
            EventKind::WebsocketConnected
                | EventKind::WebsocketMessageReceived
                | EventKind::WebsocketMessageSent
        ) {
            let source = event
                .peer_actor
                .as_deref()
                .ok_or_else(|| invalid("WebSocket event requires a peer_actor"))?;
            if source == event.actor || !self.actor_connects_websocket(source, &event.actor) {
                return Err(invalid(
                    "WebSocket event peer_actor has no declared connection",
                ));
            }
        } else if event.peer_actor.is_some() {
            return Err(invalid(
                "peer_actor is only supported for WebSocket connection and message events",
            ));
        }
        match (&event.correlation_id, event.kind.needs_correlation()) {
            (Some(id), true) => validate_id("event correlation_id", id)?,
            (None, false) => {}
            _ => return Err(invalid("event correlation_id does not match event type")),
        }
        let Action::HoldHttpResponse { actor, request_id } = &self.schedule.arm;
        if event.actor == *actor
            && matches!(
                event.kind,
                EventKind::HttpRequestReceived
                    | EventKind::HttpResponseHeld
                    | EventKind::HttpResponseReleased
            )
            && event.correlation_id.as_deref() != Some(request_id)
            && !matches!((event.kind, fixture),
                (EventKind::HttpRequestReceived | EventKind::HttpResponseReleased,
                 Some(Fixture::Http { request_id: initial_id, subsequent, .. }))
                    if initial_id.as_deref() == event.correlation_id.as_deref()
                        || subsequent.iter().any(|exchange|
                            event.correlation_id.as_deref() == Some(exchange.request_id.as_str())))
        {
            return Err(invalid(
                "HTTP event correlation does not match the scripted exchange",
            ));
        }
        Ok(())
    }
}

fn validate_http_exchange(
    request: &HttpRequest,
    response: &HttpResponse,
    capabilities: &HashSet<Capability>,
) -> Result<(), CaseError> {
    if request.method.is_empty()
        || !request.method.bytes().all(|byte| byte.is_ascii_uppercase())
        || !request.path.starts_with('/')
        || request
            .path
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
        || request.body.len() > 1024 * 1024
        || !(200..=599).contains(&response.status)
        || response.body.len() > 1024 * 1024
    {
        return Err(invalid("invalid scripted HTTP request or response"));
    }
    if request.body_match == HttpBodyMatch::Json {
        if !capabilities.contains(&Capability::HttpJsonMatchingV1) {
            return Err(invalid(
                "JSON request matching requires http_json_matching_v1",
            ));
        }
        serde_json::from_str::<serde_json::Value>(&request.body)
            .map_err(|error| invalid(format!("invalid HTTP request JSON: {error}")))?;
    }
    Ok(())
}

fn validate_local_url_path(
    label: &str,
    value: &str,
    trailing_slash: bool,
) -> Result<(), CaseError> {
    if !value.starts_with('/')
        || value.starts_with("//")
        || (trailing_slash && !value.ends_with('/'))
        || value
            .bytes()
            .any(|byte| byte.is_ascii_control() || matches!(byte, b' ' | b'?' | b'#' | b'\\'))
        || value.split('/').any(|part| matches!(part, "." | ".."))
    {
        return Err(invalid(format!("invalid {label}")));
    }
    Ok(())
}

fn validate_id(label: &str, value: &str) -> Result<(), CaseError> {
    if value.is_empty()
        || value.len() > 128
        || !value.as_bytes()[0].is_ascii_alphanumeric()
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(invalid(format!(
            "{label} must be a nonempty ASCII identifier"
        )));
    }
    Ok(())
}

fn validate_digest(label: &str, value: &str) -> Result<(), CaseError> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(invalid(format!(
            "{label} must be a lowercase SHA-256 digest"
        )));
    }
    Ok(())
}

fn validate_mac(value: &str) -> Result<(), CaseError> {
    let parts: Vec<_> = value.split(':').collect();
    if parts.len() != 6
        || parts.iter().any(|part| {
            part.len() != 2
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    {
        return Err(invalid("synthetic_mac must be a lowercase MAC address"));
    }
    let first = u8::from_str_radix(parts[0], 16)
        .map_err(|error| invalid(format!("invalid synthetic_mac: {error}")))?;
    if first & 0b11 != 0b10 {
        return Err(invalid(
            "synthetic_mac must be locally administered and unicast",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const DURATION: &str = include_str!("../examples/duration-hold.json");
    const EVENT: &str = include_str!("../examples/event-hold.json");
    const CLIENT_DURATION: &str = include_str!("../examples/client-duration-hold.json");
    const CLIENT_EVENT: &str = include_str!("../examples/client-event-hold.json");

    fn case_with_change(
        original: &str,
        change: impl FnOnce(&mut Value),
    ) -> Result<Case, CaseError> {
        let mut value: Value = serde_json::from_str(original).unwrap();
        change(&mut value);
        Case::from_json(&serde_json::to_vec(&value).unwrap())
    }

    #[test]
    fn accepts_both_supported_release_forms() {
        assert_eq!(
            Case::from_json(DURATION.as_bytes()).unwrap().case_id(),
            "duration-hold"
        );
        assert_eq!(
            Case::from_json(EVENT.as_bytes()).unwrap().case_id(),
            "event-hold"
        );
    }

    #[test]
    fn rejects_unknown_versions_fields_actions_and_unsafe_resources() {
        for (field, replacement) in [("schema_version", json!(2)), ("unknown", json!(true))] {
            assert!(case_with_change(DURATION, |case| case[field] = replacement).is_err());
        }

        assert!(
            case_with_change(DURATION, |case| case["schedule"]["arm"]["kind"] =
                json!("shell"))
            .is_err()
        );
        assert!(
            case_with_change(DURATION, |case| case["environment"]["network"] =
                json!("host"))
            .is_err()
        );
        assert!(
            case_with_change(DURATION, |case| case["environment"]["synthetic_mac"] =
                json!("00:11:22:33:44:55"))
            .is_err()
        );
        assert!(
            case_with_change(DURATION, |case| case["cleanup"]["owner"] = json!("fixture")).is_err()
        );
        assert!(case_with_change(DURATION, |case| {
            case["artifact"]["manifest_sha256"] = json!("not-a-digest");
        })
        .is_err());
    }

    #[test]
    fn audio_trace_mode_defaults_on_and_rejects_invalid_descriptors() {
        let default = Case::from_json(DURATION.as_bytes()).unwrap();
        assert!(default.instrumentation.audio_trace);
        let disabled = case_with_change(DURATION, |case| {
            case["instrumentation"] = json!({"audio_trace": false});
        })
        .unwrap();
        assert!(!disabled.instrumentation.audio_trace);
        for value in [
            json!({"audio_trace": "false"}),
            json!({"audio_trace": false, "unknown": true}),
        ] {
            assert!(case_with_change(DURATION, |case| case["instrumentation"] = value).is_err());
        }
    }

    #[test]
    fn rejects_invalid_references_and_missing_capabilities() {
        assert!(
            case_with_change(DURATION, |case| case["schedule"]["arm"]["actor"] =
                json!("missing"))
            .is_err()
        );
        assert!(
            case_with_change(EVENT, |case| case["schedule"]["release"]["event"]
                ["actor"] = json!("missing"))
            .is_err()
        );
        assert!(case_with_change(EVENT, |case| case["requires"] =
            json!(["http_response_hold_v1"]))
        .is_err());
        assert!(case_with_change(DURATION, |case| case["readiness"] = json!([])).is_err());
        assert!(case_with_change(DURATION, |case| case["attempt_id"] = json!("..")).is_err());
        assert!(case_with_change(EVENT, |case| case["fixtures"][1]["id"] = json!("api")).is_err());
    }

    #[test]
    fn rejects_missing_or_impossible_deadlines_and_invalid_evidence() {
        assert!(case_with_change(DURATION, |case| {
            case["deadlines_ms"]
                .as_object_mut()
                .unwrap()
                .remove("teardown");
        })
        .is_err());
        assert!(
            case_with_change(DURATION, |case| case["schedule"]["release"]
                ["milliseconds"] = json!(20000))
            .is_err()
        );
        assert!(
            case_with_change(DURATION, |case| case["schedule"]["release"]
                ["milliseconds"] = json!(u64::MAX))
            .is_err()
        );
        assert!(case_with_change(EVENT, |case| case["schedule"]["release"]
            ["wait_deadline_ms"] = json!(0))
        .is_err());
        assert!(case_with_change(DURATION, |case| case["evidence"] = json!(["journal"])).is_err());
    }

    #[test]
    fn event_release_can_follow_an_observed_http_request() {
        assert!(case_with_change(EVENT, |case| {
            case["schedule"]["release"]["event"] = json!({
                "actor": "api",
                "kind": "http_request_received",
                "correlation_id": "request-1"
            });
        })
        .is_ok());
        assert!(case_with_change(EVENT, |case| {
            case["schedule"]["release"]["event"] = json!({
                "actor": "api",
                "kind": "http_request_received",
                "correlation_id": "other-request"
            });
        })
        .is_err());
        assert!(case_with_change(EVENT, |case| {
            case["schedule"]["release"]["event"] = json!({
                "actor": "api",
                "kind": "http_response_released",
                "correlation_id": "request-1"
            });
        })
        .is_err());
    }

    #[test]
    fn real_client_cases_are_valid_but_execution_is_blocked() {
        for input in [CLIENT_DURATION, CLIENT_EVENT] {
            let case = Case::from_json(input.as_bytes()).unwrap();
            let blockers = case.execution_blockers();
            assert!(blockers.contains(&"real client execution is not implemented"));
            assert!(blockers.contains(&"WebSocket fixtures are not implemented"));
            assert!(blockers.contains(&"virtual audio fixtures are not implemented"));
        }
    }

    #[test]
    fn client_probe_accepts_duration_and_scheduled_client_event_only() {
        let duration = Case::from_json(CLIENT_DURATION.as_bytes()).unwrap();
        assert!(duration.client_probe_blockers().is_empty());
        assert!(!duration.execution_blockers().is_empty());
        let event = Case::from_json(CLIENT_EVENT.as_bytes()).unwrap();
        assert!(!event.client_probe_blockers().is_empty());
        let scheduled =
            Case::from_json(include_bytes!("../examples/client-primus-event-hold.json")).unwrap();
        assert!(scheduled.client_probe_blockers().is_empty());
        let unscheduled = case_with_change(
            include_str!("../examples/client-primus-event-hold.json"),
            |case| {
                case["fixtures"][1]["send_after_http_hold"] = json!(null);
            },
        )
        .unwrap();
        assert!(unscheduled
            .client_probe_blockers()
            .contains(&"client probe event release requires a scheduled WebSocket stimulus and client message"));
        assert!(case_with_change(
            include_str!("../examples/client-primus-event-hold.json"),
            |case| {
                case["fixtures"][1]["send_after_http_hold"] = json!("join-room");
            }
        )
        .is_err());
        let outbound = case_with_change(CLIENT_DURATION, |case| {
            case["fixtures"][1]["messages"].as_array_mut().unwrap().push(json!({
                "id": "outbound", "direction": "sent", "peer_actor": "client", "payload": "hello"
            }));
        })
        .unwrap();
        assert!(outbound
            .client_probe_blockers()
            .contains(&"client probe supports only its single client's messages and one scheduled outbound message"));
    }

    #[test]
    fn subsequent_http_exchanges_are_validated() {
        let case = case_with_change(CLIENT_DURATION, |case| {
                case["expectations"].as_array_mut().unwrap().push(json!({
                    "kind": "event_occurs",
                    "event": {"actor": "api", "kind": "http_request_received", "correlation_id": "ping-1"},
                    "oracle_id": "event-occurs-v1"
                }));
            }).unwrap();
        assert!(case
            .execution_blockers()
            .contains(&"real client execution is not implemented"));
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["fixtures"][0]["subsequent"][0]["request_id"] = json!("registration-1");
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["fixtures"][0]["subsequent"][0]["request"]["body"] = json!("{broken");
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["expectations"][0]["event"]["correlation_id"] = json!("undeclared");
        })
        .is_err());
    }

    #[test]
    fn later_http_hold_validates_ids_and_client_websocket_trigger() {
        let mut case: serde_json::Value =
            serde_json::from_str(include_str!("../examples/client-duration-hold.json")).unwrap();
        case["fixtures"][0]["request_id"] = json!("registration-1");
        case["schedule"]["arm"]["request_id"] = json!("ping-1");
        case["schedule"]["release"] = json!({
            "kind": "observed_event",
            "event": {
                "actor": "ws",
                "kind": "websocket_message_received",
                "correlation_id": "join-room",
                "peer_actor": "client"
            },
            "wait_deadline_ms": 5000,
            "on_missing": "case_timeout"
        });
        assert!(Case::from_json(&serde_json::to_vec(&case).unwrap()).is_ok());
        case["schedule"]["arm"]["request_id"] = json!("unknown");
        assert!(Case::from_json(&serde_json::to_vec(&case).unwrap()).is_err());
        case["schedule"]["arm"]["request_id"] = json!("registration-1");
        assert!(Case::from_json(&serde_json::to_vec(&case).unwrap()).is_err());
        case["schedule"]["arm"]["request_id"] = json!("ping-1");
        case["fixtures"][0]["request_id"] = json!("ping-1");
        assert!(Case::from_json(&serde_json::to_vec(&case).unwrap()).is_err());
        case["fixtures"][0]["request_id"] = json!("before-registration");
        case["fixtures"][0]["request"]["path"] = json!("/api/1/status");
        case["fixtures"][0]["subsequent"][0]["request"]["path"] = json!("/api/1/jamUnit");
        case["schedule"]["arm"]["request_id"] = json!("before-registration");
        assert!(Case::from_json(&serde_json::to_vec(&case).unwrap()).is_err());
    }

    #[test]
    fn blocked_library_execution_does_not_create_output() {
        let case = Case::from_json(CLIENT_EVENT.as_bytes()).unwrap();
        let output = std::env::temp_dir().join(format!(
            "rtjam-blocked-library-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let error = crate::fixture_selftest::run(&case, &output).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
        assert!(!output.exists());
    }

    #[test]
    fn rejects_bad_client_configuration_or_missing_capabilities() {
        for (field, value) in [
            ("working_directory", json!("../outside")),
            ("working_directory", json!("/tmp/client")),
            ("api_base_path", json!("//external.example/")),
            ("websocket_path", json!("/wrong")),
        ] {
            assert!(
                case_with_change(CLIENT_DURATION, |case| case["actors"][0]["client"][field] =
                    value)
                .is_err()
            );
        }
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["actors"][0]["client"]["api"]["actor"] = json!("missing");
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["actors"][0]["client"]["websocket"]["endpoint"] = json!("http");
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["actors"][0]["client"]["audio"]["capture"] = json!("hw:0,0");
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["actors"][0]["client"]["audio"]["capture"] = json!("hw:Loopback,0,0");
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["fixtures"][2]["capture_frames"] = json!(0);
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["expectations"][2]["event"]["correlation_id"] = json!("wrong-capture");
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["actors"][0]["implementation"]["manifest_sha256"] = json!("a".repeat(64));
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["requires"] = json!([
                "http_response_hold_v1",
                "local_actors_v1",
                "rtjam_client_v1",
                "virtual_audio_v1",
                "websocket_peer_v1"
            ]);
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["fixtures"][0]["request"]["body"] = json!("{invalid");
        })
        .is_err());
    }

    #[test]
    fn validates_correlated_websocket_actors_and_impossible_release() {
        assert!(case_with_change(CLIENT_EVENT, |case| {
            case["actors"][1]["stimuli"][0]["message_id"] = json!("missing");
        })
        .is_err());
        assert!(case_with_change(CLIENT_EVENT, |case| {
            case["actors"][1]["stimuli"][0]["after"] = json!({
                "actor": "api",
                "kind": "http_response_released",
                "correlation_id": "registration-1"
            });
        })
        .is_err());
        assert!(case_with_change(CLIENT_EVENT, |case| {
            case["schedule"]["release"]["event"]["peer_actor"] = json!("missing");
        })
        .is_err());
        assert!(case_with_change(CLIENT_EVENT, |case| {
            case["schedule"]["release"]["event"]["correlation_id"] = json!("missing");
        })
        .is_err());
        assert!(case_with_change(CLIENT_EVENT, |case| {
            case["fixtures"][1]["messages"][0]["direction"] = json!("sent");
        })
        .is_err());
        assert!(case_with_change(CLIENT_EVENT, |case| {
            case["fixtures"][1]["messages"][0]["peer_actor"] = json!("client");
            case["schedule"]["release"]["event"]["peer_actor"] = json!("client");
        })
        .is_err());
        assert!(case_with_change(CLIENT_EVENT, |case| {
            case["actors"][1]["id"] = json!("api");
        })
        .is_err());
        assert!(case_with_change(CLIENT_EVENT, |case| {
            case["actors"][1]["connections"] = json!([]);
        })
        .is_err());
        assert!(case_with_change(CLIENT_EVENT, |case| {
            case["actors"][0]["readiness"][0]["actor"] = json!("missing");
        })
        .is_err());
        assert!(case_with_change(CLIENT_EVENT, |case| {
            case["expectations"][0]["oracle_id"] = json!("unknown-v1");
        })
        .is_err());
        assert!(case_with_change(CLIENT_EVENT, |case| {
            case["expectations"][0]["oracle_id"] = json!("response-release-v1");
        })
        .is_err());
        assert!(case_with_change(CLIENT_EVENT, |case| {
            case["evidence"] = json!(["journal", "http", "process", "audio"]);
        })
        .is_err());
    }

    #[test]
    fn detects_port_conflicts_and_allows_shared_server_http_websocket_port() {
        let server = json!({
            "id": "server",
            "role": "server",
            "implementation": {"kind": "nation2", "artifact_sha256": "a".repeat(64)},
            "readiness": [{"actor": "server", "kind": "actor_ready"}],
            "endpoints": [
                {"id": "api", "protocol": "http", "port": 8000},
                {"id": "ws", "protocol": "websocket", "port": 8000}
            ]
        });
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["actors"].as_array_mut().unwrap().push(server.clone());
        })
        .is_ok());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["fixtures"][0]["port"] = json!(8000);
            case["actors"].as_array_mut().unwrap().push(server.clone());
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            case["fixtures"][0]["port"] = json!(8000);
            case["fixtures"][1]["port"] = json!(8000);
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            let mut other = case["actors"][0].clone();
            other["id"] = json!("other-client");
            other["client"]["working_directory"] = json!("other-client");
            case["actors"].as_array_mut().unwrap().push(other);
        })
        .is_err());
        assert!(case_with_change(CLIENT_DURATION, |case| {
            let mut server = server.clone();
            server["endpoints"][0]["protocol"] = json!("udp");
            server["endpoints"][0]["port"] = json!(9991);
            case["actors"].as_array_mut().unwrap().push(server);
        })
        .is_err());
    }
}
