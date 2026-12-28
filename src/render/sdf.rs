//! Analytic SDF geometry & anti-aliasing primitives for liquid & rust-glass rendering.
//!
//! All math is pure Rust, NaN-safe, and allocation-free. Coordinates are in physical
//! pixels with pixel centers at `(x + 0.5, y + 0.5)`.

use crate::config::CornerStyle;
use crate::model::RectF;

/// Smooth Hermite interpolation clamped to `[0.0, 1.0]`.
#[inline]
pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if denom.abs() <= 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Converts signed distance (negative inside) to linear 1px anti-aliased coverage `[0, 1]`.
#[inline]
pub fn sd_coverage(dist: f32) -> f32 {
    (0.5 - dist).clamp(0.0, 1.0)
}

/// Converts signed distance to coverage with configurable AA feather width in pixels.
#[inline]
pub fn sd_coverage_aa(dist: f32, aa_px: f32) -> f32 {
    let w = aa_px.max(0.5);
    (0.5 - dist / w).clamp(0.0, 1.0)
}

/// Exact rounded rectangle SDF centered at `(0, 0)` with half-extents `(hx, hy)` and radius `r`.
#[inline]
pub fn sd_round_rect(px: f32, py: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let r = r.clamp(0.0, hx.min(hy).max(0.0));
    let qx = px.abs() - (hx - r).max(0.0);
    let qy = py.abs() - (hy - r).max(0.0);
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

/// Continuous-curvature superellipse / squircle-blended rounded rectangle SDF.
///
/// Gives corners that organic Apple-like liquid transition instead of harsh tangent seams
/// between straight edges and circular arcs, while staying very fast per pixel.
/// `n = 2.0` is an exact circle corner; `n = 3.2..4.0` yields classic squircle smoothness.
#[inline]
pub fn sd_squircle_rect(px: f32, py: f32, hx: f32, hy: f32, r: f32, n: f32) -> f32 {
    let max_r = hx.min(hy).max(0.0);
    let r = r.clamp(0.0, max_r);
    if r <= 0.01 {
        let qx = px.abs() - hx;
        let qy = py.abs() - hy;
        return qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0);
    }
    // Slight effective radius extension keeps visual corner bulk matching Apple's squircle.
    let eff_r = (r * 1.12).min(max_r * 1.08);
    let qx = px.abs() - (hx - eff_r).max(0.0);
    let qy = py.abs() - (hy - eff_r).max(0.0);
    let inside = qx.max(qy).min(0.0);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    if ox <= 0.0 || oy <= 0.0 {
        return ox.max(oy) + inside - eff_r;
    }
    // Fast Lp norm approximation blended smoothly with L2 so the distance metric remains
    // close to Euclidean (accurate 1px AA and Fresnel rim thickness!).
    let l2 = ox.hypot(oy);
    // Avoid powf on extreme ratios; normalize by max component for stability.
    let m = ox.max(oy);
    let u = ox / m;
    let v = oy / m;
    let lp_fast = if (n - 4.0).abs() < 0.05 {
        let u2 = u * u;
        let v2 = v * v;
        m * (u2 * u2 + v2 * v2).sqrt().sqrt()
    } else if (n - 3.0).abs() < 0.05 {
        m * (u * u * u + v * v * v).cbrt()
    } else {
        m * (u.powf(n) + v.powf(n)).powf(1.0 / n)
    };
    // Blend 65% squircle + 35% Euclidean to preserve crisp distance-field gradient magnitude.
    let corner = l2 * 0.35 + lp_fast * 0.65;
    corner + inside - eff_r
}

/// Evaluates the pill silhouette SDF with optional concave top fillet shoulders for notch mode.
///
/// In `NotchAttached` mode:
/// - The top edge sits flush with `rect.y` (extending upward conceptually to `-∞` so there's
///   no rounded top border).
/// - Two smooth concave circular fillet shoulders (`fillet_r`) flare outward left and right
///   at `y = rect.y..rect.y + fillet_r` so the notch melts seamlessly into the top screen bezel.
/// - Bottom corners use continuous-curvature squircle rounding.
#[derive(Clone, Copy, Debug)]
pub struct PillSdf {
    pub rect: RectF,
    pub cx: f32,
    pub cy: f32,
    pub hx: f32,
    pub hy: f32,
    pub radius: f32,
    pub notch: bool,
    pub fillet_r: f32,
    pub squircle_n: f32,
    pub use_squircle: bool,
}

/// Computes the effective corner radius (physical px) for a given `CornerStyle`.
#[inline]
pub fn effective_corner_radius(base_r: f32, rect: RectF, style: CornerStyle, dpi_scale: f32) -> f32 {
    let max_r = (rect.width.min(rect.height) * 0.5).max(0.0);
    match style {
        CornerStyle::Squircle | CornerStyle::Rounded => base_r.clamp(0.0, max_r),
        CornerStyle::Sharp => base_r.min(6.0 * dpi_scale.max(0.5)).clamp(0.0, max_r),
        CornerStyle::Capsule => max_r,
    }
}

impl PillSdf {
    #[allow(dead_code)]
    pub fn new(rect: RectF, radius: f32, notch: bool, dpi_scale: f32) -> Self {
        Self::new_styled(rect, radius, notch, dpi_scale, CornerStyle::Squircle)
    }

    pub fn new_styled(
        rect: RectF,
        radius: f32,
        notch: bool,
        dpi_scale: f32,
        corner_style: CornerStyle,
    ) -> Self {
        let hx = (rect.width * 0.5).max(0.5);
        let hy = (rect.height * 0.5).max(0.5);
        let cx = rect.x + hx;
        let cy = rect.y + hy;
        let r = effective_corner_radius(radius, rect, corner_style, dpi_scale);
        let fillet_r = if notch {
            (10.0 * dpi_scale).clamp(4.0, (rect.height * 0.42).max(4.0))
        } else {
            0.0
        };
        // Smooth squircle curvature that tapers cleanly toward pure capsule on very small pills.
        let aspect = (rect.height / rect.width.max(1.0)).clamp(0.0, 1.0);
        let squircle_n = if aspect > 0.34 { 3.0 } else { 2.55 };
        let use_squircle = matches!(corner_style, CornerStyle::Squircle);
        Self {
            rect,
            cx,
            cy,
            hx,
            hy,
            radius: r,
            notch,
            fillet_r,
            squircle_n,
            use_squircle,
        }
    }

    /// Tight bounding box in pixels covering the silhouette plus `pad` (for shadow/rim/fillets).
    pub fn bounds_px(&self, pad: f32, buf_w: u32, buf_h: u32) -> (i32, i32, i32, i32) {
        let extra_x = if self.notch { self.fillet_r } else { 0.0 };
        let x0 = (self.rect.x - extra_x - pad).floor().max(0.0) as i32;
        let y0 = if self.notch {
            0
        } else {
            (self.rect.y - pad).floor().max(0.0) as i32
        };
        let x1 = (self.rect.right() + extra_x + pad)
            .ceil()
            .min(buf_w as f32) as i32;
        let y1 = (self.rect.bottom() + pad).ceil().min(buf_h as f32) as i32;
        (x0, y0, x1.max(x0), y1.max(y0))
    }

    /// Signed distance in pixels (negative inside, positive outside).
    #[inline]
    pub fn eval(&self, x: f32, y: f32) -> f32 {
        if !self.notch {
            return if self.use_squircle {
                sd_squircle_rect(x - self.cx, y - self.cy, self.hx, self.hy, self.radius, self.squircle_n)
            } else {
                sd_round_rect(x - self.cx, y - self.cy, self.hx, self.hy, self.radius)
            };
        }

        // Notch body: extend top edge far above y=0 so top corners stay flat & open into screen bezel.
        let top_ext = 64.0;
        let body_cy = (self.rect.y - top_ext + self.rect.bottom()) * 0.5;
        let body_hy = self.hy + top_ext * 0.5;
        let body_d = if self.use_squircle {
            sd_squircle_rect(
                x - self.cx,
                y - body_cy,
                self.hx,
                body_hy,
                self.radius,
                self.squircle_n,
            )
        } else {
            sd_round_rect(x - self.cx, y - body_cy, self.hx, body_hy, self.radius)
        };

        let fr = self.fillet_r;
        if fr <= 0.5 {
            return body_d;
        }

        // Symmetric concave top fillet shoulders attached to y = rect.y:
        // Each shoulder is the square [0, fr] x [0, fr] with a circle of radius `fr` centered at
        // (body_edge + fr, rect.y + fr) subtracted out.
        let lx = (x - self.cx).abs() - self.hx;
        let ly = y - self.rect.y;
        if lx >= -1.0 && lx <= fr + 2.0 && ly >= -1.0 && ly <= fr + 2.0 {
            let sq_d = lx.max(ly - fr).max(-lx - 1.0);
            let circ_d = fr - (lx - fr).hypot(ly - fr);
            let fillet_d = sq_d.max(circ_d);
            // Smooth join inside the body avoids any seam discontinuity.
            return body_d.min(fillet_d);
        }
        body_d
    }

    /// Approximates outward surface normal via tiny central differences (for specular/Fresnel).
    #[inline]
    pub fn normal(&self, x: f32, y: f32) -> (f32, f32) {
        let eps = 0.75;
        let gx = self.eval(x + eps, y) - self.eval(x - eps, y);
        let gy = self.eval(x, y + eps) - self.eval(x, y - eps);
        let len = gx.hypot(gy);
        if len <= 1e-5 {
            (0.0, -1.0)
        } else {
            (gx / len, gy / len)
        }
    }
}

/// Circle SDF centered at `(cx, cy)`.
#[inline]
pub fn sd_circle(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    (px - cx).hypot(py - cy) - r
}

/// Line segment SDF from `(ax, ay)` to `(bx, by)`.
#[inline]
pub fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom <= 1e-6 {
        0.0
    } else {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    };
    (pax - bax * h).hypot(pay - bay * h)
}

/// Capsule / thick rounded segment SDF.
#[inline]
pub fn sd_capsule(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, radius: f32) -> f32 {
    sd_segment(px, py, ax, ay, bx, by) - radius
}

/// Exact equilateral/arbitrary triangle SDF (positive outside, negative inside).
#[inline]
pub fn sd_triangle(
    px: f32,
    py: f32,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    cx: f32,
    cy: f32,
) -> f32 {
    let e0x = bx - ax;
    let e0y = by - ay;
    let e1x = cx - bx;
    let e1y = cy - by;
    let e2x = ax - cx;
    let e2y = ay - cy;

    let v0x = px - ax;
    let v0y = py - ay;
    let v1x = px - bx;
    let v1y = py - by;
    let v2x = px - cx;
    let v2y = py - cy;

    let t0 = ((v0x * e0x + v0y * e0y) / (e0x * e0x + e0y * e0y).max(1e-6)).clamp(0.0, 1.0);
    let t1 = ((v1x * e1x + v1y * e1y) / (e1x * e1x + e1y * e1y).max(1e-6)).clamp(0.0, 1.0);
    let t2 = ((v2x * e2x + v2y * e2y) / (e2x * e2x + e2y * e2y).max(1e-6)).clamp(0.0, 1.0);

    let pq0x = v0x - e0x * t0;
    let pq0y = v0y - e0y * t0;
    let pq1x = v1x - e1x * t1;
    let pq1y = v1y - e1y * t1;
    let pq2x = v2x - e2x * t2;
    let pq2y = v2y - e2y * t2;

    let s = (e0x * e2y - e0y * e2x).signum();
    let d0 = pq0x * pq0x + pq0y * pq0y;
    let d1 = pq1x * pq1x + pq1y * pq1y;
    let d2 = pq2x * pq2x + pq2y * pq2y;
    let min_d2 = d0.min(d1).min(d2);

    let c0 = s * (v0x * e0y - v0y * e0x);
    let c1 = s * (v1x * e1y - v1y * e1x);
    let c2 = s * (v2x * e2y - v2y * e2x);
    let min_c = c0.min(c1).min(c2);

    -min_d2.sqrt() * min_c.signum()
}

/// Circular arc stroke SDF starting at `start_angle` spanning `sweep` radians (clockwise from +X).
///
/// Uses rounded end-caps for liquid, refined ring progress bars.
#[inline]
pub fn sd_arc(
    px: f32,
    py: f32,
    cx: f32,
    cy: f32,
    radius: f32,
    half_thick: f32,
    start_angle: f32,
    sweep: f32,
) -> f32 {
    if sweep <= 0.001 {
        return f32::INFINITY;
    }
    if sweep >= std::f32::consts::TAU - 0.001 {
        return ((px - cx).hypot(py - cy) - radius).abs() - half_thick;
    }
    let dx = px - cx;
    let dy = py - cy;
    let mut ang = dy.atan2(dx) - start_angle;
    while ang < 0.0 {
        ang += std::f32::consts::TAU;
    }
    while ang >= std::f32::consts::TAU {
        ang -= std::f32::consts::TAU;
    }
    if ang <= sweep {
        (dx.hypot(dy) - radius).abs() - half_thick
    } else {
        let sx = cx + radius * start_angle.cos();
        let sy = cy + radius * start_angle.sin();
        let ea = start_angle + sweep;
        let ex = cx + radius * ea.cos();
        let ey = cy + radius * ea.sin();
        (px - sx).hypot(py - sy).min((px - ex).hypot(py - ey)) - half_thick
    }
}
