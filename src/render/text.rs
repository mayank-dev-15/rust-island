//! Crisp cached DirectWrite + Direct2D grayscale-AA typography backend.
//!
//! Renders white text onto a transparent `IWICBitmap` (`32bppPBGRA`) using
//! `D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE` (zero ClearType RGB fringing over glass!),
//! extracts ONLY the compact 1-byte-per-pixel alpha coverage mask, and LRU-caches it.
//! Subsequent frames blit straight from the cached mask tinted to any color/alpha
//! with **zero** DirectWrite calls and **zero** heap allocations.
//!
//! Includes a tiny graceful fallback bitmap font if COM/DirectWrite is unavailable
//! (e.g. restricted headless test runners).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Factory, ID2D1RenderTarget,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_REGULAR,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
    IDWriteTypography,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICImagingFactory,
    WICBitmapCacheOnDemand, WICBitmapLockRead, WICRect,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::{HSTRING, w};

use crate::model::{ColorRgba, RectF};
use crate::render::PixelBuffer;
use crate::render::material::blend_over_straight;

const MAX_CACHE_ENTRIES: usize = 96;
const MAX_SCRATCH_W: u32 = 1024;
const MAX_SCRATCH_H: u32 = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextWeight {
    Regular,
    Medium,
    SemiBold,
    Bold,
}

impl TextWeight {
    fn to_dwrite(self) -> DWRITE_FONT_WEIGHT {
        match self {
            Self::Regular => DWRITE_FONT_WEIGHT_REGULAR,
            Self::Medium => DWRITE_FONT_WEIGHT_MEDIUM,
            Self::SemiBold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            Self::Bold => DWRITE_FONT_WEIGHT_BOLD,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub struct TextStyle {
    pub size_px: f32,
    pub weight: TextWeight,
    pub align: TextAlign,
    pub tabular: bool,
    pub color: ColorRgba,
}

impl TextStyle {
    pub fn new(size_px: f32, weight: TextWeight, color: ColorRgba) -> Self {
        Self {
            size_px,
            weight,
            align: TextAlign::Left,
            tabular: false,
            color,
        }
    }

    pub fn tabular(mut self) -> Self {
        self.tabular = true;
        self
    }

    pub fn align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    text: String,
    size_q: u32,
    max_w_q: u32,
    max_h_q: u32,
    weight: TextWeight,
    align: TextAlign,
    tabular: bool,
}

struct CachedMask {
    width: u32,
    height: u32,
    /// Grayscale coverage mask `[0..=255]`, row-major.
    alpha: Box<[u8]>,
    last_used: u64,
}

struct DWriteBackend {
    _wic: IWICImagingFactory,
    _d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    bitmap: IWICBitmap,
    rt: ID2D1RenderTarget,
    brush: windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    typography: Option<IDWriteTypography>,
    family_name: HSTRING,
    formats: HashMap<(u32, TextWeight, TextAlign), IDWriteTextFormat>,
}

impl DWriteBackend {
    fn try_init() -> Result<Self, String> {
        unsafe {
            // Ignore RPC_E_CHANGED_MODE if caller already initialized COM MTA/STA.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("WIC init failed: {e}"))?;

            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1 factory failed: {e}"))?;

            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DirectWrite factory failed: {e}"))?;

            let bitmap = wic
                .CreateBitmap(
                    MAX_SCRATCH_W,
                    MAX_SCRATCH_H,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapCacheOnDemand,
                )
                .map_err(|e| format!("WIC scratch bitmap failed: {e}"))?;

            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: Default::default(),
            };
            let rt = d2d
                .CreateWicBitmapRenderTarget(&bitmap, &rt_props)
                .map_err(|e| format!("WIC D2D render target failed: {e}"))?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let white = D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            };
            let brush = rt
                .CreateSolidColorBrush(&white, None)
                .map_err(|e| format!("D2D brush failed: {e}"))?;

            let typography = dwrite.CreateTypography().ok().inspect(|t| {
                let _ = t.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                });
            });

            // Prefer Segoe UI Variable Text on Win11, falling back cleanly to Segoe UI.
            let family_name = pick_preferred_font(&dwrite);

            Ok(Self {
                _wic: wic,
                _d2d: d2d,
                dwrite,
                bitmap,
                rt,
                brush,
                typography,
                family_name,
                formats: HashMap::new(),
            })
        }
    }

    fn get_or_create_format(
        &mut self,
        size_q: u32,
        weight: TextWeight,
        align: TextAlign,
    ) -> Option<IDWriteTextFormat> {
        let key = (size_q, weight, align);
        if let Some(fmt) = self.formats.get(&key) {
            return Some(fmt.clone());
        }
        let size_px = (size_q as f32) * 0.25;
        unsafe {
            let fmt = self
                .dwrite
                .CreateTextFormat(
                    &self.family_name,
                    None,
                    weight.to_dwrite(),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size_px.max(6.0),
                    w!("en-us"),
                )
                .ok()?;
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let dalign = match align {
                TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            };
            let _ = fmt.SetTextAlignment(dalign);
            if let Ok(sign) = self.dwrite.CreateEllipsisTrimmingSign(&fmt) {
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = fmt.SetTrimming(&trim, &sign);
            }
            if self.formats.len() > 48 {
                self.formats.clear();
            }
            self.formats.insert(key, fmt.clone());
            Some(fmt)
        }
    }

    fn rasterize(
        &mut self,
        text: &str,
        w: u32,
        h: u32,
        size_q: u32,
        weight: TextWeight,
        align: TextAlign,
        tabular: bool,
    ) -> Option<Box<[u8]>> {
        let w = w.clamp(1, MAX_SCRATCH_W);
        let h = h.clamp(1, MAX_SCRATCH_H);
        let fmt = self.get_or_create_format(size_q, weight, align)?;
        let utf16: Vec<u16> = text.encode_utf16().collect();
        if utf16.is_empty() {
            return None;
        }

        unsafe {
            let layout = self
                .dwrite
                .CreateTextLayout(&utf16, &fmt, w as f32, h as f32)
                .ok()?;
            if tabular && let Some(ref typo) = self.typography {
                let range = DWRITE_TEXT_RANGE {
                    startPosition: 0,
                    length: utf16.len() as u32,
                };
                let _ = layout.SetTypography(typo, range);
            }

            self.rt.BeginDraw();
            let clip = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: w as f32,
                bottom: h as f32,
            };
            self.rt.PushAxisAlignedClip(
                &clip,
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
            );
            self.rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            self.rt.DrawTextLayout(
                Default::default(),
                &layout,
                &self.brush,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
            self.rt.PopAxisAlignedClip();
            if self.rt.EndDraw(None, None).is_err() {
                return None;
            }

            let lock_rc = WICRect {
                X: 0,
                Y: 0,
                Width: w as i32,
                Height: h as i32,
            };
            let lock = self.bitmap.Lock(&lock_rc, WICBitmapLockRead.0 as u32).ok()?;
            let mut buf_size = 0u32;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            lock.GetDataPointer(&mut buf_size, &mut ptr).ok()?;
            let stride = lock.GetStride().ok()? as usize;
            if ptr.is_null() || stride < (w as usize) * 4 {
                return None;
            }

            let mut out = vec![0u8; (w as usize) * (h as usize)];
            for y in 0..h as usize {
                let row_ptr = ptr.add(y * stride);
                let out_off = y * w as usize;
                for x in 0..w as usize {
                    // White text over transparent background -> alpha byte is exact grayscale AA coverage.
                    out[out_off + x] = *row_ptr.add(x * 4 + 3);
                }
            }
            Some(out.into_boxed_slice())
        }
    }
}

fn pick_preferred_font(dwrite: &IDWriteFactory) -> HSTRING {
    unsafe {
        let mut coll = None;
        if dwrite.GetSystemFontCollection(&mut coll, false).is_ok()
            && let Some(coll) = coll
        {
            for candidate in [w!("Segoe UI Variable Text"), w!("Segoe UI Variable Display"), w!("Segoe UI")] {
                let mut index = 0u32;
                let mut exists = false.into();
                if coll.FindFamilyName(candidate, &mut index, &mut exists).is_ok()
                    && exists.as_bool()
                {
                    return HSTRING::from_wide(candidate.as_wide());
                }
            }
        }
    }
    HSTRING::from("Segoe UI")
}

/// Cached DirectWrite typography renderer with transparent zero-alloc fast-path hits.
pub struct TextRenderer {
    backend: Option<DWriteBackend>,
    cache: HashMap<u64, (CacheKey, CachedMask)>,
    frame_clock: u64,
}

impl TextRenderer {
    pub fn new() -> Self {
        Self {
            backend: DWriteBackend::try_init().ok(),
            cache: HashMap::with_capacity(MAX_CACHE_ENTRIES),
            frame_clock: 0,
        }
    }

    pub fn is_dwrite_active(&self) -> bool {
        self.backend.is_some()
    }

    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    /// Draws single-line ellipsis-truncated crisp text inside `rect` with `style`.
    pub fn draw_text(&mut self, buf: &mut PixelBuffer, text: &str, rect: RectF, style: TextStyle) {
        if text.is_empty()
            || rect.width < 4.0
            || rect.height < 4.0
            || style.color.a <= 0.004
            || buf.width == 0
            || buf.height == 0
        {
            return;
        }
        let w = (rect.width.ceil() as u32).clamp(1, MAX_SCRATCH_W);
        let h = (rect.height.ceil() as u32).clamp(1, MAX_SCRATCH_H);
        let size_q = (style.size_px.clamp(6.0, 96.0) * 4.0).round() as u32;
        let max_w_q = w;
        let max_h_q = h;

        self.frame_clock = self.frame_clock.wrapping_add(1);
        let clock = self.frame_clock;

        let hash = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            text.hash(&mut hasher);
            size_q.hash(&mut hasher);
            max_w_q.hash(&mut hasher);
            max_h_q.hash(&mut hasher);
            style.weight.hash(&mut hasher);
            style.align.hash(&mut hasher);
            style.tabular.hash(&mut hasher);
            hasher.finish()
        };

        let hit = self.cache.get(&hash).is_some_and(|(k, _)| {
            k.text == text
                && k.size_q == size_q
                && k.max_w_q == max_w_q
                && k.max_h_q == max_h_q
                && k.weight == style.weight
                && k.align == style.align
                && k.tabular == style.tabular
        });

        if hit {
            if let Some((_, mask)) = self.cache.get_mut(&hash) {
                mask.last_used = clock;
                blit_alpha_mask(buf, rect.x.round() as i32, rect.y.round() as i32, mask, style.color);
            }
            return;
        }

        // Rasterize via DirectWrite or graceful tiny fallback bitmap.
        let alpha_opt = if let Some(backend) = self.backend.as_mut() {
            backend.rasterize(text, w, h, size_q, style.weight, style.align, style.tabular)
        } else {
            None
        };

        if let Some(alpha) = alpha_opt {
            if self.cache.len() >= MAX_CACHE_ENTRIES
                && let Some(evict_key) = self
                    .cache
                    .iter()
                    .min_by_key(|(_, (_, m))| m.last_used)
                    .map(|(k, _)| *k)
            {
                self.cache.remove(&evict_key);
            }
            let mask = CachedMask {
                width: w,
                height: h,
                alpha,
                last_used: clock,
            };
            blit_alpha_mask(buf, rect.x.round() as i32, rect.y.round() as i32, &mask, style.color);
            let key = CacheKey {
                text: text.to_owned(),
                size_q,
                max_w_q,
                max_h_q,
                weight: style.weight,
                align: style.align,
                tabular: style.tabular,
            };
            self.cache.insert(hash, (key, mask));
        } else {
            draw_fallback_text(buf, text, rect, style);
        }
    }
}

impl Default for TextRenderer {
    fn default() -> Self {
        Self::new()
    }
}

/// Blits a cached grayscale coverage mask tinted with `color` strictly within `buf` bounds.
#[inline]
fn blit_alpha_mask(
    buf: &mut PixelBuffer,
    ox: i32,
    oy: i32,
    mask: &CachedMask,
    color: ColorRgba,
) {
    let bw = buf.width as i32;
    let bh = buf.height as i32;
    let mw = mask.width as i32;
    let mh = mask.height as i32;

    let sx0 = (-ox).max(0);
    let sy0 = (-oy).max(0);
    let sx1 = (bw - ox).min(mw);
    let sy1 = (bh - oy).min(mh);
    if sx0 >= sx1 || sy0 >= sy1 {
        return;
    }

    let inv = 1.0 / 255.0;
    let bw_u = buf.width as usize;
    let mw_u = mask.width as usize;

    for sy in sy0..sy1 {
        let dy = (oy + sy) as usize * bw_u;
        let mr = sy as usize * mw_u;
        for sx in sx0..sx1 {
            let m = mask.alpha[mr + sx as usize];
            if m == 0 {
                continue;
            }
            let dx = (ox + sx) as usize;
            buf.pixels[dy + dx] = blend_over_straight(buf.pixels[dy + dx], color, m as f32 * inv);
        }
    }
}

/// Minimal crisp 5x7 fallback bitmap font used ONLY if DirectWrite fails to initialize.
fn draw_fallback_text(buf: &mut PixelBuffer, text: &str, rect: RectF, style: TextStyle) {
    let scale = (style.size_px / 9.0).round().max(1.0) as i32;
    let step = 6 * scale;
    let gh = 7 * scale;
    let max_chars = ((rect.width as i32) / step.max(1)).max(0) as usize;
    if max_chars == 0 {
        return;
    }
    let count = text.chars().count().min(max_chars);
    let total_w = (count as i32 * step - scale).max(0);
    let start_x = match style.align {
        TextAlign::Left => rect.x.round() as i32,
        TextAlign::Center => (rect.x + (rect.width - total_w as f32) * 0.5).round() as i32,
        TextAlign::Right => (rect.right() - total_w as f32).round() as i32,
    };
    let start_y = (rect.y + (rect.height - gh as f32) * 0.5).round() as i32;
    let bw = buf.width as i32;
    let bh = buf.height as i32;

    for (ci, ch) in text.chars().take(count).enumerate() {
        let rows = glyph_5x7(ch);
        let gx = start_x + ci as i32 * step;
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits >> (4 - rx)) & 1 == 1 {
                    for sy in 0..scale {
                        let py = start_y + ry as i32 * scale + sy;
                        if py < 0 || py >= bh {
                            continue;
                        }
                        for sx in 0..scale {
                            let px = gx + rx * scale + sx;
                            if px >= 0 && px < bw && px < rect.right() as i32 {
                                let idx = py as usize * buf.width as usize + px as usize;
                                buf.pixels[idx] =
                                    blend_over_straight(buf.pixels[idx], style.color, 1.0);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn glyph_5x7(c: char) -> [u8; 7] {
    match c.to_ascii_uppercase() {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        '%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        ' ' => [0; 7],
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10001, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        _ => [0b00000, 0b00000, 0b01110, 0b01010, 0b01110, 0b00000, 0b00000],
    }
}
