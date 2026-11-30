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
    pub connect_budget_ms: u64,
    pub warmup_ms: u64,
    pub baseline_ms: u64,
    pub settle_ms: u64,
    pub muted_ms: u64,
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
            || mute["iValue1"] != 0
            || mute["iValue2"] != 1
        {
            return Err(invalid(
                "stream commands must connect the declared UDP peer and mute left channel",
            ));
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
    journal.record("udp", "datagram_index", &json!({"raw": raw, "records": index.len(), "failure": report.failure.as_ref().map(ToString::to_string)}))
}

pub fn verify_pcm(bytes: &[u8]) -> Result<(), String> {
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
        if (8000..=8400).contains(&left) && (8000..=8400).contains(&right) {
            positive += 1;
            if last == Some(false) {
                transitions += 1;
            }
            last = Some(true);
            polarity.push(1i8);
        } else if (-8400..=-8000).contains(&left) && (-8400..=-8000).contains(&right) {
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
    if positive + negative < 43_200 || positive < 14_400 || negative < 14_400 || transitions < 20 {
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
            (best * 100 >= window.len() * 90).then_some(window.len())
        })
        .sum();
    if matching_frames < 43_200 {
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

pub fn is_post_mute_status(message: &Value, remote_id: u32) -> bool {
    let level = &message["levelEvent"];
    level["connected"] == true
        && level["leftRoomMute"] == true
        && level["players"]
            .as_array()
            .is_some_and(|players| players.iter().any(|player| player["clientId"] == remote_id))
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
    let mut left_energy = 0u128;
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
            }
        }
    }
    let baseline_ms = mute.duration_since(baseline_start).as_millis();
    let required = [
        (baseline_ms * 300 / 1000) as usize,
        (stream.muted_ms as u128 * 300 / 1000) as usize,
    ];
    for i in 0..2 {
        if counts[i] < required[i]
            || samples[i] == 0
            || gaps[i] * 100 > counts[i] * 5
            || right_active[i] * 100 < samples[i] * 80
            || right_energy[i] < samples[i] as u128 * 512u128.pow(2)
        {
            return Err(format!("UDP signal window {i} mismatch: packets={}, required={}, samples={}, right_active={}, gaps={}", counts[i], required[i], samples[i], right_active[i], gaps[i]));
        }
    }
    if left_active * 100 < samples[0] * 80
        || left_positive * 100 < samples[0] * 55
        || opposed * 100 < samples[0] * 80
        || left_energy < samples[0] as u128 * 512u128.pow(2)
        || left_silent * 100 < samples[1] * 99
    {
        return Err(format!("UDP channel marker/mute mismatch: baseline_samples={}, left_active={left_active}, left_positive={left_positive}, opposed={opposed}, muted_samples={}, left_silent={left_silent}", samples[0], samples[1]));
    }
    Ok(
        json!({"baseline_packets": counts[0], "muted_packets": counts[1], "samples": samples,
        "left_active": left_active, "left_positive": left_positive, "opposed": opposed,
        "left_silent": left_silent, "right_active": right_active, "sequence_breaks": gaps,
        "left_mean_square": left_energy / samples[0] as u128,
        "right_mean_square": [right_energy[0] / samples[0] as u128, right_energy[1] / samples[1] as u128]}),
    )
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
        assert!(is_post_mute_status(&status, 4322));
        status["levelEvent"]["connected"] = json!(false);
        assert!(!is_post_mute_status(&status, 4322));
        status["levelEvent"]["connected"] = json!(true);
        status["levelEvent"]["leftRoomMute"] = Value::Null;
        assert!(!is_post_mute_status(&status, 4322));
        status["levelEvent"]["leftRoomMute"] = json!(true);
        assert!(!is_post_mute_status(&status, 9999));
    }

    #[test]
    fn playback_oracle_rejects_silence_and_one_channel_corruption() {
        let mut pcm = Vec::new();
        for i in 0..48_000 {
            let value: i16 = if (i / 128) % 2 == 0 { 8192 } else { -8192 };
            pcm.extend_from_slice(&value.to_le_bytes());
            pcm.extend_from_slice(&value.to_le_bytes());
        }
        assert!(verify_pcm(&pcm).is_ok());
        let mut brief_gap = pcm.clone();
        brief_gap[4000..4512].fill(0);
        assert!(verify_pcm(&brief_gap).is_ok());
        assert!(verify_pcm(&vec![0; pcm.len()]).is_err());
        let mut wrong_period = Vec::new();
        for i in 0..48_000 {
            let value: i16 = if (i / 64) % 2 == 0 { 8192 } else { -8192 };
            wrong_period.extend_from_slice(&value.to_le_bytes());
            wrong_period.extend_from_slice(&value.to_le_bytes());
        }
        assert!(verify_pcm(&wrong_period).is_err());
        for frame in pcm.chunks_exact_mut(4) {
            frame[2..].copy_from_slice(&0i16.to_le_bytes());
        }
        assert!(verify_pcm(&pcm).is_err());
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
}
