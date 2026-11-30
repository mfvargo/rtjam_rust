use crate::worker::WorkerEvent;
use crate::Case;

pub(crate) fn validate_client_case_events(
    case: &Case,
    events: &[WorkerEvent],
) -> Result<(), &'static str> {
    for event in events {
        if matches!(
            event.event_type.as_str(),
            "fixture_event" | "websocket_wire" | "telemetry"
        ) && event.details.get("source_monotonic_ns").is_some()
        {
            let source = event.details["source_monotonic_ns"]
                .as_u64()
                .ok_or("invalid source timestamp")?;
            let received = event.details["received_monotonic_ns"]
                .as_u64()
                .ok_or("missing receipt timestamp")?;
            if source > received || u128::from(received) > event.worker_monotonic_ns {
                return Err("client event timestamps are out of order");
            }
        }
    }
    if !events.iter().any(|event| {
        event.event_type == "audio_trace_mode"
            && event.details["enabled"] == case.instrumentation.audio_trace
    }) {
        return Err("passed client worker lacks audio trace mode");
    }
    if case.instrumentation.audio_trace
        && !events.iter().any(|event| {
            event.event_type == "audio_trace"
                && event.details["raw"]["id"] == "audio-timing.json"
                && event.details["overwritten"] == 0
        })
    {
        return Err("passed client worker lacks complete audio trace");
    }
    let ordered = |kinds: &[&str]| {
        let mut next = 0;
        for event in events {
            if next < kinds.len() && event.event_type == kinds[next] {
                next += 1;
            }
        }
        next == kinds.len()
    };
    if let Some(stream) = &case.stream_probe {
        let required = if stream.recovery.is_some() {
            &[
                "mute_status",
                "recovery_issued",
                "recovery_status",
                "stream_verified",
            ][..]
        } else if stream.interruption.is_some() {
            &[
                "mute_status",
                "replies_paused",
                "remote_absent",
                "replies_resumed",
                "remote_returned",
                "stream_verified",
            ][..]
        } else {
            &["mute_status", "stream_verified"][..]
        };
        if !ordered(required) {
            return Err("passed stream lacks ordered case evidence");
        }
    }
    if let Some(status) = &case.status_probe {
        let verified = events
            .iter()
            .find(|event| event.event_type == "status_verified")
            .ok_or("passed client worker lacks required status evidence")?;
        let details = &verified.details;
        let baseline = details["baseline_source_monotonic_ns"].as_u64();
        let sent = details["command_source_monotonic_ns"].as_u64();
        let after = details["status_source_monotonic_ns"].as_u64();
        let evidence = baseline
            .zip(sent)
            .zip(after)
            .is_some_and(|((baseline, sent), after)| {
                baseline <= sent
                    && sent <= after
                    && events.iter().any(|event| {
                        event.event_type == "telemetry"
                            && event.details["source_monotonic_ns"] == baseline
                            && status.matches(&event.details["message"], status.initial_mute)
                    })
                    && events.iter().any(|event| {
                        event.event_type == "fixture_event"
                            && event.details["source_monotonic_ns"] == sent
                            && event.details["event"]["kind"] == "websocket_message_sent"
                            && event.details["event"]["correlation_id"] == status.message
                    })
                    && events.iter().any(|event| {
                        event.event_type == "telemetry"
                            && event.details["source_monotonic_ns"] == after
                            && status.matches(&event.details["message"], status.expected_mute)
                    })
            });
        if !evidence {
            return Err("passed client worker lacks ordered status observations");
        }
    }
    Ok(())
}
