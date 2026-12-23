//! PAL4 discrete action reducer (`0x00407a00`, `0x004080b0`, `0x00407fa0`, `0x00407760`).
//!
//! Retail PAL4 does not pass raw per-frame button edges directly to the field
//! cursor-claim resolver. Instead, each input channel maintains a discrete
//! record (`duration_ticks`, `mode`, retained `release_pulse`, and a 100 ms
//! chain/release timer):
//! - The first raw down sample from idle arms the channel (`duration == 0`);
//!   the second consecutive down sample reduces to `duration == 1` with
//!   `mode == 1` (fresh claim) or `mode == 2` (quick re-press within the
//!   100 ms chain window: refreshes cursor without claiming).
//! - Release sets `duration = 0` and retains `release_pulse = true` for
//!   `<= 100 ms` (preserved at 100 ms, cleared at 101 ms).
//! - Explicit reset (`0x00407760`, called on `lock_player` lock/unlock)
//!   clears both raw and reduced history so a still-held primary button
//!   misses on the first subsequent sample and produces a fresh
//!   `(mode == 1, duration == 1)` claim on the second.

/// Retail 100 ms retention window for release pulses and quick re-press chains
/// (`0x00407fa0`: preserved at 100 ms, cleared at 101 ms).
pub const PAL4_INPUT_WINDOW_MS: u32 = 100;

/// Per-channel discrete reduced record matching PAL4's 16-byte input slot
/// (`+0x21c8..+0x21d4` primary, `+0x18b8..+0x18c4` examine/Space,
/// `+0x18a8..+0x18b4` Escape).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReducedActionChannel {
    /// Held tick count (`+0x00` / `+0x21d4` / `+0x18c4`). `0` when up or on
    /// the initial arming sample.
    pub duration_ticks: u32,
    /// Press mode (`+0x04` / `+0x21c8` / `+0x18b8`). Low nibble `1` = fresh
    /// press, `2` = quick re-press within `PAL4_INPUT_WINDOW_MS`.
    pub mode: u32,
    /// Retained release marker (`+0x08` / `+0x21d0` / `+0x18c0`), kept alive
    /// for `<= 100 ms` after release.
    pub release_pulse: bool,
    /// Whether the previous raw sample started arming a press from idle.
    armed_press: bool,
    /// Whether a prior release is still within the 100 ms quick-chain window.
    chain_active: bool,
    /// Milliseconds elapsed since the first up sample after a press.
    elapsed_since_release_ms: u32,
}

impl ReducedActionChannel {
    /// Advance this channel by one discrete sample with elapsed `dt_ms`.
    pub fn sample(&mut self, raw_down: bool, dt_ms: u32) {
        if raw_down {
            if self.duration_ticks > 0 {
                self.duration_ticks = self.duration_ticks.saturating_add(1);
                // Keep release_pulse decaying if somehow set; normal held
                // ticks keep the active mode and clear any expired pulse.
                if self.release_pulse {
                    self.elapsed_since_release_ms =
                        self.elapsed_since_release_ms.saturating_add(dt_ms);
                    if self.elapsed_since_release_ms > PAL4_INPUT_WINDOW_MS {
                        self.release_pulse = false;
                        self.chain_active = false;
                    }
                }
            } else if self.armed_press {
                // Second consecutive down sample produces the reduced press.
                let quick_chain =
                    self.chain_active && self.elapsed_since_release_ms <= PAL4_INPUT_WINDOW_MS;
                self.mode = if quick_chain { 2 } else { 1 };
                self.duration_ticks = 1;
                self.release_pulse = false;
                self.chain_active = false;
                self.elapsed_since_release_ms = 0;
            } else {
                // First raw down sample from idle: arm without claiming yet.
                self.armed_press = true;
                self.duration_ticks = 0;
                self.mode = 0;
                if self.chain_active || self.release_pulse {
                    self.elapsed_since_release_ms =
                        self.elapsed_since_release_ms.saturating_add(dt_ms);
                    if self.elapsed_since_release_ms > PAL4_INPUT_WINDOW_MS {
                        self.release_pulse = false;
                        self.chain_active = false;
                    }
                }
            }
        } else if self.duration_ticks > 0 {
            // Transition from reduced held -> released.
            self.duration_ticks = 0;
            self.mode = 0;
            self.armed_press = false;
            self.release_pulse = true;
            self.chain_active = true;
            self.elapsed_since_release_ms = 0;
        } else {
            self.armed_press = false;
            self.mode = 0;
            if self.release_pulse || self.chain_active {
                self.elapsed_since_release_ms =
                    self.elapsed_since_release_ms.saturating_add(dt_ms);
                if self.elapsed_since_release_ms > PAL4_INPUT_WINDOW_MS {
                    self.release_pulse = false;
                    self.chain_active = false;
                }
            }
        }
    }

    /// Clear raw and reduced history (`0x00407760`).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// True on a fresh single-press claim (`duration == 1 && (mode & 0xf) == 1`).
    pub fn is_fresh_claim(&self) -> bool {
        self.duration_ticks == 1 && (self.mode & 0xf) == 1
    }

    /// True when the channel is up and its retained release marker is active
    /// (`duration == 0 && release_pulse`).
    pub fn is_retained_release(&self) -> bool {
        self.duration_ticks == 0 && self.release_pulse
    }

    /// True when this channel acts as an active Escape inhibit
    /// (`duration > 0 && (mode & 0xf) != 0`).
    pub fn is_inhibit_active(&self) -> bool {
        self.duration_ticks > 0 && (self.mode & 0xf) != 0
    }
}

/// Reduced field action channels consumed by PAL4's cursor-claim resolver.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pal4ActionReducer {
    /// Primary mouse button (`+0x21c8..+0x21d4`).
    pub primary: ReducedActionChannel,
    /// Examine / Space key (`+0x18b8..+0x18c4`).
    pub examine: ReducedActionChannel,
    /// Escape inhibit key (`+0x18a8..+0x18b4`).
    pub escape: ReducedActionChannel,
}

impl Pal4ActionReducer {
    /// Sample raw button states for one frame using `dt_ms`.
    pub fn sample(
        &mut self,
        primary_down: bool,
        examine_down: bool,
        escape_down: bool,
        dt_ms: u32,
    ) {
        self.primary.sample(primary_down, dt_ms);
        self.examine.sample(examine_down, dt_ms);
        self.escape.sample(escape_down, dt_ms);
    }

    /// Explicit reset (`0x00407760`), invoked on `lock_player` lock and unlock.
    pub fn reset(&mut self) {
        self.primary.reset();
        self.examine.reset();
        self.escape.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_down_sample_arms_and_second_claims_with_mode_1() {
        let mut ch = ReducedActionChannel::default();
        ch.sample(true, 16);
        assert_eq!(ch.duration_ticks, 0);
        assert!(!ch.is_fresh_claim());

        ch.sample(true, 16);
        assert_eq!(ch.duration_ticks, 1);
        assert_eq!(ch.mode, 1);
        assert!(ch.is_fresh_claim());

        ch.sample(true, 16);
        assert_eq!(ch.duration_ticks, 2);
        assert!(!ch.is_fresh_claim());
    }

    #[test]
    fn release_pulse_preserved_at_100ms_and_cleared_at_101ms() {
        let mut ch = ReducedActionChannel::default();
        ch.sample(true, 16);
        ch.sample(true, 16);
        // First up sample sets retained release pulse at elapsed = 0.
        ch.sample(false, 16);
        assert!(ch.is_retained_release());

        // Preserved at exactly 100 ms after first up sample.
        ch.sample(false, 100);
        assert!(ch.is_retained_release());

        // Cleared at 101 ms.
        ch.sample(false, 1);
        assert!(!ch.is_retained_release());
    }

    #[test]
    fn quick_repress_within_100ms_produces_mode_2_and_does_not_claim() {
        let mut ch = ReducedActionChannel::default();
        ch.sample(true, 16);
        ch.sample(true, 16);
        assert!(ch.is_fresh_claim());

        // Release -> elapsed = 0.
        ch.sample(false, 16);
        assert!(ch.is_retained_release());

        // Re-press within 100 ms (16 + 16 = 32 ms).
        ch.sample(true, 16);
        assert_eq!(ch.duration_ticks, 0);
        ch.sample(true, 16);
        assert_eq!(ch.duration_ticks, 1);
        assert_eq!(ch.mode, 2);
        assert!(!ch.is_fresh_claim());
    }

    #[test]
    fn repress_after_101ms_produces_fresh_mode_1_claim() {
        let mut ch = ReducedActionChannel::default();
        ch.sample(true, 16);
        ch.sample(true, 16);
        ch.sample(false, 16);
        ch.sample(false, 101);
        assert!(!ch.is_retained_release());

        ch.sample(true, 16);
        assert!(!ch.is_fresh_claim());
        ch.sample(true, 16);
        assert_eq!(ch.mode, 1);
        assert_eq!(ch.duration_ticks, 1);
        assert!(ch.is_fresh_claim());
    }

    #[test]
    fn reset_while_physically_held_misses_first_sample_and_claims_on_second() {
        let mut reducer = Pal4ActionReducer::default();
        reducer.sample(true, false, false, 16);
        reducer.sample(true, false, false, 16);
        assert!(reducer.primary.is_fresh_claim());

        // lock_player unlock resets raw + reduced history (0x00407760).
        reducer.reset();
        // Without physical release, first held sample does not claim.
        reducer.sample(true, false, false, 16);
        assert_eq!(reducer.primary.duration_ticks, 0);
        assert!(!reducer.primary.is_fresh_claim());

        // Second held sample reduces to mode 1, duration 1 and claims again.
        reducer.sample(true, false, false, 16);
        assert_eq!(reducer.primary.mode, 1);
        assert_eq!(reducer.primary.duration_ticks, 1);
        assert!(reducer.primary.is_fresh_claim());
    }
}
