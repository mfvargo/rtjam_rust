use crate::{Action, Case, Event, EventKind, MissingEvent, Release, ResultCode};
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Release { held_for: Duration },
    Released { held_for: Duration },
    Failed { code: ResultCode, reason: String },
}

enum Condition {
    Elapsed {
        duration: Duration,
        tolerance: Duration,
    },
    Event {
        event: Event,
        wait: Duration,
        on_missing: ResultCode,
    },
}

/// A state machine for one pre-armed HTTP hold, not a fixture or a case runner.
pub struct Scheduler {
    armed_at: Instant,
    last_seen: Instant,
    scenario_deadline: Instant,
    held_event: Event,
    released_event: Event,
    condition: Condition,
    held_at: Option<Instant>,
    trigger_seen: bool,
    release_issued: bool,
    terminal: bool,
}

impl Scheduler {
    /// Call only after the fixture has acknowledged the arm command.
    pub fn from_case(case: &Case, armed_at: Instant) -> Result<Self, String> {
        let scenario_deadline = armed_at
            .checked_add(Duration::from_millis(case.deadlines_ms.scenario))
            .ok_or("scenario deadline overflows the monotonic clock")?;
        let Action::HoldHttpResponse { actor, request_id } = &case.schedule.arm;
        let event = |kind| Event {
            actor: actor.clone(),
            kind,
            correlation_id: Some(request_id.clone()),
            peer_actor: None,
        };
        let condition = match &case.schedule.release {
            Release::Elapsed {
                milliseconds,
                tolerance_ms,
            } => Condition::Elapsed {
                duration: Duration::from_millis(*milliseconds),
                tolerance: Duration::from_millis(*tolerance_ms),
            },
            Release::ObservedEvent {
                event,
                wait_deadline_ms,
                on_missing,
            } => Condition::Event {
                event: event.clone(),
                wait: Duration::from_millis(*wait_deadline_ms),
                on_missing: match on_missing {
                    MissingEvent::CaseTimeout => ResultCode::CaseTimeout,
                    MissingEvent::HarnessError => ResultCode::HarnessError,
                    MissingEvent::BehaviorMismatch => ResultCode::BehaviorMismatch,
                },
            },
        };
        Ok(Self {
            armed_at,
            last_seen: armed_at,
            scenario_deadline,
            held_event: event(EventKind::HttpResponseHeld),
            released_event: event(EventKind::HttpResponseReleased),
            condition,
            held_at: None,
            trigger_seen: false,
            release_issued: false,
            terminal: false,
        })
    }

    /// Supply controller-receipt times in the same monotonic clock domain.
    pub fn observe(&mut self, event: &Event, at: Instant) -> Option<Decision> {
        if self.terminal || at < self.armed_at {
            return None;
        }
        if at < self.last_seen {
            return Some(self.fail(ResultCode::HarnessError, "events arrived out of order"));
        }
        self.last_seen = at;
        if let Some(decision) = self.expired(at) {
            return Some(decision);
        }
        if !self.release_issued && event == &self.released_event {
            return Some(self.fail(
                ResultCode::HarnessError,
                "fixture released the response before the scheduled action",
            ));
        }
        if !self.release_issued && event == &self.held_event && self.held_at.is_none() {
            self.held_at = Some(at);
        }
        if !self.release_issued
            && matches!(&self.condition, Condition::Event { event: trigger, .. } if trigger == event)
        {
            self.trigger_seen = true;
        }
        if self.release_issued && event == &self.released_event {
            if let Condition::Elapsed {
                duration,
                tolerance,
            } = self.condition
            {
                let held_at = self.held_at.expect("release requires a confirmed hold");
                let elapsed = at.duration_since(held_at);
                if elapsed < duration || elapsed - duration > tolerance {
                    return Some(self.fail(
                        ResultCode::HarnessError,
                        "observed release is outside the declared timing window",
                    ));
                }
            }
            self.terminal = true;
            return Some(Decision::Released {
                held_for: at
                    .duration_since(self.held_at.expect("release requires a confirmed hold")),
            });
        }
        self.poll(at)
    }

    /// Poll at the next event or timer deadline; no sleeps or clocks are hidden here.
    pub fn poll(&mut self, now: Instant) -> Option<Decision> {
        if self.terminal {
            return None;
        }
        if now < self.last_seen {
            return Some(self.fail(ResultCode::HarnessError, "monotonic time moved backwards"));
        }
        self.last_seen = now;
        if let Some(decision) = self.expired(now) {
            return Some(decision);
        }
        if self.release_issued {
            return None;
        }
        let held_at = self.held_at?;
        let should_release = match self.condition {
            Condition::Elapsed { duration, .. } => now.duration_since(held_at) >= duration,
            Condition::Event { .. } => self.trigger_seen,
        };
        if should_release {
            self.release_issued = true;
            return Some(Decision::Release {
                held_for: now.duration_since(held_at),
            });
        }
        None
    }

    pub fn actor_failed(&mut self, reason: &str) -> Option<Decision> {
        if self.terminal {
            return None;
        }
        Some(self.fail(ResultCode::HarnessError, reason))
    }

    pub fn cancel(&mut self) -> Option<Decision> {
        self.actor_failed("scenario cancelled")
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        if self.terminal {
            return None;
        }
        let Some(held_at) = self.held_at else {
            return Some(self.scenario_deadline);
        };
        let due = match self.condition {
            Condition::Elapsed {
                duration,
                tolerance,
            } if self.release_issued => held_at
                .checked_add(duration.saturating_add(tolerance))
                .and_then(|time| time.checked_add(Duration::from_nanos(1))),
            Condition::Elapsed { duration, .. } => held_at.checked_add(duration),
            Condition::Event { wait, .. } if !self.trigger_seen && !self.release_issued => {
                held_at.checked_add(wait)
            }
            Condition::Event { .. } => None,
        };
        Some(due.map_or(self.scenario_deadline, |time| {
            time.min(self.scenario_deadline)
        }))
    }

    fn expired(&mut self, now: Instant) -> Option<Decision> {
        if now >= self.scenario_deadline {
            return Some(self.fail(ResultCode::CaseTimeout, "scenario deadline expired"));
        }
        let held_at = self.held_at?;
        match self.condition {
            Condition::Event {
                wait, on_missing, ..
            } if !self.trigger_seen && now.duration_since(held_at) >= wait => {
                Some(self.fail(on_missing, "release event deadline expired"))
            }
            Condition::Elapsed {
                duration,
                tolerance,
            } if now.duration_since(held_at) > duration.saturating_add(tolerance) => {
                Some(self.fail(
                    ResultCode::HarnessError,
                    "release timing tolerance exceeded",
                ))
            }
            _ => None,
        }
    }

    fn fail(&mut self, code: ResultCode, reason: &str) -> Decision {
        self.terminal = true;
        Decision::Failed {
            code,
            reason: reason.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(input: &str) -> Case {
        Case::from_json(input.as_bytes()).unwrap()
    }

    fn event(actor: &str, kind: EventKind) -> Event {
        Event {
            actor: actor.to_owned(),
            kind,
            correlation_id: Some("request-1".to_owned()),
            peer_actor: None,
        }
    }

    #[test]
    fn elapsed_release_is_anchored_to_hold_and_requires_acknowledgement() {
        let case = case(include_str!("../examples/duration-hold.json"));
        let start = Instant::now();
        let held = start + Duration::from_millis(100);
        let mut scheduler = Scheduler::from_case(&case, start).unwrap();
        assert_eq!(scheduler.poll(held), None);
        assert_eq!(
            scheduler.observe(&event("api", EventKind::HttpResponseHeld), held),
            None
        );
        assert_eq!(
            scheduler.next_deadline(),
            Some(held + Duration::from_millis(2500))
        );
        assert_eq!(scheduler.poll(held + Duration::from_millis(2499)), None);
        assert_eq!(
            scheduler.poll(held + Duration::from_millis(2500)),
            Some(Decision::Release {
                held_for: Duration::from_millis(2500)
            })
        );
        assert_eq!(scheduler.poll(held + Duration::from_millis(2501)), None);
        assert_eq!(
            scheduler.observe(
                &event("api", EventKind::HttpResponseReleased),
                held + Duration::from_millis(2510)
            ),
            Some(Decision::Released {
                held_for: Duration::from_millis(2510)
            })
        );
    }

    #[test]
    fn early_and_duplicate_events_release_once_after_hold() {
        let case = case(include_str!("../examples/event-hold.json"));
        let start = Instant::now();
        let mut scheduler = Scheduler::from_case(&case, start).unwrap();
        let trigger = event("driver", EventKind::TestDriverContinue);
        assert_eq!(
            scheduler.observe(&trigger, start - Duration::from_millis(1)),
            None
        );
        assert_eq!(scheduler.observe(&trigger, start), None);
        assert_eq!(scheduler.observe(&trigger, start), None);
        assert_eq!(
            scheduler.observe(
                &event("api", EventKind::HttpResponseHeld),
                start + Duration::from_millis(1)
            ),
            Some(Decision::Release {
                held_for: Duration::ZERO
            })
        );
        assert_eq!(
            scheduler.observe(&trigger, start + Duration::from_millis(2)),
            None
        );
        assert_eq!(
            scheduler.observe(
                &event("api", EventKind::HttpResponseReleased),
                start + Duration::from_millis(3)
            ),
            Some(Decision::Released {
                held_for: Duration::from_millis(2)
            })
        );
    }

    #[test]
    fn event_at_deadline_loses_to_timeout() {
        let case = case(include_str!("../examples/event-hold.json"));
        let start = Instant::now();
        let mut scheduler = Scheduler::from_case(&case, start).unwrap();
        scheduler.observe(&event("api", EventKind::HttpResponseHeld), start);
        assert_eq!(
            scheduler.observe(
                &event("driver", EventKind::TestDriverContinue),
                start + Duration::from_millis(5000)
            ),
            Some(Decision::Failed {
                code: ResultCode::CaseTimeout,
                reason: "release event deadline expired".to_owned()
            })
        );
    }

    #[test]
    fn tolerance_and_actor_failures_are_not_successes() {
        let case = case(include_str!("../examples/duration-hold.json"));
        let start = Instant::now();
        let mut scheduler = Scheduler::from_case(&case, start).unwrap();
        scheduler.observe(&event("api", EventKind::HttpResponseHeld), start);
        scheduler.poll(start + Duration::from_millis(2500));
        assert!(matches!(
            scheduler.observe(
                &event("api", EventKind::HttpResponseReleased),
                start + Duration::from_millis(2751)
            ),
            Some(Decision::Failed {
                code: ResultCode::HarnessError,
                ..
            })
        ));
        let mut scheduler = Scheduler::from_case(&case, start).unwrap();
        assert!(matches!(
            scheduler.actor_failed("peer disconnected"),
            Some(Decision::Failed {
                code: ResultCode::HarnessError,
                ..
            })
        ));
        assert_eq!(scheduler.cancel(), None);
    }

    #[test]
    fn scenario_timeout_and_cancellation_before_hold_fail() {
        let case = case(include_str!("../examples/duration-hold.json"));
        let start = Instant::now();
        let mut scheduler = Scheduler::from_case(&case, start).unwrap();
        assert!(matches!(
            scheduler.poll(start + Duration::from_millis(case.deadlines_ms.scenario)),
            Some(Decision::Failed {
                code: ResultCode::CaseTimeout,
                ..
            })
        ));
        let mut scheduler = Scheduler::from_case(&case, start).unwrap();
        assert!(matches!(
            scheduler.cancel(),
            Some(Decision::Failed {
                code: ResultCode::HarnessError,
                ..
            })
        ));
    }

    #[test]
    fn unexpected_early_release_is_an_infrastructure_error() {
        let case = case(include_str!("../examples/duration-hold.json"));
        let start = Instant::now();
        let mut scheduler = Scheduler::from_case(&case, start).unwrap();
        assert!(matches!(
            scheduler.observe(&event("api", EventKind::HttpResponseReleased), start),
            Some(Decision::Failed {
                code: ResultCode::HarnessError,
                ..
            })
        ));
        assert_eq!(scheduler.next_deadline(), None);
    }
}
