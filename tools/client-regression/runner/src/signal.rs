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
}
