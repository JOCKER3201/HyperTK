# `hypertk-anim` (batch 2): the animation contract

Version 0.0.1. One agent (`anim`) owns `crates/anim` entirely (its
manifest included: dependencies only from `[workspace.dependencies]`;
today `hypertk-core` and `log`). The stubs in `crates/anim/src/` are
binding with their doc comments; this document adds sources, numeric
conventions and tests. `docs/API.md` section 2 applies.

## 1. Scope and conventions

- No clock, no toolkit types, no threads: every stateful object takes the
  current time as a `Duration` (monotonic) from its caller. `hypertk`'s
  frame clocks drive them (`docs/api/hypertk.md`, group A).
- Velocity tracking is `hypertk_input::velocity`; it is not duplicated.
- Types: interpolators are `f32 → f32` (Android's `TimeInterpolator`);
  physics is `f64` (androidx's springs use `double`) except
  `FlingAnimation`, which keeps Launcher3's `float` fields; positions are
  logical pixels, never rounded to integers (Android rounds to `int`).
- `Interpolator`, `PathInterpolator`, `Easing`, `Animator`,
  `SpringForce`, `SpringAnimation`, `OverScroller`, `Scroller`,
  `FlingAnimation` are `Send + Sync` (plain data, `Arc` in
  `Interpolator`).
- `#![forbid(unsafe_code)]`.
- Headers (`ARCHITECTURE.md` section 17): translated files name
  `android17-qpr2-release` and their AOSP paths (the stubs carry them);
  files written from a description say so in their first line
  ("HyperTK, no upstream counterpart: ... written from the description of
  Android's OverScroller"), never "translated". Qt is LGPL: the QML easing
  curves are written from Robert Penner's published equations and Qt's
  documented parameter defaults; no Qt source is read.

## 2. Modules

| module | items | source (local unless noted) |
|---|---|---|
| `interpolator` | `TimeInterpolator`, `Interpolator` (Linear, Accelerate, Decelerate, AccelerateDecelerate, Anticipate, Overshoot, AnticipateOvershoot, Bounce, Cycle, Path, Easing, Custom) | `aosp-frameworks-base/core/java/android/view/animation/*Interpolator.java` |
| `path` | `PathInterpolator` (`quad`, `cubic`, `from_path`, `from_svg_path_data`, `from_qml_bezier_curve`, `get_interpolation`), `PathSegment`, `PathError`, `parse_svg_path_data`, `flatten`, `PRECISION` = 0.002 | `PathInterpolator.java`; flattening written from the description of `Path.approximate` (native Skia, not local); SVG path grammar of SVG 1.1 |
| `systemui` | `SystemUi` (every constant of `Interpolators.java`, in file order), `scroll_interpolator_for_velocity`, `overshoot_interpolator_for_velocity`, `get_overshoot_interpolation`, `get_overshoot_interpolation_default`, `clamp_to_progress`, `clamp_to_progress_value`, `clamp_progress`, `map_to_progress`, `reverse`, `FAST_FLING_PX_MS` | `aosp-frameworks-libs-systemui/animationlib/src/com/android/app/animation/Interpolators.java` |
| `material` | `DURATION_SHORT1` … `DURATION_EXTRA_LONG4`, `EasingToken` | M3 motion tokens (published, not local) for durations; curves equal `Interpolators.java`'s |
| `easing` | `Easing` (the QML curve families with parameters), `value` | Penner's equations; Qt's documented defaults |
| `animator` | `Animator`, `AnimatorFrame`, `AnimatorState`, `RepeatCount`, `RepeatMode` | `ValueAnimator`'s documented behaviour (not local) |
| `spring` | `SpringForce`, `SpringAnimation`, `SpringFrame`, `SpringState`, `step`, `settled`, androidx constants | androidx's documented `SpringForce`/`SpringAnimation` (not local); hyper-shell `Modules/Recents/motion.js` |
| `fling` | `FlingAnimation`, `MAX_ACCELERATION`, `DRAG_END_DELAY` | `aosp-launcher3/src/com/android/launcher3/util/FlingAnimation.java` |
| `scroller` | `OverScroller`, `Scroller`, `viscous_fluid`, the spline constants | Android's `OverScroller`/`Scroller` description and published constants (not local); `SCROLL_FRICTION` from `ViewConfiguration.java` (local) |
| `resistance` | `RecentsResistance`, `ResistanceParams`, `resist_progress`, `ScaleResistance`, `bounded_displacement`, `get_progress`, `map_to_range`, `bound_to_range`, `TASK_DISMISS_MAX_UNDERSHOOT_DP` | `AnimatorControllerWithResistance.java`, `TaskViewDismissTouchController.kt`, `Utilities.java` (Launcher3) |
| `animatable` | `Animatable` (implemented for `f32`, `f64`, `Point`, `Size`, `Rect`, `Color`, `CornerRadii`, `Insets`) | HyperTK (final in the stub) |

Semantics not spelled out in the stubs:

- `Interpolator::interpolate` evaluates the Java `getInterpolation`
  formulas in `f32` with the same operation order (`Math.pow` → `powf`,
  `Math.cos` on `(input + 1) * PI` in `f64` then cast, as the Java code
  does). `Path` delegates to `PathInterpolator::get_interpolation`,
  `Easing` to `Easing::value`, `Custom` to its function. Inputs outside
  0..=1 are passed through unchanged (Android does not clamp; `Easing`
  clamps).
- `PathInterpolator`: `from_path` performs `initPath`'s checks (start
  (0, 0), end (1, 1), x never decreasing, no jump in x between consecutive
  points: "discontinuity" when two points have the same fraction of path
  length but different x) on the flattened points; `get_interpolation` is
  the Java binary search and linear interpolation. `flatten(precision)`:
  lines as they are; quadratic and cubic Béziers subdivided recursively
  (de Casteljau at t = 0.5) until the control points are within
  `precision` of the chord (the flatness test), so no point of the curve
  is farther than `precision` from the polyline. Arcs (`A`/`a`) convert to
  cubics per the SVG implementation notes (F.6), at most 90° per cubic.
- `Easing::value`: with `In` the family's base curve, `Out(t) = 1 −
  In(1 − t)`, `InOut(t) = In(2t)/2` for t < 0.5 else `1 − In(2 − 2t)/2`,
  `OutIn(t) = Out(2t)/2` for t < 0.5 else `0.5 + In(2t − 1)/2` (Penner's
  equations reduce to these). Back's `InOut` uses overshoot × 1.525
  (Penner); Elastic with amplitude < 1 uses amplitude 1 and the phase
  `period/4` (Penner's rule); Bounce's amplitude scales the bounce heights
  (amplitude 1 is Penner's curve).
- `Animator` (module documentation is the specification).
- `SpringForce::update_values` and `step`: the closed forms of the module
  documentation, identical operation order to motion.js (so results equal
  hyper-shell-rust's `motion::step` bit for bit for the same inputs);
  `step` takes milliseconds, `update_values` a `Duration`.
- `OverScroller`: the published `SplineOverScroller` state machine:
  `fling` computes the spline duration and distance from the velocity;
  an end beyond `min`/`max` is clamped there with the duration shortened
  to the time the spline reaches it; reaching a clamped edge continues as
  a ballistic overshoot of at most `over` with Android's edge
  deceleration, then a cubic spring back to the edge (SPLINE → BALLISTIC
  → CUBIC); `spring_back` from outside the bounds is the CUBIC stage
  alone. `compute_scroll_offset` evaluates the spline position table at
  `t/duration` by linear interpolation between its `NB_SAMPLES` samples
  and the velocity from the table's slope; `start_scroll` uses
  `viscous_fluid`. The file header names the description followed; the
  tests below fix the observable behaviour.

## 3. Tests

Expected values come from the upstream formulas and constants evaluated
in the test (by hand or with an independent expression: a different
algorithm, e.g. Newton's method for a Bézier, numerical integration for a
spring), never from running the code under test.

- interpolators: each Android variant at t ∈ {0, 0.25, 0.5, 0.75, 1}
  against its Java formula (`AccelerateDecelerate(0.5) = 0.5`,
  `Decelerate(0.5) = 0.75`, `Accelerate(0.5) = 0.25`,
  `Overshoot{2}(0.5) = 1.125`, `Anticipate{2}(0.5) = −0.125`, `Bounce` at
  its piece boundaries, `Cycle{1}(0.25) = 1`).
- `PathInterpolator::cubic(0.2, 0, 0, 1)` (`STANDARD`) within 0.002 (distance
  to the curve, see section 4) of the
  exact cubic Bézier at 101 inputs (x(t) = input solved by Newton–Raphson
  with bisection fallback); `quad`; `EMPHASIZED` from its SVG path data
  equals the two-segment `from_path` construction within 1e-6; the three
  `PathError`s (a path not ending at (1, 1), one looping back, one with a
  jump in x); `from_qml_bezier_curve([0.05, 0.7, 0.1, 1, 1, 1])` equals
  `cubic(0.05, 0.7, 0.1, 1)`; malformed data errors.
- `SystemUi`: every variant constructible; `TOUCH_RESPONSE_ACCEL_DEACCEL`,
  `ZOOM_IN/ZOOM_OUT`, `SCROLL`, `SCROLL_CUBIC`, `FINAL_FRAME`, `INSTANT` at
  sample points from their Java bodies; the helper functions per their
  Java bodies (including `clamp_to_progress` at equal bounds).
- `EasingToken`: each equals its `SystemUi` counterpart at 101 points.
- `Easing`: each family at t ∈ {0, 0.25, 0.5, 0.75, 1} from Penner's
  formulas (`OutCubic(0.5) = 0.875`, `InOutQuad(0.25) = 0.125`,
  `InOutSine(0.5) = 0.5`, `OutBack{1.70158}(0.5) = 1.0876975`,
  `OutBounce{1}(0.5) = 0.765625`); 0 → 0 and 1 → 1 for every variant.
- `Animator`: every bullet of its module documentation (delay, first
  frame, exact iteration boundaries, Reverse mode values, finishing
  fraction, zero duration, scale 0, reverse mid-way, cancel vs end,
  pause/resume, `total_duration`).
- springs: `step` equals the closed form evaluated in the test for
  under-, critically and over-damped cases, and agrees with a 4th-order
  Runge–Kutta integration (1 µs steps) of `x'' = −k(x − x₁) − 2ζ√k x'`
  within 1e-6; frame-rate independence (one 64 ms step vs. 64 steps of
  1 ms within 1e-9); hyper-shell-rust's motion tests' cases (underdamped
  overshoots past 100, critical never above 100.0001, `settled`);
  `SpringAnimation`: no step on the first frame, thresholds from
  `set_min_visible_change` (0.75 and 46.875 for 1 px), clamping, end
  snapping, retarget keeps velocity, `max_frame_delta`.
- `FlingAnimation`: `initFlingUpDuration`/`initFlingLeftDuration` on two
  hand-computed cases (one reaching the edge with `MAX_ACCELERATION`, one
  with reduced acceleration), `update` at t = 0, at the time fraction and
  at 1.
- `OverScroller`/`Scroller`: `spline_fling_distance` and
  `spline_fling_duration` against the published formulas evaluated in the
  test for 500, 2000 and 8000 px/s at px_per_dp 1 and 2; a fling's
  position is monotonic, ends exactly at `final_position`, and its
  duration matches; a fling past `max` overshoots at most `over` and
  returns to `max`; `spring_back` from outside; `start_scroll` follows
  `viscous_fluid` (0 → 0, 1 → 1, monotonic); `Scroller` flywheel adds
  velocity in the same direction only.
- resistance: `RecentsResistance` parameters equal the Java enum's;
  `resist_progress` (0 below 1, `getProgress` × damping above);
  `ScaleResistance` identity below `start_resist`, `max_resist` past
  `stop_resist`, the DECELERATE blend between; `bounded_displacement` at
  0, half and full `dismiss_length` (`max × (1 − (1 − t)²)`).

## 4. Implementation notes (deviations found while implementing)

Recorded by the `anim` agent; the public interface above is unchanged
except for the one addition listed first.

- Added: `SystemUi::ALL: [SystemUi; 54]`, every constant in the Java
  file's order (the "every variant constructible" test iterates it).
- `PathInterpolator::quad`/`cubic` panic for control points whose curve
  fails `initPath`'s checks (x looping back), as the Java constructors
  throw; `from_path` returns the `PathError`.
- The 0.002 of the `STANDARD` test is the flattening guarantee: every
  point `(x, get_interpolation(x))` lies within `PRECISION` of the exact
  curve (Euclidean distance). The vertical difference at a fixed x is
  larger where the curve is steep (up to 0.003 for `STANDARD` near x =
  0.07); the tests check it within `PRECISION × √2` only where the slope
  stays below 1.
- `Easing`: `Out` of the Elastic family is Penner's `easeOutElastic`
  directly; it equals `1 − In(1 − t)` for amplitudes up to 1 and differs
  above 1 (Penner's phase `asin(1/a)`). `InOut`'s second half is written
  `0.5 + Out(2t − 1)/2`, identical to `1 − In(2 − 2t)/2` wherever
  `Out(t) = 1 − In(1 − t)`.
- `Animator`: with `RepeatCount::Infinite` a reversed play ends at the
  start of the first iteration; `reverse` while `Delayed` starts the play
  from the other end; `end()` while `Idle` or `Delayed` reports `started`
  and `ended`; play fractions divide whole nanoseconds so iteration
  boundaries land exactly on multiples of the duration.
- `SpringAnimation::animate_to_final_position` while running changes the
  target at once (androidx splits the next frame into two half steps
  around the change); the first `advance` steps by `now − start` (zero
  when called at the start time).
- `OverScroller`: Android's default flywheel is on (`new
  OverScroller(context)`); durations keep fractions of a millisecond (not
  truncated to `int`); the CUBIC stage's velocity is the derivative of the
  cubic in px/s (Android's `mCurrVelocity` there has the opposite sign and
  no time scale); reaching an edge with `over` = 0 stops at the edge
  (Android divides by zero there); `spline_fling_duration` is not
  truncated to whole milliseconds.
- `FlingAnimation::fraction_offset` uses the exact elapsed time (Android
  reads a millisecond clock).
