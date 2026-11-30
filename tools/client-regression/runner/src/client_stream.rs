use crate::evidence::write_blob;
use crate::fixture_selftest::Recorder;
use crate::{
    invalid, AudioCable, AudioInput, Capability, Case, CaseError, Evidence, Fixture, Release,
    WebsocketDirection,
};
use rtjam_regression_peer::udp::{parse_packet, Packet};
use rtjam_regression_peer::udp_stream::{Direction, Record, Reply, Report};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StreamProbe {
    pub room: String,
    pub udp_port: u16,
    pub client_id: u32,
    pub remote_id: u32,
    pub connect_message: String,
    pub mute_message: String,
    #[serde(default)]
    pub mute_channel: u8,
    pub connect_budget_ms: u64,
    pub warmup_ms: u64,
    pub baseline_ms: u64,
    pub settle_ms: u64,
    pub muted_ms: u64,
    #[serde(default)]
    pub criteria: StreamCriteria,
    #[serde(default)]
    pub recovery: Option<Recovery>,
    #[serde(default)]
    pub interruption: Option<Interruption>,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct StreamCriteria {
    pub min_packets_per_second: u32,
    pub max_sequence_break_percent: u8,
    pub min_active_percent: u8,
    pub min_silent_percent: u8,
    pub min_opposed_percent: u8,
    pub min_positive_percent: u8,
    pub min_rms: u32,
    pub min_playback_match_percent: u8,
    pub min_playback_polarity_percent: u8,
    pub min_playback_transitions: u32,
    pub playback_amplitude_min: i16,
    pub playback_amplitude_max: i16,
}

impl Default for StreamCriteria {
    fn default() -> Self {
        Self {
            min_packets_per_second: 300,
            max_sequence_break_percent: 5,
            min_active_percent: 80,
            min_silent_percent: 99,
            min_opposed_percent: 80,
            min_positive_percent: 55,
            min_rms: 512,
            min_playback_match_percent: 90,
            min_playback_polarity_percent: 30,
            min_playback_transitions: 20,
            playback_amplitude_min: 8000,
            playback_amplitude_max: 8400,
        }
    }
}

impl StreamCriteria {
    fn valid(&self) -> bool {
        self.min_packets_per_second > 0
            && self.max_sequence_break_percent <= 100
            && [
                self.min_active_percent,
                self.min_silent_percent,
                self.min_opposed_percent,
                self.min_positive_percent,
                self.min_playback_match_percent,
                self.min_playback_polarity_percent,
            ]
            .iter()
            .all(|value| (1..=100).contains(value))
            && self.min_rms > 0
            && self.min_rms <= 32768
            && self.min_playback_transitions > 0
            && self.playback_amplitude_min > 0
            && self.playback_amplitude_min <= self.playback_amplitude_max
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Recovery {
    pub message: String,
    pub settle_ms: u64,
    pub active_ms: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Interruption {
    pub min_pause_ms: u64,
    pub max_pause_ms: u64,
    pub resumed_ms: u64,
}

impl StreamProbe {
    pub fn validate(
        &self,
        case: &Case,
        capabilities: &HashSet<Capability>,
        evidence: &HashSet<Evidence>,
    ) -> Result<(), CaseError> {
        crate::validate_id("stream room", &self.room)?;
        crate::validate_id("stream connect message", &self.connect_message)?;
        crate::validate_id("stream mute message", &self.mute_message)?;
        if !capabilities.contains(&Capability::UdpStreamingV1)
            || !evidence.contains(&Evidence::Udp)
            || self.udp_port == 0
            || self.udp_port == 9991
            || self.client_id == 0
            || self.remote_id == 0
            || self.client_id == self.remote_id
            || self.connect_message == self.mute_message
            || self.mute_channel > 1
            || !self.criteria.valid()
            || self.connect_budget_ms == 0
            || self.connect_budget_ms >= case.deadlines_ms.scenario
            || self.warmup_ms < 500
            || self.baseline_ms < self.warmup_ms.saturating_add(1200)
            || self.settle_ms < 500
            || self.muted_ms < 1000
            || self
                .baseline_ms
                .checked_add(self.settle_ms)
                .and_then(|v| v.checked_add(self.muted_ms))
                .is_none_or(|v| v >= case.deadlines_ms.observation)
            || !matches!(case.schedule.release, Release::Elapsed { .. })
            || !case.client_probe_no_loopback()
        {
            return Err(invalid("invalid stream probe requirements or timing"));
        }
        let ws = case
            .fixtures
            .iter()
            .find_map(|fixture| match fixture {
                Fixture::Websocket {
                    messages,
                    send_after_http_hold,
                    ..
                } => Some((messages, send_after_http_hold)),
                _ => None,
            })
            .ok_or_else(|| invalid("stream probe requires WebSocket fixture"))?;
        if ws.1.as_deref() != Some(self.connect_message.as_str()) {
            return Err(invalid(
                "stream connect must be scheduled after the HTTP hold",
            ));
        }
        let command = |id: &str| -> Result<Value, CaseError> {
            let message =
                ws.0.iter()
                    .find(|m| m.id == id && m.direction == WebsocketDirection::Sent)
                    .ok_or_else(|| invalid("stream command must name a sent WebSocket message"))?;
            let envelope: Value = serde_json::from_str(&message.payload)
                .map_err(|_| invalid("invalid stream command envelope"))?;
            if envelope["context"] != "user" {
                return Err(invalid("stream command requires user context"));
            }
            serde_json::from_str(
                envelope["message"]
                    .as_str()
                    .ok_or_else(|| invalid("stream command requires nested JSON"))?,
            )
            .map_err(|_| invalid("invalid nested stream command"))
        };
        let connect = command(&self.connect_message)?;
        let mute = command(&self.mute_message)?;
        if connect["param"] != 21
            || connect["sValue"] != "127.0.0.1"
            || connect["iValue1"] != self.udp_port
            || connect["iValue2"] != self.client_id
            || mute["param"] != 36
            || mute["iValue1"] != self.mute_channel
            || mute["iValue2"] != 1
        {
            return Err(invalid(
                "stream commands must connect the declared UDP peer and mute the declared channel",
            ));
        }
        if let Some(recovery) = &self.recovery {
            crate::validate_id("stream recovery message", &recovery.message)?;
            let unmute = command(&recovery.message)?;
            if recovery.message == self.connect_message
                || recovery.message == self.mute_message
                || recovery.settle_ms < 500
                || recovery.active_ms < 1000
                || self
                    .baseline_ms
                    .checked_add(self.settle_ms)
                    .and_then(|v| v.checked_add(self.muted_ms))
                    .and_then(|v| v.checked_add(recovery.settle_ms))
                    .and_then(|v| v.checked_add(recovery.active_ms))
                    .is_none_or(|v| v >= case.deadlines_ms.observation)
                || unmute["param"] != 36
                || unmute["iValue1"] != self.mute_channel
                || unmute["iValue2"] != 0
            {
                return Err(invalid("invalid stream unmute recovery"));
            }
        }
        if let Some(interruption) = &self.interruption {
            if self.recovery.is_some()
                || interruption.min_pause_ms < 1500
                || interruption.max_pause_ms <= interruption.min_pause_ms
                || interruption.resumed_ms < 1000
                || self
                    .baseline_ms
                    .checked_add(self.settle_ms)
                    .and_then(|v| v.checked_add(self.muted_ms))
                    .and_then(|v| v.checked_add(interruption.max_pause_ms))
                    .and_then(|v| v.checked_add(interruption.resumed_ms))
                    .is_none_or(|v| v >= case.deadlines_ms.observation)
            {
                return Err(invalid("invalid stream interruption"));
            }
        }
        let audio_ok = case.fixtures.iter().any(|fixture| {
            matches!(
                fixture,
                Fixture::Audio {
                    capture_frames: 48_000,
                    input: AudioInput::Sequence {
                        cable: AudioCable::A,
                        ..
                    },
                    ..
                }
            )
        });
        let registration_ok = case.fixtures.iter().any(|fixture| match fixture {
            Fixture::Http {
                id,
                response,
                subsequent,
                ..
            } => {
                let crate::Action::HoldHttpResponse { actor, request_id } = &case.schedule.arm;
                actor == id
                    && subsequent.iter().any(|step| step.request_id == *request_id)
                    && serde_json::from_str::<Value>(&response.body)
                        .is_ok_and(|value| value["jamUnit"]["token"] == self.room)
            }
            _ => false,
        });
        if !audio_ok || !registration_ok {
            return Err(invalid("stream probe requires a one-second cable A capture and a post-registration HTTP hold"));
        }
        Ok(())
    }

    pub fn reply(&self) -> Reply {
        fn packet(id: u32, left: u16) -> Vec<u8> {
            let mut raw = vec![0; 28];
            raw[20..24].copy_from_slice(&id.to_be_bytes());
            for _ in 0..128 {
                raw.extend_from_slice(&left.to_be_bytes());
            }
            for _ in 0..128 {
                raw.extend_from_slice(&0x8000u16.to_be_bytes());
            }
            raw
        }
        Reply {
            packet: packet(self.remote_id, 0xa000),
            alternate_packet: Some(packet(self.remote_id, 0x6000)),
            first_sequence: 0,
        }
    }
}

pub fn persist(
    report: &Report,
    output: &Path,
    journal: &mut dyn Recorder,
    origin: Instant,
) -> io::Result<()> {
    let mut bytes = Vec::new();
    let mut index = Vec::with_capacity(report.records.len());
    for record in &report.records {
        let offset = bytes.len();
        bytes.extend_from_slice(&record.raw);
        index.push(json!({
            "direction": if record.direction == Direction::Received { "received" } else { "sent" },
            "peer": record.peer.to_string(),
            "source_monotonic_ns": record.at.checked_duration_since(origin).ok_or_else(|| io::Error::other("UDP timestamp before worker start"))?.as_nanos(),
            "offset": offset, "length": record.raw.len()
        }));
    }
    let raw = write_blob(output, "udp-datagrams.bin", &bytes)?;
    journal.record(
        "udp",
        "datagrams",
        &json!({"raw": raw, "records": index.len()}),
    )?;
    let encoded = serde_json::to_vec(&index).map_err(io::Error::other)?;
    let raw = write_blob(output, "udp-index.json", &encoded)?;
    let received = report
        .records
        .iter()
        .filter(|record| record.direction == Direction::Received)
        .count();
    journal.record("udp", "datagram_index", &json!({"raw": raw, "records": index.len(), "received": received, "sent": index.len() - received, "failure": report.failure.as_ref().map(ToString::to_string)}))
}

pub fn verify_pcm(bytes: &[u8], criteria: &StreamCriteria) -> Result<(), String> {
    if bytes.len() != 48_000 * 4 {
        return Err("remote playback capture must contain 48000 stereo frames".into());
    }
    let mut positive = 0usize;
    let mut negative = 0usize;
    let mut transitions = 0usize;
    let mut last = None;
    let mut polarity = Vec::with_capacity(48_000);
    for frame in bytes.chunks_exact(4) {
        let left = i16::from_le_bytes([frame[0], frame[1]]);
        let right = i16::from_le_bytes([frame[2], frame[3]]);
        if (criteria.playback_amplitude_min..=criteria.playback_amplitude_max).contains(&left)
            && (criteria.playback_amplitude_min..=criteria.playback_amplitude_max).contains(&right)
        {
            positive += 1;
            if last == Some(false) {
                transitions += 1;
            }
            last = Some(true);
            polarity.push(1i8);
        } else if (-criteria.playback_amplitude_max..=-criteria.playback_amplitude_min)
            .contains(&left)
            && (-criteria.playback_amplitude_max..=-criteria.playback_amplitude_min)
                .contains(&right)
        {
            negative += 1;
            if last == Some(true) {
                transitions += 1;
            }
            last = Some(false);
            polarity.push(-1i8);
        } else {
            polarity.push(0i8);
        }
    }
    let frames = 48_000usize;
    if (positive + negative) * 100 < frames * usize::from(criteria.min_playback_match_percent)
        || positive * 100 < frames * usize::from(criteria.min_playback_polarity_percent)
        || negative * 100 < frames * usize::from(criteria.min_playback_polarity_percent)
        || transitions < criteria.min_playback_transitions as usize
    {
        return Err(format!("remote playback marker mismatch: positive={positive}, negative={negative}, transitions={transitions}"));
    }
    // Re-align each window so one short discontinuity does not invalidate later audio.
    let matching_frames: usize = polarity
        .chunks(1024)
        .filter_map(|window| {
            let best = (0..256)
                .map(|phase| {
                    window
                        .iter()
                        .enumerate()
                        .filter(|(index, value)| {
                            **value
                                == if (index + phase) / 128 % 2 == 0 {
                                    1
                                } else {
                                    -1
                                }
                        })
                        .count()
                })
                .max()
                .unwrap_or(0);
            (best * 100 >= window.len() * usize::from(criteria.min_playback_match_percent))
                .then_some(window.len())
        })
        .sum();
    if matching_frames * 100 < frames * usize::from(criteria.min_playback_match_percent) {
        return Err(format!(
            "remote playback marker phase mismatch: matching_frames={matching_frames}"
        ));
    }
    Ok(())
}

pub fn within_connect_budget(connect: Instant, observed: Instant, budget_ms: u64) -> bool {
    observed
        .checked_duration_since(connect)
        .is_some_and(|elapsed| elapsed <= Duration::from_millis(budget_ms))
}

pub fn is_post_mute_status(message: &Value, remote_id: u32, mute_channel: u8) -> bool {
    let level = &message["levelEvent"];
    level["connected"] == true
        && match mute_channel {
            0 => level["leftRoomMute"] == true,
            1 => level["rightRoomMute"] == true && level["leftRoomMute"] == false,
            _ => false,
        }
        && level["players"]
            .as_array()
            .is_some_and(|players| players.iter().any(|player| player["clientId"] == remote_id))
}

pub fn is_recovered_status(message: &Value, remote_id: u32) -> bool {
    let level = &message["levelEvent"];
    level["connected"] == true
        && level["leftRoomMute"] == false
        && level["rightRoomMute"] == false
        && level["players"]
            .as_array()
            .is_some_and(|players| players.iter().any(|player| player["clientId"] == remote_id))
}

pub fn is_remote_absent_status(message: &Value, remote_id: u32, mute_channel: u8) -> bool {
    let level = &message["levelEvent"];
    let muted = match mute_channel {
        0 => level["leftRoomMute"] == true,
        1 => level["rightRoomMute"] == true && level["leftRoomMute"] == false,
        _ => false,
    };
    level["connected"] == true
        && muted
        && level["players"]
            .as_array()
            .is_some_and(|players| players.iter().all(|player| player["clientId"] != remote_id))
}

fn packet_samples(record: &Record, client_id: u32) -> Result<Packet, String> {
    let packet = parse_packet(&record.raw).map_err(str::to_owned)?;
    if record.raw.len() != 540 || packet.client_id != client_id {
        return Err("client UDP packet has incorrect length or client id".into());
    }
    Ok(packet)
}

pub fn verify_udp(
    report: &Report,
    stream: &StreamProbe,
    first: Instant,
    mute: Instant,
) -> Result<Value, String> {
    let baseline_start = first + Duration::from_millis(stream.warmup_ms);
    let muted_start = mute + Duration::from_millis(stream.settle_ms);
    let muted_end = muted_start + Duration::from_millis(stream.muted_ms);
    if mute <= baseline_start {
        return Err("baseline window is empty".into());
    }
    let mut counts = [0usize; 2];
    let mut samples = [0usize; 2];
    let mut left_active = 0usize;
    let mut right_active = [0usize; 2];
    let mut left_positive = 0usize;
    let mut opposed = 0usize;
    let mut left_silent = 0usize;
    let mut right_silent = 0usize;
    let mut left_energy = 0u128;
    let mut left_active_muted = 0usize;
    let mut left_energy_muted = 0u128;
    let mut right_energy = [0u128; 2];
    let mut previous = [None; 2];
    let mut gaps = [0usize; 2];
    for record in report
        .records
        .iter()
        .filter(|r| r.direction == Direction::Received)
    {
        let window = if record.at >= baseline_start && record.at < mute {
            0
        } else if record.at >= muted_start && record.at < muted_end {
            1
        } else {
            continue;
        };
        let packet = packet_samples(record, stream.client_id)?;
        counts[window] += 1;
        if let Some(prior) = previous[window] {
            if packet.sequence != u32::wrapping_add(prior, 1) {
                gaps[window] += 1;
            }
        }
        previous[window] = Some(packet.sequence);
        for i in 0..128 {
            let left = i32::from(u16::from_be_bytes([
                record.raw[28 + 2 * i],
                record.raw[29 + 2 * i],
            ])) - 32_766;
            let right = i32::from(u16::from_be_bytes([
                record.raw[284 + 2 * i],
                record.raw[285 + 2 * i],
            ])) - 32_766;
            samples[window] += 1;
            right_active[window] += usize::from(right.abs() > 32);
            right_energy[window] += (i64::from(right) * i64::from(right)) as u128;
            if window == 0 {
                left_active += usize::from(left.abs() > 32);
                left_positive += usize::from(left > 32);
                opposed +=
                    usize::from(left.abs() > 32 && right.abs() > 32 && (left + right).abs() <= 2);
                left_energy += (i64::from(left) * i64::from(left)) as u128;
            } else {
                left_silent += usize::from(left == 0);
                right_silent += usize::from(right == 0);
                left_active_muted += usize::from(left.abs() > 32);
                left_energy_muted += (i64::from(left) * i64::from(left)) as u128;
            }
        }
    }
    let baseline_ms = mute.duration_since(baseline_start).as_millis();
    let required = [
        (baseline_ms * u128::from(stream.criteria.min_packets_per_second) / 1000) as usize,
        (stream.muted_ms as u128 * u128::from(stream.criteria.min_packets_per_second) / 1000)
            as usize,
    ];
    for i in 0..2 {
        let active = if i == 1 && stream.mute_channel == 1 {
            left_active_muted
        } else {
            right_active[i]
        };
        let energy = if i == 1 && stream.mute_channel == 1 {
            left_energy_muted
        } else {
            right_energy[i]
        };
        if counts[i] < required[i]
            || samples[i] == 0
            || gaps[i] * 100 > counts[i] * usize::from(stream.criteria.max_sequence_break_percent)
            || active * 100 < samples[i] * usize::from(stream.criteria.min_active_percent)
            || energy < samples[i] as u128 * u128::from(stream.criteria.min_rms).pow(2)
        {
            return Err(format!("UDP signal window {i} mismatch: packets={}, required={}, samples={}, unmuted_active={active}, gaps={}", counts[i], required[i], samples[i], gaps[i]));
        }
    }
    if left_active * 100 < samples[0] * usize::from(stream.criteria.min_active_percent)
        || left_positive * 100 < samples[0] * usize::from(stream.criteria.min_positive_percent)
        || opposed * 100 < samples[0] * usize::from(stream.criteria.min_opposed_percent)
        || left_energy < samples[0] as u128 * u128::from(stream.criteria.min_rms).pow(2)
        || (if stream.mute_channel == 0 {
            left_silent
        } else {
            right_silent
        }) * 100
            < samples[1] * usize::from(stream.criteria.min_silent_percent)
    {
        return Err(format!("UDP channel marker/mute mismatch: baseline_samples={}, left_active={left_active}, left_positive={left_positive}, opposed={opposed}, muted_samples={}, left_silent={left_silent}, right_silent={right_silent}", samples[0], samples[1]));
    }
    Ok(
        json!({"baseline_packets": counts[0], "muted_packets": counts[1], "samples": samples,
        "left_active": left_active, "left_positive": left_positive, "opposed": opposed,
        "left_silent": left_silent, "right_silent": right_silent,
        "left_active_muted": left_active_muted, "right_active": right_active, "sequence_breaks": gaps,
        "left_mean_square": left_energy / samples[0] as u128,
        "right_mean_square": [right_energy[0] / samples[0] as u128, right_energy[1] / samples[1] as u128]}),
    )
}

pub fn verify_recovery(
    report: &Report,
    stream: &StreamProbe,
    unmute: Instant,
) -> Result<Value, String> {
    let recovery = stream
        .recovery
        .as_ref()
        .ok_or("stream recovery not configured")?;
    let start = unmute + Duration::from_millis(recovery.settle_ms);
    let end = start + Duration::from_millis(recovery.active_ms);
    let mut packets = 0usize;
    let mut samples = 0usize;
    let mut active = [0usize; 2];
    let mut energy = [0u128; 2];
    let mut opposed = 0usize;
    let mut previous = None;
    let mut gaps = 0usize;
    for record in report.records.iter().filter(|record| {
        record.direction == Direction::Received && record.at >= start && record.at < end
    }) {
        let packet = packet_samples(record, stream.client_id)?;
        packets += 1;
        if previous.is_some_and(|prior: u32| packet.sequence != prior.wrapping_add(1)) {
            gaps += 1;
        }
        previous = Some(packet.sequence);
        for i in 0..128 {
            let channels = [
                i32::from(u16::from_be_bytes([
                    record.raw[28 + 2 * i],
                    record.raw[29 + 2 * i],
                ])) - 32_766,
                i32::from(u16::from_be_bytes([
                    record.raw[284 + 2 * i],
                    record.raw[285 + 2 * i],
                ])) - 32_766,
            ];
            samples += 1;
            for channel in 0..2 {
                active[channel] += usize::from(channels[channel].abs() > 32);
                energy[channel] += (i64::from(channels[channel]).pow(2)) as u128;
            }
            opposed += usize::from(
                channels[0].abs() > 32
                    && channels[1].abs() > 32
                    && (channels[0] + channels[1]).abs() <= 2,
            );
        }
    }
    let required = (u128::from(recovery.active_ms)
        * u128::from(stream.criteria.min_packets_per_second)
        / 1000) as usize;
    if packets < required
        || samples == 0
        || gaps * 100 > packets * usize::from(stream.criteria.max_sequence_break_percent)
        || active
            .iter()
            .any(|count| count * 100 < samples * usize::from(stream.criteria.min_active_percent))
        || energy
            .iter()
            .any(|value| *value < samples as u128 * u128::from(stream.criteria.min_rms).pow(2))
        || opposed * 100 < samples * usize::from(stream.criteria.min_opposed_percent)
    {
        return Err(format!("UDP recovery mismatch: packets={packets}, required={required}, samples={samples}, active={active:?}, opposed={opposed}, gaps={gaps}"));
    }
    Ok(
        json!({"packets": packets, "samples": samples, "active": active, "opposed": opposed, "sequence_breaks": gaps}),
    )
}

pub fn verify_interruption(
    report: &Report,
    stream: &StreamProbe,
    paused: Instant,
    resumed: Instant,
) -> Result<Value, String> {
    let interruption = stream
        .interruption
        .as_ref()
        .ok_or("stream interruption not configured")?;
    let elapsed = resumed
        .checked_duration_since(paused)
        .ok_or("UDP replies resumed before pause")?;
    if elapsed < Duration::from_millis(interruption.min_pause_ms)
        || elapsed > Duration::from_millis(interruption.max_pause_ms)
    {
        return Err("UDP reply pause outside declared bounds".into());
    }
    let mut paused_received = 0usize;
    let mut paused_sent = 0usize;
    let mut resumed_received = 0usize;
    let mut resumed_sent = 0usize;
    let resumed_end = resumed + Duration::from_millis(interruption.resumed_ms);
    for record in &report.records {
        if record.at >= paused && record.at < resumed {
            match record.direction {
                Direction::Received => {
                    packet_samples(record, stream.client_id)?;
                    paused_received += 1;
                }
                Direction::Sent => paused_sent += 1,
            }
        } else if record.at >= resumed && record.at < resumed_end {
            match record.direction {
                Direction::Received => {
                    packet_samples(record, stream.client_id)?;
                    resumed_received += 1;
                }
                Direction::Sent => resumed_sent += 1,
            }
        }
    }
    let required_pause =
        (elapsed.as_millis() * u128::from(stream.criteria.min_packets_per_second) / 1000) as usize;
    let required_resume = (u128::from(interruption.resumed_ms)
        * u128::from(stream.criteria.min_packets_per_second)
        / 1000) as usize;
    if paused_sent != 0
        || paused_received < required_pause
        || resumed_received < required_resume
        || resumed_sent < required_resume
    {
        return Err(format!("UDP interruption mismatch: paused_received={paused_received}, paused_sent={paused_sent}, required_pause={required_pause}, resumed_received={resumed_received}, resumed_sent={resumed_sent}, required_resume={required_resume}"));
    }
    Ok(json!({
        "pause_ms": elapsed.as_millis(),
        "paused_received": paused_received,
        "paused_sent": paused_sent,
        "resumed_received": resumed_received,
        "resumed_sent": resumed_sent
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case() -> Case {
        Case::from_json(include_bytes!("../examples/client-stream.json")).unwrap()
    }

    #[test]
    fn stream_case_validates_and_rejects_mismatched_commands() {
        let case = case();
        assert!(case.client_probe_blockers().is_empty());
        assert!(!case.execution_blockers().is_empty());
        let mut value: Value =
            serde_json::from_slice(include_bytes!("../examples/client-stream.json")).unwrap();
        value["stream_probe"]["udp_port"] = json!(12002);
        assert!(Case::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
        value["stream_probe"]["udp_port"] = json!(12001);
        value["actors"][0]["client"]["no_loopback"] = json!(false);
        assert!(Case::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
        value["actors"][0]["client"]["no_loopback"] = json!(true);
        value["stream_probe"]["criteria"] = json!({"min_silent_percent": 101});
        assert!(Case::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[test]
    fn interruption_requires_valid_bounded_exclusive_configuration() {
        let input = include_bytes!("../examples/client-stream-interruption.json");
        let mut value: Value = serde_json::from_slice(input).unwrap();
        assert!(Case::from_json(input).is_ok());
        value["stream_probe"]["interruption"]["min_pause_ms"] = json!(0);
        assert!(Case::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
        value = serde_json::from_slice(input).unwrap();
        value["stream_probe"]["interruption"]["max_pause_ms"] = json!(1500);
        assert!(Case::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
        value = serde_json::from_slice(input).unwrap();
        value["stream_probe"]["interruption"]["resumed_ms"] = json!(999);
        assert!(Case::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
        value = serde_json::from_slice(input).unwrap();
        value["stream_probe"]["interruption"]["max_pause_ms"] = json!(20_000);
        assert!(Case::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
        value = serde_json::from_slice(include_bytes!("../examples/client-stream-unmute.json"))
            .unwrap();
        value["stream_probe"]["interruption"] =
            json!({"min_pause_ms": 1500, "max_pause_ms": 6000, "resumed_ms": 1000});
        assert!(Case::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[test]
    fn connect_budget_rejects_early_and_late_observations() {
        let start = Instant::now();
        assert!(within_connect_budget(
            start,
            start + Duration::from_secs(8),
            8000
        ));
        assert!(!within_connect_budget(
            start,
            start + Duration::from_millis(8001),
            8000
        ));
        assert!(!within_connect_budget(
            start,
            start - Duration::from_millis(1),
            8000
        ));
    }

    #[test]
    fn status_requires_connection_mute_and_remote_player() {
        let mut status = json!({"levelEvent": {
            "connected": true, "leftRoomMute": true, "players": [{"clientId": 4322}]
        }});
        assert!(is_post_mute_status(&status, 4322, 0));
        status["levelEvent"]["connected"] = json!(false);
        assert!(!is_post_mute_status(&status, 4322, 0));
        status["levelEvent"]["connected"] = json!(true);
        status["levelEvent"]["leftRoomMute"] = Value::Null;
        assert!(!is_post_mute_status(&status, 4322, 0));
        status["levelEvent"]["leftRoomMute"] = json!(true);
        assert!(!is_post_mute_status(&status, 9999, 0));
        status["levelEvent"]["rightRoomMute"] = json!(true);
        assert!(!is_post_mute_status(&status, 4322, 1));
        status["levelEvent"]["leftRoomMute"] = json!(false);
        assert!(is_post_mute_status(&status, 4322, 1));
        status["levelEvent"]["rightRoomMute"] = json!(false);
        assert!(!is_post_mute_status(&status, 4322, 1));
    }

    #[test]
    fn playback_oracle_rejects_silence_and_one_channel_corruption() {
        let criteria = StreamCriteria::default();
        let mut pcm = Vec::new();
        for i in 0..48_000 {
            let value: i16 = if (i / 128) % 2 == 0 { 8192 } else { -8192 };
            pcm.extend_from_slice(&value.to_le_bytes());
            pcm.extend_from_slice(&value.to_le_bytes());
        }
        assert!(verify_pcm(&pcm, &criteria).is_ok());
        let mut brief_gap = pcm.clone();
        brief_gap[4000..4512].fill(0);
        assert!(verify_pcm(&brief_gap, &criteria).is_ok());
        assert!(verify_pcm(&vec![0; pcm.len()], &criteria).is_err());
        let mut wrong_period = Vec::new();
        for i in 0..48_000 {
            let value: i16 = if (i / 64) % 2 == 0 { 8192 } else { -8192 };
            wrong_period.extend_from_slice(&value.to_le_bytes());
            wrong_period.extend_from_slice(&value.to_le_bytes());
        }
        assert!(verify_pcm(&wrong_period, &criteria).is_err());
        for frame in pcm.chunks_exact_mut(4) {
            frame[2..].copy_from_slice(&0i16.to_le_bytes());
        }
        assert!(verify_pcm(&pcm, &criteria).is_err());
    }

    #[test]
    fn udp_oracle_rejects_muted_baseline_and_mute_leak() {
        let case = case();
        let stream = case.stream_probe.as_ref().unwrap();
        let first = Instant::now();
        let mute = first + Duration::from_secs(3);
        let mut records = Vec::new();
        for n in 0..2200 {
            let at = first + Duration::from_micros(n * 2500);
            let mut raw = vec![0; 28];
            raw[20..24].copy_from_slice(&stream.client_id.to_be_bytes());
            raw[24..28].copy_from_slice(&(n as u32).to_be_bytes());
            let left: u16 = if at >= mute + Duration::from_millis(stream.settle_ms) {
                32766
            } else {
                45000
            };
            for _ in 0..128 {
                raw.extend_from_slice(&left.to_be_bytes());
            }
            for _ in 0..128 {
                raw.extend_from_slice(&20532u16.to_be_bytes());
            }
            records.push(Record {
                direction: Direction::Received,
                peer: "127.0.0.1:9991".parse().unwrap(),
                at,
                raw,
            });
        }
        let mut report = Report {
            records,
            failure: None,
        };
        assert!(verify_udp(&report, stream, first, mute).is_ok());
        for r in &mut report.records {
            if r.at >= first + Duration::from_millis(stream.warmup_ms) && r.at < mute {
                for i in 0..256 {
                    r.raw.swap(28 + i, 284 + i);
                }
            }
        }
        assert!(verify_udp(&report, stream, first, mute).is_err());
        for r in &mut report.records {
            if r.at >= first + Duration::from_millis(stream.warmup_ms) && r.at < mute {
                for i in 0..256 {
                    r.raw.swap(28 + i, 284 + i);
                }
            }
        }
        for r in &mut report.records {
            if r.at >= mute + Duration::from_millis(stream.settle_ms) {
                for sample in r.raw[28..284].chunks_exact_mut(2) {
                    sample.copy_from_slice(&45000u16.to_be_bytes());
                }
            }
        }
        assert!(verify_udp(&report, stream, first, mute).is_err());
        for r in &mut report.records {
            for sample in r.raw[28..284].chunks_exact_mut(2) {
                sample.copy_from_slice(&32766u16.to_be_bytes());
            }
        }
        assert!(verify_udp(&report, stream, first, mute).is_err());
    }

    #[test]
    fn right_mute_requires_silent_right_and_active_left() {
        let declared =
            Case::from_json(include_bytes!("../examples/client-stream-right-mute.json")).unwrap();
        assert!(declared.client_probe_blockers().is_empty());
        let mut value: Value =
            serde_json::from_slice(include_bytes!("../examples/client-stream.json")).unwrap();
        value["stream_probe"]["mute_channel"] = json!(1);
        assert!(Case::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
        value["fixtures"][1]["messages"][3]["payload"] =
            json!(r#"{"context":"user","message":"{\"param\":36,\"iValue1\":1,\"iValue2\":1}"}"#);
        let mut case = Case::from_json(&serde_json::to_vec(&value).unwrap()).unwrap();
        let stream = case.stream_probe.as_mut().unwrap();
        let first = Instant::now();
        let mute = first + Duration::from_secs(3);
        let mut records = Vec::new();
        for n in 0..2200 {
            let at = first + Duration::from_micros(n * 2500);
            let mut raw = vec![0; 28];
            raw[20..24].copy_from_slice(&stream.client_id.to_be_bytes());
            raw[24..28].copy_from_slice(&(n as u32).to_be_bytes());
            for _ in 0..128 {
                raw.extend_from_slice(&45000u16.to_be_bytes());
            }
            let right = if at >= mute + Duration::from_millis(stream.settle_ms) {
                32766u16
            } else {
                20532u16
            };
            for _ in 0..128 {
                raw.extend_from_slice(&right.to_be_bytes());
            }
            records.push(Record {
                direction: Direction::Received,
                peer: "127.0.0.1:9991".parse().unwrap(),
                at,
                raw,
            });
        }
        let mut report = Report {
            records,
            failure: None,
        };
        assert!(verify_udp(&report, stream, first, mute).is_ok());
        stream.criteria.min_packets_per_second = 450;
        assert!(verify_udp(&report, stream, first, mute).is_err());
        stream.criteria.min_packets_per_second = 300;
        for record in &mut report.records {
            if record.at >= mute + Duration::from_millis(stream.settle_ms) {
                for sample in record.raw[284..540].chunks_exact_mut(2) {
                    sample.copy_from_slice(&20532u16.to_be_bytes());
                }
            }
        }
        assert!(verify_udp(&report, stream, first, mute).is_err());
    }

    #[test]
    fn recovery_requires_unmute_command_status_and_active_channels() {
        let declared =
            Case::from_json(include_bytes!("../examples/client-stream-unmute.json")).unwrap();
        assert!(declared.client_probe_blockers().is_empty());
        let mut value: Value =
            serde_json::from_slice(include_bytes!("../examples/client-stream.json")).unwrap();
        value["fixtures"][1]["messages"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "id": "unmute", "direction": "sent", "peer_actor": "client",
                "payload": "{\"context\":\"user\",\"message\":\"{\\\"param\\\":36,\\\"iValue1\\\":0,\\\"iValue2\\\":0}\"}"
            }));
        value["stream_probe"]["recovery"] =
            json!({"message": "unmute", "settle_ms": 1000, "active_ms": 1500});
        let case = Case::from_json(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(case.client_probe_blockers().is_empty());
        value["stream_probe"]["recovery"]["message"] = json!("mute");
        assert!(Case::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
        let stream = case.stream_probe.as_ref().unwrap();
        let unmute = Instant::now();
        let mut records = Vec::new();
        for n in 0..1200 {
            let mut raw = vec![0; 28];
            raw[20..24].copy_from_slice(&stream.client_id.to_be_bytes());
            raw[24..28].copy_from_slice(&(n as u32).to_be_bytes());
            for _ in 0..128 {
                raw.extend_from_slice(&45000u16.to_be_bytes());
            }
            for _ in 0..128 {
                raw.extend_from_slice(&20532u16.to_be_bytes());
            }
            records.push(Record {
                direction: Direction::Received,
                peer: "127.0.0.1:9991".parse().unwrap(),
                at: unmute + Duration::from_micros(n * 2500),
                raw,
            });
        }
        let mut report = Report {
            records,
            failure: None,
        };
        assert!(verify_recovery(&report, stream, unmute).is_ok());
        for record in &mut report.records {
            for sample in record.raw[28..284].chunks_exact_mut(2) {
                sample.copy_from_slice(&32766u16.to_be_bytes());
            }
        }
        assert!(verify_recovery(&report, stream, unmute).is_err());
        let mut status = json!({"levelEvent": {
            "connected": true, "leftRoomMute": false, "rightRoomMute": false,
            "players": [{"clientId": 4322}]
        }});
        assert!(is_recovered_status(&status, 4322));
        status["levelEvent"]["leftRoomMute"] = json!(true);
        assert!(!is_recovered_status(&status, 4322));
    }

    #[test]
    fn interruption_requires_suppressed_replies_and_remote_disappearance() {
        let case = Case::from_json(include_bytes!(
            "../examples/client-stream-interruption.json"
        ))
        .unwrap();
        assert!(case.client_probe_blockers().is_empty());
        let stream = case.stream_probe.as_ref().unwrap();
        let first = Instant::now();
        let paused = first + Duration::from_secs(1);
        let resumed = first + Duration::from_secs(3);
        let mut records = Vec::new();
        for n in 0..1600 {
            let at = first + Duration::from_micros(n * 2500);
            let mut raw = vec![0; 540];
            raw[20..24].copy_from_slice(&stream.client_id.to_be_bytes());
            raw[24..28].copy_from_slice(&(n as u32).to_be_bytes());
            records.push(Record {
                direction: Direction::Received,
                peer: "127.0.0.1:9991".parse().unwrap(),
                at,
                raw: raw.clone(),
            });
            if at < paused || at >= resumed {
                records.push(Record {
                    direction: Direction::Sent,
                    peer: "127.0.0.1:9991".parse().unwrap(),
                    at,
                    raw,
                });
            }
        }
        let mut report = Report {
            records,
            failure: None,
        };
        assert!(verify_interruption(&report, stream, paused, resumed).is_ok());
        assert!(verify_interruption(&report, stream, resumed, paused).is_err());
        report.records.push(Record {
            direction: Direction::Sent,
            peer: "127.0.0.1:9991".parse().unwrap(),
            at: paused + Duration::from_secs(1),
            raw: vec![0; 540],
        });
        assert!(verify_interruption(&report, stream, paused, resumed).is_err());
        let mut status = json!({"levelEvent": {
            "connected": true, "leftRoomMute": true, "players": []
        }});
        assert!(is_remote_absent_status(&status, 4322, 0));
        status["levelEvent"]["players"] = json!([{"clientId": 4322}]);
        assert!(!is_remote_absent_status(&status, 4322, 0));
        status["levelEvent"]["players"] = Value::Null;
        assert!(!is_remote_absent_status(&status, 4322, 0));
    }
}
