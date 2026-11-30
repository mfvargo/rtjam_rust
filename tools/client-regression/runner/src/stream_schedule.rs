use crate::client_stream::{self, Interruption, Recovery, StreamProbe};
use serde_json::Value;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    BeginCapture,
    Mute,
    Recover,
    Pause,
    Resume,
}

enum FollowUp<'a> {
    None,
    Recovery {
        config: &'a Recovery,
        issued: bool,
        sent: Option<Instant>,
        observed: bool,
    },
    Interruption {
        config: &'a Interruption,
        paused: Option<Instant>,
        resumed: Option<Instant>,
        absent: bool,
        returned: bool,
    },
}

pub(crate) struct StreamSchedule<'a> {
    config: &'a StreamProbe,
    first: Option<Instant>,
    mute_issued: bool,
    mute_sent: Option<Instant>,
    muted_status: bool,
    follow_up: FollowUp<'a>,
}

impl<'a> StreamSchedule<'a> {
    pub fn new(config: &'a StreamProbe) -> Self {
        let follow_up = if let Some(config) = &config.recovery {
            FollowUp::Recovery {
                config,
                issued: false,
                sent: None,
                observed: false,
            }
        } else if let Some(config) = &config.interruption {
            FollowUp::Interruption {
                config,
                paused: None,
                resumed: None,
                absent: false,
                returned: false,
            }
        } else {
            FollowUp::None
        };
        Self {
            config,
            first: None,
            mute_issued: false,
            mute_sent: None,
            muted_status: false,
            follow_up,
        }
    }

    pub fn first(&self) -> Option<Instant> {
        self.first
    }

    pub fn observe_first(&mut self, at: Instant) {
        self.first.get_or_insert(at);
    }

    pub fn mute_sent(&self) -> Option<Instant> {
        self.mute_sent
    }

    pub fn recovery_sent(&self) -> Option<Instant> {
        match self.follow_up {
            FollowUp::Recovery { sent, .. } => sent,
            _ => None,
        }
    }

    pub fn interruption_times(&self) -> (Option<Instant>, Option<Instant>) {
        match self.follow_up {
            FollowUp::Interruption {
                paused, resumed, ..
            } => (paused, resumed),
            _ => (None, None),
        }
    }

    pub fn recovery_observed(&self) -> bool {
        matches!(self.follow_up, FollowUp::Recovery { observed: true, .. })
    }

    pub fn remote_observations(&self) -> (bool, bool) {
        match self.follow_up {
            FollowUp::Interruption {
                absent, returned, ..
            } => (absent, returned),
            _ => (false, false),
        }
    }

    pub fn next_action(
        &self,
        now: Instant,
        capture_started: bool,
        recording_started: bool,
    ) -> Result<Option<Action>, &'static str> {
        let Some(first) = self.first else {
            return Ok(None);
        };
        let elapsed = now.saturating_duration_since(first);
        if capture_started
            && !recording_started
            && elapsed >= Duration::from_millis(self.config.warmup_ms)
        {
            return Ok(Some(Action::BeginCapture));
        }
        if !self.mute_issued && elapsed >= Duration::from_millis(self.config.baseline_ms) {
            return Ok(Some(Action::Mute));
        }
        let muted_window_complete = self.muted_status
            && self.mute_sent.is_some_and(|sent| {
                now.saturating_duration_since(sent)
                    >= Duration::from_millis(self.config.settle_ms + self.config.muted_ms)
            });
        match self.follow_up {
            FollowUp::Recovery { issued: false, .. } if muted_window_complete => {
                Ok(Some(Action::Recover))
            }
            FollowUp::Interruption { paused: None, .. } if muted_window_complete => {
                Ok(Some(Action::Pause))
            }
            FollowUp::Interruption {
                config,
                paused: Some(paused),
                resumed: None,
                absent,
                ..
            } => {
                let elapsed = now.saturating_duration_since(paused);
                if elapsed > Duration::from_millis(config.max_pause_ms) {
                    return Err("remote player did not disappear within the UDP pause");
                }
                if absent && elapsed >= Duration::from_millis(config.min_pause_ms) {
                    return Ok(Some(Action::Resume));
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    pub fn issued(&mut self, action: Action, at: Instant) {
        match (action, &mut self.follow_up) {
            (Action::BeginCapture, _) => {}
            (Action::Mute, _) => self.mute_issued = true,
            (Action::Recover, FollowUp::Recovery { issued, .. }) => *issued = true,
            (Action::Pause, FollowUp::Interruption { paused, .. }) => *paused = Some(at),
            (Action::Resume, FollowUp::Interruption { resumed, .. }) => *resumed = Some(at),
            _ => unreachable!("action must come from this schedule"),
        }
    }

    pub fn observe_send(&mut self, id: &str, at: Instant) -> Result<(), &'static str> {
        if id == self.config.mute_message {
            if !self.mute_issued || self.first.is_none_or(|first| at < first) {
                return Err("mute sent before streaming");
            }
            self.mute_sent = Some(at);
        }
        if let FollowUp::Recovery {
            config,
            issued,
            sent,
            ..
        } = &mut self.follow_up
        {
            if id == config.message {
                if !*issued || self.mute_sent.is_none_or(|mute| at < mute) {
                    return Err("unmute sent before mute");
                }
                *sent = Some(at);
            }
        }
        Ok(())
    }

    pub fn observe_status(&mut self, message: &Value, at: Instant) -> Vec<&'static str> {
        let mut events = Vec::new();
        let is_muted = || {
            client_stream::is_post_mute_status(
                message,
                self.config.remote_id,
                self.config.mute_channel,
            )
        };
        if !self.muted_status && self.mute_sent.is_some_and(|sent| at >= sent) && is_muted() {
            self.muted_status = true;
            events.push("mute_status");
        }
        match &mut self.follow_up {
            FollowUp::Recovery { sent, observed, .. }
                if !*observed
                    && sent.is_some_and(|sent| at >= sent)
                    && client_stream::is_recovered_status(message, self.config.remote_id) =>
            {
                *observed = true;
                events.push("recovery_status");
            }
            FollowUp::Interruption {
                paused,
                resumed,
                absent,
                returned,
                ..
            } => {
                if !*absent
                    && paused.is_some_and(|paused| at >= paused)
                    && resumed.is_none()
                    && client_stream::is_remote_absent_status(
                        message,
                        self.config.remote_id,
                        self.config.mute_channel,
                    )
                {
                    *absent = true;
                    events.push("remote_absent");
                }
                if !*returned && resumed.is_some_and(|resumed| at >= resumed) && is_muted() {
                    *returned = true;
                    events.push("remote_returned");
                }
            }
            _ => {}
        }
        events
    }

    pub fn complete(&self, now: Instant) -> bool {
        if !self.muted_status
            || self.mute_sent.is_none_or(|sent| {
                now.saturating_duration_since(sent)
                    < Duration::from_millis(self.config.settle_ms + self.config.muted_ms)
            })
        {
            return false;
        }
        match self.follow_up {
            FollowUp::None => true,
            FollowUp::Recovery {
                config,
                sent,
                observed,
                ..
            } => {
                observed
                    && sent.is_some_and(|sent| {
                        now.saturating_duration_since(sent)
                            >= Duration::from_millis(config.settle_ms + config.active_ms)
                    })
            }
            FollowUp::Interruption {
                config,
                resumed,
                absent,
                returned,
                ..
            } => {
                absent
                    && returned
                    && resumed.is_some_and(|resumed| {
                        now.saturating_duration_since(resumed)
                            >= Duration::from_millis(config.resumed_ms)
                    })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Case;
    use serde_json::json;

    fn status(left: bool, remote: bool) -> Value {
        json!({"levelEvent": {
            "connected": true, "leftRoomMute": left, "rightRoomMute": false,
            "players": if remote { vec![json!({"clientId": 4322})] } else { vec![] }
        }})
    }

    #[test]
    fn recorded_recovery_requires_ordered_commands_status_and_windows() {
        let case =
            Case::from_json(include_bytes!("../examples/client-stream-unmute.json")).unwrap();
        let config = case.stream_probe.as_ref().unwrap();
        let mut schedule = StreamSchedule::new(config);
        let first = Instant::now();
        assert!(schedule.observe_send(&config.mute_message, first).is_err());
        schedule.observe_first(first);
        let warm = first + Duration::from_millis(config.warmup_ms);
        assert_eq!(
            schedule.next_action(warm, true, false),
            Ok(Some(Action::BeginCapture))
        );
        assert_eq!(schedule.next_action(warm, true, true), Ok(None));
        let mute = first + Duration::from_millis(config.baseline_ms);
        assert_eq!(
            schedule.next_action(mute, true, true),
            Ok(Some(Action::Mute))
        );
        schedule.issued(Action::Mute, mute);
        schedule.observe_send(&config.mute_message, mute).unwrap();
        assert!(schedule
            .observe_status(&status(true, true), mute - Duration::from_millis(1))
            .is_empty());
        assert_eq!(
            schedule.observe_status(&status(true, true), mute),
            ["mute_status"]
        );
        let due = mute + Duration::from_millis(config.settle_ms + config.muted_ms);
        assert_eq!(
            schedule.next_action(due - Duration::from_millis(1), true, true),
            Ok(None)
        );
        assert_eq!(
            schedule.next_action(due, true, true),
            Ok(Some(Action::Recover))
        );
        schedule.issued(Action::Recover, due);
        let recovery = config.recovery.as_ref().unwrap();
        assert!(schedule
            .observe_send(&recovery.message, mute - Duration::from_millis(1))
            .is_err());
        schedule.observe_send(&recovery.message, due).unwrap();
        assert!(schedule
            .observe_status(&status(false, true), due - Duration::from_millis(1))
            .is_empty());
        assert_eq!(
            schedule.observe_status(&status(false, true), due),
            ["recovery_status"]
        );
        let end = due + Duration::from_millis(recovery.settle_ms + recovery.active_ms);
        assert!(!schedule.complete(end - Duration::from_millis(1)));
        assert!(schedule.complete(end));
    }

    #[test]
    fn recorded_interruption_requires_absence_resume_and_return() {
        let case = Case::from_json(include_bytes!(
            "../examples/client-stream-interruption.json"
        ))
        .unwrap();
        let config = case.stream_probe.as_ref().unwrap();
        let fault = config.interruption.as_ref().unwrap();
        let mut schedule = StreamSchedule::new(config);
        let first = Instant::now();
        schedule.observe_first(first);
        let mute = first + Duration::from_millis(config.baseline_ms);
        schedule.issued(Action::Mute, mute);
        schedule.observe_send(&config.mute_message, mute).unwrap();
        schedule.observe_status(&status(true, true), mute);
        let paused = mute + Duration::from_millis(config.settle_ms + config.muted_ms);
        assert_eq!(
            schedule.next_action(paused, true, true),
            Ok(Some(Action::Pause))
        );
        schedule.issued(Action::Pause, paused);
        assert!(schedule
            .observe_status(&status(true, false), paused - Duration::from_millis(1))
            .is_empty());
        assert_eq!(
            schedule.observe_status(&status(true, false), paused),
            ["remote_absent"]
        );
        let resume = paused + Duration::from_millis(fault.min_pause_ms);
        assert_eq!(
            schedule.next_action(resume - Duration::from_millis(1), true, true),
            Ok(None)
        );
        assert_eq!(
            schedule.next_action(resume, true, true),
            Ok(Some(Action::Resume))
        );
        assert!(schedule
            .observe_status(&status(true, true), resume)
            .is_empty());
        schedule.issued(Action::Resume, resume);
        assert_eq!(
            schedule.observe_status(&status(true, true), resume),
            ["remote_returned"]
        );
        let end = resume + Duration::from_millis(fault.resumed_ms);
        assert!(!schedule.complete(end - Duration::from_millis(1)));
        assert!(schedule.complete(end));

        let mut timed_out = StreamSchedule::new(config);
        timed_out.observe_first(first);
        timed_out.issued(Action::Mute, mute);
        timed_out.issued(Action::Pause, paused);
        assert!(timed_out
            .next_action(
                paused + Duration::from_millis(fault.max_pause_ms + 1),
                true,
                true
            )
            .is_err());
    }

    #[test]
    fn replays_reference_interruption_observations() {
        let case = Case::from_json(include_bytes!(
            "../examples/client-stream-interruption.json"
        ))
        .unwrap();
        let config = case.stream_probe.as_ref().unwrap();
        let mut schedule = StreamSchedule::new(config);
        let origin = Instant::now();
        let at = |ns| origin + Duration::from_nanos(ns);
        // Source and worker times are projected from the Step 2 reference transcript.
        schedule.observe_first(at(1_699_683_070));
        assert_eq!(
            schedule.next_action(at(4_700_639_961), true, true),
            Ok(Some(Action::Mute))
        );
        schedule.issued(Action::Mute, at(4_700_639_961));
        schedule
            .observe_send(&config.mute_message, at(4_704_262_411))
            .unwrap();
        assert_eq!(
            schedule.observe_status(&status(true, true), at(5_323_013_626)),
            ["mute_status"]
        );
        assert_eq!(
            schedule.next_action(at(7_205_921_092), true, true),
            Ok(Some(Action::Pause))
        );
        schedule.issued(Action::Pause, at(7_205_921_092));
        assert_eq!(
            schedule.observe_status(&status(true, false), at(9_609_794_133)),
            ["remote_absent"]
        );
        assert_eq!(
            schedule.next_action(at(9_820_494_897), true, true),
            Ok(Some(Action::Resume))
        );
        schedule.issued(Action::Resume, at(9_820_494_897));
        assert_eq!(
            schedule.observe_status(&status(true, true), at(11_657_670_574)),
            ["remote_returned"]
        );
        assert!(schedule.complete(at(12_155_321_556)));
    }
}
