//! Photosensitivity flash limiter for cmd-8 LED streams (issue #12).
//!
//! Pure logic, no HID: given the previous *emitted* 378-byte interleaved
//! RGB frame and a candidate frame, cap how fast the board-mean
//! luminance may change. When the candidate would move the mean faster
//! than the configured rate, the emitted frame is interpolated toward
//! the previous frame just enough to respect the cap, so hue/content
//! still progresses instead of freezing or strobing.
//!
//! This is a comfort/safety aid, not a medical guarantee: it bounds
//! whole-board mean-luminance slew, which is the dominant term for
//! beat-flash / strobe patterns, but it does not model per-key spatial
//! contrast or colour-opponent flicker. `--reduced-motion` is the
//! conservative preset; `--flash-limit <units/s>` sets the rate
//! explicitly (mean luminance is 0.0 black ..= 1.0 white).

use anyhow::{bail, Result};

/// Conservative preset for `--reduced-motion`: mean luminance may slew
/// at most this many units per second (full black→white in ~3 s).
pub(crate) const REDUCED_MOTION_RATE: f32 = 0.35;

/// Largest accepted `--flash-limit` value. Above this the limiter would
/// never engage at the 30 fps cmd-8 ceiling, so accepting it would be
/// a false promise.
pub(crate) const MAX_FLASH_RATE: f32 = 30.0;

/// Resolve the global flags into an optional rate, validating ranges.
/// An explicit `--flash-limit` wins over `--reduced-motion`.
pub(crate) fn resolve_rate(flash_limit: Option<f32>, reduced_motion: bool) -> Result<Option<f32>> {
    match flash_limit {
        Some(rate) => {
            if !rate.is_finite() || rate <= 0.0 || rate > MAX_FLASH_RATE {
                bail!(
                    "--flash-limit must be in (0, {MAX_FLASH_RATE}] mean-luminance units/second, got {rate}"
                );
            }
            Ok(Some(rate))
        }
        None if reduced_motion => Ok(Some(REDUCED_MOTION_RATE)),
        None => Ok(None),
    }
}

/// Mean Rec. 709 luminance of an interleaved RGB frame, 0.0..=1.0.
/// Trailing bytes that do not form a whole pixel are ignored.
pub(crate) fn mean_luminance(frame: &[u8]) -> f32 {
    let pixels = frame.len() / 3;
    if pixels == 0 {
        return 0.0;
    }
    let mut sum = 0.0f32;
    for px in frame.chunks_exact(3) {
        sum += 0.2126 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[2] as f32;
    }
    sum / (pixels as f32 * 255.0)
}

/// Stateful limiter: remembers the last emitted frame so the slew cap
/// is measured against what the board actually showed.
#[derive(Clone, Debug)]
pub(crate) struct FlashLimiter {
    rate: f32,
    prev: Option<Vec<u8>>,
    /// Frames that had to be pulled back toward the previous frame.
    pub(crate) limited: u64,
}

impl FlashLimiter {
    pub(crate) fn new(rate: f32) -> Self {
        Self {
            rate,
            prev: None,
            limited: 0,
        }
    }

    /// Limit `frame` in place for a frame period of `dt` seconds.
    /// The first frame is emitted unchanged (there is no previous
    /// board state to flash *from* within this stream; the snapshot
    /// restore path is a config write, not a stream frame).
    pub(crate) fn apply(&mut self, frame: &mut [u8], dt: f32) {
        let Some(prev) = &self.prev else {
            self.prev = Some(frame.to_vec());
            return;
        };
        if prev.len() != frame.len() || !dt.is_finite() || dt <= 0.0 {
            self.prev = Some(frame.to_vec());
            return;
        }
        let delta = (mean_luminance(frame) - mean_luminance(prev)).abs();
        let allowed = self.rate * dt;
        if delta > allowed && delta > 0.0 {
            // Interpolate candidate → prev. Mean luminance is linear in
            // the bytes, so scaling the byte difference by
            // allowed/delta lands the mean exactly on the cap (up to
            // rounding).
            let keep = (allowed / delta).clamp(0.0, 1.0);
            for (f, p) in frame.iter_mut().zip(prev.iter()) {
                let v = *p as f32 + (*f as f32 - *p as f32) * keep;
                *f = v.round().clamp(0.0, 255.0) as u8;
            }
            self.limited += 1;
        }
        self.prev = Some(frame.to_vec());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(v: u8) -> Vec<u8> {
        vec![v; 378]
    }

    #[test]
    fn resolve_rate_validation_and_precedence() {
        assert_eq!(resolve_rate(None, false).unwrap(), None);
        assert_eq!(resolve_rate(None, true).unwrap(), Some(REDUCED_MOTION_RATE));
        assert_eq!(resolve_rate(Some(2.0), true).unwrap(), Some(2.0));
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY, MAX_FLASH_RATE + 1.0] {
            assert!(resolve_rate(Some(bad), false).is_err(), "{bad}");
        }
    }

    #[test]
    fn mean_luminance_bounds() {
        assert_eq!(mean_luminance(&solid(0)), 0.0);
        assert!((mean_luminance(&solid(255)) - 1.0).abs() < 1e-6);
        assert_eq!(mean_luminance(&[]), 0.0);
    }

    #[test]
    fn strobe_is_slewed_to_the_cap() {
        // 10 fps, cap 1.0/s → at most 0.1 mean-luminance per frame.
        let mut lim = FlashLimiter::new(1.0);
        let mut frame = solid(0);
        lim.apply(&mut frame, 0.1);
        assert_eq!(frame, solid(0), "first frame passes through");
        let mut prev_mean = 0.0f32;
        for i in 0..20 {
            let mut frame = solid(if i % 2 == 0 { 255 } else { 0 });
            lim.apply(&mut frame, 0.1);
            let mean = mean_luminance(&frame);
            assert!(
                (mean - prev_mean).abs() <= 0.1 + 0.01,
                "frame {i}: mean {mean} vs prev {prev_mean}"
            );
            prev_mean = mean;
        }
        assert!(lim.limited > 0);
    }

    #[test]
    fn gentle_changes_pass_unchanged() {
        let mut lim = FlashLimiter::new(5.0);
        let mut a = solid(100);
        lim.apply(&mut a, 0.1);
        let mut b = solid(110);
        lim.apply(&mut b, 0.1);
        assert_eq!(b, solid(110));
        assert_eq!(lim.limited, 0);
    }

    #[test]
    fn ramp_reaches_target_eventually() {
        let mut lim = FlashLimiter::new(1.0);
        let mut frame = solid(0);
        lim.apply(&mut frame, 0.1);
        for _ in 0..30 {
            frame = solid(255);
            lim.apply(&mut frame, 0.1);
        }
        assert!(mean_luminance(&frame) > 0.95);
    }
}
