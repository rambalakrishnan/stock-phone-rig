# motion — humanized touch trajectory planner

Deterministic, pure-Rust planner that turns a touch target (or drag endpoints)
into protocol `Down` / `Move` / `Up` messages with irregular timing and
human-like kinematics. It has no platform dependencies and is unit-tested in CI.

## What it models

- Fitts-law duration scaling by distance and target width, with run-to-run
  variation.
- Minimum-jerk primary submovement along a curved, perturbed path.
- Optional ballistic overshoot/undershoot followed by 0–2 corrective
  submovements.
- Low-frequency tremor (8–12 Hz) plus small Gaussian position jitter.
- Irregular sample timing with occasional dropped/sparse samples; timestamps
  stay strictly increasing and a small minimum step prevents zero-motion spam.
- Contact offset and a randomized hold dwell before release.

`plan_tap` and `plan_drag` take a caller seed and session ID, so a run can be
replayed exactly for debugging while varying by seed in production. Coordinates
use the shared protocol range `0..=32767`; `MotionConfig::target_width` is the
assumed touch target width in those units.

## Honest limitations

This is a classical motion model, not a guarantee against any particular
anti-bot or device-integrity system. It avoids the most obvious signature of
naive A→B/straight-line/single-Bézier automation, but real-world tuning against
the target app and phone touch digitizer is still required. Shadow mode must
pass before HID taps are enabled.
