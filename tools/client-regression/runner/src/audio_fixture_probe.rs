//! Synthetic peer check for the case-derived audio fixture.
use crate::audio_fixture::{AudioEvent, AudioFixture, ProbeOptions};
use crate::audio_pcm::{configure, Endpoint, Parameters};
use crate::evidence::{verify_blob, write_blob, RawEvidence};
use crate::signal::{verify_sequence, Cable};
use crate::Case;
use alsa::ctl::Ctl;
use alsa::pcm::Access;
use alsa::Direction;
use serde::Serialize;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::{Duration, Instant};

pub struct Report {
    pub parameters: Vec<Parameters>,
    pub clock_frames: u64,
    pub fixture_capture: RawEvidence,
    pub peer_capture: RawEvidence,
    pub peer_first_frame: u64,
    pub endpoint_availability: Option<Vec<Availability>>,
}

#[derive(Serialize)]
pub struct Availability {
    stage: &'static str,
    capture_total: u32,
    capture_free: u32,
    playback_total: u32,
    playback_free: u32,
}

fn availability(ctl: &Ctl, stage: &'static str) -> io::Result<Availability> {
    let capture = ctl
        .pcm_info(1, 0, Direction::Capture)
        .map_err(io::Error::other)?;
    let playback = ctl
        .pcm_info(1, 1, Direction::Playback)
        .map_err(io::Error::other)?;
    Ok(Availability {
        stage,
        capture_total: capture.get_subdevices_count(),
        capture_free: capture.get_subdevices_avail(),
        playback_total: playback.get_subdevices_count(),
        playback_free: playback.get_subdevices_avail(),
    })
}

fn check_availability(
    sample: &Availability,
    capture_open: bool,
    playback_open: bool,
) -> io::Result<()> {
    let expected = |total: u32, free: u32, open: bool| {
        total > 0 && total.checked_sub(u32::from(open)) == Some(free)
    };
    if !expected(sample.capture_total, sample.capture_free, capture_open)
        || !expected(sample.playback_total, sample.playback_free, playback_open)
    {
        return Err(io::Error::other(format!(
            "unexpected aggregate PCM availability at {}: capture {}/{}, playback {}/{}",
            sample.stage,
            sample.capture_free,
            sample.capture_total,
            sample.playback_free,
            sample.playback_total
        )));
    }
    Ok(())
}

pub struct Failure {
    pub error: io::Error,
    pub cleanup_error: Option<String>,
}

/// Exercise the fixture with synthetic opposite-side PCM peers; never runs a client.
pub fn run(
    output: &Path,
    timeout: Duration,
    options: ProbeOptions,
    observe_opens: bool,
) -> Result<Report, Failure> {
    fn before_start(error: io::Error) -> Failure {
        Failure {
            error,
            cleanup_error: None,
        }
    }
    let case = Case::from_json(include_bytes!("../examples/client-duration-hold.json"))
        .map_err(|error| before_start(io::Error::other(error)))?;
    let end = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| before_start(io::Error::other("audio probe deadline overflow")))?;
    let fixture = AudioFixture::start_probe(&case, "audio", output, timeout, options)
        .map_err(before_start)?;
    let frames = if options.study.is_some_and(|study| study.long) {
        48_000
    } else {
        512
    };
    let bytes_needed = frames * 4;
    let result = (|| {
        let (mut parameters, clock_frames) =
            match fixture.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(AudioEvent::Ready {
                    parameters,
                    clock_frames,
                    ..
                }) => (parameters, clock_frames),
                Ok(AudioEvent::Failure { reason, .. }) => return Err(io::Error::other(reason)),
                Ok(AudioEvent::Capture { .. }) => {
                    return Err(io::Error::other("capture before audio readiness"))
                }
                Err(error) => return Err(io::Error::other(format!("audio readiness: {error}"))),
            };
        let ctl = if observe_opens {
            Some(Ctl::new("hw:Loopback", true).map_err(io::Error::other)?)
        } else {
            None
        };
        let mut endpoint_availability = Vec::new();
        if let Some(ctl) = &ctl {
            let sample = availability(ctl, "before_peer_open")?;
            check_availability(&sample, false, false)?;
            endpoint_availability.push(sample);
        }
        let (input, input_params) = configure(
            &Endpoint {
                role: "synthetic_client_capture",
                device: "hw:Loopback,1,0",
                direction: Direction::Capture,
                access: Access::RWInterleaved,
                buffer: 2048,
            },
            true,
            true,
        )
        .map_err(io::Error::other)?;
        if let Some(ctl) = &ctl {
            let sample = availability(ctl, "capture_open")?;
            check_availability(&sample, true, false)?;
            endpoint_availability.push(sample);
        }
        let (output_pcm, output_params) = configure(
            &Endpoint {
                role: "synthetic_client_playback",
                device: "hw:Loopback,1,1",
                direction: Direction::Playback,
                access: Access::RWInterleaved,
                buffer: 2048,
            },
            true,
            true,
        )
        .map_err(io::Error::other)?;
        if let Some(ctl) = &ctl {
            let sample = availability(ctl, "playback_open")?;
            check_availability(&sample, true, true)?;
            endpoint_availability.push(sample);
        }
        parameters.extend([input_params, output_params]);
        let input_io = input.io_i16().map_err(io::Error::other)?;
        let output_io = output_pcm.io_i16().map_err(io::Error::other)?;
        fixture.activate()?;
        let mut peer_samples = [0i16; 256];
        let mut marker = [0i16; 256];
        for frame in marker.chunks_exact_mut(2) {
            frame.copy_from_slice(&[12000, -12000]);
        }
        let mut peer_bytes = Vec::with_capacity(bytes_needed);
        let mut capture = None;
        while capture.is_none() || peer_bytes.len() < bytes_needed {
            if Instant::now() >= end {
                return Err(io::Error::other(
                    "case audio fixture probe deadline exceeded",
                ));
            }
            match output_io.writei(&marker) {
                Ok(_) => {}
                Err(error) if error.errno() == libc::EAGAIN => {}
                Err(error) => return Err(io::Error::other(format!("synthetic playback: {error}"))),
            }
            match input_io.readi(&mut peer_samples) {
                Ok(frames) => {
                    for frame in peer_samples[..frames * 2].chunks_exact(2) {
                        if peer_bytes.is_empty() && frame == [0, 0] {
                            continue;
                        }
                        if peer_bytes.len() < bytes_needed {
                            peer_bytes.extend_from_slice(&frame[0].to_le_bytes());
                            peer_bytes.extend_from_slice(&frame[1].to_le_bytes());
                        }
                    }
                }
                Err(error) if error.errno() == libc::EAGAIN => {}
                Err(error) => return Err(io::Error::other(format!("synthetic capture: {error}"))),
            }
            match fixture.recv_timeout(Duration::ZERO) {
                Ok(AudioEvent::Capture {
                    capture_id, raw, ..
                }) => {
                    if capture.is_some() || capture_id != "capture-1" {
                        return Err(io::Error::other("unexpected audio capture event"));
                    }
                    capture = Some(raw);
                }
                Ok(AudioEvent::Failure { reason, .. }) => return Err(io::Error::other(reason)),
                Ok(AudioEvent::Ready { .. }) => {
                    return Err(io::Error::other("duplicate audio readiness"))
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("audio fixture event channel closed"))
                }
            }
            thread::sleep(Duration::from_millis(1));
        }
        let first = i16::from_le_bytes([peer_bytes[0], peer_bytes[1]]);
        if !(10_000..=18_191).contains(&first) {
            return Err(io::Error::other(
                "synthetic capture did not begin with the case sequence",
            ));
        }
        let first = (first - 10_000) as u64;
        verify_sequence(Cable::A, &peer_bytes, first, frames).map_err(io::Error::other)?;
        let peer_capture = write_blob(output, "audio-peer-capture.pcm", &peer_bytes)?;
        let fixture_capture = capture.ok_or_else(|| io::Error::other("fixture capture missing"))?;
        verify_blob(output, &fixture_capture)?;
        let captured = fs::read(output.join(&fixture_capture.id))?;
        if captured.len() != bytes_needed
            || !captured
                .chunks_exact(4)
                .any(|frame| frame == [0xe0, 0x2e, 0x20, 0xd1])
        {
            return Err(io::Error::other(
                "fixture capture did not observe the synthetic marker",
            ));
        }
        if frames > 512
            && !captured
                .chunks_exact(4)
                .all(|frame| frame == [0xe0, 0x2e, 0x20, 0xd1])
        {
            return Err(io::Error::other(
                "long fixture capture contains a non-marker frame",
            ));
        }
        Ok(Report {
            parameters,
            clock_frames,
            fixture_capture,
            peer_capture,
            peer_first_frame: first,
            endpoint_availability: ctl.map(|_| endpoint_availability),
        })
    })();
    let cleanup = fixture.shutdown_checked(Duration::from_secs(3));
    match (result, cleanup) {
        (Ok(report), Ok(Ok(()))) => Ok(report),
        (Err(error), Ok(Ok(()))) => Err(Failure {
            error,
            cleanup_error: None,
        }),
        (Ok(_), Ok(Err(error))) => Err(Failure {
            error,
            cleanup_error: None,
        }),
        (Err(error), Ok(Err(worker))) => Err(Failure {
            error: io::Error::other(format!("{error}; audio worker: {worker}")),
            cleanup_error: None,
        }),
        (Ok(_), Err(error)) => Err(Failure {
            error: io::Error::other("audio fixture shutdown failed"),
            cleanup_error: Some(error.to_string()),
        }),
        (Err(error), Err(cleanup)) => Err(Failure {
            error,
            cleanup_error: Some(cleanup.to_string()),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn availability_requires_exact_expected_open_counts() {
        let mut sample = Availability {
            stage: "test",
            capture_total: 8,
            capture_free: 8,
            playback_total: 8,
            playback_free: 8,
        };
        assert!(check_availability(&sample, false, false).is_ok());
        sample.capture_free = 7;
        assert!(check_availability(&sample, true, false).is_ok());
        assert!(check_availability(&sample, false, false).is_err());
        sample.playback_free = 7;
        assert!(check_availability(&sample, true, true).is_ok());
        sample.capture_free = 6;
        assert!(check_availability(&sample, true, true).is_err());
        sample.capture_total = 0;
        assert!(check_availability(&sample, true, true).is_err());
    }
}
