use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;

pub mod audio_host;
pub mod evidence;
pub mod fixture_selftest;
pub mod http_fixture;
pub mod journal;
pub mod lease;
pub mod schedule;
pub mod signal;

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
    readiness: Vec<Event>,
    schedule: Schedule,
    expectations: Vec<Expectation>,
    evidence: Vec<Evidence>,
    cleanup: Cleanup,
    deadlines_ms: Deadlines,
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
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Fixture {
    Http {
        id: String,
        port: u16,
        request: HttpRequest,
        response: HttpResponse,
    },
    TestDriver {
        id: String,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HttpRequest {
    method: String,
    path: String,
    body: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HttpResponse {
    status: u16,
    body: String,
}

impl Fixture {
    fn id(&self) -> &str {
        match self {
            Self::Http { id, .. } | Self::TestDriver { id } => id,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub actor: String,
    pub kind: EventKind,
    pub correlation_id: Option<String>,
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
}

impl EventKind {
    fn is_http(self) -> bool {
        matches!(
            self,
            Self::HttpReady
                | Self::HttpRequestReceived
                | Self::HttpResponseHeld
                | Self::HttpResponseReleased
        )
    }

    fn needs_correlation(self) -> bool {
        !matches!(self, Self::HttpReady | Self::TestDriverReady)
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
        let mut fixed_http_ports = HashSet::new();
        for fixture in &self.fixtures {
            validate_id("fixture id", fixture.id())?;
            if !fixture_ids.insert(fixture.id()) {
                return Err(invalid(format!("duplicate fixture id: {}", fixture.id())));
            }
            match fixture {
                Fixture::Http {
                    request, response, ..
                } if request.method.is_empty()
                    || !request.method.bytes().all(|byte| byte.is_ascii_uppercase())
                    || !request.path.starts_with('/')
                    || request
                        .path
                        .bytes()
                        .any(|byte| byte.is_ascii_control() || byte == b' ')
                    || request.body.len() > 1024 * 1024
                    || !(200..=599).contains(&response.status)
                    || response.body.len() > 1024 * 1024 =>
                {
                    return Err(invalid("invalid scripted HTTP request or response"));
                }
                Fixture::Http { port, .. } if *port != 0 && !fixed_http_ports.insert(*port) => {
                    return Err(invalid(format!("duplicate HTTP port: {port}")));
                }
                Fixture::TestDriver { .. }
                    if !capabilities.contains(&Capability::TestDriverEventsV1) =>
                {
                    return Err(invalid("test driver requires test_driver_events_v1"));
                }
                _ => {}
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
                    _ => return Err(invalid("unsupported or circular event-release trigger")),
                }
                if *wait_deadline_ms == 0 || *wait_deadline_ms >= self.deadlines_ms.scenario {
                    return Err(invalid("event wait must fit within the scenario deadline"));
                }
            }
        }

        for event in &self.readiness {
            self.validate_event(event)?;
        }
        for fixture in &self.fixtures {
            let expected = match fixture {
                Fixture::Http { .. } => EventKind::HttpReady,
                Fixture::TestDriver { .. } => EventKind::TestDriverReady,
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
            validate_id("oracle_id", oracle_id)?;
        }
        let evidence: HashSet<_> = self.evidence.iter().copied().collect();
        if evidence.len() != self.evidence.len() {
            return Err(invalid("duplicate evidence type"));
        }
        if !evidence.contains(&Evidence::Journal) || !evidence.contains(&Evidence::Http) {
            return Err(invalid("HTTP hold requires journal and http evidence"));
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
        let fixture = self.fixture(&event.actor)?;
        if event.kind.is_http() != matches!(fixture, Fixture::Http { .. }) {
            return Err(invalid(format!(
                "event type does not match fixture: {}",
                event.actor
            )));
        }
        match (&event.correlation_id, event.kind.needs_correlation()) {
            (Some(id), true) => validate_id("event correlation_id", id)?,
            (None, false) => {}
            _ => return Err(invalid("event correlation_id does not match event type")),
        }
        Ok(())
    }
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
}
