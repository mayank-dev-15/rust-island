//! Liquid & rust-glass SDF material renderer (owned by `glass`).
//!
//! Renders into a premultiplied BGRA `PixelBuffer` (`0xAARRGGBB` little-endian)
//! ready for direct `UpdateLayeredWindow` blitting with zero GPU swap-chain overhead.
//!
//! Submodules:
//! - `sdf`      — superellipse/squircle & notch concave-fillet SDF geometry
//! - `material` — cached grain/patina/brush LUTs & liquid/rust-glass optical shader
//! - `icons`    — cohesive subpixel-AA SDF vector icon library (zero emoji)
//! - `text`     — cached DirectWrite + Direct2D grayscale-AA typography (`tnum`, ellipsis)
//! - `artwork`  — cached album-art squircle downscaler & ambient color extractor
//! - `backdrop` — optional Win11 `SetWindowCompositionAttribute` acrylic helper
//! - `views`    — all 9 `IslandMode` views aligned 1:1 with `layout::compute_layout` hits

mod artwork;
pub mod backdrop;
mod icons;
mod material;
mod sdf;
mod text;
mod views;

use std::fs::File;
use std::io::Write;
use std::path::Path;

use crate::config::{Config, PillStyle};
use crate::layout::LayoutFrame;
use crate::model::{ColorRgba, IslandMode, IslandState, RectF};
use crate::physics::MorphSnapshot;

use self::artwork::ArtworkCache;
use self::material::{GlassShellCache, MaterialLut, render_glass_shell_cached};
use self::sdf::{PillSdf, effective_corner_radius};
use self::text::TextRenderer;
use self::views::{SparkHistory, render_active_view};

/// Premultiplied BGRA software framebuffer matching Win32 `BI_RGB` 32bpp top-down DIB.
#[derive(Clone, Debug, Default)]
pub struct PixelBuffer {
    pub width: u32,
    pub height: u32,
    /// Pixels stored as premultiplied `0xAARRGGBB` (`[B, G, R, A]` bytes in memory).
    pub pixels: Vec<u32>,
    pub dirty_rect: Option<RectF>,
}

impl PixelBuffer {
    pub fn new(width: u32, height: u32) -> Self {
        let count = (width as usize).saturating_mul(height as usize);
        Self {
            width,
            height,
            pixels: vec![0; count],
            dirty_rect: None,
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> bool {
        if self.width == width && self.height == height {
            return false;
        }
        self.width = width;
        self.height = height;
        let count = (width as usize).saturating_mul(height as usize);
        self.pixels.resize(count, 0);
        self.pixels.fill(0);
        self.dirty_rect = Some(RectF::new(0.0, 0.0, width as f32, height as f32));
        true
    }

    pub fn clear(&mut self) {
        self.pixels.fill(0);
    }

    #[inline]
    pub fn as_bgra_bytes(&self) -> &[u8] {
        let len = self.pixels.len().saturating_mul(4);
        // SAFETY: u32 slice of premultiplied pixels has identical layout to [u8; 4 * len].
        unsafe { std::slice::from_raw_parts(self.pixels.as_ptr().cast::<u8>(), len) }
    }

    #[inline]
    pub fn as_bgra_bytes_mut(&mut self) -> &mut [u8] {
        let len = self.pixels.len().saturating_mul(4);
        // SAFETY: u32 slice is exclusively borrowed and valid for 4 * len bytes.
        unsafe { std::slice::from_raw_parts_mut(self.pixels.as_mut_ptr().cast::<u8>(), len) }
    }

    /// Writes a top-down 32-bit BGRA BMP composited over `bg` (for visual inspection / verifier).
    pub fn save_bmp_over(&self, path: &Path, bg: ColorRgba) -> Result<(), String> {
        let w = self.width;
        let h = self.height;
        let row_bytes = (w as usize) * 3;
        let pad = (4 - (row_bytes % 4)) % 4;
        let pixel_data_size = (row_bytes + pad) * (h as usize);
        let file_size = 54 + pixel_data_size;

        let mut f = File::create(path).map_err(|e| format!("create bmp failed: {e}"))?;
        let mut hdr = [0u8; 54];
        hdr[0..2].copy_from_slice(b"BM");
        hdr[2..6].copy_from_slice(&(file_size as u32).to_le_bytes());
        hdr[10..14].copy_from_slice(&54u32.to_le_bytes());
        hdr[14..18].copy_from_slice(&40u32.to_le_bytes());
        hdr[18..22].copy_from_slice(&(w as i32).to_le_bytes());
        hdr[22..26].copy_from_slice(&(-(h as i32)).to_le_bytes()); // top-down
        hdr[26..28].copy_from_slice(&1u16.to_le_bytes());
        hdr[28..30].copy_from_slice(&24u16.to_le_bytes());
        hdr[34..38].copy_from_slice(&(pixel_data_size as u32).to_le_bytes());
        f.write_all(&hdr).map_err(|e| format!("write bmp hdr failed: {e}"))?;

        let mut row = vec![0u8; row_bytes + pad];
        let inv = 1.0 / 255.0;
        for y in 0..h as usize {
            let src_row = y * w as usize;
            for x in 0..w as usize {
                let px = self.pixels[src_row + x];
                let a = ((px >> 24) & 0xFF) as f32 * inv;
                let sr = ((px >> 16) & 0xFF) as f32 * inv;
                let sg = ((px >> 8) & 0xFF) as f32 * inv;
                let sb = (px & 0xFF) as f32 * inv;
                let ia = 1.0 - a;
                let r = ((sr + bg.r * ia).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                let g = ((sg + bg.g * ia).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                let b = ((sb + bg.b * ia).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                row[x * 3] = b;
                row[x * 3 + 1] = g;
                row[x * 3 + 2] = r;
            }
            f.write_all(&row).map_err(|e| format!("write bmp row failed: {e}"))?;
        }
        Ok(())
    }
}

/// Output metadata describing what changed so `window.rs` can clip the acrylic backdrop.
#[derive(Clone, Copy, Debug, Default)]
pub struct RenderResult {
    pub full_redraw: bool,
    pub dirty_rect: RectF,
    /// Rounded-rect geometry in window-local physical pixels for companion DWM/acrylic region.
    pub backdrop_rect_px: RectF,
    pub backdrop_rgn_radius_px: f32,
}

/// Pure-Rust SDF liquid & rust-glass renderer with cached DirectWrite typography & WIC art.
pub struct Renderer {
    invalidated: bool,
    lut: MaterialLut,
    shell_cache: GlassShellCache,
    text: TextRenderer,
    artwork: ArtworkCache,
    sparks: SparkHistory,
    last_dirty: RectF,
}

impl Renderer {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            invalidated: true,
            lut: MaterialLut::new(),
            shell_cache: GlassShellCache::new(),
            text: TextRenderer::new(),
            artwork: ArtworkCache::new(),
            sparks: SparkHistory::new(),
            last_dirty: RectF::ZERO,
        })
    }

    /// Forces the next render to report `full_redraw = true` and flushes stale text masks.
    pub fn invalidate(&mut self) {
        self.invalidated = true;
        self.last_dirty = RectF::ZERO;
    }

    /// Clears cached typography masks, album thumbnails, and static glass shell (call on DPI change).
    pub fn clear_caches(&mut self) {
        self.text.clear_cache();
        self.artwork.clear();
        self.shell_cache.clear();
        self.invalidate();
    }

    /// Returns the subtle tint color to feed Windows acrylic/blur-behind companion window.
    pub fn backdrop_color_hint(&self, cfg: &Config) -> ColorRgba {
        let mat = cfg.effective_material();
        mat.tint.with_alpha((mat.opacity * 0.45).clamp(0.08, 0.72))
    }

    /// Renders a single headless frame into a freshly sized `PixelBuffer` (for tests & verifier).
    pub fn render_headless(
        &mut self,
        state: &IslandState,
        morph: &MorphSnapshot,
        layout: &LayoutFrame,
        cfg: &Config,
    ) -> PixelBuffer {
        let w = layout.window_size_px.width.max(1.0).ceil() as u32;
        let h = layout.window_size_px.height.max(1.0).ceil() as u32;
        let mut buf = PixelBuffer::new(w, h);
        self.render(&mut buf, state, morph, layout, cfg);
        buf
    }

    /// Renders the island surface, shadows, specular rims, patina, grain, artwork, icons & text.
    ///
    /// Zero heap allocations on steady-state frames (only dirty bounding box cleared/shaded).
    pub fn render(
        &mut self,
        buf: &mut PixelBuffer,
        state: &IslandState,
        morph: &MorphSnapshot,
        layout: &LayoutFrame,
        cfg: &Config,
    ) -> RenderResult {
        let mut mat = cfg.effective_material();
        let pill = layout.pill_rect_px;
        let notch = matches!(cfg.layout.style, PillStyle::NotchAttached);
        let r = effective_corner_radius(layout.corner_radius_px, pill, mat.corner_style, layout.dpi_scale);

        // Smoothly ghost compact idle pill toward `idle_opacity`, fading to 100% on hover/expand.
        let idle_mul = if matches!(state.mode, IslandMode::Compact) {
            let io = mat.idle_opacity.clamp(0.2, 1.0);
            io + (1.0 - io) * morph.hover_amount.clamp(0.0, 1.0)
        } else {
            1.0
        };
        mat.opacity = (mat.opacity * idle_mul).clamp(0.05, 1.0);

        // Record latest telemetry sample into fixed ring buffers (deduplicated by `sampled_ms`).
        if state.metrics.sampled_ms != 0
            || state.metrics.cpu_percent > 0.0
            || state.metrics.ram_percent > 0.0
        {
            self.sparks.push(
                state.metrics.cpu_percent,
                state.metrics.ram_percent,
                state.metrics.net_rx_kbps + state.metrics.net_tx_kbps,
                state.metrics.sampled_ms,
            );
        }

        // Update cached squircle album art thumbnail & extract muted ambient color (if enabled).
        let art_px = layout
            .slots
            .artwork
            .width
            .max(layout.slots.artwork.height)
            .ceil()
            .clamp(24.0, 128.0) as u32;
        let art_tint = state
            .media
            .accent_color
            .or_else(|| self.artwork.update(state.media.artwork_version, state.media.artwork.as_ref(), art_px));
        if state.media.accent_color.is_some() {
            // Still ensure thumbnail cache stays in sync when accent_color is provided externally.
            let _ = self.artwork.update(state.media.artwork_version, state.media.artwork.as_ref(), art_px);
        }
        let ambient_tint = if mat.accent_from_artwork { art_tint } else { None };

        let sdf = PillSdf::new_styled(pill, r, notch, layout.dpi_scale, mat.corner_style);
        let pad = (18.0 * layout.dpi_scale * cfg.layout.scale.clamp(0.75, 2.0)).ceil();
        let (x0, y0, x1, y1) = sdf.bounds_px(pad, buf.width, buf.height);
        let cur_dirty = RectF::new(x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32);

        // Clear only the union of previous & current dirty boxes on steady frames (big CPU win).
        let full = self.invalidated || self.last_dirty.is_empty();
        if full {
            buf.clear();
        } else {
            let clear_box = cur_dirty.union(&self.last_dirty);
            clear_rect(buf, clear_box);
        }

        if buf.width > 0 && buf.height > 0 && pill.width >= 2.0 && pill.height >= 2.0 {
            render_glass_shell_cached(
                buf,
                &mut self.shell_cache,
                &sdf,
                &mat,
                cfg.material.preset,
                morph,
                &self.lut,
                ambient_tint,
                layout.dpi_scale,
            );

            let mut view_morph = *morph;
            view_morph.content_alpha = (view_morph.content_alpha * idle_mul).clamp(0.0, 1.0);
            render_active_view(
                buf,
                state,
                &view_morph,
                layout,
                cfg,
                &mat,
                &mut self.text,
                &self.artwork,
                &self.sparks,
            );
        }

        let report_dirty = if full {
            RectF::new(0.0, 0.0, buf.width as f32, buf.height as f32)
        } else {
            cur_dirty.union(&self.last_dirty)
        };
        buf.dirty_rect = Some(report_dirty);
        self.last_dirty = cur_dirty;
        self.invalidated = false;

        RenderResult {
            full_redraw: full,
            dirty_rect: report_dirty,
            backdrop_rect_px: pill,
            backdrop_rgn_radius_px: r,
        }
    }
}

fn clear_rect(buf: &mut PixelBuffer, rect: RectF) {
    let x0 = rect.x.floor().max(0.0) as i32;
    let y0 = rect.y.floor().max(0.0) as i32;
    let x1 = rect.right().ceil().min(buf.width as f32) as i32;
    let y1 = rect.bottom().ceil().min(buf.height as f32) as i32;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let bw = buf.width as usize;
    for y in y0..y1 {
        let row = y as usize * bw;
        buf.pixels[row + x0 as usize..row + x1 as usize].fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::views::SPARK_CAP;
    use crate::config::{GlassPreset, PillStyle};
    use crate::layout;
    use crate::model::{
        ArtworkData, ClipboardEntry, IslandMode, MediaInfo, NotificationItem, NotificationKind,
        PlaybackStatus, PowerState, SystemMetrics,
    };
    use crate::physics::PhysicsEngine;
    use std::sync::Arc;

    fn assert_premul_invariant(buf: &PixelBuffer, label: &str) {
        for (i, &px) in buf.pixels.iter().enumerate() {
            let a = (px >> 24) & 0xFF;
            let r = (px >> 16) & 0xFF;
            let g = (px >> 8) & 0xFF;
            let b = px & 0xFF;
            assert!(
                r <= a && g <= a && b <= a,
                "{label}: premul violation at px {i} (x={}, y={}): A={a} R={r} G={g} B={b}",
                i as u32 % buf.width.max(1),
                i as u32 / buf.width.max(1),
            );
        }
    }

    fn rich_state(mode: IslandMode) -> IslandState {
        // Synthetic 16x16 warm amber-copper gradient cover art.
        let mut art = Vec::with_capacity(16 * 16 * 4);
        for y in 0..16u8 {
            for x in 0..16u8 {
                let r = 180 + (x * 4);
                let g = 86 + (y * 6);
                let b = 48 + ((x + y) * 2);
                art.extend_from_slice(&[b, g, r, 255]);
            }
        }
        IslandState {
            mode,
            now_ms: 12_340,
            compact_clock: "14:28".to_string(),
            media: MediaInfo {
                title: "Architectures of Rust and Glass (Remastered)".to_string(),
                artist: "Iron & Ember".to_string(),
                app_id: "Spotify.exe".to_string(),
                status: PlaybackStatus::Playing,
                position_secs: 92.0,
                duration_secs: 245.0,
                timeline_updated_ms: 12_340,
                artwork_version: 1,
                artwork: Some(ArtworkData {
                    width: 16,
                    height: 16,
                    bgra_premul: Arc::from(art),
                }),
                ..MediaInfo::default()
            },
            power: PowerState {
                on_battery: true,
                charging: true,
                percent: Some(74),
                seconds_remaining: Some(7200),
                ..PowerState::default()
            },
            metrics: SystemMetrics {
                cpu_percent: 34.0,
                ram_used_gb: 7.4,
                ram_total_gb: 16.0,
                ram_percent: 46.2,
                net_rx_kbps: 1420.0,
                net_tx_kbps: 185.0,
                sampled_ms: 12_000,
            },
            notification: Some(NotificationItem {
                id: 1,
                kind: NotificationKind::Volume,
                title: "Master Volume".to_string(),
                body: "Speakers (Realtek High Definition)".to_string(),
                progress: Some(0.68),
                ttl_ms: 2000,
                created_ms: 12_000,
                accent: None,
            }),
            clipboard: vec![
                ClipboardEntry {
                    id: 1,
                    preview: "cargo test --lib render::tests".to_string(),
                    full_text: "cargo test --lib render::tests".to_string(),
                    copied_ms: 11_000,
                    pinned: true,
                },
                ClipboardEntry {
                    id: 2,
                    preview: "Oxidized copper patina #E0723E".to_string(),
                    full_text: "Oxidized copper patina #E0723E".to_string(),
                    copied_ms: 10_000,
                    pinned: false,
                },
            ],
            privacy: crate::model::PrivacyState {
                mic_active: true,
                camera_active: true,
            },
            audio_devices: vec![
                crate::model::AudioDeviceInfo {
                    id: "dev1".to_string(),
                    name: "Speakers".to_string(),
                    is_default: true,
                },
                crate::model::AudioDeviceInfo {
                    id: "dev2".to_string(),
                    name: "Headphones".to_string(),
                    is_default: false,
                },
            ],
            app_sessions: vec![
                crate::model::AppAudioSession {
                    id: "s1".to_string(),
                    name: "Spotify".to_string(),
                    volume: 0.72,
                    muted: false,
                },
                crate::model::AppAudioSession {
                    id: "s2".to_string(),
                    name: "Browser".to_string(),
                    volume: 0.45,
                    muted: true,
                },
            ],
            shelf_items: vec![
                crate::model::ShelfItem {
                    path: "C:\\temp\\notes.md".to_string(),
                    name: "notes.md".to_string(),
                    is_dir: false,
                },
                crate::model::ShelfItem {
                    path: "C:\\temp\\renders".to_string(),
                    name: "renders".to_string(),
                    is_dir: true,
                },
            ],
            lyrics: crate::model::LyricsState {
                track_key: "t1".to_string(),
                lines: vec![
                    crate::model::LyricLine { time_ms: 85_000, text: "Rust and glass hold the morning light".to_string() },
                    crate::model::LyricLine { time_ms: 95_000, text: "Quiet springs settle into stillness".to_string() },
                ],
                active_index: Some(0),
                loading: false,
            },
            scratchpad_text: "Ship 15 curated skins\nVerify InkPaper contrast\nTest LRCLIB lyrics".to_string(),
            pomodoro: crate::model::PomodoroState {
                enabled: true,
                phase: crate::model::PomodoroPhase::Work,
                completed_sessions: 1,
                work_mins: 25,
                short_break_mins: 5,
                long_break_mins: 15,
            },
            dnd_active: true,
            last_picked_color: Some("#E0723E".to_string()),
            ..IslandState::default()
        }
    }

    #[test]
    fn premul_invariant_all_presets_and_modes() {
        let mut renderer = Renderer::new().expect("renderer init");
        let modes = [
            IslandMode::Compact,
            IslandMode::ExpandedMedia,
            IslandMode::QuickControls,
            IslandMode::Telemetry,
            IslandMode::Timer,
            IslandMode::Notification,
            IslandMode::Clipboard,
            IslandMode::Shelf,
            IslandMode::Notes,
            IslandMode::Launcher,
        ];
        for &preset in GlassPreset::ALL {
            let mut cfg = Config::default();
            cfg.material.apply_preset(preset);
            cfg.validate();
            for &mode in &modes {
                let mut state = rich_state(mode);
                state.launcher = cfg.runtime_launcher_items();
                let mut phys = PhysicsEngine::new(&cfg);
                let target = layout::target_for_mode(mode, &state, &cfg);
                phys.set_target(&target);
                phys.snap_to_target();
                let morph = phys.snapshot();
                let frame = layout::compute_layout(&state, &morph, &cfg, 120);
                renderer.invalidate();
                let buf = renderer.render_headless(&state, &morph, &frame, &cfg);
                assert!(buf.width > 0 && buf.height > 0);
                assert_premul_invariant(&buf, &format!("{preset:?}/{mode:?}"));
                let non_zero = buf.pixels.iter().filter(|&&p| (p >> 24) > 0).count();
                assert!(non_zero > 50, "{preset:?}/{mode:?} rendered blank!");
            }
        }
    }

    #[test]
    fn floating_margins_transparent_and_notch_flush_top() {
        let mut renderer = Renderer::new().expect("renderer init");
        let mut cfg = Config::default();
        cfg.layout.style = PillStyle::FloatingPill;
        let state = rich_state(IslandMode::Compact);
        let mut phys = PhysicsEngine::new(&cfg);
        phys.set_target(&layout::target_for_mode(IslandMode::Compact, &state, &cfg));
        phys.snap_to_target();
        let morph = phys.snapshot();
        let frame = layout::compute_layout(&state, &morph, &cfg, 120);
        let buf = renderer.render_headless(&state, &morph, &frame, &cfg);

        // Corners of the floating pill buffer must remain fully transparent.
        assert_eq!(buf.pixels[0] >> 24, 0, "top-left corner should be transparent");
        assert_eq!(buf.pixels[(buf.width - 1) as usize] >> 24, 0, "top-right corner transparent");

        // Notch mode must attach flush to y = 0 at horizontal center.
        cfg.layout.style = PillStyle::NotchAttached;
        let mut phys_n = PhysicsEngine::new(&cfg);
        phys_n.set_target(&layout::target_for_mode(IslandMode::Compact, &state, &cfg));
        phys_n.snap_to_target();
        let morph_n = phys_n.snapshot();
        let frame_n = layout::compute_layout(&state, &morph_n, &cfg, 120);
        renderer.invalidate();
        let buf_n = renderer.render_headless(&state, &morph_n, &frame_n, &cfg);
        let top_mid = buf_n.pixels[(buf_n.width / 2) as usize];
        assert!((top_mid >> 24) > 120, "notch top center must be opaque-ish at y=0");
        assert_premul_invariant(&buf_n, "notch_compact");
    }

    #[test]
    fn extreme_sizes_and_dpis_never_panic() {
        let mut renderer = Renderer::new().expect("renderer init");
        let cfg = Config::default();
        let state = rich_state(IslandMode::Telemetry);
        for &dpi in &[48u32, 96, 120, 144, 192, 240] {
            for &size in &[(1u32, 1u32), (8, 8), (640, 220)] {
                let mut buf = PixelBuffer::new(size.0, size.1);
                let phys = PhysicsEngine::new(&cfg);
                let morph = phys.snapshot();
                let frame = layout::compute_layout(&state, &morph, &cfg, dpi);
                let _ = renderer.render(&mut buf, &state, &morph, &frame, &cfg);
                assert_premul_invariant(&buf, &format!("dpi={dpi}/size={size:?}"));
            }
        }
    }

    #[test]
    fn sparkline_history_bounds_and_dedup() {
        let mut h = SparkHistory::new();
        for i in 0..80u64 {
            h.push((i as f32) * 3.0 - 20.0, 50.0, (i * 500) as f32, i + 1);
        }
        assert_eq!(h.len(), SPARK_CAP);
        // Duplicate timestamp must be ignored.
        let prev = h.get(&h.cpu, SPARK_CAP - 1);
        h.push(0.0, 0.0, 0.0, 80);
        assert_eq!(h.get(&h.cpu, SPARK_CAP - 1), prev);
        for i in 0..h.len() {
            assert!((0.0..=1.0).contains(&h.get(&h.cpu, i)));
            assert!((0.0..=1.0).contains(&h.get(&h.ram, i)));
            assert!((0.0..=1.0).contains(&h.get(&h.net, i)));
        }
    }

    #[test]
    fn generate_headless_preview_bmps() {
        let out_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("render_previews");
        let _ = std::fs::create_dir_all(&out_dir);
        let mut renderer = Renderer::new().expect("renderer init");
        let bg = ColorRgba::from_rgb_u8(34, 38, 44);
        let samples = [
            (GlassPreset::RustGlass, PillStyle::FloatingPill, IslandMode::Compact, "rust_compact"),
            (GlassPreset::RustGlass, PillStyle::NotchAttached, IslandMode::Compact, "rust_notch"),
            (GlassPreset::RustGlass, PillStyle::FloatingPill, IslandMode::ExpandedMedia, "rust_media"),
            (GlassPreset::RustGlass, PillStyle::FloatingPill, IslandMode::QuickControls, "rust_controls"),
            (GlassPreset::RustGlass, PillStyle::FloatingPill, IslandMode::Telemetry, "rust_telemetry"),
            (GlassPreset::RustGlass, PillStyle::FloatingPill, IslandMode::Timer, "rust_timer"),
            (GlassPreset::RustGlass, PillStyle::FloatingPill, IslandMode::Notification, "rust_notification"),
            (GlassPreset::LiquidObsidian, PillStyle::FloatingPill, IslandMode::ExpandedMedia, "obsidian_media"),
            (GlassPreset::CopperFrost, PillStyle::FloatingPill, IslandMode::ExpandedMedia, "copper_media"),
            (GlassPreset::FrostedClear, PillStyle::FloatingPill, IslandMode::ExpandedMedia, "frosted_media"),
            (GlassPreset::MinimalDark, PillStyle::FloatingPill, IslandMode::ExpandedMedia, "minimal_media"),
        ];
        for (preset, style, mode, name) in samples {
            let mut cfg = Config::default();
            cfg.material.apply_preset(preset);
            cfg.layout.style = style;
            cfg.validate();
            let mut state = rich_state(mode);
            state.launcher = cfg.runtime_launcher_items();
            // Seed sparkline history for Telemetry sample.
            for s in 0..16u64 {
                state.metrics.sampled_ms = 1000 + s * 1000;
                state.metrics.cpu_percent = 18.0 + ((s as f32) * 0.65).sin().abs() * 52.0;
                state.metrics.ram_percent = 42.0 + ((s as f32) * 0.3).cos() * 8.0;
                state.metrics.net_rx_kbps = 250.0 + ((s as f32) * 0.8).sin().abs() * 2800.0;
                let mut phys_s = PhysicsEngine::new(&cfg);
                phys_s.set_target(&layout::target_for_mode(mode, &state, &cfg));
                phys_s.snap_to_target();
                let m = phys_s.snapshot();
                let f = layout::compute_layout(&state, &m, &cfg, 120);
                if mode == IslandMode::Telemetry {
                    let _ = renderer.render_headless(&state, &m, &f, &cfg);
                }
            }
            let mut phys = PhysicsEngine::new(&cfg);
            phys.set_target(&layout::target_for_mode(mode, &state, &cfg));
            phys.snap_to_target();
            let morph = phys.snapshot();
            let frame = layout::compute_layout(&state, &morph, &cfg, 120);
            renderer.invalidate();
            let buf = renderer.render_headless(&state, &morph, &frame, &cfg);
            let p = out_dir.join(format!("{name}.bmp"));
            let _ = buf.save_bmp_over(&p, bg);
        }
    }

    #[test]
    fn new_styles_and_all_15_skins_render_cleanly() {
        use crate::config::{BorderStyle, CompactStyle, CornerStyle};
        let out_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("skin_previews");
        let _ = std::fs::create_dir_all(&out_dir);
        let mut renderer = Renderer::new().expect("renderer init");
        let dark_bg = ColorRgba::from_rgb_u8(28, 30, 36);
        let light_bg = ColorRgba::from_rgb_u8(226, 224, 218);

        for &preset in GlassPreset::ALL {
            let mut cfg = Config::default();
            cfg.material.apply_preset(preset);
            cfg.validate();
            let state = rich_state(IslandMode::ExpandedMedia);
            let mut phys = PhysicsEngine::new(&cfg);
            phys.set_target(&layout::target_for_mode(IslandMode::ExpandedMedia, &state, &cfg));
            phys.snap_to_target();
            let morph = phys.snapshot();
            let frame = layout::compute_layout(&state, &morph, &cfg, 120);
            renderer.invalidate();
            let buf = renderer.render_headless(&state, &morph, &frame, &cfg);
            assert_premul_invariant(&buf, preset.slug());
            let bg = if matches!(preset, GlassPreset::InkPaper | GlassPreset::SakuraFrost) {
                light_bg
            } else {
                dark_bg
            };
            let _ = buf.save_bmp_over(&out_dir.join(format!("{}.bmp", preset.slug())), bg);
        }

        for &eq in crate::config::EqStyle::ALL {
            let mut cfg = Config::default();
            cfg.material.eq_style = eq;
            cfg.material.ambient_breathing = true;
            let state = rich_state(IslandMode::ExpandedMedia);
            let mut phys = PhysicsEngine::new(&cfg);
            phys.set_target(&layout::target_for_mode(IslandMode::ExpandedMedia, &state, &cfg));
            phys.snap_to_target();
            let mut morph = phys.snapshot();
            morph.orb_phase = 0.25;
            let frame = layout::compute_layout(&state, &morph, &cfg, 120);
            let buf = renderer.render_headless(&state, &morph, &frame, &cfg);
            assert_premul_invariant(&buf, &format!("eq={eq:?}"));
        }

        for &corner in CornerStyle::ALL {
            for &border in BorderStyle::ALL {
                let mut cfg = Config::default();
                cfg.material.corner_style = corner;
                cfg.material.border_style = border;
                cfg.material.texture_grain = if border == BorderStyle::Glow { 0.0 } else { 0.7 };
                cfg.material.idle_opacity = 0.45;
                cfg.material.accent_from_artwork = false;
                let state = rich_state(IslandMode::Compact);
                let mut phys = PhysicsEngine::new(&cfg);
                phys.set_target(&layout::target_for_mode(IslandMode::Compact, &state, &cfg));
                phys.snap_to_target();
                let morph = phys.snapshot();
                let frame = layout::compute_layout(&state, &morph, &cfg, 120);
                let buf = renderer.render_headless(&state, &morph, &frame, &cfg);
                assert_premul_invariant(&buf, &format!("{corner:?}/{border:?}"));
            }
        }

        for &compact in CompactStyle::ALL {
            let mut cfg = Config::default();
            cfg.layout.compact_style = compact;
            let state = rich_state(IslandMode::Compact);
            let mut phys = PhysicsEngine::new(&cfg);
            phys.set_target(&layout::target_for_mode(IslandMode::Compact, &state, &cfg));
            phys.snap_to_target();
            let morph = phys.snapshot();
            let frame = layout::compute_layout(&state, &morph, &cfg, 120);
            let buf = renderer.render_headless(&state, &morph, &frame, &cfg);
            assert_premul_invariant(&buf, &format!("compact={compact:?}"));
        }
    }

    #[test]
    #[ignore]
    fn bench_render_perf() {
        use std::time::Instant;
        let mut renderer = Renderer::new().expect("renderer init");
        let cfg = Config::default();

        // 1. ExpandedMedia cold shell (uncached) vs warm cached shell + moving hover caustic.
        let mut media_state = rich_state(IslandMode::ExpandedMedia);
        media_state.hovering = true;
        let mut phys = PhysicsEngine::new(&cfg);
        phys.set_target(&layout::target_for_mode(IslandMode::ExpandedMedia, &media_state, &cfg));
        phys.set_hover(true, Some(crate::model::PointF::new(0.0, 0.0)));
        phys.snap_to_target();
        let mut morph = phys.snapshot();
        morph.hover_amount = 1.0;
        let frame = layout::compute_layout(&media_state, &morph, &cfg, 120);
        let mut buf = PixelBuffer::new(
            frame.window_size_px.width.ceil() as u32,
            frame.window_size_px.height.ceil() as u32,
        );

        let cold_iters = 40;
        let t0 = Instant::now();
        for i in 0..cold_iters {
            renderer.shell_cache.clear();
            morph.cursor_glow_x = ((i as f32) * 0.13).sin();
            morph.cursor_glow_y = ((i as f32) * 0.17).cos();
            let _ = renderer.render(&mut buf, &media_state, &morph, &frame, &cfg);
        }
        let cold_ms = t0.elapsed().as_secs_f64() * 1000.0 / cold_iters as f64;

        let warm_iters = 200;
        let t1 = Instant::now();
        for i in 0..warm_iters {
            morph.cursor_glow_x = ((i as f32) * 0.13).sin();
            morph.cursor_glow_y = ((i as f32) * 0.17).cos();
            let _ = renderer.render(&mut buf, &media_state, &morph, &frame, &cfg);
        }
        let warm_media_ms = t1.elapsed().as_secs_f64() * 1000.0 / warm_iters as f64;
        let media_cache_kb = renderer.shell_cache.byte_len() as f64 / 1024.0;

        // 2. Compact pill warm cached shell + equalizer tick.
        let compact_state = rich_state(IslandMode::Compact);
        let mut phys_c = PhysicsEngine::new(&cfg);
        phys_c.set_target(&layout::target_for_mode(IslandMode::Compact, &compact_state, &cfg));
        phys_c.snap_to_target();
        let morph_c = phys_c.snapshot();
        let frame_c = layout::compute_layout(&compact_state, &morph_c, &cfg, 120);
        let mut buf_c = PixelBuffer::new(
            frame_c.window_size_px.width.ceil() as u32,
            frame_c.window_size_px.height.ceil() as u32,
        );
        let _ = renderer.render(&mut buf_c, &compact_state, &morph_c, &frame_c, &cfg);
        let t2 = Instant::now();
        for i in 0..warm_iters {
            let mut st = compact_state.clone();
            st.now_ms = 12_000 + i as u64 * 16;
            let _ = renderer.render(&mut buf_c, &st, &morph_c, &frame_c, &cfg);
        }
        let warm_compact_ms = t2.elapsed().as_secs_f64() * 1000.0 / warm_iters as f64;
        let compact_cache_kb = renderer.shell_cache.byte_len() as f64 / 1024.0;

        // 3. Telemetry warm cached shell + live sparkline.
        let mut tel_state = rich_state(IslandMode::Telemetry);
        let mut phys_t = PhysicsEngine::new(&cfg);
        phys_t.set_target(&layout::target_for_mode(IslandMode::Telemetry, &tel_state, &cfg));
        phys_t.snap_to_target();
        let morph_t = phys_t.snapshot();
        let frame_t = layout::compute_layout(&tel_state, &morph_t, &cfg, 120);
        let mut buf_t = PixelBuffer::new(
            frame_t.window_size_px.width.ceil() as u32,
            frame_t.window_size_px.height.ceil() as u32,
        );
        for s in 0..24u64 {
            tel_state.metrics.sampled_ms = 1000 + s * 1000;
            tel_state.metrics.cpu_percent = 20.0 + ((s as f32) * 0.6).sin().abs() * 55.0;
            let _ = renderer.render(&mut buf_t, &tel_state, &morph_t, &frame_t, &cfg);
        }
        let t3 = Instant::now();
        for _ in 0..warm_iters {
            let _ = renderer.render(&mut buf_t, &tel_state, &morph_t, &frame_t, &cfg);
        }
        let warm_tel_ms = t3.elapsed().as_secs_f64() * 1000.0 / warm_iters as f64;

        println!("=== render bench (125% DPI, release) ===");
        println!("ExpandedMedia cold shell : {cold_ms:.3} ms/frame");
        println!("ExpandedMedia warm hover : {warm_media_ms:.3} ms/frame  ({:.2}x speedup, cache {:.1} KiB)", cold_ms / warm_media_ms.max(1e-6), media_cache_kb);
        println!("Compact warm pill        : {warm_compact_ms:.3} ms/frame  (cache {:.1} KiB)", compact_cache_kb);
        println!("Telemetry warm sparkline : {warm_tel_ms:.3} ms/frame");
    }
}
