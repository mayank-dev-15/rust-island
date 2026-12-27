//! Cached album-art thumbnail downscaler, squircle mask, and muted dominant-color extractor.
//!
//! Zero per-frame allocations: resampled premultiplied BGRA thumbnails are cached by
//! `(artwork_version, target_size_px)` and blitted directly into `PixelBuffer`.

use crate::model::{ArtworkData, ColorRgba, RectF};
use crate::render::PixelBuffer;
use crate::render::material::blend_over_premul;
use crate::render::sdf::{sd_coverage, sd_squircle_rect};

/// Cached resampled album thumbnail + extracted tasteful ambient tint.
pub struct ArtworkCache {
    version: u64,
    size_px: u32,
    src_w: u32,
    src_h: u32,
    /// Premultiplied `0xAARRGGBB` scaled to `size_px x size_px`.
    pixels: Vec<u32>,
    pub ambient_color: Option<ColorRgba>,
}

impl Default for ArtworkCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ArtworkCache {
    pub fn new() -> Self {
        Self {
            version: u64::MAX,
            size_px: 0,
            src_w: 0,
            src_h: 0,
            pixels: Vec::new(),
            ambient_color: None,
        }
    }

    pub fn clear(&mut self) {
        self.version = u64::MAX;
        self.size_px = 0;
        self.ambient_color = None;
        self.pixels.clear();
    }

    /// Ensures the cached thumbnail matches `(version, art, target_px)` and returns its
    /// extracted ambient color if available.
    pub fn update(
        &mut self,
        version: u64,
        art: Option<&ArtworkData>,
        target_px: u32,
    ) -> Option<ColorRgba> {
        let Some(data) = art else {
            if self.ambient_color.is_some() || !self.pixels.is_empty() {
                self.clear();
            }
            return None;
        };
        let target_px = target_px.clamp(8, 256);
        let expected_len = (data.width as usize)
            .saturating_mul(data.height as usize)
            .saturating_mul(4);
        if data.width == 0 || data.height == 0 || data.bgra_premul.len() < expected_len {
            return None;
        }
        if self.version == version
            && self.size_px == target_px
            && self.src_w == data.width
            && self.src_h == data.height
            && !self.pixels.is_empty()
        {
            return self.ambient_color;
        }

        self.version = version;
        self.size_px = target_px;
        self.src_w = data.width;
        self.src_h = data.height;
        self.ambient_color = Some(extract_ambient_color(data));

        let n = (target_px as usize) * (target_px as usize);
        self.pixels.resize(n, 0);

        // Center-crop square + bilinear area sampling (crisp without jaggedness on downscale).
        let sw = data.width as f32;
        let sh = data.height as f32;
        let side = sw.min(sh);
        let ox = (sw - side) * 0.5;
        let oy = (sh - side) * 0.5;
        let scale = side / target_px as f32;
        let samples = if scale >= 2.5 { 2 } else { 1 };
        let inv_samples = 1.0 / (samples * samples) as f32;

        for dy in 0..target_px {
            for dx in 0..target_px {
                let mut ar = 0.0f32;
                let mut ag = 0.0f32;
                let mut ab = 0.0f32;
                let mut aa = 0.0f32;
                for sy_i in 0..samples {
                    let sy = oy + (dy as f32 + (sy_i as f32 + 0.5) / samples as f32) * scale - 0.5;
                    for sx_i in 0..samples {
                        let sx = ox + (dx as f32 + (sx_i as f32 + 0.5) / samples as f32) * scale - 0.5;
                        let (r, g, b, a) = sample_bilinear(data, sx, sy);
                        ar += r;
                        ag += g;
                        ab += b;
                        aa += a;
                    }
                }
                ar *= inv_samples;
                ag *= inv_samples;
                ab *= inv_samples;
                aa *= inv_samples;
                let au = (aa * 255.0 + 0.5).clamp(0.0, 255.0) as u32;
                let ru = (ar * 255.0 + 0.5).clamp(0.0, au as f32) as u32;
                let gu = (ag * 255.0 + 0.5).clamp(0.0, au as f32) as u32;
                let bu = (ab * 255.0 + 0.5).clamp(0.0, au as f32) as u32;
                self.pixels[(dy as usize) * (target_px as usize) + (dx as usize)] =
                    (au << 24) | (ru << 16) | (gu << 8) | bu;
            }
        }
        self.ambient_color
    }

    /// Blits the cached thumbnail into `rect` with squircle masking and a subtle glass inner rim.
    pub fn draw(&self, buf: &mut PixelBuffer, rect: RectF, radius: f32, alpha: f32) -> bool {
        if self.pixels.is_empty() || self.size_px == 0 || alpha <= 0.004 {
            return false;
        }
        let s = self.size_px as f32;
        let hx = rect.width * 0.5;
        let hy = rect.height * 0.5;
        let cx = rect.x + hx;
        let cy = rect.y + hy;
        let r = radius.clamp(0.0, hx.min(hy));
        let x0 = (rect.x - 1.0).floor().max(0.0) as i32;
        let y0 = (rect.y - 1.0).floor().max(0.0) as i32;
        let x1 = (rect.right() + 1.0).ceil().min(buf.width as f32) as i32;
        let y1 = (rect.bottom() + 1.0).ceil().min(buf.height as f32) as i32;
        let bw = buf.width as usize;
        let sz = self.size_px as i32;
        let inv = 1.0 / 255.0;

        let eff_corner = (r * 1.18).min(hx.min(hy)) + 1.5;
        let inner_x0 = cx - (hx - eff_corner).max(0.0);
        let inner_x1 = cx + (hx - eff_corner).max(0.0);
        let inner_y0 = cy - (hy - eff_corner).max(0.0);
        let inner_y1 = cy + (hy - eff_corner).max(0.0);
        let inv_w = 1.0 / rect.width.max(1.0);
        let inv_h = 1.0 / rect.height.max(1.0);

        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let ty = (((py - rect.y) * inv_h) * s - 0.5).clamp(0.0, (sz - 1) as f32);
            let iy = ty.round() as i32;
            let src_row = (iy as usize) * (self.size_px as usize);
            let row = y as usize * bw;
            let in_mid_y = py >= inner_y0 && py <= inner_y1;
            let top_bias = (1.0 - ((py - rect.y) * inv_h)).clamp(0.15, 1.0);
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let (cov, inner_d) = if in_mid_y && px >= inner_x0 && px <= inner_x1 {
                    (1.0, 2.0)
                } else {
                    let d = sd_squircle_rect(px - cx, py - cy, hx, hy, r, 3.2);
                    let c = sd_coverage(d);
                    if c <= 0.002 {
                        continue;
                    }
                    (c, (-d).max(0.0))
                };
                let tx = (((px - rect.x) * inv_w) * s - 0.5).clamp(0.0, (sz - 1) as f32);
                let ix = tx.round() as i32;
                let sp = self.pixels[src_row + (ix as usize)];
                let sa = ((sp >> 24) & 0xFF) as f32 * inv;
                let mut sr = ((sp >> 16) & 0xFF) as f32 * inv;
                let mut sg = ((sp >> 8) & 0xFF) as f32 * inv;
                let mut sb = (sp & 0xFF) as f32 * inv;

                // Subtle 1px specular inner bevel rim gives album cover crisp recessed-glass feel.
                if inner_d < 1.3 {
                    let rim = (1.0 - inner_d / 1.3) * 0.22 * top_bias * sa;
                    sr = (sr + rim).min(sa);
                    sg = (sg + rim).min(sa);
                    sb = (sb + rim).min(sa);
                }

                let m = cov * alpha;
                buf.pixels[row + x as usize] = blend_over_premul(
                    buf.pixels[row + x as usize],
                    sr * m,
                    sg * m,
                    sb * m,
                    sa * m,
                );
            }
        }
        true
    }
}

#[inline]
fn sample_bilinear(data: &ArtworkData, sx: f32, sy: f32) -> (f32, f32, f32, f32) {
    let w = data.width as i32;
    let h = data.height as i32;
    let x0 = sx.floor() as i32;
    let y0 = sy.floor() as i32;
    let fx = sx - x0 as f32;
    let fy = sy - y0 as f32;

    let read = |ix: i32, iy: i32| -> (f32, f32, f32, f32) {
        let cx = ix.clamp(0, w - 1) as usize;
        let cy = iy.clamp(0, h - 1) as usize;
        let o = (cy * data.width as usize + cx) * 4;
        let inv = 1.0 / 255.0;
        let b = data.bgra_premul[o] as f32 * inv;
        let g = data.bgra_premul[o + 1] as f32 * inv;
        let r = data.bgra_premul[o + 2] as f32 * inv;
        let a = data.bgra_premul[o + 3] as f32 * inv;
        (r, g, b, a)
    };

    let p00 = read(x0, y0);
    let p10 = read(x0 + 1, y0);
    let p01 = read(x0, y0 + 1);
    let p11 = read(x0 + 1, y0 + 1);
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let r = lerp(lerp(p00.0, p10.0, fx), lerp(p01.0, p11.0, fx), fy);
    let g = lerp(lerp(p00.1, p10.1, fx), lerp(p01.1, p11.1, fx), fy);
    let b = lerp(lerp(p00.2, p10.2, fx), lerp(p01.2, p11.2, fx), fy);
    let a = lerp(lerp(p00.3, p10.3, fx), lerp(p01.3, p11.3, fx), fy);
    (r, g, b, a)
}

/// Extracts a tasteful, gently saturated ambient accent color from artwork pixels.
/// Prefers colorful mid-tone pixels over pure black/white backgrounds to avoid muddy bleed.
fn extract_ambient_color(data: &ArtworkData) -> ColorRgba {
    let step_x = (data.width / 16).max(1) as usize;
    let step_y = (data.height / 16).max(1) as usize;
    let inv = 1.0 / 255.0;

    let mut wr = 0.0f32;
    let mut wg = 0.0f32;
    let mut wb = 0.0f32;
    let mut wsum = 0.0f32;
    let mut fr = 0.0f32;
    let mut fg = 0.0f32;
    let mut fb = 0.0f32;
    let mut fsum = 0.0f32;

    let mut y = 0usize;
    while y < data.height as usize {
        let mut x = 0usize;
        while x < data.width as usize {
            let o = (y * data.width as usize + x) * 4;
            let a = data.bgra_premul[o + 3] as f32 * inv;
            if a > 0.25 {
                let r = (data.bgra_premul[o + 2] as f32 * inv / a).clamp(0.0, 1.0);
                let g = (data.bgra_premul[o + 1] as f32 * inv / a).clamp(0.0, 1.0);
                let b = (data.bgra_premul[o] as f32 * inv / a).clamp(0.0, 1.0);
                let maxc = r.max(g).max(b);
                let minc = r.min(g).min(b);
                let sat = if maxc > 0.01 { (maxc - minc) / maxc } else { 0.0 };
                let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                let mid = 1.0 - (lum - 0.5).abs() * 1.8;
                let w = (sat * 1.6 + 0.08) * mid.clamp(0.05, 1.0) * a;
                wr += r * w;
                wg += g * w;
                wb += b * w;
                wsum += w;
                fr += r * a;
                fg += g * a;
                fb += b * a;
                fsum += a;
            }
            x += step_x;
        }
        y += step_y;
    }

    let (r, g, b) = if wsum > 0.01 {
        (wr / wsum, wg / wsum, wb / wsum)
    } else if fsum > 0.01 {
        (fr / fsum, fg / fsum, fb / fsum)
    } else {
        (0.62, 0.36, 0.24)
    };

    // Keep saturation refined (zero neon blowout).
    let avg = (r + g + b) / 3.0;
    let soften = 0.82;
    ColorRgba::new(
        (avg + (r - avg) * soften).clamp(0.08, 0.92),
        (avg + (g - avg) * soften).clamp(0.08, 0.92),
        (avg + (b - avg) * soften).clamp(0.08, 0.92),
        1.0,
    )
}
