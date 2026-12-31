//! Humanized touch trajectories for the stock-phone rig.
//!
//! # Why this is not "A -> B" or a single Bézier
//!
//! Automated pointer trajectories are commonly detected from their kinematics:
//! perfectly straight or low-curvature paths, constant speed, instant starts,
//! identical durations, no corrections, and perfectly regular sample timing.
//! A single cubic Bézier with uniform steps still has zero sub-movements, a
//! deterministic velocity shape, and no signal-dependent noise.
//!
//! This crate composes several ingredients from the motor-control literature:
//!
//! * **Fitts's law timing** (`MT = a + b * log2(D / W + 1)`): farther targets and
//!   smaller hit areas take longer, with per-gesture random variation.
//! * **Minimum-jerk primary submovement** (Flash & Hogan 1985): bell-shaped
//!   speed profile with zero acceleration at both ends.
//! * **Ballistic overshoot/undershoot + 0–2 corrective sub-movements**:
//!   a fast primary stroke followed by smaller feedback corrections, which no
//!   single Bézier can reproduce.
//! * **Curved approach + lateral endpoint error**: each stroke has its own
//!   curvature, and corrections remove the residual error.
//! * **Slow physiological tremor and signal-dependent jitter**: smooth 8–12 Hz
//!   tremor plus small per-sample noise that grows with movement amplitude.
//! * **Irregular sampling**: jittered Move timestamps, occasional longer gaps,
//!   and correction boundaries that land on different intervals.
//! * **Contact dwell / release jitter**: random touch-down offset and hold
//!   before release rather than instant Down/Up at exact coordinates.
//!
//! Output is a low-level protocol plan: [`Down`], a sequence of [`Move`]
//! updates with millisecond timestamps, and [`Up`]. Stream it using the
//! streaming-plane `Move` message; firmware applies the latest-wins update on
//! its 2 ms tick. This is the same path already supported by the ESP32-S3
//! HID firmware.
//!
//! The generator is deterministic for a given `seed`, uses no OS randomness,
//! and is pure Rust with no platform dependencies. It is intended for
//! human-in-the-loop testing, UI automation experiments, and research; it
//! cannot guarantee passing any particular anti-bot system.

use protocol::{Coord, Down, Move, Up};

/// Maximum logical coordinate declared by the HOGP touch descriptor.
pub const MAX_COORD: u16 = 32767;

/// A validated point in HID logical coordinates (`0..=32767` on both axes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchPoint {
    pub x: Coord,
    pub y: Coord,
}

impl TouchPoint {
    pub fn new(x: u16, y: u16) -> Result<Self, MotionError> {
        Ok(Self {
            x: Coord::new(x).map_err(|_| MotionError::InvalidCoordinate)?,
            y: Coord::new(y).map_err(|_| MotionError::InvalidCoordinate)?,
        })
    }
}

/// Tunable generator parameters. Defaults target a typical landscape phone
/// HUD button (~30 px diameter on a 1080 px-wide display ≈ 900 logical units).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MotionConfig {
    /// Effective target diameter in logical units (must be 1..=32767).
    pub target_width: u32,
    /// Lower bound for the movement phase duration.
    pub min_duration_ms: u32,
    /// Upper bound for the movement phase duration.
    pub max_duration_ms: u32,
    /// Nominal Move report rate; actual timestamps are jittered.
    pub sample_hz: u32,
    /// Whether primary submovements may overshoot beyond the target.
    pub allow_overshoot: bool,
}

impl Default for MotionConfig {
    fn default() -> Self {
        Self {
            target_width: 900,
            min_duration_ms: 110,
            max_duration_ms: 1_600,
            sample_hz: 100,
            allow_overshoot: true,
        }
    }
}

impl MotionConfig {
    fn validate(&self) -> Result<(), MotionError> {
        if self.target_width == 0 || self.target_width > MAX_COORD as u32 {
            return Err(MotionError::InvalidConfig(
                "target_width must be in 1..=32767",
            ));
        }
        if self.min_duration_ms == 0
            || self.min_duration_ms > self.max_duration_ms
            || self.max_duration_ms > 10_000
        {
            return Err(MotionError::InvalidConfig(
                "durations must satisfy 0 < min <= max <= 10000",
            ));
        }
        if !(30..=240).contains(&self.sample_hz) {
            return Err(MotionError::InvalidConfig(
                "sample_hz must be in 30..=240",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionError {
    InvalidCoordinate,
    InvalidConfig(&'static str),
    ZeroSession,
}

impl std::fmt::Display for MotionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidCoordinate => f.write_str("coordinate outside 0..=32767"),
            Self::InvalidConfig(msg) => write!(f, "invalid motion config: {msg}"),
            Self::ZeroSession => f.write_str("session_id must be nonzero"),
        }
    }
}

impl std::error::Error for MotionError {}

/// One streaming-plane Move scheduled relative to touch-down at `t = 0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedMove {
    pub at_ms: u32,
    pub x: Coord,
    pub y: Coord,
}

impl PlannedMove {
    pub fn message(&self, session_id: u32) -> Move {
        Move {
            session_id,
            x: self.x,
            y: self.y,
        }
    }
}

/// Complete low-level gesture plan: Down at `t=0`, Moves at `at_ms`, Up at
/// `up_after_ms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedTouch {
    pub session_id: u32,
    pub down: Down,
    pub moves: Vec<PlannedMove>,
    /// When to send `Up`, measured from the start of `Down`.
    pub up_after_ms: u32,
    pub up: Up,
}

impl PlannedTouch {
    pub fn duration_ms(&self) -> u32 {
        self.up_after_ms
    }

    /// Build the reliable Down packet payload expected by the host controller.
    pub fn down_message(&self) -> Down {
        self.down
    }

    /// Build the reliable Up packet payload.
    pub fn up_message(&self) -> Up {
        self.up
    }
}

/// Plan a tap: press with a small human touch-down offset, briefly settle
/// toward the target, dwell, then release. No Fitts travel is needed because
/// the finger is already over the target.
pub fn plan_tap(
    target: TouchPoint,
    config: &MotionConfig,
    seed: u64,
    session_id: u32,
) -> Result<PlannedTouch, MotionError> {
    config.validate()?;
    if session_id == 0 {
        return Err(MotionError::ZeroSession);
    }
    let mut rng = Rng::new(seed);
    let width = config.target_width as f64;

    // Touch-down lands somewhere inside the target, biased toward its center.
    let down_offset = rng.polar_offset(0.05 * width, 0.30 * width);
    let down = clamp_point(target.x.get() as f64 + down_offset.0, target.y.get() as f64 + down_offset.1);

    // During contact the finger drifts slightly toward a final point near the
    // intended target; this is tiny but breaks the "two identical reports" tap.
    let final_offset = rng.polar_offset(0.02 * width, 0.16 * width);
    let final_pt = clamp_point(target.x.get() as f64 + final_offset.0, target.y.get() as f64 + final_offset.1);
    let start_pt = down;

    let move_start_ms = rng.uniform(4.0, 11.0);
    let settle_ms = rng.uniform(28.0, 70.0);
    let move_end_ms = (move_start_ms + settle_ms).round() as u32;
    let bend = (final_pt.0 - start_pt.0).hypot(final_pt.1 - start_pt.1)
        * rng.signed(0.10, 0.35);
    let stage = Stage {
        t0_ms: move_start_ms.round() as u32,
        t1_ms: move_end_ms,
        start: start_pt,
        end: final_pt,
        bend,
        tremor_amp: 0.35 + width * 0.00025,
        jitter_amp: 0.25 + width * 0.00012,
    };
    let mut move_times = Vec::new();
    sample_stage(&stage, config.sample_hz, &mut rng, &mut move_times);
    // A tap must include at least one Move so the report stream is not a bare
    // Down/Up pair; use the stage end if sampling produced nothing.
    if move_times.is_empty() {
        push_sample(&mut move_times, stage.t1_ms, final_pt);
    }
    let hold_ms = rng.uniform(38.0, 92.0).round() as u32;
    let up_after_ms = move_end_ms + hold_ms;
    let session_id = session_id;

    Ok(PlannedTouch {
        session_id,
        down: Down {
            session_id,
            x: Coord::new(down.0.round().clamp(0.0, MAX_COORD as f64) as u16)
                .expect("clamped down coordinate"),
            y: Coord::new(down.1.round().clamp(0.0, MAX_COORD as f64) as u16)
                .expect("clamped down coordinate"),
        },
        moves: move_times
            .into_iter()
            .map(|(at_ms, p)| PlannedMove {
                at_ms,
                x: Coord::new(p.0.round().clamp(0.0, MAX_COORD as f64) as u16)
                    .expect("clamped move coordinate"),
                y: Coord::new(p.1.round().clamp(0.0, MAX_COORD as f64) as u16)
                    .expect("clamped move coordinate"),
            })
            .collect(),
        up_after_ms,
        up: Up { session_id },
    })
}

/// Plan a drag/swipe: Down near `start`, curved primary ballistic submovement
/// with optional overshoot, 0–2 corrective submovements to the final point
/// near `target`, then a short end-of-drag hold before Up.
pub fn plan_drag(
    start: TouchPoint,
    target: TouchPoint,
    config: &MotionConfig,
    seed: u64,
    session_id: u32,
) -> Result<PlannedTouch, MotionError> {
    config.validate()?;
    if session_id == 0 {
        return Err(MotionError::ZeroSession);
    }
    let mut rng = Rng::new(seed);
    let width = config.target_width as f64;
    let sx = start.x.get() as f64;
    let sy = start.y.get() as f64;
    let gx = target.x.get() as f64;
    let gy = target.y.get() as f64;

    // Finger contact is not exact: Down lands inside a small area around start.
    let start_off = rng.polar_offset(0.0, 0.22 * width);
    let start_pt = clamp_point(sx + start_off.0, sy + start_off.1);
    let final_off = rng.polar_offset(0.06 * width, 0.34 * width);
    let final_pt = clamp_point(gx + final_off.0, gy + final_off.1);

    let dx = final_pt.0 - start_pt.0;
    let dy = final_pt.1 - start_pt.1;
    let dist = dx.hypot(dy).max(1.0);
    let dir = (dx / dist, dy / dist);
    let perp = (-dir.1, dir.0);

    // Fitts's law: MT = a + b * log2(D / W + 1), then per-gesture variation.
    let id = (dist / width + 1.0).log2();
    let base_ms = 92.0 + 142.0 * id;
    let dur_random = rng.uniform(0.84, 1.18);
    let movement_ms = (base_ms * dur_random).clamp(
        config.min_duration_ms as f64,
        config.max_duration_ms as f64,
    );
    let movement_ms = movement_ms.round() as u32;
    let move_start_ms = rng.uniform(5.0, 13.0).round() as u32;

    // Primary submovement: mostly slightly past/around target, occasionally
    // stopping short so a corrective stroke is visibly necessary.
    let amp = if config.allow_overshoot && rng.uniform(0.0, 1.0) < 0.68 {
        rng.uniform(1.012, 1.075)
    } else {
        rng.uniform(0.88, 0.992)
    };
    let lateral_err = rng.signed(0.004, 0.022) * dist;
    let primary_end = clamp_point(
        start_pt.0 + dir.0 * dist * amp + perp.0 * lateral_err,
        start_pt.1 + dir.1 * dist * amp + perp.1 * lateral_err,
    );
    let bend = rng.signed(0.010, 0.045) * dist;

    let primary_frac = rng.uniform(0.60, 0.80);
    let primary_end_ms = move_start_ms + ((movement_ms as f64 * primary_frac).round() as u32).max(14);
    let movement_end_ms = move_start_ms + movement_ms;
    let primary_end_ms = primary_end_ms.min(movement_end_ms.saturating_sub(8));

    let primary = Stage {
        t0_ms: move_start_ms,
        t1_ms: primary_end_ms,
        start: start_pt,
        end: primary_end,
        bend,
        tremor_amp: 0.5 + dist * 0.00022,
        jitter_amp: 0.35 + dist * 0.00028,
    };

    // Decide correction count from residual error and overshoot, with random
    // variation to avoid a fixed kinematic template.
    let residual = (final_pt.0 - primary_end.0).hypot(final_pt.1 - primary_end.1);
    let overshooting = amp > 1.0;
    let mut corrections = if overshooting || residual > 0.32 * width {
        1
    } else {
        if rng.uniform(0.0, 1.0) < 0.28 {
            0
        } else {
            1
        }
    };
    if corrections > 0
        && movement_end_ms.saturating_sub(primary_end_ms) >= 44
        && rng.uniform(0.0, 1.0) < 0.28
    {
        corrections = 2;
    }

    let mut stages = vec![primary];
    if corrections > 0 {
        let remaining_a = (movement_end_ms - primary_end_ms) as f64;
        if corrections == 1 {
            let frac = rng.uniform(0.55, 0.95);
            let t1 = (primary_end_ms as f64 + remaining_a * frac).round() as u32;
            let t1 = t1.clamp(primary_end_ms + 6, movement_end_ms);
            let corr_bend = -bend * rng.uniform(0.08, 0.22)
                + rng.signed(0.0, 0.08) * residual;
            stages.push(Stage {
                t0_ms: primary_end_ms,
                t1_ms: t1,
                start: primary_end,
                end: final_pt,
                bend: corr_bend,
                tremor_amp: 0.25 + residual * 0.0004,
                jitter_amp: 0.30 + residual * 0.0003,
            });
        } else {
            // First correction removes most, but not all, residual error and
            // may slightly cross the target; second settles.
            let mid_frac = rng.uniform(0.42, 0.62);
            let mid_t = (primary_end_ms as f64 + remaining_a * mid_frac).round() as u32;
            let mid_t = mid_t.clamp(primary_end_ms + 10, movement_end_ms.saturating_sub(10));
            let residual_vec = (final_pt.0 - primary_end.0, final_pt.1 - primary_end.1);
            let cross = rng.uniform(0.82, 1.10);
            let tip = clamp_point(
                primary_end.0 + residual_vec.0 * cross + perp.0 * rng.signed(0.0, 0.15) * width,
                primary_end.1 + residual_vec.1 * cross + perp.1 * rng.signed(0.0, 0.15) * width,
            );
            let rem_mid = (final_pt.0 - tip.0).hypot(final_pt.1 - tip.1);
            stages.push(Stage {
                t0_ms: primary_end_ms,
                t1_ms: mid_t,
                start: primary_end,
                end: tip,
                bend: -bend * rng.uniform(0.05, 0.15),
                tremor_amp: 0.25 + residual * 0.00035,
                jitter_amp: 0.28 + residual * 0.00025,
            });
            stages.push(Stage {
                t0_ms: mid_t,
                t1_ms: movement_end_ms,
                start: tip,
                end: final_pt,
                bend: rng.signed(0.0, 0.12) * rem_mid,
                tremor_amp: 0.20 + rem_mid * 0.0005,
                jitter_amp: 0.22 + rem_mid * 0.0004,
            });
        }
    } else {
        // No correction: end the primary on the intended final point instead
        // of leaving a true miss (the endpoint is still allowed to be jittered).
        let last = stages.last_mut().expect("primary stage");
        last.end = final_pt;
    }
    // Ensure the last stage ends exactly at movement_end_ms and clamp each
    // stage boundary so timestamps are strictly increasing.
    let n = stages.len();
    for i in 0..n {
        if i + 1 < n {
            stages[i].t1_ms = stages[i].t1_ms.min(stages[i + 1].t0_ms);
        }
        stages[i].t1_ms = stages[i].t1_ms.max(stages[i].t0_ms + 1);
    }
    stages[n - 1].t1_ms = movement_end_ms;
    if n >= 2 {
        for i in 0..n - 1 {
            let min_t = stages[i].t0_ms + 1;
            stages[i].t1_ms = stages[i].t1_ms.max(min_t).min(stages[i + 1].t0_ms);
            stages[i + 1].t0_ms = stages[i].t1_ms;
        }
    }

    let mut move_times = Vec::new();
    for stage in &stages {
        sample_stage(stage, config.sample_hz, &mut rng, &mut move_times);
    }
    if move_times.is_empty() {
        push_sample(&mut move_times, movement_end_ms.max(1), final_pt);
    }

    let hold_ms = rng.uniform(42.0, 112.0).round() as u32;
    let up_after_ms = movement_end_ms + hold_ms;
    let start_u16 = (
        start_pt.0.round().clamp(0.0, MAX_COORD as f64) as u16,
        start_pt.1.round().clamp(0.0, MAX_COORD as f64) as u16,
    );

    Ok(PlannedTouch {
        session_id,
        down: Down {
            session_id,
            x: Coord::new(start_u16.0).expect("clamped down x"),
            y: Coord::new(start_u16.1).expect("clamped down y"),
        },
        moves: move_times
            .into_iter()
            .map(|(at_ms, p)| PlannedMove {
                at_ms,
                x: Coord::new(p.0.round().clamp(0.0, MAX_COORD as f64) as u16)
                    .expect("clamped move x"),
                y: Coord::new(p.1.round().clamp(0.0, MAX_COORD as f64) as u16)
                    .expect("clamped move y"),
            })
            .collect(),
        up_after_ms,
        up: Up { session_id },
    })
}

#[derive(Clone, Copy)]
struct Stage {
    t0_ms: u32,
    t1_ms: u32,
    start: (f64, f64),
    end: (f64, f64),
    bend: f64,
    tremor_amp: f64,
    jitter_amp: f64,
}

/// Minimum-jerk progress: zero velocity and acceleration at both endpoints.
fn min_jerk(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    u * u * u * (10.0 + u * (-15.0 + 6.0 * u))
}

fn clamp_point(x: f64, y: f64) -> (f64, f64) {
    (
        x.clamp(0.0, MAX_COORD as f64),
        y.clamp(0.0, MAX_COORD as f64),
    )
}

fn push_sample(samples: &mut Vec<(u32, (f64, f64))>, at_ms: u32, p: (f64, f64)) {
    if let Some((last_t, last_p)) = samples.last_mut() {
        if at_ms <= *last_t {
            // Keep timestamps strictly increasing; replace rather than emit a
            // duplicate-time sample.
            *last_p = p;
            return;
        }
        if (last_p.0 - p.0).hypot(last_p.1 - p.1) < 0.25 {
            // Skip near-identical samples but keep the timestamp slot free for
            // later; this reduces redundant BLE writes without regularising dt.
            *last_t = at_ms;
            *last_p = p;
            return;
        }
    }
    samples.push((at_ms, p));
}

fn sample_stage(
    stage: &Stage,
    sample_hz: u32,
    rng: &mut Rng,
    out: &mut Vec<(u32, (f64, f64))>,
) {
    let span = stage.t1_ms.saturating_sub(stage.t0_ms);
    if span == 0 {
        return;
    }
    let base_dt = 1000.0 / sample_hz as f64;
    let tremor_phase = rng.uniform(0.0, std::f64::consts::TAU);
    let tremor_freq = rng.uniform(8.0, 12.0);
    let mut t = stage.t0_ms as f64 + rng.uniform(0.55, 1.15) * base_dt;
    let end = stage.t1_ms as f64;
    let mut emitted = 0usize;
    while t < end - 0.5 {
        let dt = base_dt * rng.uniform(0.66, 1.42);
        let t_now = t.min(end);
        let u = ((t_now - stage.t0_ms as f64) / span as f64).clamp(0.0, 1.0);
        let s = min_jerk(u);
        let env = (std::f64::consts::PI * u).sin();
        let dx = stage.end.0 - stage.start.0;
        let dy = stage.end.1 - stage.start.1;
        let len = dx.hypot(dy).max(1.0);
        let perp = (-dy / len, dx / len);
        let arc = stage.bend * (std::f64::consts::PI * u).sin();
        let tremor = (tremor_phase + tremor_freq * 2.0 * std::f64::consts::PI * (t_now - stage.t0_ms as f64) / 1000.0)
            .sin()
            * stage.tremor_amp
            * env;
        let jitter_x = rng.normal() * stage.jitter_amp * env;
        let jitter_y = rng.normal() * stage.jitter_amp * env;
        let x = stage.start.0 + dx * s + perp.0 * (arc + tremor) + jitter_x;
        let y = stage.start.1 + dy * s + perp.1 * (arc + tremor) + jitter_y;
        let p = clamp_point(x, y);
        let at_ms = t_now.round() as u32;
        push_sample(out, at_ms, p);
        emitted += 1;
        // Occasional dropped/coalesced report creates a longer gap; this is
        // deliberately not periodic.
        let gap_mult = if rng.uniform(0.0, 1.0) < 0.07 {
            rng.uniform(1.5, 2.8)
        } else {
            1.0
        };
        t += dt * gap_mult;
    }
    // Always land the stage on its planned endpoint (zero bend/tremor at u=1).
    let end_t = stage.t1_ms;
    if out.last().map(|(t, _)| *t) != Some(end_t) || emitted == 0 {
        push_sample(out, end_t, stage.end);
    } else if let Some(last) = out.last_mut() {
        // The last in-stage sample was rounded to end_t; keep the correction
        // endpoint exact.
        last.1 = stage.end;
    }
}

/// Small deterministic PRNG (SplitMix64) so motion plans are reproducible by
/// seed without adding an RNG dependency.
struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9E37_79B9_7F4A_7C15),
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    fn unit(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    fn uniform(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    fn signed(&mut self, lo_abs: f64, hi_abs: f64) -> f64 {
        let mag = self.uniform(lo_abs, hi_abs);
        if self.unit() < 0.5 {
            -mag
        } else {
            mag
        }
    }

    fn polar_offset(&mut self, r_min: f64, r_max: f64) -> (f64, f64) {
        let angle = self.uniform(0.0, std::f64::consts::TAU);
        // Bias toward the inner radius (sqrt distribution).
        let r = (r_min * r_min + (r_max * r_max - r_min * r_min) * self.unit()).sqrt();
        (r * angle.cos(), r * angle.sin())
    }

    /// Standard normal via Box-Muller. `unit` is strictly < 1, so `1-u > 0`.
    fn normal(&mut self) -> f64 {
        let u1 = self.unit().max(1e-12);
        let u2 = self.unit();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: u16, y: u16) -> TouchPoint {
        TouchPoint::new(x, y).unwrap()
    }

    fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
        (a.0 - b.0).hypot(a.1 - b.1)
    }

    fn check_plan_invariants(plan: &PlannedTouch, session_id: u32) {
        assert_eq!(plan.session_id, session_id);
        assert_eq!(plan.down.session_id, session_id);
        assert_eq!(plan.up.session_id, session_id);
        assert!(!plan.moves.is_empty());
        let mut last_t = 0u32;
        for m in &plan.moves {
            assert!(m.at_ms > last_t, "timestamps must strictly increase");
            assert!(m.at_ms <= plan.up_after_ms);
            last_t = m.at_ms;
        }
        assert!(
            plan.up_after_ms >= last_t + 20,
            "must dwell before release: last={last_t} up={}",
            plan.up_after_ms
        );
    }

    #[test]
    fn deterministic_for_seed_and_varies_across_seeds() {
        let cfg = MotionConfig::default();
        let a = plan_drag(pt(3000, 8000), pt(22000, 14000), &cfg, 42, 9).unwrap();
        let b = plan_drag(pt(3000, 8000), pt(22000, 14000), &cfg, 42, 9).unwrap();
        let c = plan_drag(pt(3000, 8000), pt(22000, 14000), &cfg, 43, 9).unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
        check_plan_invariants(&a, 9);
    }

    #[test]
    fn drag_ends_within_target_and_stays_in_bounds() {
        let cfg = MotionConfig::default();
        for seed in 0..24u64 {
            let start = pt(2000, 2000);
            let target = pt(28000, 24000);
            let plan = plan_drag(start, target, &cfg, seed, 77).unwrap();
            check_plan_invariants(&plan, 77);
            let last = plan.moves.last().unwrap();
            let err = dist(
                (last.x.get() as f64, last.y.get() as f64),
                (target.x.get() as f64, target.y.get() as f64),
            );
            assert!(
                err <= cfg.target_width as f64 * 0.55,
                "seed {seed}: endpoint error {err} too large"
            );
        }
    }

    #[test]
    fn edge_targets_are_clamped() {
        let cfg = MotionConfig::default();
        for (target, start) in [
            (pt(20, 20), pt(20000, 20000)),
            (pt(MAX_COORD, MAX_COORD), pt(1000, 1000)),
            (pt(10, MAX_COORD), pt(MAX_COORD, 10)),
        ] {
            for seed in 0..8u64 {
                let plan = plan_drag(start, target, &cfg, seed, 5).unwrap();
                for m in &plan.moves {
                    assert!(m.x.get() <= MAX_COORD);
                    assert!(m.y.get() <= MAX_COORD);
                }
                let last = plan.moves.last().unwrap();
                let err = dist(
                    (last.x.get() as f64, last.y.get() as f64),
                    (target.x.get() as f64, target.y.get() as f64),
                );
                assert!(err <= cfg.target_width as f64 * 1.2, "edge err {err}");
            }
        }
    }

    #[test]
    fn paths_are_curved_and_not_single_uniform_beziers() {
        let cfg = MotionConfig::default();
        let start = pt(4000, 14000);
        let target = pt(26000, 13000);
        let mut max_deviations = Vec::new();
        let mut all_dts = Vec::new();
        for seed in 0..16u64 {
            let plan = plan_drag(start, target, &cfg, seed, 3).unwrap();
            check_plan_invariants(&plan, 3);
            let sx = start.x.get() as f64;
            let sy = start.y.get() as f64;
            let dx = target.x.get() as f64 - sx;
            let dy = target.y.get() as f64 - sy;
            let len = dx.hypot(dy);
            let mut max_dev: f64 = 0.0;
            let mut prev_t = 0u32;
            for m in &plan.moves {
                let px = m.x.get() as f64 - sx;
                let py = m.y.get() as f64 - sy;
                let dev = (px * dy - py * dx).abs() / len;
                max_dev = max_dev.max(dev);
                if prev_t > 0 {
                    all_dts.push(m.at_ms - prev_t);
                }
                prev_t = m.at_ms;
            }
            max_deviations.push(max_dev);
        }
        assert!(
            max_deviations.iter().filter(|d| **d > 15.0).count() >= 10,
            "most trajectories should curve away from a straight line: {max_deviations:?}"
        );
        let min_dt = *all_dts.iter().min().unwrap();
        let max_dt = *all_dts.iter().max().unwrap();
        assert!(min_dt >= 1);
        assert!(max_dt > min_dt * 2, "sampling timing must be irregular");
        let unique: std::collections::BTreeSet<u32> = all_dts.iter().copied().collect();
        assert!(unique.len() > 5, "dt should vary, got {unique:?}");
    }

    #[test]
    fn overshoot_and_correction_occur_but_are_not_universal() {
        let cfg = MotionConfig::default();
        let start = pt(5000, 12000);
        let target = pt(25000, 12000);
        let mut overshoots = 0;
        let mut short_stops = 0;
        let total = 40;
        for seed in 0..total as u64 {
            let plan = plan_drag(start, target, &cfg, seed, 11).unwrap();
            let max_x = plan
                .moves
                .iter()
                .map(|m| m.x.get() as f64)
                .fold(0.0, f64::max);
            if max_x > target.x.get() as f64 + 50.0 {
                overshoots += 1;
            }
            let primary_max_ratio = max_x / target.x.get() as f64;
            if primary_max_ratio < 1.0 {
                short_stops += 1;
            }
        }
        assert!(overshoots > 4, "expected some overshoots, got {overshoots}");
        assert!(short_stops > 4, "expected some undershoots, got {short_stops}");
        assert!(overshoots < total && short_stops < total);
    }

    #[test]
    fn fitts_law_scales_duration_with_distance() {
        let cfg = MotionConfig::default();
        let start = pt(4000, 16000);
        let near = pt(8000, 16000);
        let far = pt(28000, 16000);
        let mut near_sum = 0u64;
        let mut far_sum = 0u64;
        let seeds = 32u64;
        for seed in 0..seeds {
            near_sum += plan_drag(start, near, &cfg, seed, 2).unwrap().duration_ms() as u64;
            far_sum += plan_drag(start, far, &cfg, seed, 2).unwrap().duration_ms() as u64;
        }
        assert!(far_sum > near_sum, "near={near_sum} far={far_sum}");
    }

    #[test]
    fn tap_is_small_bounded_and_dwells() {
        let cfg = MotionConfig::default();
        let target = pt(18000, 9000);
        for seed in 0..20u64 {
            let plan = plan_tap(target, &cfg, seed, 12).unwrap();
            check_plan_invariants(&plan, 12);
            let dw = dist(
                (plan.down.x.get() as f64, plan.down.y.get() as f64),
                (target.x.get() as f64, target.y.get() as f64),
            );
            assert!(dw <= cfg.target_width as f64 * 0.40, "down offset {dw}");
            let last = plan.moves.last().unwrap();
            let err = dist(
                (last.x.get() as f64, last.y.get() as f64),
                (target.x.get() as f64, target.y.get() as f64),
            );
            assert!(err <= cfg.target_width as f64 * 0.25, "tap err {err}");
            assert!(plan.duration_ms() >= 60 && plan.duration_ms() <= 220);
        }
    }

    #[test]
    fn rejects_invalid_inputs() {
        let cfg = MotionConfig::default();
        assert_eq!(
            plan_tap(pt(100, 100), &cfg, 1, 0),
            Err(MotionError::ZeroSession)
        );
        assert_eq!(TouchPoint::new(40000, 0), Err(MotionError::InvalidCoordinate));
        let mut bad = cfg;
        bad.target_width = 0;
        assert!(plan_tap(pt(100, 100), &bad, 1, 1).is_err());
        bad = cfg;
        bad.sample_hz = 10;
        assert!(plan_drag(pt(1, 1), pt(2, 2), &bad, 1, 1).is_err());
    }
}
