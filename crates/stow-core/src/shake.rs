//! Pure kinematic shake-to-summon detector.
//!
//! Designed to be completely OS- and clock-independent: callers feed raw mouse
//! deltas and monotonic millisecond timestamps. The detector only arms while a
//! primary-button drag is active and tracks opposing motion legs along both X
//! and Y axes independently so normal text selection, scrolling, resizing, and
//! micro-jitter never trigger false positives.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Sensitivity parameters for the shake-while-dragging detector.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ShakeConfig {
    /// Sliding time window (ms) in which reversals must occur.
    pub window_ms: u64,
    /// Minimum number of confirmed direction reversals within `window_ms`.
    pub min_reversals: usize,
    /// Minimum travel (in raw/scaled mouse units) per leg to count as a reversal.
    pub min_leg_distance: f32,
    /// Minimum cumulative travel across the qualifying legs in the window.
    pub min_total_distance: f32,
    /// Cooldown (ms) after triggering before another trigger can fire.
    pub cooldown_ms: u64,
}

impl Default for ShakeConfig {
    fn default() -> Self {
        Self {
            window_ms: 550,
            min_reversals: 4,
            min_leg_distance: 38.0,
            min_total_distance: 190.0,
            cooldown_ms: 850,
        }
    }
}

/// User-facing shake sensitivity presets mapped to calibrated [`ShakeConfig`] values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShakePreset {
    /// Triggers more easily with fewer, shorter reversals.
    Gentle,
    /// Default balanced threshold resisting false positives during normal dragging.
    Balanced,
    /// Requires a firmer, faster shake to avoid accidental triggers.
    Strict,
}

impl ShakePreset {
    /// All presets in UI display order.
    pub const ALL: [Self; 3] = [Self::Gentle, Self::Balanced, Self::Strict];

    /// Short UI label for this preset.
    pub fn label(self) -> &'static str {
        match self {
            Self::Gentle => "Gentle",
            Self::Balanced => "Balanced",
            Self::Strict => "Strict",
        }
    }

    /// Returns the calibrated kinematic [`ShakeConfig`] for this preset.
    pub fn to_config(self) -> ShakeConfig {
        match self {
            Self::Gentle => ShakeConfig {
                window_ms: 650,
                min_reversals: 3,
                min_leg_distance: 28.0,
                min_total_distance: 130.0,
                cooldown_ms: 750,
            },
            Self::Balanced => ShakeConfig::default(),
            Self::Strict => ShakeConfig {
                window_ms: 480,
                min_reversals: 5,
                min_leg_distance: 52.0,
                min_total_distance: 270.0,
                cooldown_ms: 950,
            },
        }
    }

    /// Infers the closest preset for an arbitrary [`ShakeConfig`] (for example
    /// when loading an existing `config.json`).
    pub fn from_config(cfg: &ShakeConfig) -> Self {
        if cfg.min_reversals <= 3 || cfg.min_leg_distance <= 32.0 {
            Self::Gentle
        } else if cfg.min_reversals >= 5 || cfg.min_leg_distance >= 46.0 {
            Self::Strict
        } else {
            Self::Balanced
        }
    }
}

/// Maximum pause (ms) between consecutive mouse samples before resetting the
/// current active leg so slow, intermittent drags never accumulate into a shake.
const IDLE_LEG_RESET_MS: u64 = 180;

#[derive(Debug, Default, Clone)]
struct AxisTracker {
    /// Current travel direction: -1, 0, or +1.
    dir: i8,
    /// Distance accumulated along `dir`.
    leg_dist: f32,
    /// Distance accumulated in the opposite direction before confirming a turn.
    opp_dist: f32,
    /// Confirmed reversals `(timestamp_ms, completed_leg_distance)` within the window.
    reversals: VecDeque<(u64, f32)>,
}

impl AxisTracker {
    fn reset(&mut self) {
        self.dir = 0;
        self.leg_dist = 0.0;
        self.opp_dist = 0.0;
        self.reversals.clear();
    }

    fn reset_active_leg(&mut self) {
        self.dir = 0;
        self.leg_dist = 0.0;
        self.opp_dist = 0.0;
    }

    /// Feeds a 1D delta along this axis and returns `true` if a shake triggered.
    fn push(&mut self, delta: f32, now_ms: u64, cfg: &ShakeConfig) -> bool {
        if delta.abs() < f32::EPSILON {
            return false;
        }

        let jitter_deadzone = (cfg.min_leg_distance * 0.25).clamp(6.0, 16.0);
        let sign: i8 = if delta > 0.0 { 1 } else { -1 };
        let mag = delta.abs();

        if self.dir == 0 {
            self.dir = sign;
            self.leg_dist = mag;
            self.opp_dist = 0.0;
        } else if sign == self.dir {
            self.leg_dist += mag;
            self.opp_dist = 0.0;
        } else {
            self.opp_dist += mag;
            if self.opp_dist >= jitter_deadzone {
                if self.leg_dist >= cfg.min_leg_distance {
                    self.reversals.push_back((now_ms, self.leg_dist));
                }
                self.dir = sign;
                self.leg_dist = self.opp_dist;
                self.opp_dist = 0.0;
            }
        }

        // Prune reversals outside the sliding window.
        let cutoff = now_ms.saturating_sub(cfg.window_ms);
        while let Some(&(ts, _)) = self.reversals.front() {
            if ts < cutoff {
                self.reversals.pop_front();
            } else {
                break;
            }
        }

        if self.reversals.len() >= cfg.min_reversals {
            let total_dist: f32 = self.reversals.iter().map(|&(_, d)| d).sum();
            if total_dist >= cfg.min_total_distance {
                return true;
            }
        }

        false
    }
}

/// Stateful kinematic shake detector.
#[derive(Debug, Clone)]
pub struct ShakeDetector {
    config: ShakeConfig,
    dragging: bool,
    last_sample_ms: Option<u64>,
    cooldown_until_ms: u64,
    x: AxisTracker,
    y: AxisTracker,
}

impl ShakeDetector {
    pub fn new(config: ShakeConfig) -> Self {
        Self {
            config,
            dragging: false,
            last_sample_ms: None,
            cooldown_until_ms: 0,
            x: AxisTracker::default(),
            y: AxisTracker::default(),
        }
    }

    pub fn config(&self) -> ShakeConfig {
        self.config
    }

    pub fn set_config(&mut self, config: ShakeConfig) {
        self.config = config;
        self.x.reset();
        self.y.reset();
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// Arms the detector when the primary mouse button is pressed.
    pub fn on_drag_start(&mut self, now_ms: u64) {
        self.dragging = true;
        self.last_sample_ms = Some(now_ms);
        self.x.reset();
        self.y.reset();
    }

    /// Disarms the detector when the primary mouse button is released.
    pub fn on_drag_end(&mut self) {
        self.dragging = false;
        self.last_sample_ms = None;
        self.x.reset();
        self.y.reset();
    }

    /// Feeds a mouse motion delta `(dx, dy)` observed at monotonic `now_ms`.
    /// Returns `true` exactly once when a valid shake gesture is detected.
    pub fn push_delta(&mut self, dx: f32, dy: f32, now_ms: u64) -> bool {
        if !self.dragging {
            return false;
        }
        if now_ms < self.cooldown_until_ms {
            self.last_sample_ms = Some(now_ms);
            return false;
        }

        if let Some(prev) = self.last_sample_ms {
            if now_ms.saturating_sub(prev) > IDLE_LEG_RESET_MS {
                self.x.reset_active_leg();
                self.y.reset_active_leg();
            }
        }
        self.last_sample_ms = Some(now_ms);

        let triggered_x = self.x.push(dx, now_ms, &self.config);
        let triggered_y = self.y.push(dy, now_ms, &self.config);

        if triggered_x || triggered_y {
            self.x.reset();
            self.y.reset();
            self.cooldown_until_ms = now_ms.saturating_add(self.config.cooldown_ms);
            return true;
        }

        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_segment(
        det: &mut ShakeDetector,
        dx_total: f32,
        dy_total: f32,
        steps: usize,
        start_ms: u64,
        step_ms: u64,
    ) -> (bool, u64) {
        let mut t = start_ms;
        let dx = dx_total / steps as f32;
        let dy = dy_total / steps as f32;
        let mut fired = false;
        for _ in 0..steps {
            t += step_ms;
            if det.push_delta(dx, dy, t) {
                fired = true;
            }
        }
        (fired, t)
    }

    #[test]
    fn deliberate_horizontal_shake_triggers() {
        let mut det = ShakeDetector::new(ShakeConfig::default());
        det.on_drag_start(1_000);

        let mut t = 1_000;
        let mut fired = false;
        // 5 alternating legs of 60px each (~80ms per leg = 400ms total)
        for leg in [60.0, -60.0, 60.0, -60.0, 60.0] {
            let (hit, next_t) = feed_segment(&mut det, leg, 2.0, 8, t, 10);
            t = next_t;
            fired |= hit;
        }
        assert!(fired, "deliberate horizontal shake should trigger");
    }

    #[test]
    fn deliberate_vertical_shake_triggers() {
        let mut det = ShakeDetector::new(ShakeConfig::default());
        det.on_drag_start(1_000);

        let mut t = 1_000;
        let mut fired = false;
        for leg in [55.0, -55.0, 55.0, -55.0, 55.0] {
            let (hit, next_t) = feed_segment(&mut det, 1.0, leg, 8, t, 10);
            t = next_t;
            fired |= hit;
        }
        assert!(fired, "deliberate vertical shake should trigger");
    }

    #[test]
    fn shake_without_mouse_button_held_never_triggers() {
        let mut det = ShakeDetector::new(ShakeConfig::default());
        let mut t = 1_000;
        let mut fired = false;
        for leg in [80.0, -80.0, 80.0, -80.0, 80.0, -80.0] {
            let (hit, next_t) = feed_segment(&mut det, leg, 0.0, 5, t, 10);
            t = next_t;
            fired |= hit;
        }
        assert!(!fired);
    }

    #[test]
    fn normal_text_selection_with_overshoot_correction_does_not_trigger() {
        let mut det = ShakeDetector::new(ShakeConfig::default());
        det.on_drag_start(1_000);

        let mut t = 1_000;
        let mut fired = false;
        // Drag right across a sentence (320px), overshoot and pull back 65px, nudge right 25px
        for (dx, dy, steps, dt) in [
            (320.0, 4.0, 32, 12),
            (-65.0, -2.0, 10, 12),
            (25.0, 0.0, 6, 12),
        ] {
            let (hit, next_t) = feed_segment(&mut det, dx, dy, steps, t, dt);
            t = next_t;
            fired |= hit;
        }
        assert!(!fired, "text selection must not trigger shake");
    }

    #[test]
    fn tiny_hand_jitter_never_triggers() {
        let mut det = ShakeDetector::new(ShakeConfig::default());
        det.on_drag_start(1_000);

        let mut t = 1_000;
        let mut fired = false;
        // Rapid +/- 12px tremor (below min_leg_distance)
        for i in 0..20 {
            let dx = if i % 2 == 0 { 12.0 } else { -12.0 };
            let (hit, next_t) = feed_segment(&mut det, dx, 0.0, 2, t, 8);
            t = next_t;
            fired |= hit;
        }
        assert!(!fired, "small hand jitter must not trigger shake");
    }

    #[test]
    fn slow_window_resizing_back_and_forth_does_not_trigger() {
        let mut det = ShakeDetector::new(ShakeConfig::default());
        det.on_drag_start(1_000);

        let mut t = 1_000;
        let mut fired = false;
        // Slow back-and-forth (~250ms per leg = 1250ms total, well outside 550ms window)
        for leg in [70.0, -70.0, 70.0, -70.0, 70.0] {
            let (hit, next_t) = feed_segment(&mut det, leg, 0.0, 10, t, 25);
            t = next_t;
            fired |= hit;
        }
        assert!(!fired, "slow back-and-forth drag must not trigger shake");
    }

    #[test]
    fn cooldown_prevents_double_trigger_on_extended_shake() {
        let mut det = ShakeDetector::new(ShakeConfig::default());
        det.on_drag_start(1_000);

        let mut t = 1_000;
        let mut triggers = 0;
        // Continuous 10-leg vigorous shake lasting ~600ms
        for i in 0..10 {
            let leg = if i % 2 == 0 { 65.0 } else { -65.0 };
            let (hit, next_t) = feed_segment(&mut det, leg, 0.0, 6, t, 10);
            t = next_t;
            if hit {
                triggers += 1;
            }
        }
        assert_eq!(triggers, 1, "cooldown should suppress duplicate triggers");

        // After cooldown elapses (>850ms later), a fresh shake can trigger again
        t += 950;
        let mut fired_again = false;
        for leg in [65.0, -65.0, 65.0, -65.0, 65.0] {
            let (hit, next_t) = feed_segment(&mut det, leg, 0.0, 6, t, 10);
            t = next_t;
            fired_again |= hit;
        }
        assert!(fired_again, "shake after cooldown should trigger again");
    }

    #[test]
    fn shake_presets_round_trip_and_order_sensitivities() {
        for preset in ShakePreset::ALL {
            let cfg = preset.to_config();
            assert_eq!(ShakePreset::from_config(&cfg), preset);
        }
        let gentle = ShakePreset::Gentle.to_config();
        let balanced = ShakePreset::Balanced.to_config();
        let strict = ShakePreset::Strict.to_config();
        assert!(gentle.min_leg_distance < balanced.min_leg_distance);
        assert!(balanced.min_leg_distance < strict.min_leg_distance);
        assert!(gentle.min_reversals < balanced.min_reversals);
        assert!(balanced.min_reversals < strict.min_reversals);
    }
}
