use std::fmt;

#[derive(Clone, Copy, Debug)]
pub enum Cable {
    A,
    B,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SignalError {
    pub frame: usize,
    pub message: String,
}

impl fmt::Display for SignalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "frame {}: {}", self.frame, self.message)
    }
}

impl std::error::Error for SignalError {}

/// Verify a complete interleaved S16_LE sequence without deriving samples from product code.
pub fn verify_sequence(
    cable: Cable,
    bytes: &[u8],
    first_frame: u64,
    expected_frames: usize,
) -> Result<(), SignalError> {
    if expected_frames == 0 || expected_frames.checked_mul(4) != Some(bytes.len()) {
        return Err(SignalError {
            frame: 0,
            message: "capture length does not match the required stereo frame count".to_owned(),
        });
    }
    for (index, frame) in bytes.chunks_exact(4).enumerate() {
        let sequence = ((first_frame % 8192 + index as u64 % 8192) % 8192) as i16;
        let expected = match cable {
            Cable::A => (10_000 + sequence, -10_000 - sequence),
            Cable::B => (-20_000 + sequence, 20_000 - sequence),
        };
        let actual = (
            i16::from_le_bytes([frame[0], frame[1]]),
            i16::from_le_bytes([frame[2], frame[3]]),
        );
        if actual != expected {
            return Err(SignalError {
                frame: index,
                message: format!("expected {expected:?}, received {actual:?}"),
            });
        }
    }
    Ok(())
}

/// Verify an explicitly aligned 32-bit frame counter encoded in stereo S16_LE.
/// The sequence wraps after 2^32 frames, not after the legacy 8192-frame period.
pub fn verify_counter_sequence(
    cable: Cable,
    bytes: &[u8],
    first_frame: u32,
    expected_frames: usize,
) -> Result<(), SignalError> {
    if expected_frames == 0 || expected_frames.checked_mul(4) != Some(bytes.len()) {
        return Err(SignalError {
            frame: 0,
            message: "capture length does not match the required stereo frame count".to_owned(),
        });
    }
    let masks = match cable {
        Cable::A => (0x1357u16, 0x2468u16),
        Cable::B => (0xa5c3u16, 0x7e19u16),
    };
    for (index, frame) in bytes.chunks_exact(4).enumerate() {
        let sequence = first_frame.wrapping_add(index as u32);
        let actual = (
            u16::from_le_bytes([frame[0], frame[1]]),
            u16::from_le_bytes([frame[2], frame[3]]),
        );
        let expected = (
            (sequence as u16) ^ masks.0,
            ((sequence >> 16) as u16) ^ (sequence as u16).rotate_left(7) ^ masks.1,
        );
        if actual != expected {
            return Err(SignalError {
                frame: index,
                message: format!("expected {expected:?}, received {actual:?}"),
            });
        }
    }
    Ok(())
}

pub fn verify_probe_markers(
    phase: &str,
    cable: Cable,
    bytes: &[u8],
    expected_frames: usize,
) -> Result<(), SignalError> {
    let expected = match (phase, cable) {
        ("markers" | "silence-b", Cable::A) => (16383i16, 0i16),
        ("markers" | "silence-a", Cable::B) => (0, -8192),
        ("swapped", Cable::A) => (0, 12000),
        ("swapped", Cable::B) => (-12000, 0),
        ("silence-a", Cable::A) | ("silence-b", Cable::B) => (0, 0),
        _ => {
            return Err(SignalError {
                frame: 0,
                message: "unknown marker phase".into(),
            })
        }
    };
    if expected_frames == 0 || expected_frames.checked_mul(4) != Some(bytes.len()) {
        return Err(SignalError {
            frame: 0,
            message: "capture length does not match the required stereo frame count".into(),
        });
    }
    for (index, frame) in bytes.chunks_exact(4).enumerate() {
        let actual = (
            i16::from_le_bytes([frame[0], frame[1]]),
            i16::from_le_bytes([frame[2], frame[3]]),
        );
        if actual != expected {
            return Err(SignalError {
                frame: index,
                message: format!("expected {expected:?}, received {actual:?}"),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(frames: &[(i16, i16)]) -> Vec<u8> {
        frames
            .iter()
            .flat_map(|(left, right)| left.to_le_bytes().into_iter().chain(right.to_le_bytes()))
            .collect()
    }

    #[test]
    fn detects_swapped_dropped_and_duplicated_frames() {
        let correct = [(10000, -10000), (10001, -10001), (10002, -10002)];
        assert!(verify_sequence(Cable::A, &bytes(&correct), 0, 3).is_ok());
        assert!(verify_sequence(Cable::B, &bytes(&correct), 0, 3).is_err());
        assert!(
            verify_sequence(Cable::A, &bytes(&[(10000, -10000), (10002, -10002)]), 0, 2).is_err()
        );
        assert!(
            verify_sequence(Cable::A, &bytes(&[(10000, -10000), (10000, -10000)]), 0, 2).is_err()
        );
        assert!(verify_sequence(Cable::A, &bytes(&[(-10000, 10000)]), 0, 1).is_err());
        assert!(verify_sequence(Cable::A, &bytes(&correct[..2]), 0, 3).is_err());
        assert!(verify_sequence(Cable::A, &[0, 0, 0], 0, 1).is_err());
    }

    #[test]
    fn handles_sequence_wrap_using_explicit_start_frame() {
        let capture = [(18191, -18191), (10000, -10000)];
        assert!(verify_sequence(Cable::A, &bytes(&capture), 8191, 2).is_ok());
        assert!(verify_sequence(Cable::A, &bytes(&capture), 0, 2).is_err());
    }

    #[test]
    fn counter_sequence_rejects_swaps_and_full_legacy_period_loss() {
        let correct = [0x57, 0x13, 0x68, 0x24, 0x56, 0x13, 0xe8, 0x24];
        assert!(verify_counter_sequence(Cable::A, &correct, 0, 2).is_ok());
        assert!(verify_counter_sequence(Cable::B, &correct, 0, 2).is_err());
        assert!(verify_counter_sequence(
            Cable::A,
            &[0x68, 0x24, 0x57, 0x13, 0xe8, 0x24, 0x56, 0x13],
            0,
            2
        )
        .is_err());
        assert!(verify_counter_sequence(
            Cable::A,
            &[0x57, 0x13, 0x68, 0x24, 0x56, 0x33, 0xf8, 0x24],
            0,
            2
        )
        .is_err());
        assert!(verify_counter_sequence(
            Cable::A,
            &[0x57, 0x13, 0x68, 0x24, 0x57, 0x13, 0x68, 0x24],
            0,
            2
        )
        .is_err());
        assert!(verify_counter_sequence(Cable::A, &correct, 0, 3).is_err());
    }

    #[test]
    fn counter_sequence_wraps_at_32_bits() {
        let capture = [0xa8, 0xec, 0x68, 0x24, 0x57, 0x13, 0x68, 0x24];
        assert!(verify_counter_sequence(Cable::A, &capture, u32::MAX, 2).is_ok());
    }

    #[test]
    fn marker_oracle_rejects_crossfeed_and_corruption() {
        assert!(verify_probe_markers("markers", Cable::A, &[0xff, 0x3f, 0, 0], 1).is_ok());
        assert!(verify_probe_markers("markers", Cable::B, &[0xff, 0x3f, 0, 0], 1).is_err());
        assert!(verify_probe_markers("silence-a", Cable::A, &[0, 0, 0, 1], 1).is_err());
        assert!(verify_probe_markers("unknown", Cable::A, &[0, 0, 0, 0], 1).is_err());
    }
}
