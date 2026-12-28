//! Pure-Rust liquid spring physics engine (owned by `liquid`).
//!
//! Uses an exact analytical closed-form damped harmonic oscillator for every
//! spring so simulation is unconditionally stable across arbitrary `dt`,
//! stiffness, damping, and mass values — supporting snappy, silky, viscous,
//! and bouncy tuning presets as well as live retuning without energy spikes.
//!
//! All coordinates and sizes are in **logical pixels (96 DPI basis)** scaled by
//! `Config::layout.scale` via `layout::target_for_mode`.

use crate::config::{AnimationStyle, Config, PhysicsConfig, PillStyle};
use crate::layout::IslandTarget;
use crate::model::{IslandMode, IslandState, PointF};

/// Subpixel convergence threshold for positional springs (logical pixels).
pub const EPS_POS_PX: f32 = 0.04;
/// Subpixel convergence threshold for positional spring velocity (logical px/s).
pub const EPS_VEL_PX: f32 = 0.04;
/// Convergence threshold for normalized unitless springs (`0.0..=1.0`).
pub const EPS_UNIT_VAL: f32 = 0.002;
/// Convergence threshold for normalized unitless spring velocity (`1/s`).
pub const EPS_UNIT_VEL: f32 = 0.01;
/// Hard per-frame `dt` clamp (seconds) protecting against wake-from-sleep spikes.
pub const MAX_FRAME_DT: f32 = 0.05;
/// Maximum allowed relative squash/stretch strain to keep liquid deformation tasteful
/// and guarantee non-clipping margins.
pub const MAX_STRAIN: f32 = 0.14;

/// Named spring feel presets mapping directly onto `PhysicsConfig`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PhysicsPreset {
    Snappy,
    Silky,
    Viscous,
    Bouncy,
}

impl PhysicsPreset {
    pub const ALL: &'static [PhysicsPreset] = &[
        PhysicsPreset::Snappy,
        PhysicsPreset::Silky,
        PhysicsPreset::Viscous,
        PhysicsPreset::Bouncy,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Snappy => "Snappy",
            Self::Silky => "Silky",
            Self::Viscous => "Viscous",
            Self::Bouncy => "Bouncy",
        }
    }

    /// Returns `(stiffness, damping_ratio, mass, stretch_amount, squash_amount)`.
    pub fn params(self) -> (f32, f32, f32, f32, f32) {
        match self {
            Self::Snappy => (560.0, 0.90, 0.9, 0.16, 0.10),
            Self::Silky => (320.0, 0.98, 1.0, 0.14, 0.10),
            Self::Viscous => (190.0, 1.24, 1.25, 0.10, 0.08),
            Self::Bouncy => (380.0, 0.56, 1.0, 0.28, 0.18),
        }
    }

    pub fn apply_to(self, cfg: &mut PhysicsConfig) {
        let (stiffness, damping_ratio, mass, stretch_amount, squash_amount) = self.params();
        cfg.stiffness = stiffness;
        cfg.damping_ratio = damping_ratio;
        cfg.mass = mass;
        cfg.stretch_amount = stretch_amount;
        cfg.squash_amount = squash_amount;
    }
}

/// Magnetic snap decision returned when a pointer drag gesture ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragSnapOutcome {
    /// Spring back to the current mode unchanged.
    Hold,
    /// Pull threshold exceeded downward — expand the island.
    Expand,
    /// Pull threshold exceeded upward — collapse to compact.
    Collapse,
}

/// Alias matching the architecture contract terminology.
pub type LiquidCapsule = PhysicsEngine;
/// Alias matching the architecture contract terminology.
pub type PhysicsSnapshot = MorphSnapshot;

/// Scalar exact analytical damped harmonic oscillator with settle detection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring1D {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
}

impl Spring1D {
    pub const fn new(initial: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
        }
    }

    pub fn snap(&mut self, value: f32) {
        let v = if value.is_finite() { value } else { 0.0 };
        self.value = v;
        self.target = v;
        self.velocity = 0.0;
    }

    /// Adds an instantaneous velocity impulse (clamped safely against NaN/Inf).
    pub fn impulse(&mut self, delta_vel: f32) {
        if delta_vel.is_finite() {
            let next = self.velocity + delta_vel;
            if next.is_finite() {
                self.velocity = next;
            }
        }
    }

    /// Advances the spring by `dt` seconds using the exact closed-form analytical
    /// solution for underdamped, critically damped, and overdamped motion.
    ///
    /// Unconditionally stable for any finite `dt > 0.0` (including large wake-from-sleep
    /// intervals such as `5.0` seconds).
    pub fn step(&mut self, dt: f32, stiffness: f32, damping_ratio: f32, mass: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        if !self.value.is_finite() || !self.velocity.is_finite() || !self.target.is_finite() {
            self.snap(if self.target.is_finite() {
                self.target
            } else {
                0.0
            });
            return;
        }

        let k = if stiffness.is_finite() {
            stiffness.max(1.0)
        } else {
            340.0
        };
        let m = if mass.is_finite() {
            mass.max(0.1)
        } else {
            1.0
        };
        let zeta = if damping_ratio.is_finite() {
            damping_ratio.clamp(0.05, 4.0)
        } else {
            0.9
        };

        let x0 = (self.value - self.target) as f64;
        let v0 = self.velocity as f64;
        let omega0 = ((k / m) as f64).sqrt();
        let z = zeta as f64;
        let t = dt as f64;

        let (x, v) = if z < 0.9995 {
            // Underdamped: smooth elastic oscillation / overshoot.
            let omega_d = omega0 * (1.0 - z * z).sqrt();
            let decay = (-z * omega0 * t).exp();
            let (sin_t, cos_t) = (omega_d * t).sin_cos();
            let c1 = x0;
            let c2 = (v0 + z * omega0 * x0) / omega_d;
            let pos = decay * (c1 * cos_t + c2 * sin_t);
            let vel = decay
                * ((c2 * omega_d - z * omega0 * c1) * cos_t
                    - (c1 * omega_d + z * omega0 * c2) * sin_t);
            (pos, vel)
        } else if z <= 1.0005 {
            // Critically damped: fastest settle without overshoot.
            let decay = (-omega0 * t).exp();
            let c1 = x0;
            let c2 = v0 + omega0 * x0;
            let pos = decay * (c1 + c2 * t);
            let vel = decay * (c2 - omega0 * (c1 + c2 * t));
            (pos, vel)
        } else {
            // Overdamped: smooth viscous settle with zero overshoot.
            let beta = (z * z - 1.0).sqrt();
            let r1 = -omega0 * (z - beta);
            let r2 = -omega0 * (z + beta);
            let denom = r1 - r2;
            let c1 = (v0 - r2 * x0) / denom;
            let c2 = (r1 * x0 - v0) / denom;
            let e1 = (r1 * t).exp();
            let e2 = (r2 * t).exp();
            let pos = c1 * e1 + c2 * e2;
            let vel = c1 * r1 * e1 + c2 * r2 * e2;
            (pos, vel)
        };

        let next_val = self.target as f64 + x;
        if next_val.is_finite() && v.is_finite() {
            self.value = next_val as f32;
            self.velocity = v as f32;
        } else {
            self.snap(self.target);
        }
    }

    #[inline]
    pub fn is_settled(&self, eps_pos: f32, eps_vel: f32) -> bool {
        (self.value - self.target).abs() <= eps_pos && self.velocity.abs() <= eps_vel
    }
}

/// Computes the peak theoretical overshoot ratio (`>= 0.0`) for a step response
/// given `damping_ratio` (`zeta`). Returns `0.0` for critically/overdamped springs.
pub fn step_overshoot_ratio(damping_ratio: f32) -> f32 {
    if !damping_ratio.is_finite() || damping_ratio >= 1.0 {
        return 0.0;
    }
    let z = damping_ratio.clamp(0.05, 0.9999);
    let denom = (1.0 - z * z).sqrt();
    (-std::f32::consts::PI * z / denom).exp().clamp(0.0, 0.85)
}

/// Smooth hyperbolic rubber-band pull resistance used for drag-to-expand gestures.
#[inline]
pub fn rubber_band(delta: f32, limit: f32, resistance: f32) -> f32 {
    if !delta.is_finite() || !limit.is_finite() || limit <= 0.0 {
        return 0.0;
    }
    let c = if resistance.is_finite() {
        resistance.clamp(0.05, 1.0)
    } else {
        0.55
    };
    let sign = delta.signum();
    let d = delta.abs();
    sign * (d * limit * c) / (limit + c * d)
}

/// Animated logical morph state consumed by `layout` and `render`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MorphSnapshot {
    pub width: f32,
    pub height: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub radius: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub skew_x: f32,
    pub content_alpha: f32,
    pub blur_alpha: f32,
    pub glow_intensity: f32,
    pub press_depth: f32,
    pub hover_amount: f32,
    pub mode_blend: f32,
    pub active_mode: IslandMode,
    pub prev_mode: IslandMode,
    /// Normalized cursor position within the pill (`-1.0..=1.0`) for Fresnel highlight tracking.
    pub cursor_glow_x: f32,
    pub cursor_glow_y: f32,
    pub shimmer_phase: f32,
    pub velocity_magnitude: f32,
    /// Smooth expansion factor (`0.0` compact/hidden -> `1.0` expanded).
    pub expand_progress: f32,
    /// Smooth style transition factor (`0.0` floating pill -> `1.0` edge-attached notch).
    pub notch_blend: f32,
    /// Vertical lift offset in logical pixels driven by hover state.
    pub hover_lift: f32,
    /// Transient directional liquid slosh displacement in logical pixels.
    pub slosh_offset: f32,
    /// Ambient wave / orb phase (`0.0..1.0`), advancing only when `should_tick_ambient`.
    pub orb_phase: f32,
    /// Active rubber-banded pointer drag offsets in logical pixels.
    pub drag_offset_x: f32,
    pub drag_offset_y: f32,
    /// Smooth directional slide offset (logical px) on expanded tab switches, settling to `0.0`.
    pub mode_slide_x: f32,
}

impl Default for MorphSnapshot {
    fn default() -> Self {
        Self {
            width: 196.0,
            height: 36.0,
            offset_x: 0.0,
            offset_y: 8.0,
            radius: 18.0,
            scale_x: 1.0,
            scale_y: 1.0,
            skew_x: 0.0,
            content_alpha: 1.0,
            blur_alpha: 1.0,
            glow_intensity: 0.0,
            press_depth: 0.0,
            hover_amount: 0.0,
            mode_blend: 1.0,
            active_mode: IslandMode::Compact,
            prev_mode: IslandMode::Compact,
            cursor_glow_x: 0.0,
            cursor_glow_y: 0.0,
            shimmer_phase: 0.0,
            velocity_magnitude: 0.0,
            expand_progress: 0.0,
            notch_blend: 0.0,
            hover_lift: 0.0,
            slosh_offset: 0.0,
            orb_phase: 0.0,
            drag_offset_x: 0.0,
            drag_offset_y: 0.0,
            mode_slide_x: 0.0,
        }
    }
}

/// Stable tab order used to pick directional `mode_slide_x` polarity on mode switches.
#[inline]
fn tab_order_index(mode: IslandMode) -> Option<i32> {
    match mode {
        IslandMode::ExpandedMedia => Some(0),
        IslandMode::QuickControls => Some(1),
        IslandMode::Telemetry => Some(2),
        IslandMode::Timer => Some(3),
        IslandMode::Clipboard => Some(4),
        IslandMode::Shelf => Some(5),
        IslandMode::Notes => Some(6),
        IslandMode::Launcher => Some(7),
        IslandMode::Hidden | IslandMode::Compact | IslandMode::Notification => None,
    }
}

/// Resolved per-style dynamic gains derived from `PhysicsConfig::animation_style`.
#[derive(Clone, Copy, Debug)]
struct StyleDynamics {
    stiffness: f32,
    damping_ratio: f32,
    mass: f32,
    stretch_gain: f32,
    slosh_gain: f32,
    ripple_gain: f32,
    max_strain: f32,
}

/// Manages all liquid morphing springs, impulses, drag gestures, and ambient wave phase.
///
/// Guarantees:
/// - `tick()` returns `false` once all springs settle below subpixel epsilon (`< 0.05px`,
///   `< 0.05px/s`) so the host window can kill its animation timer and hit ~0% idle CPU.
/// - Respects `PhysicsConfig::reduce_motion` and `AnimationStyle::Reduced` by skipping
///   stretch/squash/slosh/shimmer/breathing and snapping smoothly.
/// - Zero runtime panics or `unwrap()`.
pub struct PhysicsEngine {
    cfg: PhysicsConfig,
    ambient_breathing: bool,
    scale: f32,
    width: Spring1D,
    height: Spring1D,
    offset_x: Spring1D,
    offset_y: Spring1D,
    radius: Spring1D,
    hover: Spring1D,
    press: Spring1D,
    content_alpha: Spring1D,
    mode_blend: Spring1D,
    expand_progress: Spring1D,
    notch_blend: Spring1D,
    slosh_x: Spring1D,
    slosh_y: Spring1D,
    ripple_energy: Spring1D,
    drag_x: Spring1D,
    drag_y: Spring1D,
    mode_slide_x: Spring1D,
    active_mode: IslandMode,
    prev_mode: IslandMode,
    hovering: bool,
    pressed: bool,
    dragging: bool,
    raw_drag_y: f32,
    cursor_norm: Option<PointF>,
    shimmer_phase: f32,
    orb_phase: f32,
    animating: bool,
}

impl PhysicsEngine {
    pub fn new(cfg: &Config) -> Self {
        let s = cfg.layout.scale.clamp(0.5, 3.0);
        let w = (cfg.layout.compact_width * s).max(16.0);
        let h = (cfg.layout.compact_height * s).max(6.0);
        let r = cfg
            .material
            .corner_radius_override
            .unwrap_or(cfg.layout.corner_radius)
            .min(cfg.layout.compact_height * 0.5)
            * s;
        let notch = match cfg.layout.style {
            PillStyle::NotchAttached => 1.0,
            PillStyle::FloatingPill => 0.0,
        };
        let off_y = match cfg.layout.style {
            PillStyle::NotchAttached => 0.0,
            PillStyle::FloatingPill => cfg.layout.offset_y * s,
        };
        Self {
            cfg: cfg.physics.clone(),
            ambient_breathing: cfg.material.ambient_breathing,
            scale: s,
            width: Spring1D::new(w),
            height: Spring1D::new(h),
            offset_x: Spring1D::new(cfg.layout.offset_x * s),
            offset_y: Spring1D::new(off_y),
            radius: Spring1D::new(r),
            hover: Spring1D::new(0.0),
            press: Spring1D::new(0.0),
            content_alpha: Spring1D::new(1.0),
            mode_blend: Spring1D::new(1.0),
            expand_progress: Spring1D::new(0.0),
            notch_blend: Spring1D::new(notch),
            slosh_x: Spring1D::new(0.0),
            slosh_y: Spring1D::new(0.0),
            ripple_energy: Spring1D::new(0.0),
            drag_x: Spring1D::new(0.0),
            drag_y: Spring1D::new(0.0),
            mode_slide_x: Spring1D::new(0.0),
            active_mode: IslandMode::Compact,
            prev_mode: IslandMode::Compact,
            hovering: false,
            pressed: false,
            dragging: false,
            raw_drag_y: 0.0,
            cursor_norm: None,
            shimmer_phase: 0.0,
            orb_phase: 0.0,
            animating: false,
        }
    }

    #[inline]
    fn effective_reduce_motion(&self) -> bool {
        self.cfg.reduce_motion || matches!(self.cfg.animation_style, AnimationStyle::Reduced)
    }

    #[inline]
    fn effective_dynamics(&self) -> StyleDynamics {
        let k = self.cfg.stiffness;
        let z = self.cfg.damping_ratio;
        let m = self.cfg.mass;
        match self.cfg.animation_style {
            AnimationStyle::Liquid => StyleDynamics {
                stiffness: k,
                damping_ratio: z,
                mass: m,
                stretch_gain: 1.0,
                slosh_gain: 1.0,
                ripple_gain: 1.0,
                max_strain: MAX_STRAIN,
            },
            AnimationStyle::Silk => StyleDynamics {
                stiffness: k.min(300.0),
                damping_ratio: z.max(1.0),
                mass: m.max(1.0),
                stretch_gain: 0.25,
                slosh_gain: 0.0,
                ripple_gain: 0.0,
                max_strain: 0.05,
            },
            AnimationStyle::Snappy => StyleDynamics {
                stiffness: k.max(540.0),
                damping_ratio: z.clamp(0.86, 0.94),
                mass: m.min(0.92),
                stretch_gain: 0.65,
                slosh_gain: 0.35,
                ripple_gain: 0.55,
                max_strain: 0.10,
            },
            AnimationStyle::Jelly => StyleDynamics {
                stiffness: k.clamp(260.0, 380.0),
                damping_ratio: z.min(0.54),
                mass: m,
                stretch_gain: 1.45,
                slosh_gain: 1.85,
                ripple_gain: 1.75,
                max_strain: 0.18,
            },
            AnimationStyle::Reduced => StyleDynamics {
                stiffness: 420.0,
                damping_ratio: 1.0,
                mass: 1.0,
                stretch_gain: 0.0,
                slosh_gain: 0.0,
                ripple_gain: 0.0,
                max_strain: 0.0,
            },
        }
    }

    /// Live-retunes spring stiffness, damping, mass, style blend, breathing, and motion prefs.
    pub fn update_config(&mut self, cfg: &Config) {
        self.cfg = cfg.physics.clone();
        self.ambient_breathing = cfg.material.ambient_breathing;
        self.scale = cfg.layout.scale.clamp(0.5, 3.0);
        self.notch_blend.target = match cfg.layout.style {
            PillStyle::NotchAttached => 1.0,
            PillStyle::FloatingPill => 0.0,
        };
        if self.effective_reduce_motion() {
            self.snap_to_target();
        } else {
            self.animating = true;
        }
    }

    /// Sets the target logical geometry and mode, injecting subtle liquid slosh on switch.
    pub fn set_target(&mut self, target: &IslandTarget) {
        let mode_changed = target.mode != self.active_mode;
        let prev_w = self.width.target;
        let prev_h = self.height.target;
        let reduce = self.effective_reduce_motion();
        let dyn_cfg = self.effective_dynamics();

        if mode_changed {
            self.prev_mode = self.active_mode;
            self.active_mode = target.mode;
            self.mode_blend.value = 0.0;
            self.mode_blend.velocity = 0.0;
            self.mode_blend.target = 1.0;

            self.content_alpha.value = if reduce { 1.0 } else { 0.18 };
            self.content_alpha.velocity = 0.0;
            self.content_alpha.target = 1.0;

            self.expand_progress.target = if target.mode.is_expanded() { 1.0 } else { 0.0 };

            if !reduce {
                let dw = target.size.width - prev_w;
                let dh = target.size.height - prev_h;
                let expand_sign = if dw + dh >= 0.0 { 1.0 } else { -1.0 };
                // Subtle micro-impulse giving transitions a tactile liquid snap.
                let energy = ((dw.abs() + dh.abs()) / 340.0).clamp(0.18, 0.85);
                self.ripple_energy
                    .impulse(energy * 2.8 * dyn_cfg.ripple_gain);
                self.slosh_y
                    .impulse(expand_sign * energy * 18.0 * dyn_cfg.slosh_gain);

                // Directional slide offset for smooth tab-to-tab transitions.
                let slide_dir = match (tab_order_index(self.prev_mode), tab_order_index(target.mode))
                {
                    (Some(a), Some(b)) if a != b => {
                        if b > a {
                            1.0
                        } else {
                            -1.0
                        }
                    }
                    _ => 0.0,
                };
                if slide_dir != 0.0 {
                    let slide_amp = match self.cfg.animation_style {
                        AnimationStyle::Snappy => 10.0,
                        AnimationStyle::Jelly => 22.0,
                        AnimationStyle::Silk => 14.0,
                        _ => 16.0,
                    };
                    self.mode_slide_x.value = slide_dir * slide_amp * self.scale;
                    self.mode_slide_x.velocity = 0.0;
                    self.mode_slide_x.target = 0.0;
                    self.slosh_x
                        .impulse(slide_dir * 16.0 * self.scale * dyn_cfg.slosh_gain);
                }
            }
            self.animating = true;
        }

        let target_w = target.size.width.max(16.0);
        let target_h = target.size.height.max(6.0);
        let target_r = target.radius.clamp(0.0, target_h * 0.5);

        let geometry_changed = (target_w - self.width.target).abs() > EPS_POS_PX * 0.5
            || (target_h - self.height.target).abs() > EPS_POS_PX * 0.5
            || (target.offset_x - self.offset_x.target).abs() > EPS_POS_PX * 0.5
            || (target.offset_y - self.offset_y.target).abs() > EPS_POS_PX * 0.5
            || (target_r - self.radius.target).abs() > EPS_POS_PX * 0.5;

        self.width.target = target_w;
        self.height.target = target_h;
        self.offset_x.target = target.offset_x;
        self.offset_y.target = target.offset_y;
        self.radius.target = target_r;

        if reduce {
            self.snap_to_target();
        } else if mode_changed || geometry_changed {
            self.animating = true;
        }
    }

    /// Injects an omnidirectional energy impulse (e.g. click, alert, power plug).
    pub fn pulse(&mut self, energy: f32) {
        if self.effective_reduce_motion() || !energy.is_finite() {
            return;
        }
        let e = energy.clamp(0.0, 2.0);
        if e <= 0.001 {
            return;
        }
        let dyn_cfg = self.effective_dynamics();
        self.ripple_energy.impulse(e * 4.5 * dyn_cfg.ripple_gain);
        self.width.impulse(e * 55.0 * self.scale * dyn_cfg.stretch_gain);
        self.height
            .impulse(-e * 12.0 * self.scale * dyn_cfg.stretch_gain);
        self.animating = true;
    }

    /// Injects a directional liquid slosh impulse (e.g. track switch, volume nudge).
    pub fn pulse_directional(&mut self, energy: f32, dir_x: f32, dir_y: f32) {
        if self.effective_reduce_motion() || !energy.is_finite() {
            return;
        }
        let e = energy.clamp(0.0, 2.0);
        if e <= 0.001 {
            return;
        }
        let dyn_cfg = self.effective_dynamics();
        let mag = dir_x.hypot(dir_y);
        let (nx, ny) = if mag > 1e-4 && mag.is_finite() {
            (dir_x / mag, dir_y / mag)
        } else {
            (1.0, 0.0)
        };
        self.ripple_energy.impulse(e * 3.8 * dyn_cfg.ripple_gain);
        self.slosh_x
            .impulse(nx * e * 42.0 * self.scale * dyn_cfg.slosh_gain);
        self.slosh_y
            .impulse(ny * e * 24.0 * self.scale * dyn_cfg.slosh_gain);
        self.animating = true;
    }

    /// Convenience micro-impulse for volume changes (`delta` in `-1.0..=1.0`).
    pub fn on_volume_change(&mut self, delta: f32) {
        let sign = if delta >= 0.0 { 1.0 } else { -1.0 };
        let e = (delta.abs() * 2.2).clamp(0.22, 0.9);
        self.pulse_directional(e, sign, 0.15);
    }

    /// Convenience micro-impulse for media track skip (`+1` next, `-1` prev).
    pub fn on_track_switch(&mut self, direction: i32) {
        let sign = if direction >= 0 { 1.0 } else { -1.0 };
        self.pulse_directional(0.75, sign, 0.0);
    }

    /// Convenience micro-impulse for AC/battery plug transitions.
    pub fn on_power_event(&mut self) {
        self.pulse(0.85);
    }

    /// Updates hover state and normalized cursor coordinates (`-1.0..=1.0`).
    pub fn set_hover(&mut self, hovering: bool, cursor_norm: Option<PointF>) {
        let reduce = self.effective_reduce_motion();
        let dyn_cfg = self.effective_dynamics();
        if self.hovering != hovering {
            self.hovering = hovering;
            self.hover.target = if hovering { 1.0 } else { 0.0 };
            if reduce {
                self.hover.snap(self.hover.target);
            } else {
                if hovering {
                    self.ripple_energy.impulse(1.2 * dyn_cfg.ripple_gain);
                    if matches!(self.cfg.animation_style, AnimationStyle::Jelly) {
                        self.width.impulse(28.0 * self.scale);
                        self.height.impulse(-8.0 * self.scale);
                    }
                }
                self.animating = true;
            }
        }
        let sanitized = cursor_norm.and_then(|p| {
            if p.x.is_finite() && p.y.is_finite() {
                Some(PointF::new(p.x.clamp(-1.0, 1.0), p.y.clamp(-1.0, 1.0)))
            } else {
                None
            }
        });
        if sanitized != self.cursor_norm {
            self.cursor_norm = sanitized;
        }
    }

    /// Updates pressed state with crisp tactile spring compression.
    pub fn set_pressed(&mut self, pressed: bool) {
        let reduce = self.effective_reduce_motion();
        let dyn_cfg = self.effective_dynamics();
        if self.pressed != pressed {
            self.pressed = pressed;
            self.press.target = if pressed { 1.0 } else { 0.0 };
            if reduce {
                self.press.snap(self.press.target);
            } else {
                if !pressed {
                    // Subtle release pop back up.
                    self.ripple_energy.impulse(1.4 * dyn_cfg.ripple_gain);
                    if matches!(self.cfg.animation_style, AnimationStyle::Jelly) {
                        self.width.impulse(36.0 * self.scale);
                        self.height.impulse(-12.0 * self.scale);
                    }
                }
                self.animating = true;
            }
        }
    }

    /// Updates an active pointer drag gesture with rubber-band liquid tension.
    pub fn set_drag(&mut self, raw_dx_logical: f32, raw_dy_logical: f32) {
        self.dragging = true;
        self.raw_drag_y = if raw_dy_logical.is_finite() {
            raw_dy_logical
        } else {
            0.0
        };
        let lim_x = 32.0 * self.scale;
        let lim_y = 48.0 * self.scale;
        let bx = rubber_band(raw_dx_logical, lim_x, 0.55);
        let by = rubber_band(raw_dy_logical, lim_y, 0.55);
        if self.cfg.reduce_motion {
            self.drag_x.snap(bx);
            self.drag_y.snap(by);
        } else {
            self.drag_x.target = bx;
            self.drag_y.target = by;
            self.animating = true;
        }
    }

    /// Ends a pointer drag gesture, returning the magnetic snap intent and springing back.
    pub fn release_drag(&mut self, snap_threshold_logical: f32) -> DragSnapOutcome {
        let thresh = snap_threshold_logical.max(8.0) * self.scale;
        let outcome = if !self.dragging {
            DragSnapOutcome::Hold
        } else if !self.active_mode.is_expanded() && self.raw_drag_y >= thresh {
            DragSnapOutcome::Expand
        } else if self.active_mode.is_expanded() && self.raw_drag_y <= -thresh {
            DragSnapOutcome::Collapse
        } else {
            DragSnapOutcome::Hold
        };
        self.dragging = false;
        self.raw_drag_y = 0.0;
        self.drag_x.target = 0.0;
        self.drag_y.target = 0.0;
        if self.cfg.reduce_motion {
            self.drag_x.snap(0.0);
            self.drag_y.snap(0.0);
        } else {
            self.animating = true;
        }
        outcome
    }

    /// Snaps every spring to its exact target with zero residual velocity.
    pub fn snap_to_target(&mut self) {
        self.width.snap(self.width.target);
        self.height.snap(self.height.target);
        self.offset_x.snap(self.offset_x.target);
        self.offset_y.snap(self.offset_y.target);
        self.radius.snap(self.radius.target);
        self.hover.snap(self.hover.target);
        self.press.snap(self.press.target);
        self.content_alpha.snap(1.0);
        self.mode_blend.snap(1.0);
        self.expand_progress.snap(self.expand_progress.target);
        self.notch_blend.snap(self.notch_blend.target);
        self.slosh_x.snap(0.0);
        self.slosh_y.snap(0.0);
        self.ripple_energy.snap(0.0);
        self.drag_x.snap(self.drag_x.target);
        self.drag_y.snap(self.drag_y.target);
        self.mode_slide_x.snap(0.0);
        self.animating = false;
    }

    /// Returns `true` strictly while springs, impulses, or drags are still moving.
    #[inline]
    pub fn is_animating(&self) -> bool {
        self.animating
    }

    /// Returns `true` when ambient wave/orb/equalizer/breathing animation should advance.
    ///
    /// Strictly `false` when hidden, fullscreen-occluded, `reduce_motion` / `AnimationStyle::Reduced`
    /// is active, or when neither playing media, active timer view, nor opt-in `ambient_breathing`
    /// is enabled (keeping true idle at `0.00%` CPU).
    pub fn should_tick_ambient(&self, state: &IslandState) -> bool {
        if self.effective_reduce_motion()
            || state.fullscreen_occluded
            || matches!(state.mode, IslandMode::Hidden)
        {
            return false;
        }
        let media_live = state.media.is_playing();
        let timer_live = state.timer.running && matches!(state.mode, IslandMode::Timer);
        media_live || timer_live || self.ambient_breathing
    }

    /// Current ambient orb/wave phase (`0.0..1.0`).
    #[inline]
    pub fn ambient_phase(&self) -> f32 {
        self.orb_phase
    }

    /// Theoretical maximum step overshoot ratio for the current effective damping config.
    #[inline]
    pub fn max_overshoot_factor(&self) -> f32 {
        if self.effective_reduce_motion() {
            0.0
        } else {
            step_overshoot_ratio(self.effective_dynamics().damping_ratio)
        }
    }

    /// Advances physics simulation by `dt_secs`; returns `true` while springs still need frames.
    ///
    /// Ambient wave/orb phase (`orb_phase`, `shimmer_phase`) advances ONLY when
    /// `should_tick_ambient(state)` is `true`, and never prevents settled springs from
    /// returning `false` so idle CPU converges cleanly to zero.
    pub fn tick(&mut self, dt_secs: f32, state: &IslandState) -> bool {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return self.animating;
        }
        let dt = dt_secs.min(MAX_FRAME_DT);

        if self.should_tick_ambient(state) {
            self.orb_phase = (self.orb_phase + dt * 0.85).fract();
            self.shimmer_phase = (self.shimmer_phase + dt * 0.45).fract();
        }

        if self.effective_reduce_motion() {
            self.snap_to_target();
            return false;
        }

        let dyn_cfg = self.effective_dynamics();
        let k = dyn_cfg.stiffness;
        let z = dyn_cfg.damping_ratio;
        let m = dyn_cfg.mass;

        self.width.step(dt, k, z, m);
        self.height.step(dt, k, z, m);
        self.offset_x.step(dt, k, z, m);
        self.offset_y.step(dt, k, z, m);
        // Slightly faster, tauter radius spring keeps corners crisp during morph.
        self.radius.step(dt, k * 1.18, z.max(0.84), m);

        self.hover.step(dt, 440.0, 0.90, 1.0);
        self.press.step(dt, 680.0, 0.88, 1.0);
        let fade_k = match self.cfg.animation_style {
            AnimationStyle::Snappy => 460.0,
            AnimationStyle::Silk => 260.0,
            _ => 320.0,
        };
        self.content_alpha.step(dt, fade_k, 0.96, 1.0);
        self.mode_blend.step(dt, fade_k * 0.92, 0.94, 1.0);
        self.expand_progress.step(dt, k, z.max(0.75), m);
        self.notch_blend.step(dt, 360.0, 0.96, 1.0);
        self.mode_slide_x.step(dt, k.max(300.0), z.max(0.86), 1.0);

        // Liquid slosh & ripple decay with slight bounce for organic fluid feel.
        let slosh_z = match self.cfg.animation_style {
            AnimationStyle::Jelly => 0.44,
            AnimationStyle::Silk => 1.0,
            AnimationStyle::Snappy => 0.82,
            _ => 0.62,
        };
        self.slosh_x.step(dt, 240.0, slosh_z, 1.0);
        self.slosh_y.step(dt, 260.0, slosh_z.max(0.48), 1.0);
        self.ripple_energy.step(dt, 210.0, slosh_z.max(0.52), 1.0);

        // Drag springs follow tightly while dragging and snap elastically on release.
        let (drag_k, drag_z) = if self.dragging {
            (720.0, 0.94)
        } else {
            (360.0, 0.72)
        };
        self.drag_x.step(dt, drag_k, drag_z, 1.0);
        self.drag_y.step(dt, drag_k, drag_z, 1.0);

        // Hard floor prevents negative dimensions under extreme low-damping configs.
        self.width.value = self.width.value.max(16.0);
        self.height.value = self.height.value.max(6.0);
        self.radius.value = self.radius.value.clamp(0.0, self.height.value * 0.5);

        let pos_eps = EPS_POS_PX;
        let vel_eps = EPS_VEL_PX;

        let settled = self.width.is_settled(pos_eps, vel_eps)
            && self.height.is_settled(pos_eps, vel_eps)
            && self.offset_x.is_settled(pos_eps, vel_eps)
            && self.offset_y.is_settled(pos_eps, vel_eps)
            && self.radius.is_settled(pos_eps, vel_eps)
            && self.hover.is_settled(EPS_UNIT_VAL, EPS_UNIT_VEL)
            && self.press.is_settled(EPS_UNIT_VAL, EPS_UNIT_VEL)
            && self.content_alpha.is_settled(EPS_UNIT_VAL, EPS_UNIT_VEL)
            && self.mode_blend.is_settled(EPS_UNIT_VAL, EPS_UNIT_VEL)
            && self.expand_progress.is_settled(EPS_UNIT_VAL, EPS_UNIT_VEL)
            && self.notch_blend.is_settled(EPS_UNIT_VAL, EPS_UNIT_VEL)
            && self.slosh_x.is_settled(pos_eps, vel_eps)
            && self.slosh_y.is_settled(pos_eps, vel_eps)
            && self.ripple_energy.is_settled(EPS_UNIT_VAL, EPS_UNIT_VEL)
            && self.drag_x.is_settled(pos_eps, vel_eps)
            && self.drag_y.is_settled(pos_eps, vel_eps)
            && self.mode_slide_x.is_settled(pos_eps, vel_eps)
            && !self.dragging;

        if settled {
            self.snap_to_target();
        } else {
            self.animating = true;
        }
        self.animating
    }

    /// Produces an immutable snapshot for layout and rendering.
    pub fn snapshot(&self) -> MorphSnapshot {
        let vx = self.width.velocity;
        let vy = self.height.velocity;
        let speed = vx.hypot(vy);
        let vel_mag = (speed / 950.0).clamp(0.0, 1.0);
        let reduce = self.effective_reduce_motion();
        let dyn_cfg = self.effective_dynamics();

        // Area-preserving velocity squash & stretch:
        // Expanding horizontally produces positive strain (wider X, slightly shorter Y).
        // Expanding vertically produces negative strain (taller Y, slightly narrower X).
        // Using `exp(+s)` and `exp(-s)` guarantees `fx * fy == 1.0` exactly!
        let (scale_x, scale_y, skew_x) = if reduce {
            (1.0, 1.0, 0.0)
        } else {
            let axis_bias = ((vx.abs() - vy.abs()) / 950.0).clamp(-1.0, 1.0);
            let stretch_coeff = self.cfg.stretch_amount.clamp(0.0, 0.6) * dyn_cfg.stretch_gain;
            let squash_coeff = self.cfg.squash_amount.clamp(0.0, 0.45) * dyn_cfg.stretch_gain;
            let avg_gain = 0.5 * (stretch_coeff + squash_coeff);
            let ripple = self.ripple_energy.value.clamp(-0.8, 0.8) * 0.04 * dyn_cfg.ripple_gain;
            let raw_strain = axis_bias * vel_mag * avg_gain + ripple;
            let strain = raw_strain.clamp(-dyn_cfg.max_strain, dyn_cfg.max_strain);

            let area_sx = strain.exp();
            let area_sy = (-strain).exp();

            // Subtle uniform hover pop & press compression layered after liquid strain.
            let uniform = 1.0 + self.hover.value * 0.014 - self.press.value * 0.032;
            let sx = (area_sx * uniform).clamp(0.80, 1.22);
            let sy = (area_sy * uniform).clamp(0.80, 1.22);

            // Subtle liquid shear from horizontal movement & slosh.
            let skew = ((self.offset_x.velocity * 0.00018) + (self.slosh_x.value * 0.0022))
                .clamp(-0.06, 0.06);
            (sx, sy, skew)
        };

        let hover_lift = if reduce {
            0.0
        } else {
            self.hover.value.clamp(0.0, 1.0) * self.cfg.hover_lift.clamp(0.0, 8.0) * self.scale
        };

        let glow = (self.hover.value * 0.55
            + self.ripple_energy.value.abs().clamp(0.0, 1.0) * 0.45
            + self.expand_progress.value * 0.12)
            .clamp(0.0, 1.0);

        let cursor = self.cursor_norm.unwrap_or(PointF::ZERO);

        MorphSnapshot {
            width: self.width.value.max(16.0),
            height: self.height.value.max(6.0),
            offset_x: self.offset_x.value + self.slosh_x.value + self.drag_x.value,
            offset_y: self.offset_y.value + self.slosh_y.value + self.drag_y.value,
            radius: self.radius.value.clamp(0.0, self.height.value.max(6.0) * 0.5),
            scale_x,
            scale_y,
            skew_x,
            content_alpha: self.content_alpha.value.clamp(0.0, 1.0),
            blur_alpha: self.mode_blend.value.clamp(0.0, 1.0),
            glow_intensity: glow,
            press_depth: self.press.value.clamp(0.0, 1.0),
            hover_amount: self.hover.value.clamp(0.0, 1.0),
            mode_blend: self.mode_blend.value.clamp(0.0, 1.0),
            active_mode: self.active_mode,
            prev_mode: self.prev_mode,
            cursor_glow_x: cursor.x.clamp(-1.0, 1.0),
            cursor_glow_y: cursor.y.clamp(-1.0, 1.0),
            shimmer_phase: self.shimmer_phase,
            velocity_magnitude: vel_mag,
            expand_progress: self.expand_progress.value.clamp(0.0, 1.0),
            notch_blend: self.notch_blend.value.clamp(0.0, 1.0),
            hover_lift,
            slosh_offset: self.slosh_x.value,
            orb_phase: self.orb_phase,
            drag_offset_x: self.drag_x.value,
            drag_offset_y: self.drag_y.value,
            mode_slide_x: self.mode_slide_x.value,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MediaInfo, PlaybackStatus, SizeF};

    fn make_target(mode: IslandMode, w: f32, h: f32, r: f32) -> IslandTarget {
        IslandTarget {
            mode,
            size: SizeF::new(w, h),
            radius: r,
            offset_x: 0.0,
            offset_y: 8.0,
        }
    }

    #[test]
    fn spring_converges_for_all_damping_regimes() {
        for zeta in [0.45_f32, 0.72, 0.999, 1.0, 1.001, 1.35, 2.0] {
            let mut s = Spring1D::new(0.0);
            s.target = 250.0;
            for _ in 0..480 {
                s.step(1.0 / 60.0, 340.0, zeta, 1.0);
            }
            assert!(
                s.is_settled(EPS_POS_PX, EPS_VEL_PX),
                "zeta={zeta} failed to settle: val={}, vel={}",
                s.value,
                s.velocity
            );
        }
    }

    #[test]
    fn spring_handles_huge_dt_wake_from_sleep() {
        for zeta in [0.5_f32, 1.0, 1.4] {
            let mut s = Spring1D::new(196.0);
            s.target = 440.0;
            s.step(5.0, 340.0, zeta, 1.0);
            assert!(s.value.is_finite() && s.velocity.is_finite());
            assert!(
                (s.value - 440.0).abs() < 0.01,
                "zeta={zeta} did not settle after 5s dt: {}",
                s.value
            );
        }
        // NaN / negative / zero dt must never corrupt state.
        let mut s = Spring1D::new(100.0);
        s.target = 200.0;
        s.step(f32::NAN, 300.0, 0.9, 1.0);
        s.step(-1.0, 300.0, 0.9, 1.0);
        s.step(0.0, 300.0, 0.9, 1.0);
        assert_eq!(s.value, 100.0);
        assert_eq!(s.velocity, 0.0);
    }

    #[test]
    fn engine_converges_to_exact_rest_and_stops_animating() {
        let cfg = Config::default();
        let state = IslandState::default();
        let mut eng = PhysicsEngine::new(&cfg);
        assert!(!eng.is_animating());

        eng.set_target(&make_target(IslandMode::ExpandedMedia, 440.0, 148.0, 28.0));
        assert!(eng.is_animating());

        let mut frames = 0;
        while eng.tick(1.0 / 60.0, &state) {
            frames += 1;
            assert!(frames < 600, "physics failed to converge within 10s");
        }
        assert!(!eng.is_animating());
        let snap = eng.snapshot();
        assert!((snap.width - 440.0).abs() < 1e-4);
        assert!((snap.height - 148.0).abs() < 1e-4);
        assert!((snap.radius - 28.0).abs() < 1e-4);
        assert!((snap.scale_x - 1.0).abs() < 1e-4);
        assert!((snap.scale_y - 1.0).abs() < 1e-4);
        assert!((snap.expand_progress - 1.0).abs() < 1e-4);
        assert_eq!(snap.velocity_magnitude, 0.0);
    }

    #[test]
    fn area_preserving_stretch_direction() {
        let mut cfg = Config::default();
        PhysicsPreset::Bouncy.apply_to(&mut cfg.physics);
        let state = IslandState::default();
        let mut eng = PhysicsEngine::new(&cfg);

        // Strong horizontal expansion -> scale_x > 1, scale_y < 1, area ~ 1.0.
        eng.set_target(&make_target(IslandMode::ExpandedMedia, 480.0, 42.0, 21.0));
        for _ in 0..4 {
            eng.tick(1.0 / 60.0, &state);
        }
        let s_h = eng.snapshot();
        assert!(s_h.scale_x > s_h.scale_y, "horizontal expand should stretch X");
        let area_h = s_h.scale_x * s_h.scale_y;
        assert!(
            (area_h - 1.0).abs() < 0.05,
            "visual area drifted too far: {area_h}"
        );

        // Reset and test strong vertical expansion -> scale_y > scale_x, area ~ 1.0.
        let mut eng_v = PhysicsEngine::new(&cfg);
        eng_v.set_target(&make_target(IslandMode::Clipboard, 200.0, 260.0, 26.0));
        for _ in 0..4 {
            eng_v.tick(1.0 / 60.0, &state);
        }
        let s_v = eng_v.snapshot();
        assert!(s_v.scale_y > s_v.scale_x, "vertical expand should stretch Y");
        let area_v = s_v.scale_x * s_v.scale_y;
        assert!(
            (area_v - 1.0).abs() < 0.05,
            "visual area drifted too far: {area_v}"
        );
    }

    #[test]
    fn presets_overshoot_characteristics() {
        let state = IslandState::default();

        // Bouncy preset overshoots target width.
        let mut bouncy = Config::default();
        PhysicsPreset::Bouncy.apply_to(&mut bouncy.physics);
        let mut eng_b = PhysicsEngine::new(&bouncy);
        eng_b.set_target(&make_target(IslandMode::ExpandedMedia, 440.0, 148.0, 28.0));
        let mut max_w_bouncy = 0.0_f32;
        for _ in 0..180 {
            eng_b.tick(1.0 / 60.0, &state);
            max_w_bouncy = max_w_bouncy.max(eng_b.snapshot().width);
        }
        assert!(max_w_bouncy > 445.0, "bouncy should overshoot: {max_w_bouncy}");
        let expected_max = 196.0 + (440.0 - 196.0) * (1.0 + step_overshoot_ratio(0.56));
        assert!(
            max_w_bouncy <= expected_max + 20.0,
            "overshoot exceeded theoretical bound: {max_w_bouncy} > {expected_max}"
        );

        // Viscous preset (overdamped) never overshoots.
        let mut viscous = Config::default();
        PhysicsPreset::Viscous.apply_to(&mut viscous.physics);
        let mut eng_v = PhysicsEngine::new(&viscous);
        eng_v.set_target(&make_target(IslandMode::ExpandedMedia, 440.0, 148.0, 28.0));
        let mut max_w_viscous = 0.0_f32;
        for _ in 0..240 {
            eng_v.tick(1.0 / 60.0, &state);
            max_w_viscous = max_w_viscous.max(eng_v.snapshot().width);
        }
        assert!(
            max_w_viscous <= 440.05,
            "viscous overdamped spring must not overshoot: {max_w_viscous}"
        );
    }

    #[test]
    fn ambient_phase_advances_only_when_active() {
        let cfg = Config::default();
        let mut eng = PhysicsEngine::new(&cfg);
        let idle = IslandState::default();
        assert!(!eng.should_tick_ambient(&idle));
        let p0 = eng.ambient_phase();
        eng.tick(0.05, &idle);
        assert_eq!(eng.ambient_phase(), p0);

        let playing = IslandState {
            media: MediaInfo {
                title: "Track".to_string(),
                status: PlaybackStatus::Playing,
                ..MediaInfo::default()
            },
            ..IslandState::default()
        };
        assert!(eng.should_tick_ambient(&playing));
        eng.tick(0.05, &playing);
        assert!(eng.ambient_phase() > p0);

        // Hidden or fullscreen-occluded must suppress ambient ticking.
        let hidden = IslandState {
            mode: IslandMode::Hidden,
            ..playing.clone()
        };
        assert!(!eng.should_tick_ambient(&hidden));
        let occluded = IslandState {
            fullscreen_occluded: true,
            ..playing
        };
        assert!(!eng.should_tick_ambient(&occluded));
    }

    #[test]
    fn drag_rubber_band_and_magnetic_snap() {
        let cfg = Config::default();
        let state = IslandState::default();
        let mut eng = PhysicsEngine::new(&cfg);

        eng.set_drag(20.0, 120.0);
        for _ in 0..30 {
            eng.tick(1.0 / 60.0, &state);
        }
        let s = eng.snapshot();
        assert!(s.drag_offset_y > 0.0 && s.drag_offset_y < 48.0);
        assert_eq!(eng.release_drag(32.0), DragSnapOutcome::Expand);
        while eng.tick(1.0 / 60.0, &state) {}
        assert!(!eng.is_animating());
        assert!(eng.snapshot().drag_offset_y.abs() < 1e-4);

        // Test collapse threshold when expanded.
        eng.set_target(&make_target(IslandMode::ExpandedMedia, 440.0, 148.0, 28.0));
        eng.snap_to_target();
        eng.set_drag(0.0, -50.0);
        assert_eq!(eng.release_drag(32.0), DragSnapOutcome::Collapse);
        eng.set_drag(0.0, -10.0);
        assert_eq!(eng.release_drag(32.0), DragSnapOutcome::Hold);
    }

    #[test]
    fn huge_dt_engine_ticks_remain_stable_and_converge() {
        let cfg = Config::default();
        let state = IslandState::default();
        let mut eng = PhysicsEngine::new(&cfg);
        eng.set_target(&make_target(IslandMode::Telemetry, 440.0, 148.0, 26.0));
        eng.pulse(1.5);
        for _ in 0..120 {
            eng.tick(5.0, &state);
            let s = eng.snapshot();
            assert!(s.width.is_finite() && s.height.is_finite() && s.radius.is_finite());
            assert!(s.scale_x.is_finite() && s.scale_y.is_finite());
        }
        assert!(!eng.is_animating());
    }

    #[test]
    fn reduce_motion_snaps_immediately() {
        let mut cfg = Config::default();
        cfg.physics.reduce_motion = true;
        let state = IslandState::default();
        let mut eng = PhysicsEngine::new(&cfg);
        eng.set_target(&make_target(IslandMode::QuickControls, 440.0, 136.0, 26.0));
        assert!(!eng.is_animating());
        eng.pulse(2.0);
        assert!(!eng.is_animating());
        assert!(!eng.tick(1.0 / 60.0, &state));
        let s = eng.snapshot();
        assert_eq!(s.width, 440.0);
        assert_eq!(s.height, 136.0);
        assert_eq!(s.scale_x, 1.0);
        assert_eq!(s.scale_y, 1.0);
        assert_eq!(s.hover_lift, 0.0);
    }

    #[test]
    fn animation_styles_exhibit_distinct_dynamics() {
        let state = IslandState::default();

        // Silk never overshoots.
        let mut silk_cfg = Config::default();
        silk_cfg.physics.animation_style = AnimationStyle::Silk;
        let mut silk = PhysicsEngine::new(&silk_cfg);
        silk.set_target(&make_target(IslandMode::ExpandedMedia, 440.0, 148.0, 28.0));
        let mut silk_max_w = 0.0_f32;
        while silk.tick(1.0 / 60.0, &state) {
            silk_max_w = silk_max_w.max(silk.snapshot().width);
        }
        assert!(silk_max_w <= 440.05, "Silk must not overshoot: {silk_max_w}");

        // Jelly overshoots strongly and wobbles more than Liquid.
        let mut jelly_cfg = Config::default();
        jelly_cfg.physics.animation_style = AnimationStyle::Jelly;
        let mut jelly = PhysicsEngine::new(&jelly_cfg);
        jelly.set_target(&make_target(IslandMode::ExpandedMedia, 440.0, 148.0, 28.0));
        let mut jelly_max_w = 0.0_f32;
        while jelly.tick(1.0 / 60.0, &state) {
            jelly_max_w = jelly_max_w.max(jelly.snapshot().width);
        }
        assert!(jelly_max_w > 460.0, "Jelly should overshoot strongly: {jelly_max_w}");
        assert!(!jelly.is_animating());

        // Reduced snaps instantly.
        let mut red_cfg = Config::default();
        red_cfg.physics.animation_style = AnimationStyle::Reduced;
        let mut red = PhysicsEngine::new(&red_cfg);
        red.set_target(&make_target(IslandMode::ExpandedMedia, 440.0, 148.0, 28.0));
        assert!(!red.is_animating());
        assert_eq!(red.snapshot().mode_slide_x, 0.0);

        // Snappy settles faster than Silk.
        let mut snap_cfg = Config::default();
        snap_cfg.physics.animation_style = AnimationStyle::Snappy;
        let mut snappy = PhysicsEngine::new(&snap_cfg);
        snappy.set_target(&make_target(IslandMode::ExpandedMedia, 440.0, 148.0, 28.0));
        let mut snap_frames = 0;
        while snappy.tick(1.0 / 60.0, &state) {
            snap_frames += 1;
        }
        let mut silk2 = PhysicsEngine::new(&silk_cfg);
        silk2.set_target(&make_target(IslandMode::ExpandedMedia, 440.0, 148.0, 28.0));
        let mut silk_frames = 0;
        while silk2.tick(1.0 / 60.0, &state) {
            silk_frames += 1;
        }
        assert!(
            snap_frames < silk_frames,
            "Snappy ({snap_frames}) should settle faster than Silk ({silk_frames})"
        );
    }

    #[test]
    fn ambient_breathing_gates_ambient_ticking() {
        let mut cfg = Config::default();
        let state = IslandState::default();
        let mut eng = PhysicsEngine::new(&cfg);
        assert!(!eng.should_tick_ambient(&state));

        cfg.material.ambient_breathing = true;
        eng.update_config(&cfg);
        assert!(eng.should_tick_ambient(&state));
        let p0 = eng.ambient_phase();
        eng.tick(0.05, &state);
        assert!(eng.ambient_phase() > p0);

        // Reduced animation style overrides ambient breathing.
        cfg.physics.animation_style = AnimationStyle::Reduced;
        eng.update_config(&cfg);
        assert!(!eng.should_tick_ambient(&state));
    }

    #[test]
    fn mode_slide_x_tracks_tab_direction_and_converges_to_zero() {
        let cfg = Config::default();
        let state = IslandState::default();
        let mut eng = PhysicsEngine::new(&cfg);
        eng.set_target(&make_target(IslandMode::ExpandedMedia, 440.0, 148.0, 28.0));
        eng.snap_to_target();

        eng.set_target(&make_target(IslandMode::Shelf, 440.0, 196.0, 26.0));
        assert!(eng.snapshot().mode_slide_x > 0.0);
        while eng.tick(1.0 / 60.0, &state) {}
        assert_eq!(eng.snapshot().mode_slide_x, 0.0);

        eng.set_target(&make_target(IslandMode::QuickControls, 440.0, 138.0, 26.0));
        assert!(eng.snapshot().mode_slide_x < 0.0);
        while eng.tick(1.0 / 60.0, &state) {}
        assert_eq!(eng.snapshot().mode_slide_x, 0.0);
    }
}
