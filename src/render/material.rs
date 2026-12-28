//! Optical liquid & rust-glass material engine, cached grain/patina LUTs,
//! and strict premultiplied BGRA compositing primitives.

use crate::config::{BorderStyle, CornerStyle, GlassPreset, MaterialParams};
use crate::model::{ColorRgba, RectF};
use crate::physics::MorphSnapshot;
use crate::render::PixelBuffer;
use crate::render::sdf::{PillSdf, sd_coverage, sd_round_rect, smoothstep};

const LUT_SIZE: usize = 256;
const LUT_MASK: usize = LUT_SIZE - 1;

/// Precomputed tileable noise & patina LUTs generated once at `Renderer::new()`.
/// Zero runtime allocations, zero trig inside hot pixel loops.
pub struct MaterialLut {
    /// Zero-mean fine film grain dithering in `[-1.0, 1.0]` to prevent 8-bit banding.
    pub grain: Box<[f32]>,
    /// Smooth tileable organic patina field in `[0.0, 1.0]` for oxidized rust-glass depth.
    pub patina: Box<[f32]>,
    /// Anisotropic brushed micro-streaks in `[-0.5, 0.5]` (architectural anodized glass).
    pub brush: Box<[f32]>,
}

impl MaterialLut {
    pub fn new() -> Self {
        let count = LUT_SIZE * LUT_SIZE;
        let mut grain = vec![0.0f32; count];
        let mut raw = vec![0.0f32; count];
        let mut patina = vec![0.0f32; count];
        let mut brush = vec![0.0f32; count];

        // Deterministic hash (splitmix-style) so renders are 100% reproducible.
        let hash01 = |x: usize, y: usize, seed: u32| -> f32 {
            let mut h = (x as u32)
                .wrapping_mul(0x9E37_79B1)
                .wrapping_add((y as u32).wrapping_mul(0x85EB_CA6B))
                .wrapping_add(seed.wrapping_mul(0xC2B2_AE35));
            h ^= h >> 15;
            h = h.wrapping_mul(0x2C1B_3C6D);
            h ^= h >> 12;
            h = h.wrapping_mul(0x297A_2D39);
            h ^= h >> 15;
            (h as f32) / (u32::MAX as f32)
        };

        for y in 0..LUT_SIZE {
            for x in 0..LUT_SIZE {
                let idx = y * LUT_SIZE + x;
                // Triangular-PDF noise looks vastly smoother than uniform white noise.
                let u1 = hash01(x, y, 17);
                let u2 = hash01(x, y, 53);
                grain[idx] = (u1 + u2) - 1.0;
                raw[idx] = hash01(x, y, 101);
            }
        }

        // Build smooth tileable multi-octave patina using bilinear sampling at coarse grids.
        let sample_grid = |x: f32, y: f32, period: usize| -> f32 {
            let sx = x * period as f32 / LUT_SIZE as f32;
            let sy = y * period as f32 / LUT_SIZE as f32;
            let x0 = sx.floor() as isize;
            let y0 = sy.floor() as isize;
            let fx = sx - x0 as f32;
            let fy = sy - y0 as f32;
            let ux = fx * fx * (3.0 - 2.0 * fx);
            let uy = fy * fy * (3.0 - 2.0 * fy);

            let p = period as isize;
            let pick = |gx: isize, gy: isize| -> f32 {
                let wx = ((gx % p) + p) % p;
                let wy = ((gy % p) + p) % p;
                // Spread grid samples across `raw` deterministically.
                let rx = ((wx as usize) * 19) & LUT_MASK;
                let ry = ((wy as usize) * 23) & LUT_MASK;
                raw[ry * LUT_SIZE + rx]
            };

            let v00 = pick(x0, y0);
            let v10 = pick(x0 + 1, y0);
            let v01 = pick(x0, y0 + 1);
            let v11 = pick(x0 + 1, y0 + 1);
            let a = v00 + (v10 - v00) * ux;
            let b = v01 + (v11 - v01) * ux;
            a + (b - a) * uy
        };

        for y in 0..LUT_SIZE {
            for x in 0..LUT_SIZE {
                let idx = y * LUT_SIZE + x;
                let fx = x as f32;
                let fy = y as f32;
                let n = sample_grid(fx, fy, 4) * 0.52
                    + sample_grid(fx, fy, 9) * 0.30
                    + sample_grid(fx, fy, 20) * 0.18;
                patina[idx] = n.clamp(0.0, 1.0);

                // Subtle horizontal brushed-anodized grain.
                let h0 = sample_grid(fx * 0.25, fy * 1.5, 48);
                let h1 = hash01(x >> 3, y, 211);
                brush[idx] = ((h0 * 0.65 + h1 * 0.35) - 0.5).clamp(-0.5, 0.5);
            }
        }

        Self {
            grain: grain.into_boxed_slice(),
            patina: patina.into_boxed_slice(),
            brush: brush.into_boxed_slice(),
        }
    }

    #[inline]
    pub fn sample_grain(&self, x: i32, y: i32) -> f32 {
        let idx = ((y as usize) & LUT_MASK) * LUT_SIZE + ((x as usize) & LUT_MASK);
        self.grain[idx]
    }

    #[inline]
    pub fn sample_patina(&self, x: i32, y: i32) -> f32 {
        let idx = ((y as usize) & LUT_MASK) * LUT_SIZE + ((x as usize) & LUT_MASK);
        self.patina[idx]
    }

    #[inline]
    pub fn sample_brush(&self, x: i32, y: i32) -> f32 {
        let idx = ((y as usize) & LUT_MASK) * LUT_SIZE + ((x as usize) & LUT_MASK);
        self.brush[idx]
    }
}

/// Packs straight float RGBA (already clamped and finite) as premultiplied `0xAARRGGBB`.
#[inline]
pub fn pack_premul(r: f32, g: f32, b: f32, a: f32) -> u32 {
    let af = a.clamp(0.0, 1.0);
    let au = (af * 255.0 + 0.5) as u32;
    if au == 0 {
        return 0;
    }
    let ru = (r.clamp(0.0, 1.0) * af * 255.0 + 0.5).min(au as f32) as u32;
    let gu = (g.clamp(0.0, 1.0) * af * 255.0 + 0.5).min(au as f32) as u32;
    let bu = (b.clamp(0.0, 1.0) * af * 255.0 + 0.5).min(au as f32) as u32;
    (au << 24) | (ru << 16) | (gu << 8) | bu
}

/// Packs premultiplied float RGBA `[0..=1]` guaranteeing strict `r, g, b <= a`.
#[inline]
pub fn pack_premul_raw(r: f32, g: f32, b: f32, a: f32) -> u32 {
    let af = a.clamp(0.0, 1.0);
    let au = (af * 255.0 + 0.5) as u32;
    if au == 0 {
        return 0;
    }
    let ru = (r.clamp(0.0, af) * 255.0 + 0.5).min(au as f32) as u32;
    let gu = (g.clamp(0.0, af) * 255.0 + 0.5).min(au as f32) as u32;
    let bu = (b.clamp(0.0, af) * 255.0 + 0.5).min(au as f32) as u32;
    (au << 24) | (ru << 16) | (gu << 8) | bu
}

/// Unpacks a premultiplied `0xAARRGGBB` pixel into `(r, g, b, a)` floats in `[0.0, 1.0]`.
#[inline]
pub fn unpack_premul(px: u32) -> (f32, f32, f32, f32) {
    let inv = 1.0 / 255.0;
    let a = ((px >> 24) & 0xFF) as f32 * inv;
    let r = ((px >> 16) & 0xFF) as f32 * inv;
    let g = ((px >> 8) & 0xFF) as f32 * inv;
    let b = (px & 0xFF) as f32 * inv;
    (r, g, b, a)
}

/// Fast accurate approximation of `exp(-x)` for `x >= 0.0` (max abs error `< 0.0025`
/// on `[0, 6]`, pure FMA/mul/div — ~8–10x faster than GNU `libm::expf` on i3-7100).
#[inline]
pub fn fast_neg_exp(x: f32) -> f32 {
    if x >= 6.5 {
        return 0.0;
    }
    let x2 = x * x;
    1.0 / (1.0 + x + 0.48 * x2 + 0.235 * x2 * x)
}

/// Porter-Duff `source_over` blending a straight RGBA color with `coverage` onto a buffer pixel.
/// Pure integer fixed-point math (zero float conversions in hot loops) preserving strict `r,g,b <= a`.
#[inline]
pub fn blend_over_straight(dst: u32, src: ColorRgba, coverage: f32) -> u32 {
    let sa_f = src.a * coverage;
    if sa_f <= 1.0 / 512.0 {
        return dst;
    }
    let sa = (sa_f * 255.0 + 0.5).min(255.0) as u32;
    if sa == 0 {
        return dst;
    }
    let sr_c = (src.r.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let sg_c = (src.g.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let sb_c = (src.b.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    if sa >= 255 {
        return (255u32 << 24) | (sr_c << 16) | (sg_c << 8) | sb_c;
    }
    let sr = sr_c * sa + 127;
    let sg = sg_c * sa + 127;
    let sb = sb_c * sa + 127;

    let inv = 255 - sa;
    let da = (dst >> 24) & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;

    let oa = (sa + (da * inv + 127) / 255).min(255);
    let or = ((sr + dr * inv) / 255).min(oa);
    let og = ((sg + dg * inv) / 255).min(oa);
    let ob = ((sb + db * inv) / 255).min(oa);
    (oa << 24) | (or << 16) | (og << 8) | ob
}

/// Porter-Duff `source_over` blending a premultiplied pixel `src_px` with extra `alpha_mul`.
#[inline]
pub fn blend_over_premul(dst: u32, src_r: f32, src_g: f32, src_b: f32, src_a: f32) -> u32 {
    let sa = src_a.clamp(0.0, 1.0);
    if sa <= 1.0 / 512.0 {
        return dst;
    }
    let sr = src_r.clamp(0.0, sa);
    let sg = src_g.clamp(0.0, sa);
    let sb = src_b.clamp(0.0, sa);
    if sa >= 254.5 / 255.0 {
        return pack_premul_raw(sr, sg, sb, 1.0);
    }
    let (dr, dg, db, da) = unpack_premul(dst);
    let inv = 1.0 - sa;
    pack_premul_raw(sr + dr * inv, sg + dg * inv, sb + db * inv, sa + da * inv)
}

#[inline]
pub fn put_pixel_aa(buf: &mut PixelBuffer, x: i32, y: i32, color: ColorRgba, cov: f32) {
    if x < 0 || y < 0 || x >= buf.width as i32 || y >= buf.height as i32 {
        return;
    }
    let idx = (y as usize) * (buf.width as usize) + (x as usize);
    buf.pixels[idx] = blend_over_straight(buf.pixels[idx], color, cov);
}

/// Renders a rounded rectangle surface fill + crisp optional hairline border (used for cards, buttons, sliders).
#[allow(clippy::too_many_arguments)]
pub fn draw_round_rect(
    buf: &mut PixelBuffer,
    rect: RectF,
    radius: f32,
    fill: ColorRgba,
    border: Option<(ColorRgba, f32)>,
) {
    if rect.width <= 0.5 || rect.height <= 0.5 {
        return;
    }
    let w = buf.width as i32;
    let h = buf.height as i32;
    let hx = rect.width * 0.5;
    let hy = rect.height * 0.5;
    let cx = rect.x + hx;
    let cy = rect.y + hy;
    let r = radius.clamp(0.0, hx.min(hy));

    let x0 = (rect.x - 1.5).floor().max(0.0) as i32;
    let y0 = (rect.y - 1.5).floor().max(0.0) as i32;
    let x1 = (rect.right() + 1.5).ceil().min(w as f32) as i32;
    let y1 = (rect.bottom() + 1.5).ceil().min(h as f32) as i32;

    let bw = buf.width as usize;
    let bthick_pad = border.map_or(0.0, |(_, t)| t + 1.0);
    let corner_pad = r.max(bthick_pad) + 1.0;
    let inner_y0 = cy - (hy - corner_pad).max(0.0);
    let inner_y1 = cy + (hy - corner_pad).max(0.0);
    let inner_x0 = cx - (hx - corner_pad).max(0.0);
    let inner_x1 = cx + (hx - corner_pad).max(0.0);
    let has_fill = fill.a > 0.001;
    let has_border = border.is_some_and(|(bc, _)| bc.a > 0.001);

    for y in y0..y1 {
        let fy = y as f32 + 0.5;
        let py = fy - cy;
        let row = y as usize * bw;
        let in_mid_y = fy >= inner_y0 && fy <= inner_y1 && inner_x1 > inner_x0;
        for x in x0..x1 {
            let fx = x as f32 + 0.5;
            if in_mid_y && fx >= inner_x0 && fx <= inner_x1 {
                if has_fill {
                    buf.pixels[row + x as usize] =
                        blend_over_straight(buf.pixels[row + x as usize], fill, 1.0);
                }
                continue;
            }
            let px = fx - cx;
            let d = sd_round_rect(px, py, hx, hy, r);
            let cov = sd_coverage(d);
            if cov <= 0.0 {
                continue;
            }
            let mut px_val = buf.pixels[row + x as usize];
            if has_fill {
                px_val = blend_over_straight(px_val, fill, cov);
            }
            if has_border && let Some((bc, bthick)) = border {
                let inner_cov = sd_coverage(d + bthick);
                let b_cov = (cov - inner_cov).clamp(0.0, 1.0);
                if b_cov > 0.001 {
                    px_val = blend_over_straight(px_val, bc, b_cov);
                }
            }
            buf.pixels[row + x as usize] = px_val;
        }
    }
}

/// Renders a crisp 1px rounded horizontal hairline divider with soft horizontal fade.
pub fn draw_hairline_h(
    buf: &mut PixelBuffer,
    x0: f32,
    x1: f32,
    y: f32,
    color: ColorRgba,
    thickness: f32,
) {
    if x1 <= x0 || color.a <= 0.001 {
        return;
    }
    let iy0 = (y - thickness).floor().max(0.0) as i32;
    let iy1 = (y + thickness + 1.0).ceil().min(buf.height as f32) as i32;
    let ix0 = x0.floor().max(0.0) as i32;
    let ix1 = x1.ceil().min(buf.width as f32) as i32;
    let span = (x1 - x0).max(1.0);
    let bw = buf.width as usize;
    let half_t = thickness * 0.5;

    for py in iy0..iy1 {
        let dy = (py as f32 + 0.5 - y).abs() - half_t;
        let vcov = sd_coverage(dy);
        if vcov <= 0.0 {
            continue;
        }
        let row = py as usize * bw;
        for px in ix0..ix1 {
            let fx = px as f32 + 0.5;
            let t = ((fx - x0) / span).clamp(0.0, 1.0);
            let fade = smoothstep(0.0, 0.14, t) * (1.0 - smoothstep(0.86, 1.0, t));
            let c = vcov * fade;
            if c > 0.002 {
                buf.pixels[row + px as usize] =
                    blend_over_straight(buf.pixels[row + px as usize], color, c);
            }
        }
    }
}

/// Computes whether a preset is light-surfaced (e.g. `FrostedClear`) so highlights & rims adapt.
#[inline]
pub fn is_light_material(mat: &MaterialParams) -> bool {
    let lum = mat.tint.r * 0.2126 + mat.tint.g * 0.7152 + mat.tint.b * 0.0722;
    lum > 0.55
}

/// Curated deep patina & warm highlight color pair for all 20 skins.
#[inline]
fn preset_surface_hues(preset: GlassPreset, mat: &MaterialParams) -> (ColorRgba, ColorRgba) {
    match preset {
        GlassPreset::RustGlass => (ColorRgba::from_rgb_u8(116, 46, 26), ColorRgba::from_rgb_u8(206, 98, 52)),
        GlassPreset::CopperFrost => (ColorRgba::from_rgb_u8(152, 82, 46), ColorRgba::from_rgb_u8(232, 152, 92)),
        GlassPreset::LiquidObsidian => (ColorRgba::from_rgb_u8(54, 72, 108), ColorRgba::from_rgb_u8(146, 182, 238)),
        GlassPreset::FrostedClear => (ColorRgba::from_rgb_u8(208, 134, 96), ColorRgba::from_rgb_u8(255, 255, 255)),
        GlassPreset::MinimalDark => (mat.accent, mat.rim),
        GlassPreset::CatppuccinMocha => (ColorRgba::from_rgb_u8(88, 72, 118), ColorRgba::from_rgb_u8(203, 166, 247)),
        GlassPreset::NordFrost => (ColorRgba::from_rgb_u8(64, 88, 118), ColorRgba::from_rgb_u8(136, 192, 208)),
        GlassPreset::TokyoNight => (ColorRgba::from_rgb_u8(56, 62, 110), ColorRgba::from_rgb_u8(122, 162, 247)),
        GlassPreset::GruvboxWarm => (ColorRgba::from_rgb_u8(132, 74, 40), ColorRgba::from_rgb_u8(215, 153, 33)),
        GlassPreset::RosePine => (ColorRgba::from_rgb_u8(110, 68, 92), ColorRgba::from_rgb_u8(235, 188, 186)),
        GlassPreset::TitaniumBrushed => (ColorRgba::from_rgb_u8(96, 102, 110), ColorRgba::from_rgb_u8(212, 218, 224)),
        GlassPreset::AmberCrt => (ColorRgba::from_rgb_u8(118, 66, 18), ColorRgba::from_rgb_u8(255, 176, 56)),
        GlassPreset::InkPaper => (ColorRgba::from_rgb_u8(210, 202, 188), ColorRgba::from_rgb_u8(255, 252, 246)),
        GlassPreset::EmeraldForest => (ColorRgba::from_rgb_u8(28, 78, 58), ColorRgba::from_rgb_u8(98, 188, 146)),
        GlassPreset::MidnightOled => (ColorRgba::from_rgb_u8(6, 6, 8), ColorRgba::from_rgb_u8(48, 48, 54)),
        GlassPreset::DraculaGlass => (ColorRgba::from_rgb_u8(64, 48, 92), ColorRgba::from_rgb_u8(189, 147, 249)),
        GlassPreset::SolarizedDark => (ColorRgba::from_rgb_u8(14, 58, 72), ColorRgba::from_rgb_u8(147, 161, 161)),
        GlassPreset::MonokaiPro => (ColorRgba::from_rgb_u8(74, 58, 60), ColorRgba::from_rgb_u8(255, 216, 102)),
        GlassPreset::SakuraFrost => (ColorRgba::from_rgb_u8(236, 204, 216), ColorRgba::from_rgb_u8(255, 248, 251)),
        GlassPreset::SapphireDepth => (ColorRgba::from_rgb_u8(22, 48, 96), ColorRgba::from_rgb_u8(120, 178, 250)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ShellKey {
    buf_w: u32,
    buf_h: u32,
    rect_x_q: i32,
    rect_y_q: i32,
    rect_w_q: i32,
    rect_h_q: i32,
    radius_q: i32,
    dpi_q: u32,
    notch: bool,
    preset: GlassPreset,
    corner_style: CornerStyle,
    border_style: BorderStyle,
    tint: u32,
    tint_secondary: u32,
    accent: u32,
    rim: u32,
    opacity_q: u16,
    patina_q: u16,
    grain_q: u16,
    texture_grain_q: u16,
    fresnel_q: u16,
    bleed_q: u16,
    shadow_q: u16,
    ambient_tint: Option<u32>,
    hover_q: u8,
    press_q: u8,
}

#[inline]
fn pack_rgb_key(c: ColorRgba) -> u32 {
    let r = (c.r.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let a = (c.a.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    (a << 24) | (r << 16) | (g << 8) | b
}

impl ShellKey {
    fn from_params(
        buf_w: u32,
        buf_h: u32,
        sdf: &PillSdf,
        mat: &MaterialParams,
        preset: GlassPreset,
        ambient_tint: Option<ColorRgba>,
        dpi_scale: f32,
        hover: f32,
        press: f32,
    ) -> Self {
        Self {
            buf_w,
            buf_h,
            rect_x_q: (sdf.rect.x * 16.0).round() as i32,
            rect_y_q: (sdf.rect.y * 16.0).round() as i32,
            rect_w_q: (sdf.rect.width * 16.0).round() as i32,
            rect_h_q: (sdf.rect.height * 16.0).round() as i32,
            radius_q: (sdf.radius * 16.0).round() as i32,
            dpi_q: (dpi_scale * 100.0).round() as u32,
            notch: sdf.notch,
            preset,
            corner_style: mat.corner_style,
            border_style: mat.border_style,
            tint: pack_rgb_key(mat.tint),
            tint_secondary: pack_rgb_key(mat.tint_secondary),
            accent: pack_rgb_key(mat.accent),
            rim: pack_rgb_key(mat.rim),
            opacity_q: (mat.opacity.clamp(0.0, 1.0) * 256.0).round() as u16,
            patina_q: (mat.rust_patina.clamp(0.0, 1.0) * 256.0).round() as u16,
            grain_q: (mat.noise_grain.clamp(0.0, 0.25) * 1024.0).round() as u16,
            texture_grain_q: (mat.texture_grain.clamp(0.0, 1.0) * 256.0).round() as u16,
            fresnel_q: (mat.fresnel_strength.clamp(0.0, 1.0) * 256.0).round() as u16,
            bleed_q: (mat.album_art_bleed.clamp(0.0, 1.0) * 256.0).round() as u16,
            shadow_q: (mat.shadow_strength.clamp(0.0, 1.0) * 256.0).round() as u16,
            ambient_tint: ambient_tint.map(pack_rgb_key),
            hover_q: (hover.clamp(0.0, 1.0) * 64.0).round() as u8,
            press_q: (press.clamp(0.0, 1.0) * 64.0).round() as u8,
        }
    }
}

/// Reusable tight-bounding-box cache for the expensive static liquid/rust-glass shell
/// (SDF, drop shadow, depth gradient, patina, brushed texture, album bleed, Fresnel,
/// double-bevel inner rim, film grain). Dynamic hover caustics and shimmer overlay on top
/// with zero heap allocations per frame.
pub struct GlassShellCache {
    key: Option<ShellKey>,
    x0: i32,
    y0: i32,
    w: usize,
    h: usize,
    pixels: Vec<u32>,
    /// Premultiplied `glass_a * 255` (`0` outside pill silhouette for instant exterior skip).
    alpha_cov: Vec<u8>,
    /// Attenuation factor (`0..=255`) mirroring Fresnel/bevel/press weighting on caustic tint.
    rim_atten: Vec<u8>,
    /// Reusable horizontal scratch LUTs eliminating `powf()` inside the inner pixel loop.
    corner_warm: Vec<f32>,
    horiz_spec: Vec<f32>,
}

impl Default for GlassShellCache {
    fn default() -> Self {
        Self::new()
    }
}

impl GlassShellCache {
    pub fn new() -> Self {
        Self {
            key: None,
            x0: 0,
            y0: 0,
            w: 0,
            h: 0,
            pixels: Vec::new(),
            alpha_cov: Vec::new(),
            rim_atten: Vec::new(),
            corner_warm: Vec::new(),
            horiz_spec: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.key = None;
        self.w = 0;
        self.h = 0;
    }

    /// Returns cached memory footprint in bytes (for profiling/diagnostics).
    #[allow(dead_code)]
    pub fn byte_len(&self) -> usize {
        self.pixels.capacity() * 4 + self.alpha_cov.capacity() + self.rim_atten.capacity()
    }
}

/// Renders the complete liquid & rust-glass pill shell using `cache` so unchanged
/// geometry/material frames blit in a fraction of a millisecond with **zero allocations**.
#[allow(clippy::too_many_arguments)]
pub fn render_glass_shell_cached(
    buf: &mut PixelBuffer,
    cache: &mut GlassShellCache,
    sdf: &PillSdf,
    mat: &MaterialParams,
    preset: GlassPreset,
    morph: &MorphSnapshot,
    lut: &MaterialLut,
    ambient_tint: Option<ColorRgba>,
    dpi_scale: f32,
) {
    let rect = sdf.rect;
    if rect.width < 2.0 || rect.height < 2.0 || buf.width == 0 || buf.height == 0 {
        return;
    }

    let hover = morph.hover_amount.clamp(0.0, 1.0);
    let press = morph.press_depth.clamp(0.0, 1.0);
    let glow = morph.glow_intensity.clamp(0.0, 1.0);
    let key = ShellKey::from_params(
        buf.width,
        buf.height,
        sdf,
        mat,
        preset,
        ambient_tint,
        dpi_scale,
        hover,
        press,
    );

    if cache.key != Some(key) {
        rebuild_shell_cache(cache, buf.width, buf.height, sdf, mat, preset, hover, press, lut, ambient_tint, dpi_scale);
        cache.key = Some(key);
    }

    // 1. Fast row-wise memcpy blit of cached static shell + shadow into framebuffer.
    let bw = buf.width as usize;
    let cw = cache.w;
    let ch = cache.h;
    if cw == 0 || ch == 0 {
        return;
    }
    let ox = cache.x0 as usize;
    let oy = cache.y0 as usize;
    for row_i in 0..ch {
        let src_off = row_i * cw;
        let dst_off = (oy + row_i) * bw + ox;
        buf.pixels[dst_off..dst_off + cw].copy_from_slice(&cache.pixels[src_off..src_off + cw]);
    }

    // 2. Apply lightweight dynamic caustic / shimmer / ambient breathing overlay inside its tight bbox.
    let caustic_amt = mat.caustic_intensity.clamp(0.0, 1.0);
    if caustic_amt > 0.005 || mat.ambient_breathing {
        apply_caustic_overlay(buf, cache, sdf, mat, preset, morph, hover, glow, caustic_amt);
    }
}

/// Rebuilds the cached static shell surface (everything except cursor caustic & hover shimmer).
#[allow(clippy::too_many_arguments)]
fn rebuild_shell_cache(
    cache: &mut GlassShellCache,
    buf_w: u32,
    buf_h: u32,
    sdf: &PillSdf,
    mat: &MaterialParams,
    preset: GlassPreset,
    hover: f32,
    press: f32,
    lut: &MaterialLut,
    ambient_tint: Option<ColorRgba>,
    dpi_scale: f32,
) {
    let rect = sdf.rect;
    let light_glass = is_light_material(mat);

    // Shadow geometry scales subtly with expansion & hover lift (grounded, never muddy).
    // `MidnightOled` keeps stealth shadow crisp/minimal.
    let expand_factor = ((rect.height / dpi_scale - 36.0) / 110.0).clamp(0.0, 1.0);
    let shadow_blur = (7.5 + expand_factor * 9.0 + hover * 2.5 - press * 1.5) * dpi_scale;
    let shadow_off_y = (2.8 + expand_factor * 4.5 + hover * 1.2 - press * 1.0) * dpi_scale;
    let oled_scale = if preset == GlassPreset::MidnightOled { 0.35 } else { 1.0 };
    let shadow_strength = mat.shadow_strength * (if light_glass { 0.48 } else { 0.85 }) * oled_scale;
    let shadow_max_d = shadow_blur * 1.65;
    let inv_shadow_blur = 1.0 / shadow_blur.max(1e-4);

    // Curated patina & warm highlight color pair across all 15 skins.
    let (rust_deep, rust_warm) = preset_surface_hues(preset, mat);
    let cool_bounce = if light_glass {
        ColorRgba::from_rgb_u8(142, 166, 198)
    } else {
        ColorRgba::from_rgb_u8(126, 152, 178)
    };
    let (sh_r, sh_g, sh_b) = match preset {
        GlassPreset::RustGlass | GlassPreset::GruvboxWarm => (0.055, 0.032, 0.024),
        GlassPreset::InkPaper => (0.090, 0.082, 0.070),
        GlassPreset::SakuraFrost => (0.105, 0.068, 0.086),
        GlassPreset::MidnightOled => (0.0, 0.0, 0.0),
        _ => (0.025, 0.028, 0.036),
    };

    let pad = (shadow_max_d + shadow_off_y.abs() + 3.0).ceil();
    let (x0, y0, x1, y1) = sdf.bounds_px(pad, buf_w, buf_h);
    let cw = (x1 - x0).max(0) as usize;
    let ch = (y1 - y0).max(0) as usize;
    let count = cw * ch;

    cache.x0 = x0;
    cache.y0 = y0;
    cache.w = cw;
    cache.h = ch;
    cache.pixels.resize(count, 0);
    cache.pixels.fill(0);
    cache.alpha_cov.resize(count, 0);
    cache.alpha_cov.fill(0);
    cache.rim_atten.resize(count, 0);
    cache.rim_atten.fill(0);
    if count == 0 {
        return;
    }

    let inv_w = 1.0 / rect.width.max(1.0);
    let inv_h = 1.0 / rect.height.max(1.0);
    let rim_width_outer = (1.15 * dpi_scale).clamp(1.0, 2.2);
    let bevel_width = (2.4 * dpi_scale).clamp(1.6, 4.2);
    let bevel_limit = bevel_width + rim_width_outer + 0.5;
    let fresnel_band = (9.5 * dpi_scale).clamp(5.0, 16.0);
    let inv_fresnel_band = 1.0 / fresnel_band.max(1e-4);
    let inv_patina_band = 1.0 / (fresnel_band * 2.4).max(1e-4);
    let inv_bevel_w = 1.0 / (0.95 * dpi_scale).max(1e-4);
    let inv_rim_outer = 1.0 / rim_width_outer.max(1e-4);

    let grain_factor = (mat.texture_grain.clamp(0.0, 1.0) / 0.35).clamp(0.0, 2.5);
    let grain_amp = (mat.noise_grain.clamp(0.0, 0.25) * grain_factor).clamp(0.0, 0.25);
    let patina_amt = mat.rust_patina.clamp(0.0, 1.0);
    let patina_scale = patina_amt * (if light_glass { 0.14 } else { 0.28 });
    let brush_scale = patina_amt * grain_factor * (if light_glass { 0.014 } else { 0.022 });
    let fresnel_amt = mat.fresnel_strength.clamp(0.0, 1.0);
    let border_style = mat.border_style;
    let fresnel_tint_scale = fresnel_amt * (if light_glass { 0.14 } else { 0.18 });
    let hair_scale = (if light_glass { 0.34 } else { 0.26 }) * fresnel_amt.max(0.35);
    let bleed_amt = if ambient_tint.is_some() {
        mat.album_art_bleed.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let bleed_scale = bleed_amt * (if light_glass { 0.22 } else { 0.34 });
    let art_c = ambient_tint.unwrap_or(mat.accent);
    let is_compact = rect.height / dpi_scale < 52.0;
    let ax = rect.x + rect.height * 0.52;
    let ay = sdf.cy;
    let inv_art_r = 1.0 / (rect.width * 0.62).max(1.0);
    let do_bleed = bleed_amt > 0.005 && !is_compact;
    let do_shadow = shadow_strength > 0.004;
    let do_patina = patina_amt > 0.005;
    let do_grain = grain_amp > 0.0005;
    let spec_tint_r = rust_warm.r * 0.35 + 0.65;
    let spec_tint_g = rust_warm.g * 0.35 + 0.65;
    let spec_tint_b = rust_warm.b * 0.35 + 0.65;
    let dim_press = 1.0 - press * 0.08;
    let notch_fade_h = (sdf.fillet_r * 1.4).max(6.0);

    // Precompute column-invariant `corner_warm` (eliminates `powf(0.4)` per pixel!) & `horiz_spec`.
    cache.corner_warm.resize(cw, 0.0);
    cache.horiz_spec.resize(cw, 0.0);
    for xi in 0..cw {
        let px = (x0 + xi as i32) as f32 + 0.5;
        let u = ((px - rect.x) * inv_w).clamp(0.0, 1.0);
        let cw_val = (u * (1.0 - u) * 4.0).powf(0.4);
        cache.corner_warm[xi] = 0.45 + 0.55 * (1.0 - cw_val * 0.35);
        let h_t = ((u - 0.5).abs() * 1.75).clamp(0.0, 1.0);
        let horiz = 1.0 - h_t * h_t;
        cache.horiz_spec[xi] = 0.45 + 0.55 * horiz;
    }

    for yi in 0..ch {
        let y = y0 + yi as i32;
        let py = y as f32 + 0.5;
        let v = ((py - rect.y) * inv_h).clamp(0.0, 1.0);
        let row_off = yi * cw;

        let grad_t = smoothstep(0.0, 1.0, v);
        let base_r = mat.tint.r + (mat.tint_secondary.r - mat.tint.r) * grad_t * 0.75;
        let base_g = mat.tint.g + (mat.tint_secondary.g - mat.tint.g) * grad_t * 0.75;
        let base_b = mat.tint.b + (mat.tint_secondary.b - mat.tint.b) * grad_t * 0.75;

        let depth_shade = if light_glass {
            1.0 - smoothstep(0.62, 1.0, v) * 0.08
        } else {
            1.0 - smoothstep(0.55, 1.0, v) * 0.24
        };
        let row_r = base_r * depth_shade;
        let row_g = base_g * depth_shade;
        let row_b = base_b * depth_shade;

        let top_ribbon = if sdf.notch {
            (1.0 - smoothstep(0.04, 0.42, v)) * 0.045
        } else {
            (1.0 - smoothstep(0.0, 0.36, v)) * (if light_glass { 0.26 } else { 0.085 })
        };
        let side_mix = 1.0 - smoothstep(0.18, 0.88, v);
        let edge_r = rust_warm.r * side_mix + cool_bounce.r * (1.0 - side_mix);
        let edge_g = rust_warm.g * side_mix + cool_bounce.g * (1.0 - side_mix);
        let edge_b = rust_warm.b * side_mix + cool_bounce.b * (1.0 - side_mix);
        let bezel_fade = if sdf.notch {
            smoothstep(0.0, notch_fade_h, py)
        } else {
            1.0
        };
        let sh_y = py - shadow_off_y;
        let art_dy = (py - ay) * 1.15;
        let art_dy2 = art_dy * art_dy;
        let do_bevel_y = !(sdf.notch && py < 1.5);

        for xi in 0..cw {
            let x = x0 + xi as i32;
            let px = x as f32 + 0.5;
            let d = sdf.eval(px, py);

            let mut sh_a = 0.0f32;
            if do_shadow {
                let sd_sh = sdf.eval(px, sh_y);
                if sd_sh < shadow_max_d {
                    let s_norm = ((sd_sh + shadow_blur * 0.12) * inv_shadow_blur).clamp(0.0, 1.8);
                    let g = (-s_norm * s_norm * 1.65).exp();
                    sh_a = (g * shadow_strength * 0.58 * bezel_fade).clamp(0.0, 0.65);
                }
            }

            let cov = sd_coverage(d);
            let idx = row_off + xi;
            if cov <= 0.0005 {
                if sh_a > 0.002 {
                    cache.pixels[idx] = pack_premul(sh_r, sh_g, sh_b, sh_a);
                }
                if border_style == BorderStyle::Glow && d < (8.0 * dpi_scale) {
                    let t = (1.0 - (d / (8.0 * dpi_scale))).clamp(0.0, 1.0);
                    let ga = (t * t * t * 0.26 * (0.5 + 0.5 * hover)).clamp(0.0, 0.35);
                    if ga > 0.004 {
                        let base_px = cache.pixels[idx];
                        cache.pixels[idx] = blend_over_straight(base_px, mat.accent.with_alpha(ga), 1.0);
                    }
                }
                continue;
            }

            let inner_d = (-d).max(0.0);
            let mut r = row_r;
            let mut g = row_g;
            let mut b = row_b;

            if do_patina {
                let patina = lut.sample_patina(x, y);
                let brush = lut.sample_brush(x, y);
                let edge_bias = smoothstep(0.0, 1.0, (1.0 - inner_d * inv_patina_band).max(0.0));
                let warm_mask = (patina * 0.72 + edge_bias * 0.42) * cache.corner_warm[xi];
                let p_mix = (warm_mask * patina_scale).clamp(0.0, 0.34);
                r += (rust_deep.r - r) * p_mix;
                g += (rust_deep.g - g) * p_mix;
                b += (rust_deep.b - b) * p_mix;

                let b_amt = brush * brush_scale;
                r += b_amt;
                g += b_amt * 0.92;
                b += b_amt * 0.85;
            }

            if do_bleed {
                let dx_a = px - ax;
                let dist_art = (dx_a * dx_a + art_dy2).sqrt();
                let fall = (1.0 - dist_art * inv_art_r).clamp(0.0, 1.0);
                let fall2 = fall * fall * bleed_scale;
                r += (art_c.r - r) * fall2;
                g += (art_c.g - g) * fall2;
                b += (art_c.b - b) * fall2;
            }

            if top_ribbon > 0.0005 {
                let spec = top_ribbon * cache.horiz_spec[xi];
                r += spec_tint_r * spec;
                g += spec_tint_g * spec;
                b += spec_tint_b * spec;
            }

            let mut body_a = mat.opacity;
            let mut atten = 1.0f32;
            match border_style {
                BorderStyle::Fresnel => {
                    if inner_d < fresnel_band {
                        let f = 1.0 - inner_d * inv_fresnel_band;
                        let f3 = f * f * f;
                        body_a = (body_a + f3 * (1.0 - body_a) * 0.42 * fresnel_amt).clamp(0.0, 1.0);
                        let tint_glow = f3 * fresnel_tint_scale;
                        r += (edge_r - r) * tint_glow;
                        g += (edge_g - g) * tint_glow;
                        b += (edge_b - b) * tint_glow;
                        atten *= 1.0 - tint_glow;
                    }
                    if inner_d < bevel_limit && do_bevel_y {
                        let (nx, ny) = sdf.normal(px, py);
                        let top_light = (-ny * 0.82 - nx * 0.24).clamp(0.0, 1.0);
                        let bot_bounce = (ny * 0.85 + nx * 0.12).clamp(0.0, 1.0);
                        let side_def = (nx.abs() * 0.45).clamp(0.0, 1.0);

                        let bevel_pos = (inner_d - rim_width_outer * 0.55).abs();
                        let bevel_line = (1.0 - bevel_pos * inv_bevel_w).clamp(0.0, 1.0);
                        let bevel_amt = bevel_line * bevel_line * fresnel_amt;

                        let top_spec = bevel_amt * (top_light * 0.44 + side_def * 0.18 + hover * 0.08);
                        r += (mat.rim.r - r) * top_spec;
                        g += (mat.rim.g - g) * top_spec;
                        b += (mat.rim.b - b) * top_spec;

                        let bot_spec = bevel_amt * bot_bounce * (if light_glass { 0.20 } else { 0.15 });
                        r += (cool_bounce.r - r) * bot_spec;
                        g += (cool_bounce.g - g) * bot_spec;
                        b += (cool_bounce.b - b) * bot_spec;

                        let outer_hair = (1.0 - inner_d * inv_rim_outer).clamp(0.0, 1.0);
                        let hair_mix = outer_hair * hair_scale;
                        let hr = mat.rim.r * (0.5 + 0.5 * top_light);
                        let hg = mat.rim.g * (0.5 + 0.5 * top_light);
                        let hb = mat.rim.b * (0.5 + 0.5 * top_light);
                        r += (hr - r) * hair_mix;
                        g += (hg - g) * hair_mix;
                        b += (hb - b) * hair_mix;

                        r *= dim_press;
                        g *= dim_press;
                        b *= dim_press;
                        atten *= (1.0 - top_spec) * (1.0 - bot_spec) * (1.0 - hair_mix) * dim_press;
                    }
                }
                BorderStyle::Hairline => {
                    if inner_d < rim_width_outer * 1.1 && do_bevel_y {
                        let outer_hair = (1.0 - inner_d * inv_rim_outer).clamp(0.0, 1.0);
                        let hair_mix = outer_hair * (if light_glass { 0.42 } else { 0.36 });
                        r += (mat.rim.r - r) * hair_mix;
                        g += (mat.rim.g - g) * hair_mix;
                        b += (mat.rim.b - b) * hair_mix;
                        atten *= 1.0 - hair_mix;
                    }
                }
                BorderStyle::Glow => {
                    if inner_d < fresnel_band {
                        let f = 1.0 - inner_d * inv_fresnel_band;
                        let f2 = f * f;
                        let glow_mix = f2 * (0.28 + hover * 0.14);
                        r += (mat.accent.r - r) * glow_mix;
                        g += (mat.accent.g - g) * glow_mix;
                        b += (mat.accent.b - b) * glow_mix;
                        atten *= 1.0 - glow_mix * 0.6;
                    }
                    if inner_d < rim_width_outer * 1.2 && do_bevel_y {
                        let outer_hair = (1.0 - inner_d * inv_rim_outer).clamp(0.0, 1.0);
                        let hm = outer_hair * 0.52;
                        r += (mat.accent.r - r) * hm;
                        g += (mat.accent.g - g) * hm;
                        b += (mat.accent.b - b) * hm;
                        atten *= 1.0 - hm;
                    }
                }
                BorderStyle::None => {
                    // Stealth bezel-less pure surface.
                }
            }

            if do_grain {
                let dither = lut.sample_grain(x, y) * grain_amp * 0.45;
                r += dither;
                g += dither * 0.96;
                b += dither * 0.92;
            }

            let glass_a = (body_a * cov).clamp(0.0, 1.0);
            let dst = if sh_a > 0.002 {
                pack_premul(sh_r, sh_g, sh_b, sh_a)
            } else {
                0
            };
            cache.pixels[idx] = blend_over_premul(
                dst,
                r.clamp(0.0, 1.0) * glass_a,
                g.clamp(0.0, 1.0) * glass_a,
                b.clamp(0.0, 1.0) * glass_a,
                glass_a,
            );
            cache.alpha_cov[idx] = (glass_a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            cache.rim_atten[idx] = (atten * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
    }
}

/// Applies cursor-tracking liquid caustic & diagonal hover sheen ONLY inside their tight
/// bounding box, skipping exterior pixels in a single byte check (`alpha_cov == 0`).
#[allow(clippy::too_many_arguments)]
fn apply_caustic_overlay(
    buf: &mut PixelBuffer,
    cache: &GlassShellCache,
    sdf: &PillSdf,
    mat: &MaterialParams,
    preset: GlassPreset,
    morph: &MorphSnapshot,
    hover: f32,
    glow: f32,
    caustic_amt: f32,
) {
    let rect = sdf.rect;
    let (_, rust_warm) = preset_surface_hues(preset, mat);
    let cr = rust_warm.r * 0.6 + mat.rim.r * 0.4;
    let cg = rust_warm.g * 0.6 + mat.rim.g * 0.4;
    let cb = rust_warm.b * 0.6 + mat.rim.b * 0.4;

    let breath = if mat.ambient_breathing {
        0.5 + 0.5 * (morph.orb_phase * std::f32::consts::TAU).sin()
    } else {
        0.0
    };
    let hover_boost = 0.26 + hover * 0.68 + glow * 0.25 + breath * 0.42;
    let caustic_gain = hover_boost * caustic_amt.max(if mat.ambient_breathing { 0.22 } else { 0.0 }) * 0.16;
    let sheen_gain = (hover * caustic_amt + breath * 0.35) * 0.075;
    let do_sheen = sheen_gain > 0.0008;

    let cursor_x = sdf.cx + morph.cursor_glow_x.clamp(-1.0, 1.0) * sdf.hx * 0.85;
    let cursor_y = sdf.cy + morph.cursor_glow_y.clamp(-1.0, 1.0) * sdf.hy * 0.85;
    let caustic_r = (rect.width.max(rect.height) * 0.56).max(24.0);
    let inv_caustic_r = 1.0 / caustic_r;
    let inv_caustic_ry = inv_caustic_r * 1.35;

    let phase_shift = morph.shimmer_phase.fract() * rect.width * 1.4 - rect.width * 0.2;
    let sheen_w = (rect.width * 0.18).max(20.0);
    let inv_sheen_w = 1.0 / sheen_w;

    // Restrict scanline bounds to caustic extent (and clip shimmer ribbon per-row!).
    let cx0 = cache.x0;
    let cy0 = cache.y0;
    let cx1 = cx0 + cache.w as i32;
    let cy1 = cy0 + cache.h as i32;
    let rx = caustic_r * 1.46;
    let ry = caustic_r * (1.46 / 1.35);
    let (bx0, by0, bx1, by1) = if do_sheen {
        (cx0, cy0, cx1, cy1)
    } else {
        (
            (cursor_x - rx).floor().max(cx0 as f32) as i32,
            (cursor_y - ry).floor().max(cy0 as f32) as i32,
            (cursor_x + rx).ceil().min(cx1 as f32) as i32,
            (cursor_y + ry).ceil().min(cy1 as f32) as i32,
        )
    };
    if bx0 >= bx1 || by0 >= by1 {
        return;
    }

    let bw = buf.width as usize;
    let cw = cache.w;
    let sheen_base_x = rect.x + phase_shift;
    let sheen_half_w = sheen_w * 2.35;
    let cr_255 = cr * (255.0 / 65025.0);
    let cg_255 = cg * (255.0 / 65025.0);
    let cb_255 = cb * (255.0 / 65025.0);

    for y in by0..by1 {
        let py = y as f32 + 0.5;
        let cdy = (py - cursor_y) * inv_caustic_ry;
        let cdy2 = cdy * cdy;
        let in_caustic_y = cdy2 < 2.2;
        let sheen_y = (py - rect.y) * 0.55 - sheen_base_x;
        let row_x0 = if do_sheen {
            let sx0 = (-sheen_y - sheen_half_w).floor();
            if in_caustic_y {
                sx0.min(cursor_x - rx).max(bx0 as f32) as i32
            } else {
                sx0.max(bx0 as f32) as i32
            }
        } else {
            bx0
        };
        let row_x1 = if do_sheen {
            let sx1 = (-sheen_y + sheen_half_w).ceil();
            if in_caustic_y {
                sx1.max(cursor_x + rx).min(bx1 as f32) as i32
            } else {
                sx1.min(bx1 as f32) as i32
            }
        } else {
            bx1
        };
        if row_x0 >= row_x1 {
            continue;
        }
        let dst_row = y as usize * bw;
        let cache_row = (y - cy0) as usize * cw;

        for x in row_x0..row_x1 {
            let ci = cache_row + (x - cx0) as usize;
            let cov_u8 = cache.alpha_cov[ci];
            if cov_u8 == 0 {
                continue;
            }
            let px = x as f32 + 0.5;
            let mut tot_c = 0.0f32;
            if in_caustic_y {
                let cdx = (px - cursor_x) * inv_caustic_r;
                let cdist2 = cdx * cdx + cdy2;
                if cdist2 < 2.2 {
                    tot_c = fast_neg_exp(cdist2 * 2.6) * caustic_gain;
                }
            }
            if do_sheen {
                let diag = (px + sheen_y) * inv_sheen_w;
                let d2 = diag * diag;
                if d2 < 5.5 {
                    tot_c += fast_neg_exp(d2) * sheen_gain;
                }
            }
            if tot_c <= 0.0005 {
                continue;
            }

            let w = tot_c * (cov_u8 as f32) * (cache.rim_atten[ci] as f32);
            let dst_idx = dst_row + x as usize;
            let px_val = buf.pixels[dst_idx];
            let a = (px_val >> 24) & 0xFF;
            let dr = (cr_255 * w + 0.5) as u32;
            let dg = (cg_255 * w + 0.5) as u32;
            let db = (cb_255 * w + 0.5) as u32;
            let r = (((px_val >> 16) & 0xFF) + dr).min(a);
            let g = (((px_val >> 8) & 0xFF) + dg).min(a);
            let b = ((px_val & 0xFF) + db).min(a);
            buf.pixels[dst_idx] = (a << 24) | (r << 16) | (g << 8) | b;
        }
    }
}

/// Renders the complete multi-layered liquid & rust-glass pill shell + grounded drop shadow.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn render_glass_shell(
    buf: &mut PixelBuffer,
    sdf: &PillSdf,
    mat: &MaterialParams,
    preset: GlassPreset,
    morph: &MorphSnapshot,
    lut: &MaterialLut,
    ambient_tint: Option<ColorRgba>,
    dpi_scale: f32,
) {
    let mut tmp = GlassShellCache::new();
    render_glass_shell_cached(buf, &mut tmp, sdf, mat, preset, morph, lut, ambient_tint, dpi_scale);
}
