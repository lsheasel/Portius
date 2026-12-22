//! Motion: tokens, curves and small helpers. Rules from "premium-ui-gestaltung":
//!
//! - Calm beats fast: entrances are long on a critically damped spring,
//!   exits are shorter with a gentle start. Entrance and exit are never the same.
//! - Durations, distances and staggers only from the tokens here (a guard test checks this).
//! - Only opacity, translation and scale are animated.
//! - Request frames only while something runs; at rest Portius redraws nothing.
//! - Reduced motion: everything is in its end state at once.

use eframe::egui::{self, Color32, Id};
use std::cell::Cell;
use std::collections::HashMap;

/// Durations in seconds.
pub mod dur {
    /// Press, hover color
    pub const PRESS: f64 = 0.12;
    /// Small close, mini crossfade, selection
    pub const D1: f64 = 0.22;
    /// Menu, palette, toast, new tab
    pub const D2: f64 = 0.38;
    /// Card, dialog, editor, gliding marker
    pub const D3: f64 = 0.54;
    /// View carries in
    pub const D4: f64 = 0.68;
    /// View arrives on a switch
    pub const SWITCH_IN: f64 = 0.72;
    /// Background moment (light sweep around a card)
    pub const D5: f64 = 1.2;
    /// Closing of D2 and D3
    pub const OUT2: f64 = 0.26;
    pub const OUT3: f64 = 0.34;
    /// One breath of the "running" pulse
    pub const PULSE: f64 = 2.2;
    /// Startup animation: chevron, cursor, letters
    pub const INTRO_CHEVRON: f64 = 0.38;
    pub const INTRO_CURSOR: f64 = 0.28;
    pub const INTRO_LETTER: f64 = 0.56;
    /// From here the card appears on the lock screen
    pub const INTRO_HANDOFF: f64 = 1.35;
}

// Rules checked at compile time: exits are shorter than
// entrances, and the steps get longer.
const _: () = assert!(dur::OUT2 < dur::D2 && dur::OUT3 < dur::D3);
const _: () =
    assert!(dur::PRESS < dur::D1 && dur::D1 < dur::D2 && dur::D2 < dur::D3 && dur::D3 < dur::D4);

/// Offset between staggered elements in seconds.
pub mod stagger {
    /// Command palette results
    pub const PALETTE: f64 = 0.03;
    /// Letters of the startup animation
    pub const LETTER: f64 = 0.034;
    /// List rows and cards
    pub const ROW: f64 = 0.045;
    /// Parts of a view (title, sections, buttons)
    pub const PART: f64 = 0.08;
}

/// Distances in points.
pub mod rise {
    /// Things that only settle (cards, toasts)
    pub const SETTLE: f32 = 12.0;
    /// Small view (page, editor content)
    pub const SMALL: f32 = 16.0;
    /// Whole view
    pub const VIEW: f32 = 24.0;
    /// Menu and palette drop a small distance
    pub const POP: f32 = 4.0;
}

thread_local! {
    // Per thread: the UI runs on one, tests run separately
    static REDUCED: Cell<bool> = const { Cell::new(false) };
}

/// Reduced motion on or off (setting, applies at once).
pub fn set_reduced(on: bool) {
    REDUCED.with(|r| r.set(on));
}

pub fn reduced() -> bool {
    REDUCED.with(|r| r.get())
}

/// Progress 0..1 of an animation that began at `start`. With reduced
/// motion, 1 at once.
pub fn progress(start: f64, now: f64, duration: f64) -> f32 {
    if duration <= 0.0 || reduced() {
        return 1.0;
    }
    ((now - start) / duration).clamp(0.0, 1.0) as f32
}

// Critically damped spring (like SwiftUI .smooth), same samples as in the CSS
const SPRING: [f32; 37] = [
    0.0, 0.028, 0.094, 0.18, 0.274, 0.367, 0.455, 0.536, 0.608, 0.671, 0.726, 0.773, 0.812, 0.846,
    0.873, 0.897, 0.916, 0.932, 0.944, 0.955, 0.964, 0.971, 0.976, 0.981, 0.985, 0.988, 0.99,
    0.992, 0.994, 0.995, 0.996, 0.997, 0.997, 0.998, 0.998, 0.999, 1.0,
];
// Damping 0.8: 1.5 % overshoot, only for small physical things
const SPRING_SOFT: [f32; 37] = [
    0.0, 0.029, 0.101, 0.197, 0.304, 0.412, 0.516, 0.611, 0.695, 0.767, 0.827, 0.876, 0.916, 0.946,
    0.969, 0.986, 0.998, 1.006, 1.011, 1.014, 1.015, 1.015, 1.014, 1.013, 1.011, 1.009, 1.008,
    1.006, 1.005, 1.004, 1.003, 1.002, 1.001, 1.001, 1.001, 1.0, 1.0,
];

fn table(points: &[f32], t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let pos = t * (points.len() - 1) as f32;
    let i = (pos.floor() as usize).min(points.len() - 2);
    let f = pos - i as f32;
    points[i] + (points[i + 1] - points[i]) * f
}

/// Spring for everything with content: views, cards, menus, dialogs.
pub fn spring(t: f32) -> f32 {
    table(&SPRING, t)
}

/// Slightly bouncy, only for small physical things (switches, markers).
pub fn spring_soft(t: f32) -> f32 {
    table(&SPRING_SOFT, t)
}

/// Cubic Bezier curve as in CSS (`cubic-bezier(x1, y1, x2, y2)`).
fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    // Exact ends: 0 means "nothing yet", otherwise something flashes
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let curve = |a: f32, b: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    // Solve x(s) = t (bisection, x is monotonic)
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if curve(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    curve(y1, y2, (lo + hi) / 2.0)
}

/// Entrance without a spring: long soft deceleration.
pub fn ease_out(t: f32) -> f32 {
    bezier(0.32, 0.72, 0.0, 1.0, t)
}

/// Everything that leaves: gentle start, no jolt.
pub fn ease_in(t: f32) -> f32 {
    bezier(0.32, 0.0, 0.67, 0.0, t)
}

/// Crossfades.
pub fn ease_in_out(t: f32) -> f32 {
    bezier(0.65, 0.0, 0.35, 1.0, t)
}

/// Pulse: the same in both directions.
pub fn wave(t: f32) -> f32 {
    bezier(0.42, 0.0, 0.58, 1.0, t)
}

/// Opacity of the "running" pulse: 1 → 0.45 → 1 over one breath.
pub fn pulse(now: f64) -> f32 {
    if reduced() {
        return 1.0;
    }
    let phase = (now / dur::PULSE).fract() as f32;
    let half = if phase < 0.5 {
        phase * 2.0
    } else {
        (1.0 - phase) * 2.0
    };
    1.0 - 0.55 * wave(half)
}

/// Mixes two colors (t = 0: `a`, t = 1: `b`).
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

fn animate(ctx: &egui::Context, id: Id, on: bool, secs: f64) -> f32 {
    let secs = if reduced() { 0.0 } else { secs as f32 };
    ctx.animate_bool_with_time_and_easing(id, on, secs, ease_out)
}

/// Smooth value 0..1 for "mouse over" (direct feedback: short).
pub fn hover(ctx: &egui::Context, id: Id, hovered: bool) -> f32 {
    animate(ctx, id.with("hover"), hovered, dur::PRESS)
}

/// Smooth value 0..1 for "selected".
pub fn select(ctx: &egui::Context, id: Id, selected: bool) -> f32 {
    animate(ctx, id.with("select"), selected, dur::D1)
}

/// Smooth value 0..1 for small physical things (checkmarks, switches): slightly bouncy.
pub fn toggle(ctx: &egui::Context, id: Id, on: bool) -> f32 {
    let secs = if reduced() { 0.0 } else { dur::D1 as f32 };
    ctx.animate_bool_with_time_and_easing(id.with("toggle"), on, secs, spring_soft)
}

/// Requests a new frame while `t` has not reached its target.
pub fn keep_running(ctx: &egui::Context, t: f32) {
    if t < 1.0 {
        ctx.request_repaint();
    }
}

/// Entrance: 0..1 on the spring, from `start` over `duration`.
pub fn enter(ctx: &egui::Context, start: f64, duration: f64) -> f32 {
    let p = progress(start, ctx.input(|i| i.time), duration);
    keep_running(ctx, p);
    spring(p)
}

/// Exit: 1..0 with a gentle start, from `start` over `duration`.
pub fn leave(ctx: &egui::Context, start: f64, duration: f64) -> f32 {
    let p = progress(start, ctx.input(|i| i.time), duration);
    keep_running(ctx, p);
    1.0 - ease_in(p)
}

/// Moves and scales a whole layer (dialog, palette, toast).
/// `t` = 1 means at rest. `scale_from` is the start size (for example 0.98).
pub fn move_layer(
    ctx: &egui::Context,
    layer: egui::LayerId,
    around: egui::Pos2,
    t: f32,
    dy: f32,
    scale_from: f32,
) {
    let s = scale_from + (1.0 - scale_from) * t;
    let offset = egui::vec2(0.0, (1.0 - t) * dy);
    let tr = egui::emath::TSTransform::from_translation(around.to_vec2() + offset)
        * egui::emath::TSTransform::from_scaling(s)
        * egui::emath::TSTransform::from_translation(-around.to_vec2());
    ctx.set_transform_layer(layer, tr);
}

/// A value that glides to its target (gliding marker): every new
/// target starts a spring from the current value, without jumping.
#[derive(Default, Clone, Copy, Debug)]
pub struct Glide {
    from: f32,
    to: f32,
    start: f64,
    init: bool,
}

impl Glide {
    /// Current value for `target` at time `now`.
    pub fn value(&mut self, target: f32, now: f64) -> f32 {
        if !self.init {
            *self = Glide {
                from: target,
                to: target,
                start: now,
                init: true,
            };
        }
        if target != self.to {
            let cur = self.at(now);
            self.from = cur;
            self.to = target;
            self.start = now;
        }
        self.at(now)
    }

    fn at(&self, now: f64) -> f32 {
        let p = progress(self.start, now, dur::D3);
        self.from + (self.to - self.from) * spring(p)
    }

    pub fn moving(&self, now: f64) -> bool {
        progress(self.start, now, dur::D3) < 1.0
    }
}

/// Remembers since when something is visible (for example a dialog). What was
/// not shown in a frame is forgotten and starts over the next time it opens.
#[derive(Default)]
pub struct Clock {
    seen: HashMap<&'static str, (f64, bool)>,
}

impl Clock {
    pub fn since(&mut self, key: &'static str, now: f64) -> f64 {
        let e = self.seen.entry(key).or_insert((now, true));
        e.1 = true;
        e.0
    }

    /// At the end of a frame: forget what was not seen.
    pub fn end_frame(&mut self) {
        self.seen.retain(|_, (_, seen)| std::mem::take(seen));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_hit_their_ends_and_rise() {
        for f in [spring, ease_out, ease_in, ease_in_out, wave] {
            assert!(f(0.0).abs() < 1e-3);
            assert!((f(1.0) - 1.0).abs() < 1e-3);
            let mut last = -1.0;
            for i in 0..=40 {
                let v = f(i as f32 / 40.0);
                assert!(v >= last - 1e-4, "monotonic");
                last = v;
            }
        }
        assert!((spring_soft(1.0) - 1.0).abs() < 1e-3);
        assert!(
            SPRING_SOFT.iter().cloned().fold(0.0, f32::max) <= 1.016,
            "at most 1.5 % overshoot"
        );
    }

    #[test]
    fn enter_is_slow_at_the_end_and_leave_is_gentle_at_the_start() {
        // Spring: starts briskly (a good half after 20 %) and eases out for a long time
        assert!(spring(0.2) > 0.5 && spring(0.2) < 0.6);
        assert!(spring(0.5) > 0.9 && spring(0.5) < 0.97);
        assert!(spring(0.8) > 0.97);
        // Exit starts gently
        assert!(ease_in(0.2) < 0.1);
    }

    #[test]
    fn curves_are_exactly_zero_before_they_start() {
        for f in [ease_out, ease_in, ease_in_out, wave, spring, spring_soft] {
            assert_eq!(f(0.0), 0.0);
            assert_eq!(f(-1.0), 0.0);
            assert_eq!(f(1.0), 1.0);
        }
    }

    #[test]
    fn progress_is_clamped_and_handles_zero_duration() {
        assert_eq!(progress(10.0, 9.0, 1.0), 0.0);
        assert_eq!(progress(10.0, 10.5, 1.0), 0.5);
        assert_eq!(progress(10.0, 99.0, 1.0), 1.0);
        assert_eq!(progress(10.0, 10.0, 0.0), 1.0);
    }

    #[test]
    fn pulse_breathes_between_045_and_1() {
        assert!((pulse(0.0) - 1.0).abs() < 1e-3);
        assert!((pulse(dur::PULSE / 2.0) - 0.45).abs() < 1e-2);
        for i in 0..100 {
            let v = pulse(i as f64 * 0.05);
            assert!((0.44..=1.0).contains(&v));
        }
    }

    #[test]
    fn glide_continues_from_where_it_is() {
        let mut g = Glide::default();
        assert_eq!(g.value(100.0, 0.0), 100.0, "first value at once");
        let mid = g.value(200.0, 1.0);
        assert_eq!(mid, 100.0, "new motion starts at the current value");
        let halfway = g.value(200.0, 1.0 + dur::D3 / 2.0);
        assert!(halfway > 150.0 && halfway < 200.0);
        // Target changes mid-motion: no jump
        let before = g.value(200.0, 1.1);
        let after = g.value(0.0, 1.1);
        assert!((before - after).abs() < 1e-3);
        assert_eq!(g.value(0.0, 9.0), 0.0);
        assert!(!g.moving(9.0));
    }

    #[test]
    fn clock_forgets_what_was_not_shown() {
        let mut c = Clock::default();
        assert_eq!(c.since("dialog", 1.0), 1.0);
        c.end_frame();
        assert_eq!(c.since("dialog", 2.0), 1.0, "stays while it is shown");
        c.end_frame();
        c.end_frame();
        assert_eq!(c.since("dialog", 5.0), 5.0, "reopened starts over");
    }

    #[test]
    fn lerp_color_mixes_channels() {
        let a = Color32::from_rgb(0, 100, 200);
        let b = Color32::from_rgb(100, 200, 0);
        assert_eq!(lerp_color(a, b, 0.0), a);
        assert_eq!(lerp_color(a, b, 1.0), b);
        assert_eq!(lerp_color(a, b, 0.5), Color32::from_rgb(50, 150, 100));
        assert_eq!(lerp_color(a, b, 2.0), b);
    }
}
