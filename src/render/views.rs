//! Cohesive architectural rust-glass mode views matching `layout::compute_layout` hit regions 1:1.
//!
//! Zero emojis, zero harsh gradients, zero allocations in hot paths.

use crate::config::{CompactStyle, Config, EqStyle, MaterialParams};
use crate::layout::LayoutFrame;
use crate::model::{
    ColorRgba, ControlId, IslandMode, IslandState, NotificationKind, RectF,
};
use crate::physics::MorphSnapshot;
use crate::render::PixelBuffer;
use crate::render::artwork::ArtworkCache;
use crate::render::icons::{Icon, draw_battery_icon, draw_icon};
use crate::render::material::{
    blend_over_straight, draw_hairline_h, draw_round_rect, is_light_material,
};
use crate::render::sdf::{sd_arc, sd_circle, sd_coverage, sd_segment};
use crate::render::text::{TextAlign, TextRenderer, TextStyle, TextWeight};

/// Fixed-capacity telemetry sparkline ring buffers (zero per-frame heap alloc).
pub const SPARK_CAP: usize = 36;

#[derive(Clone, Debug)]
pub struct SparkHistory {
    pub cpu: [f32; SPARK_CAP],
    pub ram: [f32; SPARK_CAP],
    pub net: [f32; SPARK_CAP],
    head: usize,
    len: usize,
    last_sampled_ms: u64,
}

impl Default for SparkHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl SparkHistory {
    pub fn new() -> Self {
        Self {
            cpu: [0.0; SPARK_CAP],
            ram: [0.0; SPARK_CAP],
            net: [0.0; SPARK_CAP],
            head: 0,
            len: 0,
            last_sampled_ms: 0,
        }
    }

    pub fn push(&mut self, cpu_pct: f32, ram_pct: f32, net_kbps: f32, sampled_ms: u64) {
        if sampled_ms != 0 && sampled_ms == self.last_sampled_ms {
            return;
        }
        self.last_sampled_ms = sampled_ms;
        self.cpu[self.head] = cpu_pct.clamp(0.0, 100.0) * 0.01;
        self.ram[self.head] = ram_pct.clamp(0.0, 100.0) * 0.01;
        // Soft log-ish normalization keeps both idle KB/s and busy MB/s readable.
        let net_norm = ((net_kbps.max(0.0) + 1.0).log10() / 4.5).clamp(0.0, 1.0);
        self.net[self.head] = net_norm;
        self.head = (self.head + 1) % SPARK_CAP;
        if self.len < SPARK_CAP {
            self.len += 1;
        }
    }

    /// Reads the `i`th oldest normalized value `[0.0, 1.0]` in `0..self.len`.
    #[inline]
    pub fn get(&self, series: &[f32; SPARK_CAP], i: usize) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let start = if self.len < SPARK_CAP { 0 } else { self.head };
        series[(start + i.min(self.len - 1)) % SPARK_CAP]
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }
}

pub struct ViewContext<'a> {
    pub buf: &'a mut PixelBuffer,
    pub state: &'a IslandState,
    pub morph: &'a MorphSnapshot,
    pub layout: &'a LayoutFrame,
    pub cfg: &'a Config,
    pub mat: &'a MaterialParams,
    pub text: &'a mut TextRenderer,
    pub artwork: &'a ArtworkCache,
    pub sparks: &'a SparkHistory,
    pub alpha: f32,
    pub u: f32,
    pub light: bool,
}

impl<'a> ViewContext<'a> {
    #[inline]
    fn hovered(&self, id: ControlId) -> bool {
        if let Some(cur) = self.state.cursor_local {
            self.layout
                .hits
                .iter()
                .rev()
                .find(|h| h.rect.contains(cur))
                .is_some_and(|h| h.id == id)
        } else {
            false
        }
    }

    #[inline]
    fn pressed(&self, id: ControlId) -> bool {
        self.state.pressed_control == Some(id)
    }

    #[inline]
    fn find_hit(&self, id: ControlId) -> Option<RectF> {
        self.layout.hits.iter().find(|h| h.id == id).map(|h| h.rect)
    }

    #[inline]
    fn surface_chip(&self, alpha_mul: f32) -> ColorRgba {
        if self.light {
            ColorRgba::new(0.08, 0.07, 0.06, 0.085 * alpha_mul * self.alpha)
        } else {
            ColorRgba::new(1.0, 0.96, 0.92, 0.065 * alpha_mul * self.alpha)
        }
    }

    #[inline]
    fn border_hairline(&self, alpha_mul: f32) -> ColorRgba {
        if self.light {
            ColorRgba::new(0.10, 0.09, 0.08, 0.18 * alpha_mul * self.alpha)
        } else {
            self.mat.rim.with_alpha(0.18 * alpha_mul * self.alpha)
        }
    }

    #[inline]
    fn text_pri(&self, a: f32) -> ColorRgba {
        self.mat.text_primary.with_alpha(a * self.alpha)
    }

    #[inline]
    fn text_sec(&self, a: f32) -> ColorRgba {
        self.mat.text_secondary.with_alpha(a * self.alpha)
    }

    #[inline]
    fn accent(&self, a: f32) -> ColorRgba {
        self.mat.accent.with_alpha(a * self.alpha)
    }
}

/// Dispatches rendering of the active `IslandMode` view into the pill surface.
#[allow(clippy::too_many_arguments)]
pub fn render_active_view(
    buf: &mut PixelBuffer,
    state: &IslandState,
    morph: &MorphSnapshot,
    layout: &LayoutFrame,
    cfg: &Config,
    mat: &MaterialParams,
    text: &mut TextRenderer,
    artwork: &ArtworkCache,
    sparks: &SparkHistory,
) {
    let alpha = morph.content_alpha.clamp(0.0, 1.0);
    if alpha <= 0.015 {
        return;
    }
    let u = layout.dpi_scale * cfg.layout.scale.clamp(0.75, 2.0);
    let mut ctx = ViewContext {
        buf,
        state,
        morph,
        layout,
        cfg,
        mat,
        text,
        artwork,
        sparks,
        alpha,
        u,
        light: is_light_material(mat),
    };

    let mode = if morph.active_mode == state.mode {
        state.mode
    } else {
        morph.active_mode
    };

    match mode {
        IslandMode::Hidden => {}
        IslandMode::Compact => draw_compact(&mut ctx),
        IslandMode::ExpandedMedia => {
            draw_expanded_header(&mut ctx, mode);
            draw_media_expanded(&mut ctx);
        }
        IslandMode::QuickControls => {
            draw_expanded_header(&mut ctx, mode);
            draw_quick_controls(&mut ctx);
        }
        IslandMode::Telemetry => {
            draw_expanded_header(&mut ctx, mode);
            draw_telemetry(&mut ctx);
        }
        IslandMode::Timer => {
            draw_expanded_header(&mut ctx, mode);
            draw_timer(&mut ctx);
        }
        IslandMode::Notification => draw_notification(&mut ctx),
        IslandMode::Clipboard => {
            draw_expanded_header(&mut ctx, mode);
            draw_clipboard(&mut ctx);
        }
        IslandMode::Shelf => {
            draw_expanded_header(&mut ctx, mode);
            draw_shelf(&mut ctx);
        }
        IslandMode::Notes => {
            draw_expanded_header(&mut ctx, mode);
            draw_notes(&mut ctx);
        }
        IslandMode::Launcher => {
            draw_expanded_header(&mut ctx, mode);
            draw_launcher(&mut ctx);
        }
    }
}

/// Compact idle pill or notch (optional live equalizer, inline volume HUD, clock, battery dot).
fn draw_compact(ctx: &mut ViewContext<'_>) {
    let u = ctx.u;
    let slots = ctx.layout.slots.clone();
    let pill = ctx.layout.pill_rect_px;
    if pill.height < 14.0 * u || pill.width < 60.0 * u {
        return;
    }

    // Transient inline audio volume HUD inside the compact pill!
    if ctx.state.now_ms > 0 && ctx.state.now_ms < ctx.state.audio_hud_until_ms {
        let vol = if ctx.state.audio.muted {
            0.0
        } else {
            ctx.state.audio.volume.clamp(0.0, 1.0)
        };
        let icon = volume_icon(ctx.state.audio.volume, ctx.state.audio.muted);
        let icon_cx = pill.x + 18.0 * u;
        let cy = pill.y + pill.height * 0.5;
        let ic = if ctx.state.audio.muted {
            ctx.text_sec(0.85)
        } else {
            ctx.accent(0.95)
        };
        draw_icon(ctx.buf, icon, icon_cx, cy, 13.0 * u, ic);

        let pct_w = 34.0 * u;
        let bar_x = icon_cx + 14.0 * u;
        let bar_w = (pill.right() - 12.0 * u - pct_w - bar_x).max(20.0 * u);
        let bar_h = 5.0 * u;
        let bar_rect = RectF::new(bar_x, cy - bar_h * 0.5, bar_w, bar_h);
        draw_slider_track(ctx.buf, bar_rect, vol, ctx.accent(0.96), ctx.surface_chip(1.8), ctx.light, u, false, false);

        let pct_str = if ctx.state.audio.muted {
            "MUTE".to_string()
        } else {
            format!("{}%", (vol * 100.0).round() as u32)
        };
        let pct_rect = RectF::new(pill.right() - 10.0 * u - pct_w, pill.y, pct_w, pill.height);
        ctx.text.draw_text(
            ctx.buf,
            &pct_str,
            pct_rect,
            TextStyle::new(10.5 * u, TextWeight::SemiBold, ctx.text_pri(0.92))
                .align(TextAlign::Right)
                .tabular(),
        );
        return;
    }

    let cy = pill.y + pill.height * 0.5;
    let cx = pill.x + pill.width * 0.5;
    let art_slot = slots.artwork;

    // Respect user's `CompactStyle` preference when not showing transient volume HUD.
    match ctx.cfg.layout.compact_style {
        CompactStyle::Minimal => {
            if ctx.state.media.is_playing() {
                draw_round_rect(
                    ctx.buf,
                    RectF::from_center(cx, cy, (28.0 * u).min(pill.width * 0.36), 3.0 * u),
                    1.5 * u,
                    ctx.accent(0.90),
                    None,
                );
            } else if ctx.state.power.charging {
                draw_glow_dot(ctx.buf, cx, cy, 3.0 * u, ColorRgba::from_rgb_u8(126, 198, 134).with_alpha(ctx.alpha), u);
            } else {
                draw_glow_dot(ctx.buf, cx, cy, 2.8 * u, ctx.accent(0.86), u);
            }
            draw_privacy_dots(ctx, pill.right() - 12.0 * u, cy);
            return;
        }
        CompactStyle::Clock => {
            let txt = if ctx.state.timer.running {
                format_mmss(ctx.state.timer.display_secs(ctx.state.now_ms))
            } else {
                ctx.state.compact_clock.clone()
            };
            if !txt.is_empty() {
                ctx.text.draw_text(
                    ctx.buf,
                    &txt,
                    pill.inset(10.0 * u, 0.0),
                    TextStyle::new(12.5 * u, TextWeight::SemiBold, ctx.text_pri(0.95))
                        .align(TextAlign::Center)
                        .tabular(),
                );
            }
            draw_privacy_dots(ctx, pill.right() - 12.0 * u, cy);
            return;
        }
        CompactStyle::Waveform => {
            let playing = ctx.state.media.is_playing();
            let eq_w = (46.0 * u).min(pill.width * 0.55);
            let eq_rect = RectF::from_center(cx, cy, eq_w, (14.0 * u).min(pill.height * 0.52));
            draw_equalizer(
                ctx.buf,
                eq_rect,
                ctx.state.now_ms,
                playing,
                ctx.accent(0.95),
                ctx.mat.rim.with_alpha(0.75 * ctx.alpha),
                7,
                ctx.mat.eq_style,
                u,
            );
            draw_privacy_dots(ctx, pill.right() - 12.0 * u, cy);
            return;
        }
        CompactStyle::Battery => {
            if let Some(pct) = ctx.state.power.percent {
                let fill = if pct <= 20 && !ctx.state.power.charging {
                    ColorRgba::from_rgb_u8(226, 98, 72).with_alpha(ctx.alpha)
                } else if ctx.state.power.charging {
                    ColorRgba::from_rgb_u8(126, 198, 134).with_alpha(ctx.alpha)
                } else {
                    ctx.text_pri(0.90)
                };
                draw_battery_icon(ctx.buf, cx - 22.0 * u, cy, 18.0 * u, pct as f32 / 100.0, ctx.text_sec(0.72), fill, ctx.state.power.charging);
                ctx.text.draw_text(
                    ctx.buf,
                    &format!("{pct}%"),
                    RectF::new(cx - 8.0 * u, pill.y, 44.0 * u, pill.height),
                    TextStyle::new(12.0 * u, TextWeight::SemiBold, ctx.text_pri(0.94))
                        .align(TextAlign::Left)
                        .tabular(),
                );
            } else {
                draw_icon(ctx.buf, Icon::Bolt, cx - 18.0 * u, cy, 13.0 * u, ctx.accent(0.92));
                ctx.text.draw_text(
                    ctx.buf,
                    "AC Power",
                    RectF::new(cx - 8.0 * u, pill.y, 58.0 * u, pill.height),
                    TextStyle::new(11.0 * u, TextWeight::Medium, ctx.text_pri(0.90)),
                );
            }
            draw_privacy_dots(ctx, pill.right() - 12.0 * u, cy);
            return;
        }
        CompactStyle::Full => {}
    }

    // Left micro-status: album art thumb / live equalizer / active timer ring / subtle rust dot.
    if ctx.state.media.has_media() && ctx.state.media.is_playing() {
        let eq_rect = RectF::from_center(
            art_slot.center().x,
            cy,
            (18.0 * u).min(art_slot.width),
            12.0 * u,
        );
        draw_equalizer(
            ctx.buf,
            eq_rect,
            ctx.state.now_ms,
            true,
            ctx.accent(0.95),
            ctx.mat.rim.with_alpha(0.75 * ctx.alpha),
            4,
            ctx.mat.eq_style,
            u,
        );
    } else if ctx.state.timer.running {
        let prog = ctx.state.timer.progress(ctx.state.now_ms);
        draw_progress_ring(
            ctx.buf,
            art_slot.center().x,
            cy,
            6.5 * u,
            1.8 * u,
            prog.max(0.08),
            ctx.surface_chip(2.2),
            ctx.accent(0.95),
        );
    } else if ctx.state.media.has_media() {
        if !ctx.artwork.draw(ctx.buf, art_slot.inset(1.0 * u, 1.0 * u), 5.0 * u, ctx.alpha) {
            draw_icon(ctx.buf, Icon::MusicNote, art_slot.center().x, cy, 12.0 * u, ctx.text_sec(0.88));
        }
    } else {
        // Understated warm oxidized-copper status ember dot (brand signature!).
        let dot_r = 3.2 * u;
        draw_glow_dot(ctx.buf, art_slot.center().x, cy, dot_r, ctx.accent(0.92), u);
    }

    // Center label: running timer -> playing media title -> idle clock -> paused media title.
    let showing_playing_title = !ctx.state.timer.running
        && ctx.state.media.is_playing()
        && !ctx.state.media.title.is_empty();
    let mid_text = if ctx.state.timer.running {
        format_mmss(ctx.state.timer.display_secs(ctx.state.now_ms))
    } else if showing_playing_title {
        ctx.state.media.title.clone()
    } else if ctx.cfg.behavior.show_clock_when_idle && !ctx.state.compact_clock.is_empty() {
        ctx.state.compact_clock.clone()
    } else if ctx.state.media.has_media() {
        ctx.state.media.title.clone()
    } else {
        String::new()
    };

    if !mid_text.is_empty() && slots.title.width > 12.0 * u {
        let font_size = if showing_playing_title { 10.8 * u } else { 12.0 * u };
        let style = TextStyle::new(
            font_size,
            if ctx.state.timer.running || showing_playing_title {
                TextWeight::SemiBold
            } else {
                TextWeight::Medium
            },
            ctx.text_pri(0.94),
        )
        .align(TextAlign::Center)
        .tabular();
        let center_rect = RectF::new(
            pill.x + 28.0 * u,
            pill.y,
            (pill.width - 56.0 * u).max(0.0),
            pill.height,
        );
        ctx.text.draw_text(ctx.buf, &mid_text, center_rect, style);
    }

    // Right micro-indicator: privacy dots + battery/muted/toast indicator.
    let trail = slots.trailing_badge;
    let mut right_edge = trail.right() - 10.0 * u;
    if ctx.cfg.modules.privacy_dots && (ctx.state.privacy.mic_active || ctx.state.privacy.camera_active) {
        draw_privacy_dots(ctx, right_edge, cy);
        let dots = u8::from(ctx.state.privacy.mic_active) + u8::from(ctx.state.privacy.camera_active);
        right_edge -= (dots as f32) * 9.0 * u + 4.0 * u;
    }
    if ctx.state.audio.muted {
        draw_icon(ctx.buf, Icon::SpeakerMute, right_edge, cy, 12.0 * u, ctx.text_sec(0.8));
    } else if let Some(pct) = ctx.state.power.percent {
        let fill = if pct <= 20 && !ctx.state.power.charging {
            ColorRgba::from_rgb_u8(226, 98, 72).with_alpha(ctx.alpha)
        } else if ctx.state.power.charging {
            ColorRgba::from_rgb_u8(126, 198, 134).with_alpha(ctx.alpha)
        } else {
            ctx.text_pri(0.86)
        };
        draw_battery_icon(
            ctx.buf,
            right_edge - 1.0 * u,
            cy,
            15.0 * u,
            pct as f32 / 100.0,
            ctx.text_sec(0.62),
            fill,
            ctx.state.power.charging,
        );
    } else if ctx.state.toast_count > 0 {
        draw_glow_dot(ctx.buf, right_edge + 2.0 * u, cy, 2.8 * u, ctx.accent(0.85), u);
    }
}

/// iOS-style Mic (amber `#F59E0B`) & Camera (green `#22C55E`) privacy indicator dots.
fn draw_privacy_dots(ctx: &mut ViewContext<'_>, right_cx: f32, cy: f32) {
    if !ctx.cfg.modules.privacy_dots {
        return;
    }
    let u = ctx.u;
    let mut x = right_cx;
    if ctx.state.privacy.camera_active {
        let green = ColorRgba::from_rgb_u8(34, 197, 94).with_alpha(0.96 * ctx.alpha);
        draw_glow_dot(ctx.buf, x, cy, 3.0 * u, green, u);
        x -= 9.0 * u;
    }
    if ctx.state.privacy.mic_active {
        let amber = ColorRgba::from_rgb_u8(245, 158, 11).with_alpha(0.96 * ctx.alpha);
        draw_glow_dot(ctx.buf, x, cy, 3.0 * u, amber, u);
    }
}

/// Top tab bar & Pin/Settings/Close utility buttons matching `layout::build_expanded_header` 1:1.
fn draw_expanded_header(ctx: &mut ViewContext<'_>, active_mode: IslandMode) {
    let u = ctx.u;
    let hits = ctx.layout.hits.clone();

    for hit in hits {
        match hit.id {
            ControlId::Tab(tab_mode) => {
                let is_active = tab_mode == active_mode;
                let is_hov = ctx.hovered(hit.id);
                let fill = if is_active {
                    ctx.accent(if ctx.light { 0.22 } else { 0.28 })
                } else if is_hov {
                    ctx.surface_chip(1.5)
                } else {
                    ColorRgba::TRANSPARENT
                };
                let border = if is_active {
                    Some((ctx.accent(0.45), 1.0 * u))
                } else {
                    None
                };
                if fill.a > 0.002 || border.is_some() {
                    draw_round_rect(ctx.buf, hit.rect, hit.rect.height * 0.5, fill, border);
                }
                let tc = if is_active {
                    ctx.text_pri(0.98)
                } else if is_hov {
                    ctx.text_pri(0.84)
                } else {
                    ctx.text_sec(0.76)
                };
                if hit.rect.width >= 38.0 * u {
                    ctx.text.draw_text(
                        ctx.buf,
                        tab_mode.short_label(),
                        hit.rect,
                        TextStyle::new(9.5 * u, if is_active { TextWeight::SemiBold } else { TextWeight::Medium }, tc)
                            .align(TextAlign::Center),
                    );
                } else {
                    draw_icon(
                        ctx.buf,
                        tab_icon(tab_mode),
                        hit.rect.center().x,
                        hit.rect.center().y,
                        11.0 * u,
                        tc,
                    );
                }
            }
            ControlId::PinToggle => {
                let pinned = ctx.state.expanded_pinned;
                let hov = ctx.hovered(hit.id);
                if pinned || hov {
                    draw_round_rect(
                        ctx.buf,
                        hit.rect,
                        hit.rect.height * 0.5,
                        if pinned { ctx.accent(0.26) } else { ctx.surface_chip(1.3) },
                        None,
                    );
                }
                draw_icon(
                    ctx.buf,
                    if pinned { Icon::PinFilled } else { Icon::Pin },
                    hit.rect.center().x,
                    hit.rect.center().y,
                    11.0 * u,
                    if pinned { ctx.accent(0.98) } else { ctx.text_sec(0.78) },
                );
            }
            ControlId::OpenSettings => {
                if ctx.hovered(hit.id) {
                    draw_round_rect(ctx.buf, hit.rect, hit.rect.height * 0.5, ctx.surface_chip(1.4), None);
                }
                draw_icon(
                    ctx.buf,
                    Icon::SettingsGear,
                    hit.rect.center().x,
                    hit.rect.center().y,
                    11.5 * u,
                    if ctx.hovered(hit.id) { ctx.text_pri(0.95) } else { ctx.text_sec(0.78) },
                );
            }
            ControlId::CloseOverlay => {
                if ctx.hovered(hit.id) {
                    draw_round_rect(ctx.buf, hit.rect, hit.rect.height * 0.5, ctx.surface_chip(1.5), None);
                }
                draw_icon(
                    ctx.buf,
                    Icon::Close,
                    hit.rect.center().x,
                    hit.rect.center().y,
                    10.0 * u,
                    if ctx.hovered(hit.id) { ctx.text_pri(0.95) } else { ctx.text_sec(0.78) },
                );
            }
            _ => {}
        }
    }

    let hdr = ctx.layout.slots.header_bar;
    draw_hairline_h(
        ctx.buf,
        hdr.x,
        hdr.right(),
        hdr.bottom() + 4.0 * u,
        ctx.border_hairline(0.65),
        1.0 * u.max(0.75),
    );
}

fn draw_media_expanded(ctx: &mut ViewContext<'_>) {
    let u = ctx.u;
    let slots = ctx.layout.slots.clone();
    let media = &ctx.state.media;

    // Album art squircle with subtle recessed plate when missing.
    let art_rect = slots.artwork;
    let art_r = 12.0 * u;
    if !ctx.artwork.draw(ctx.buf, art_rect, art_r, ctx.alpha) {
        draw_round_rect(
            ctx.buf,
            art_rect,
            art_r,
            ctx.surface_chip(1.4),
            Some((ctx.border_hairline(0.9), 1.0 * u)),
        );
        draw_icon(
            ctx.buf,
            Icon::MusicNote,
            art_rect.center().x,
            art_rect.center().y,
            art_rect.width * 0.42,
            ctx.accent(0.78),
        );
    }

    // Track metadata with crisp ellipsis truncation.
    let title = if media.title.is_empty() {
        "Nothing Playing"
    } else {
        media.title.as_str()
    };
    let subtitle = if !media.artist.is_empty() {
        if !media.app_id.is_empty() {
            format!("{}  ·  {}", media.artist, short_app_name(&media.app_id))
        } else {
            media.artist.clone()
        }
    } else if media.has_media() {
        short_app_name(&media.app_id).to_string()
    } else {
        "Start playback in any app".to_string()
    };

    ctx.text.draw_text(
        ctx.buf,
        title,
        slots.title,
        TextStyle::new(13.5 * u, TextWeight::SemiBold, ctx.text_pri(0.98)),
    );
    ctx.text.draw_text(
        ctx.buf,
        &subtitle,
        slots.subtitle,
        TextStyle::new(10.8 * u, TextWeight::Regular, ctx.text_sec(0.84)),
    );

    // Live liquid equalizer visualizer matching user's `EqStyle`.
    draw_equalizer(
        ctx.buf,
        slots.trailing_badge.inset(2.0 * u, 3.0 * u),
        ctx.state.now_ms,
        media.is_playing(),
        ctx.accent(0.95),
        ctx.mat.rim.with_alpha(0.65 * ctx.alpha),
        5,
        ctx.mat.eq_style,
        u,
    );

    // Interactive seek progress bar + tabular elapsed / duration timestamps.
    let prog = media.progress(ctx.state.now_ms);
    let seek_rect = slots.progress_bar;
    let time_w = 30.0 * u;
    let track_h = 4.5 * u;
    let track_cy = seek_rect.center().y;
    let track_rect = RectF::new(
        seek_rect.x + time_w,
        track_cy - track_h * 0.5,
        (seek_rect.width - time_w * 2.0).max(16.0 * u),
        track_h,
    );
    draw_slider_track(
        ctx.buf,
        track_rect,
        prog,
        ctx.accent(0.96),
        ctx.surface_chip(1.8),
        ctx.light,
        u,
        ctx.hovered(ControlId::MediaSeekBar),
        ctx.pressed(ControlId::MediaSeekBar),
    );
    if media.duration_secs > 0.5 {
        let elapsed = format_mmss(media.interpolated_position_secs(ctx.state.now_ms));
        let total = format_mmss(media.duration_secs);
        let t_style = TextStyle::new(9.0 * u, TextWeight::Medium, ctx.text_sec(0.76)).tabular();
        ctx.text.draw_text(
            ctx.buf,
            &elapsed,
            RectF::new(seek_rect.x, seek_rect.y, time_w - 4.0 * u, seek_rect.height),
            t_style,
        );
        ctx.text.draw_text(
            ctx.buf,
            &total,
            RectF::new(seek_rect.right() - time_w + 4.0 * u, seek_rect.y, time_w - 4.0 * u, seek_rect.height),
            t_style.align(TextAlign::Right),
        );
    }

    // Transport buttons matching `layout::hits` 1:1.
    let is_playing = media.is_playing();
    let muted = ctx.state.audio.muted;
    let vol = ctx.state.audio.volume;
    for (id, icon, primary) in [
        (ControlId::MediaPrev, Icon::Prev, false),
        (ControlId::MediaPlayPause, if is_playing { Icon::Pause } else { Icon::Play }, true),
        (ControlId::MediaNext, Icon::Next, false),
        (ControlId::VolumeMute, volume_icon(vol, muted), false),
    ] {
        let Some(rect) = ctx.find_hit(id) else {
            continue;
        };
        let hov = ctx.hovered(id);
        let prs = ctx.pressed(id);
        if primary {
            let fill = if prs {
                ctx.accent(0.78)
            } else if hov {
                ctx.accent(0.96)
            } else {
                ctx.accent(0.84)
            };
            draw_round_rect(
                ctx.buf,
                rect,
                rect.height * 0.5,
                fill,
                Some((ctx.mat.rim.with_alpha(0.42 * ctx.alpha), 1.0 * u)),
            );
            draw_icon(
                ctx.buf,
                icon,
                rect.center().x,
                rect.center().y,
                rect.height * 0.44,
                ColorRgba::WHITE.with_alpha(0.98 * ctx.alpha),
            );
        } else {
            if hov || prs {
                draw_round_rect(
                    ctx.buf,
                    rect,
                    rect.height * 0.5,
                    ctx.surface_chip(if prs { 2.2 } else { 1.4 }),
                    None,
                );
            }
            draw_icon(
                ctx.buf,
                icon,
                rect.center().x,
                rect.center().y,
                rect.height * 0.48,
                if hov { ctx.text_pri(0.98) } else { ctx.text_pri(0.82) },
            );
        }
    }

    // Optional Lyrics toggle chip matching `layout.hits`.
    let has_lyrics = !ctx.state.lyrics.lines.is_empty() || ctx.state.lyrics.loading;
    if let Some(lr) = ctx.find_hit(ControlId::LyricsToggle) {
        let hov = ctx.hovered(ControlId::LyricsToggle);
        draw_round_rect(
            ctx.buf,
            lr,
            lr.height * 0.5,
            if has_lyrics {
                ctx.accent(0.24)
            } else if hov {
                ctx.surface_chip(1.7)
            } else {
                ctx.surface_chip(0.95)
            },
            Some((if has_lyrics { ctx.accent(0.50) } else { ctx.border_hairline(0.6) }, 1.0 * u)),
        );
        draw_icon(
            ctx.buf,
            Icon::Lyrics,
            lr.center().x,
            lr.center().y,
            (11.5 * u).min(lr.height * 0.56),
            if has_lyrics { ctx.accent(0.98) } else { ctx.text_sec(0.80) },
        );
    }

    // Clean synced lyric line + upcoming muted line when available in `slots.list_area`.
    let lyric_area = slots.list_area;
    if ctx.cfg.modules.lyrics && lyric_area.height >= 14.0 * u && lyric_area.width >= 60.0 * u {
        let pos_ms = (media.interpolated_position_secs(ctx.state.now_ms) * 1000.0) as u64;
        if let Some(idx) = ctx.state.lyrics.active_index.or_else(|| ctx.state.lyrics.active_line_at(pos_ms)) {
            if let Some(cur) = ctx.state.lyrics.lines.get(idx) {
                let h1 = if lyric_area.height >= 26.0 * u { lyric_area.height * 0.54 } else { lyric_area.height };
                ctx.text.draw_text(
                    ctx.buf,
                    &cur.text,
                    RectF::new(lyric_area.x, lyric_area.y, lyric_area.width, h1),
                    TextStyle::new(10.0 * u, TextWeight::Medium, ctx.accent(0.96)).align(TextAlign::Center),
                );
                if lyric_area.height >= 26.0 * u
                    && let Some(next) = ctx.state.lyrics.lines.get(idx + 1)
                {
                    ctx.text.draw_text(
                        ctx.buf,
                        &next.text,
                        RectF::new(lyric_area.x, lyric_area.y + h1, lyric_area.width, lyric_area.height - h1),
                        TextStyle::new(9.0 * u, TextWeight::Regular, ctx.text_sec(0.66)).align(TextAlign::Center),
                    );
                }
            }
        } else if ctx.state.lyrics.loading {
            ctx.text.draw_text(
                ctx.buf,
                "Loading lyrics…",
                lyric_area,
                TextStyle::new(9.5 * u, TextWeight::Regular, ctx.text_sec(0.66)).align(TextAlign::Center),
            );
        }
    }
}

fn draw_quick_controls(ctx: &mut ViewContext<'_>) {
    let u = ctx.u;
    let slots = ctx.layout.slots.clone();
    let audio = &ctx.state.audio;
    let power = &ctx.state.power;

    // Mute toggle button.
    if let Some(mute_rect) = ctx.find_hit(ControlId::VolumeMute) {
        let hov = ctx.hovered(ControlId::VolumeMute);
        draw_round_rect(
            ctx.buf,
            mute_rect,
            mute_rect.height * 0.5,
            if audio.muted {
                ctx.accent(0.26)
            } else if hov {
                ctx.surface_chip(1.8)
            } else {
                ctx.surface_chip(1.1)
            },
            Some((ctx.border_hairline(if audio.muted { 1.0 } else { 0.65 }), 1.0 * u)),
        );
        draw_icon(
            ctx.buf,
            volume_icon(audio.volume, audio.muted),
            mute_rect.center().x,
            mute_rect.center().y,
            13.5 * u,
            if audio.muted { ctx.accent(0.96) } else { ctx.text_pri(0.92) },
        );
    }

    // Tactile glass master volume slider.
    let val = if audio.muted { 0.0 } else { audio.volume.clamp(0.0, 1.0) };
    let bar_h = 8.0 * u;
    let bar = RectF::new(
        slots.progress_bar.x,
        slots.progress_bar.center().y - bar_h * 0.5,
        slots.progress_bar.width,
        bar_h,
    );
    draw_slider_track(
        ctx.buf,
        bar,
        val,
        if audio.muted { ctx.text_sec(0.55) } else { ctx.accent(0.95) },
        ctx.surface_chip(1.8),
        ctx.light,
        u,
        ctx.hovered(ControlId::VolumeSlider),
        ctx.pressed(ControlId::VolumeSlider),
    );

    let pct_str = if audio.muted {
        "MUTE".to_string()
    } else {
        format!("{}%", (val * 100.0).round() as u32)
    };
    ctx.text.draw_text(
        ctx.buf,
        &pct_str,
        slots.primary_value,
        TextStyle::new(13.0 * u, TextWeight::SemiBold, ctx.text_pri(0.95))
            .align(TextAlign::Right)
            .tabular(),
    );

    let has_mixer_rows = cfg_has_mixer_rows(ctx);
    let has_dev_chips = ctx.cfg.modules.audio_switcher
        && !ctx.state.audio_devices.is_empty()
        && ctx.find_hit(ControlId::AudioDeviceSelect(0)).is_some();

    // Audio Output Device Switcher chips matching `layout.hits` (`slots.trailing_badge`).
    if has_dev_chips {
        for (i, dev) in ctx.state.audio_devices.iter().enumerate() {
            let Some(rect) = ctx.find_hit(ControlId::AudioDeviceSelect(i)) else {
                continue;
            };
            let hov = ctx.hovered(ControlId::AudioDeviceSelect(i));
            draw_round_rect(
                ctx.buf,
                rect,
                rect.height * 0.5,
                if dev.is_default {
                    ctx.accent(0.28)
                } else if hov {
                    ctx.surface_chip(1.8)
                } else {
                    ctx.surface_chip(0.95)
                },
                Some((
                    if dev.is_default { ctx.accent(0.55) } else { ctx.border_hairline(0.60) },
                    1.0 * u,
                )),
            );
            ctx.text.draw_text(
                ctx.buf,
                &dev.name,
                rect.inset(6.0 * u, 0.0),
                TextStyle::new(
                    9.0 * u,
                    if dev.is_default { TextWeight::SemiBold } else { TextWeight::Regular },
                    if dev.is_default { ctx.text_pri(0.98) } else { ctx.text_sec(0.84) },
                )
                .align(TextAlign::Center),
            );
        }
    }

    if has_mixer_rows {
        // Per-App Volume Mixer rows (label cleanly between `AppMuteToggle` and pure `AppVolumeSlider`).
        for (i, sess) in ctx.state.app_sessions.iter().enumerate() {
            let mr_opt = ctx.find_hit(ControlId::AppMuteToggle(i));
            let sr_opt = ctx.find_hit(ControlId::AppVolumeSlider(i));
            if let Some(mr) = mr_opt {
                let hov = ctx.hovered(ControlId::AppMuteToggle(i));
                draw_round_rect(
                    ctx.buf,
                    mr,
                    mr.height * 0.5,
                    if sess.muted {
                        ctx.accent(0.25)
                    } else if hov {
                        ctx.surface_chip(1.6)
                    } else {
                        ctx.surface_chip(0.9)
                    },
                    None,
                );
                draw_icon(
                    ctx.buf,
                    volume_icon(sess.volume, sess.muted),
                    mr.center().x,
                    mr.center().y,
                    (10.0 * u).min(mr.height * 0.62),
                    if sess.muted { ctx.accent(0.95) } else { ctx.text_sec(0.85) },
                );
            }
            if let (Some(mr), Some(sr)) = (mr_opt, sr_opt) {
                let lx = mr.right() + 8.0 * u;
                let lw = (sr.x - 8.0 * u - lx).max(0.0);
                if lw > 12.0 * u {
                    ctx.text.draw_text(
                        ctx.buf,
                        &sess.name,
                        RectF::new(lx, sr.y, lw, sr.height),
                        TextStyle::new(9.5 * u, TextWeight::Medium, ctx.text_pri(0.88)),
                    );
                }
            }
            if let Some(sr) = sr_opt {
                let track_h = 5.0 * u;
                let bar = RectF::new(sr.x, sr.center().y - track_h * 0.5, sr.width, track_h);
                let val = if sess.muted { 0.0 } else { sess.volume.clamp(0.0, 1.0) };
                draw_slider_track(
                    ctx.buf,
                    bar,
                    val,
                    if sess.muted { ctx.text_sec(0.5) } else { ctx.accent(0.92) },
                    ctx.surface_chip(1.8),
                    ctx.light,
                    u,
                    ctx.hovered(ControlId::AppVolumeSlider(i)),
                    ctx.pressed(ControlId::AppVolumeSlider(i)),
                );
            }
        }
    } else if slots.list_area.height >= 28.0 * u {
        // Fallback / classic output device & battery/AC status card.
        draw_round_rect(
            ctx.buf,
            slots.list_area,
            10.0 * u,
            ctx.surface_chip(0.85),
            Some((ctx.border_hairline(0.55), 1.0 * u)),
        );
        let dev_rect = slots.title.inset(10.0 * u, 2.0 * u);
        ctx.text.draw_text(
            ctx.buf,
            &audio.device_name,
            RectF::new(dev_rect.x, slots.list_area.y + 4.0 * u, (slots.list_area.width - 110.0 * u).max(20.0 * u), 18.0 * u),
            TextStyle::new(11.0 * u, TextWeight::Medium, ctx.text_pri(0.90)),
        );
        let pwr_str = if let Some(pct) = power.percent {
            if power.charging {
                format!("Charging · {pct}%")
            } else if power.on_battery {
                if let Some(secs) = power.seconds_remaining {
                    format!("Battery · {pct}% · {}h {}m", secs / 3600, (secs % 3600) / 60)
                } else {
                    format!("Battery · {pct}%")
                }
            } else {
                format!("AC Power · {pct}%")
            }
        } else {
            "Desktop · AC Power".to_string()
        };
        ctx.text.draw_text(
            ctx.buf,
            &pwr_str,
            RectF::new(dev_rect.x, slots.list_area.y + 22.0 * u, (slots.list_area.width - 110.0 * u).max(20.0 * u), 16.0 * u),
            TextStyle::new(10.0 * u, TextWeight::Regular, ctx.text_sec(0.82)).tabular(),
        );

        let badge_cy = slots.list_area.center().y;
        let badge_cx = slots.list_area.right() - 26.0 * u;
        if let Some(pct) = power.percent {
            let fill = if power.charging {
                ColorRgba::from_rgb_u8(126, 198, 134).with_alpha(ctx.alpha)
            } else if pct <= 20 {
                ColorRgba::from_rgb_u8(226, 98, 72).with_alpha(ctx.alpha)
            } else {
                ctx.accent(0.95)
            };
            draw_battery_icon(ctx.buf, badge_cx, badge_cy, 22.0 * u, pct as f32 / 100.0, ctx.text_sec(0.68), fill, power.charging);
        } else {
            draw_icon(ctx.buf, Icon::Bolt, badge_cx, badge_cy, 15.0 * u, ctx.accent(0.88));
        }
    }
}

#[inline]
fn cfg_has_mixer_rows(ctx: &ViewContext<'_>) -> bool {
    ctx.cfg.modules.app_mixer
        && !ctx.state.app_sessions.is_empty()
        && ctx.find_hit(ControlId::AppMuteToggle(0)).is_some()
}

fn draw_telemetry(ctx: &mut ViewContext<'_>) {
    let u = ctx.u;
    let slots = ctx.layout.slots.clone();
    let m = &ctx.state.metrics;

    let cpu_card = slots.primary_value;
    let ram_card = slots.title;
    let net_card = slots.trailing_badge;

    let ram_sub = if m.ram_total_gb > 0.1 {
        format!("{:.1}/{:.0}G", m.ram_used_gb, m.ram_total_gb)
    } else {
        "Memory".to_string()
    };
    let net_val = format_rate(m.net_rx_kbps);
    let net_sub = format!("UP {}", format_rate(m.net_tx_kbps));

    let cards = [
        (cpu_card, Icon::Cpu, "CPU", format!("{:.0}%", m.cpu_percent.clamp(0.0, 100.0)), "Load".to_string(), &ctx.sparks.cpu, ctx.accent(0.95)),
        (ram_card, Icon::Ram, "RAM", format!("{:.0}%", m.ram_percent.clamp(0.0, 100.0)), ram_sub, &ctx.sparks.ram, ctx.mat.rim.with_alpha(0.92 * ctx.alpha)),
        (net_card, Icon::Wifi, "NET", net_val, net_sub, &ctx.sparks.net, ColorRgba::from_rgb_u8(138, 194, 158).with_alpha(ctx.alpha)),
    ];

    for (card, icon, label, val, sub, series, col) in cards {
        if card.width < 30.0 * u || card.height < 30.0 * u {
            continue;
        }
        draw_round_rect(
            ctx.buf,
            card,
            10.0 * u,
            ctx.surface_chip(0.9),
            Some((ctx.border_hairline(0.65), 1.0 * u)),
        );
        let pad = 8.0 * u;
        draw_icon(ctx.buf, icon, card.x + pad + 5.5 * u, card.y + pad + 5.5 * u, 11.0 * u, col);
        ctx.text.draw_text(
            ctx.buf,
            label,
            RectF::new(card.x + pad + 15.0 * u, card.y + pad - 1.0 * u, card.width - pad * 2.0 - 15.0 * u, 13.0 * u),
            TextStyle::new(9.5 * u, TextWeight::SemiBold, ctx.text_sec(0.80)),
        );
        ctx.text.draw_text(
            ctx.buf,
            &val,
            RectF::new(card.x + pad, card.y + pad + 14.0 * u, card.width - pad * 2.0, 22.0 * u),
            TextStyle::new(16.0 * u, TextWeight::SemiBold, ctx.text_pri(0.98)).tabular(),
        );
        ctx.text.draw_text(
            ctx.buf,
            &sub,
            RectF::new(card.x + pad, card.y + pad + 35.0 * u, card.width - pad * 2.0, 12.0 * u),
            TextStyle::new(8.8 * u, TextWeight::Regular, ctx.text_sec(0.72)).tabular(),
        );
        let spark_rect = RectF::new(
            card.x + pad,
            card.bottom() - pad - 24.0 * u,
            (card.width - pad * 2.0).max(8.0),
            24.0 * u,
        );
        draw_sparkline(ctx.buf, spark_rect, ctx.sparks, series, col, u);
    }
}

fn draw_timer(ctx: &mut ViewContext<'_>) {
    let u = ctx.u;
    let slots = ctx.layout.slots.clone();
    let timer = &ctx.state.timer;
    let secs = timer.display_secs(ctx.state.now_ms);
    let prog = timer.progress(ctx.state.now_ms);

    let ring_c = slots.artwork.center();
    let ring_r = (slots.artwork.width.min(slots.artwork.height) * 0.43).max(12.0 * u);
    draw_progress_ring(
        ctx.buf,
        ring_c.x,
        ring_c.y,
        ring_r,
        3.6 * u,
        prog,
        ctx.surface_chip(1.8),
        ctx.accent(0.96),
    );
    draw_icon(
        ctx.buf,
        if timer.is_stopwatch { Icon::Stopwatch } else { Icon::Timer },
        ring_c.x,
        ring_c.y,
        ring_r * 0.72,
        if timer.running { ctx.accent(0.96) } else { ctx.text_sec(0.84) },
    );

    ctx.text.draw_text(
        ctx.buf,
        &format_mmss(secs),
        slots.primary_value,
        TextStyle::new(26.0 * u, TextWeight::SemiBold, ctx.text_pri(0.98)).tabular(),
    );
    let status = if ctx.cfg.modules.pomodoro && ctx.state.pomodoro.enabled {
        format!(
            "{} · #{} {}",
            ctx.state.pomodoro.phase.label(),
            ctx.state.pomodoro.completed_sessions + 1,
            if timer.running { "· Running" } else { "· Paused" }
        )
    } else if timer.running {
        format!("{} · Running", timer.label)
    } else if timer.is_stopwatch {
        "Stopwatch · Paused".to_string()
    } else {
        format!("{} · Ready", timer.label)
    };
    ctx.text.draw_text(
        ctx.buf,
        &status,
        slots.subtitle,
        TextStyle::new(10.0 * u, TextWeight::Regular, ctx.text_sec(0.78)),
    );

    // Pomodoro toggle + skip controls matching `layout.hits`.
    if ctx.cfg.modules.pomodoro {
        if let Some(pr) = ctx.find_hit(ControlId::PomodoroToggle) {
            let active = ctx.state.pomodoro.enabled;
            let hov = ctx.hovered(ControlId::PomodoroToggle);
            draw_round_rect(
                ctx.buf,
                pr,
                pr.height * 0.5,
                if active { ctx.accent(0.28) } else if hov { ctx.surface_chip(1.7) } else { ctx.surface_chip(0.95) },
                Some((if active { ctx.accent(0.55) } else { ctx.border_hairline(0.60) }, 1.0 * u)),
            );
            ctx.text.draw_text(
                ctx.buf,
                "Pomo",
                pr,
                TextStyle::new(9.0 * u, TextWeight::SemiBold, if active { ctx.text_pri(0.98) } else { ctx.text_sec(0.82) })
                    .align(TextAlign::Center),
            );
        }
        if let Some(sr) = ctx.find_hit(ControlId::PomodoroSkip) {
            let hov = ctx.hovered(ControlId::PomodoroSkip);
            draw_round_rect(
                ctx.buf,
                sr,
                sr.height * 0.5,
                ctx.surface_chip(if hov { 1.8 } else { 1.0 }),
                Some((ctx.border_hairline(0.60), 1.0 * u)),
            );
            draw_icon(ctx.buf, Icon::SkipForward, sr.center().x, sr.center().y, (10.5 * u).min(sr.height * 0.56), ctx.text_pri(0.88));
        }
    }

    if let Some(sr) = ctx.find_hit(ControlId::TimerStartPause) {
        let hov = ctx.hovered(ControlId::TimerStartPause);
        draw_round_rect(
            ctx.buf,
            sr,
            sr.height * 0.5,
            ctx.accent(if hov { 0.96 } else { 0.84 }),
            Some((ctx.mat.rim.with_alpha(0.35 * ctx.alpha), 1.0 * u)),
        );
        ctx.text.draw_text(
            ctx.buf,
            if timer.running { "Pause" } else { "Start" },
            sr,
            TextStyle::new(10.5 * u, TextWeight::SemiBold, ColorRgba::WHITE.with_alpha(0.98 * ctx.alpha))
                .align(TextAlign::Center),
        );
    }
    if let Some(rr) = ctx.find_hit(ControlId::TimerReset) {
        let hov = ctx.hovered(ControlId::TimerReset);
        draw_round_rect(
            ctx.buf,
            rr,
            rr.height * 0.5,
            ctx.surface_chip(if hov { 1.9 } else { 1.1 }),
            Some((ctx.border_hairline(0.75), 1.0 * u)),
        );
        draw_icon(ctx.buf, Icon::Close, rr.center().x, rr.center().y, 10.0 * u, ctx.text_pri(0.86));
    }

    for &preset_secs in &[60u32, 300, 900, 1500] {
        let Some(pr) = ctx.find_hit(ControlId::TimerPreset(preset_secs)) else {
            continue;
        };
        let active = !timer.is_stopwatch && (timer.duration_secs - preset_secs as f64).abs() < 0.5;
        let hov = ctx.hovered(ControlId::TimerPreset(preset_secs));
        draw_round_rect(
            ctx.buf,
            pr,
            pr.height * 0.5,
            if active {
                ctx.accent(0.28)
            } else if hov {
                ctx.surface_chip(1.7)
            } else {
                ctx.surface_chip(0.9)
            },
            Some((
                if active { ctx.accent(0.55) } else { ctx.border_hairline(0.55) },
                1.0 * u,
            )),
        );
        let lbl = format!("{}m", preset_secs / 60);
        ctx.text.draw_text(
            ctx.buf,
            &lbl,
            pr,
            TextStyle::new(10.0 * u, TextWeight::Medium, if active { ctx.text_pri(0.98) } else { ctx.text_sec(0.84) })
                .align(TextAlign::Center)
                .tabular(),
        );
    }
}

fn draw_notification(ctx: &mut ViewContext<'_>) {
    let u = ctx.u;
    let slots = ctx.layout.slots.clone();
    let Some(notif) = ctx.state.notification.clone() else {
        draw_compact(ctx);
        return;
    };
    let kind_accent = notif
        .accent
        .unwrap_or_else(|| match notif.kind {
            NotificationKind::Error => ColorRgba::from_rgb_u8(226, 98, 72),
            NotificationKind::Battery => ColorRgba::from_rgb_u8(126, 198, 134),
            NotificationKind::TimerDone => ColorRgba::from_rgb_u8(240, 166, 92),
            _ => ctx.mat.accent,
        })
        .with_alpha(ctx.alpha);

    draw_round_rect(
        ctx.buf,
        slots.artwork,
        12.0 * u,
        kind_accent.mul_alpha(0.20),
        Some((kind_accent.mul_alpha(0.42), 1.0 * u)),
    );
    let icon = match notif.kind {
        NotificationKind::Media => Icon::MusicNote,
        NotificationKind::Volume => volume_icon(ctx.state.audio.volume, ctx.state.audio.muted),
        NotificationKind::Battery => Icon::Bolt,
        NotificationKind::TimerDone => Icon::Bell,
        NotificationKind::Clipboard => Icon::Clipboard,
        NotificationKind::System => Icon::Activity,
        NotificationKind::Error => Icon::Close,
        NotificationKind::Info => Icon::Check,
    };
    draw_icon(ctx.buf, icon, slots.artwork.center().x, slots.artwork.center().y, 17.0 * u, kind_accent);

    ctx.text.draw_text(
        ctx.buf,
        &notif.title,
        slots.title,
        TextStyle::new(12.5 * u, TextWeight::SemiBold, ctx.text_pri(0.98)),
    );
    if !notif.body.is_empty() {
        ctx.text.draw_text(
            ctx.buf,
            &notif.body,
            slots.subtitle,
            TextStyle::new(10.5 * u, TextWeight::Regular, ctx.text_sec(0.84)),
        );
    }
    if let Some(p) = notif.progress {
        draw_slider_track(
            ctx.buf,
            slots.progress_bar,
            p.clamp(0.0, 1.0),
            kind_accent,
            ctx.surface_chip(1.8),
            ctx.light,
            u,
            false,
            false,
        );
    }
    if let Some(dr) = ctx.find_hit(ControlId::NotificationDismiss) {
        if ctx.hovered(ControlId::NotificationDismiss) {
            draw_round_rect(ctx.buf, dr, dr.height * 0.5, ctx.surface_chip(1.6), None);
        }
        draw_icon(ctx.buf, Icon::Close, dr.center().x, dr.center().y, 9.5 * u, ctx.text_sec(0.80));
    }
}

fn draw_clipboard(ctx: &mut ViewContext<'_>) {
    let u = ctx.u;
    let slots = ctx.layout.slots.clone();
    let count = ctx.state.clipboard.len();
    let hdr = if count == 0 {
        "Clipboard empty".to_string()
    } else {
        format!("Recent clips ({count})")
    };
    ctx.text.draw_text(
        ctx.buf,
        &hdr,
        slots.title,
        TextStyle::new(10.5 * u, TextWeight::Medium, ctx.text_sec(0.82)).tabular(),
    );
    if let Some(cr) = ctx.find_hit(ControlId::ClipboardClear) {
        let hov = ctx.hovered(ControlId::ClipboardClear);
        draw_round_rect(
            ctx.buf,
            cr,
            cr.height * 0.5,
            ctx.surface_chip(if hov { 1.8 } else { 0.9 }),
            Some((ctx.border_hairline(0.65), 1.0 * u)),
        );
        ctx.text.draw_text(
            ctx.buf,
            "Clear",
            cr,
            TextStyle::new(9.5 * u, TextWeight::Medium, ctx.text_pri(0.86)).align(TextAlign::Center),
        );
    }
    for (i, entry) in ctx.state.clipboard.iter().take(4).enumerate() {
        let Some(rr) = ctx.find_hit(ControlId::ClipboardCopy(i)) else {
            continue;
        };
        let hov = ctx.hovered(ControlId::ClipboardCopy(i));
        draw_round_rect(
            ctx.buf,
            rr,
            8.0 * u,
            ctx.surface_chip(if hov { 1.7 } else { 0.8 }),
            Some((ctx.border_hairline(if hov { 0.9 } else { 0.5 }), 1.0 * u)),
        );
        let text_x = rr.x + if entry.pinned { 20.0 * u } else { 10.0 * u };
        if entry.pinned {
            draw_glow_dot(ctx.buf, rr.x + 11.0 * u, rr.center().y, 2.5 * u, ctx.accent(0.95), u);
        }
        ctx.text.draw_text(
            ctx.buf,
            &entry.preview,
            RectF::new(text_x, rr.y, (rr.right() - 10.0 * u - text_x).max(0.0), rr.height),
            TextStyle::new(10.8 * u, TextWeight::Regular, ctx.text_pri(0.92)),
        );
    }
}

fn draw_shelf(ctx: &mut ViewContext<'_>) {
    let u = ctx.u;
    let slots = ctx.layout.slots.clone();
    let count = ctx.state.shelf_items.len();
    let hdr = if count == 0 {
        "File Shelf".to_string()
    } else {
        format!("Stashed files ({count})")
    };
    ctx.text.draw_text(
        ctx.buf,
        &hdr,
        slots.title,
        TextStyle::new(10.5 * u, TextWeight::Medium, ctx.text_sec(0.84)).tabular(),
    );
    if let Some(cr) = ctx.find_hit(ControlId::ShelfClear) {
        let hov = ctx.hovered(ControlId::ShelfClear);
        draw_round_rect(
            ctx.buf,
            cr,
            cr.height * 0.5,
            ctx.surface_chip(if hov { 1.8 } else { 0.9 }),
            Some((ctx.border_hairline(0.65), 1.0 * u)),
        );
        ctx.text.draw_text(
            ctx.buf,
            "Clear",
            cr,
            TextStyle::new(9.5 * u, TextWeight::Medium, ctx.text_pri(0.86)).align(TextAlign::Center),
        );
    }

    if count == 0 {
        let drop_rect = slots.list_area;
        if drop_rect.height >= 20.0 * u && drop_rect.width >= 60.0 * u {
            draw_round_rect(
                ctx.buf,
                drop_rect,
                12.0 * u,
                ctx.surface_chip(0.55),
                Some((ctx.border_hairline(0.95), 1.0 * u)),
            );
            draw_icon(
                ctx.buf,
                Icon::FileDoc,
                drop_rect.center().x,
                drop_rect.center().y - 10.0 * u,
                18.0 * u,
                ctx.text_sec(0.55),
            );
            ctx.text.draw_text(
                ctx.buf,
                "Drop files to stash",
                RectF::new(drop_rect.x, drop_rect.center().y + 2.0 * u, drop_rect.width, 18.0 * u),
                TextStyle::new(10.5 * u, TextWeight::Medium, ctx.text_sec(0.76)).align(TextAlign::Center),
            );
        }
        return;
    }

    for (i, item) in ctx.state.shelf_items.iter().enumerate() {
        let Some(open_r) = ctx.find_hit(ControlId::ShelfOpen(i)) else {
            continue;
        };
        let hov = ctx.hovered(ControlId::ShelfOpen(i));
        let row_bg = if hov { ctx.surface_chip(1.7) } else { ctx.surface_chip(0.85) };
        draw_round_rect(
            ctx.buf,
            open_r,
            8.0 * u,
            row_bg,
            Some((ctx.border_hairline(if hov { 0.9 } else { 0.5 }), 1.0 * u)),
        );
        draw_icon(
            ctx.buf,
            if item.is_dir { Icon::Folder } else { Icon::FileDoc },
            open_r.x + 12.0 * u,
            open_r.center().y,
            12.0 * u,
            if item.is_dir { ctx.accent(0.90) } else { ctx.text_pri(0.82) },
        );
        ctx.text.draw_text(
            ctx.buf,
            &item.name,
            RectF::new(open_r.x + 24.0 * u, open_r.y, (open_r.width - 28.0 * u).max(0.0), open_r.height),
            TextStyle::new(10.4 * u, TextWeight::Regular, ctx.text_pri(0.92)),
        );

        if let Some(rr) = ctx.find_hit(ControlId::ShelfReveal(i)) {
            let rh = ctx.hovered(ControlId::ShelfReveal(i));
            if rh {
                draw_round_rect(ctx.buf, rr, 6.0 * u, ctx.surface_chip(1.6), None);
            }
            draw_icon(ctx.buf, Icon::Folder, rr.center().x, rr.center().y, 10.0 * u, ctx.text_sec(if rh { 0.98 } else { 0.72 }));
        }
        if let Some(xr) = ctx.find_hit(ControlId::ShelfRemove(i)) {
            let xh = ctx.hovered(ControlId::ShelfRemove(i));
            if xh {
                draw_round_rect(ctx.buf, xr, 6.0 * u, ctx.surface_chip(1.6), None);
            }
            draw_icon(ctx.buf, Icon::Close, xr.center().x, xr.center().y, 9.0 * u, ctx.text_sec(if xh { 0.98 } else { 0.72 }));
        }
    }
}

fn draw_notes(ctx: &mut ViewContext<'_>) {
    let u = ctx.u;
    let slots = ctx.layout.slots.clone();
    let chars = ctx.state.scratchpad_text.chars().count();
    ctx.text.draw_text(
        ctx.buf,
        &format!("Scratchpad · {chars} chars"),
        slots.title,
        TextStyle::new(10.2 * u, TextWeight::Medium, ctx.text_sec(0.82)).tabular(),
    );

    for (id, label) in [(ControlId::ScratchpadCopy, "Copy"), (ControlId::ScratchpadClear, "Clear")] {
        if let Some(br) = ctx.find_hit(id) {
            let hov = ctx.hovered(id);
            draw_round_rect(
                ctx.buf,
                br,
                br.height * 0.5,
                ctx.surface_chip(if hov { 1.8 } else { 0.95 }),
                Some((ctx.border_hairline(0.65), 1.0 * u)),
            );
            ctx.text.draw_text(
                ctx.buf,
                label,
                br,
                TextStyle::new(9.2 * u, TextWeight::Medium, ctx.text_pri(0.88)).align(TextAlign::Center),
            );
        }
    }

    let box_r = ctx.find_hit(ControlId::ScratchpadInput).unwrap_or(slots.list_area);
    if box_r.width >= 24.0 * u && box_r.height >= 18.0 * u {
        let hov = ctx.hovered(ControlId::ScratchpadInput);
        draw_round_rect(
            ctx.buf,
            box_r,
            10.0 * u,
            ctx.surface_chip(if hov { 1.15 } else { 0.85 }),
            Some((if hov { ctx.accent(0.45) } else { ctx.border_hairline(0.65) }, 1.0 * u)),
        );
        let pad = 10.0 * u;
        let inner = box_r.inset(pad, 6.0 * u);
        if ctx.state.scratchpad_text.is_empty() {
            ctx.text.draw_text(
                ctx.buf,
                "Click to type a quick note…",
                inner,
                TextStyle::new(10.5 * u, TextWeight::Regular, ctx.text_sec(0.60)),
            );
        } else {
            // Render up to 3 crisp lines inside the scratchpad card.
            let line_h = 16.0 * u;
            let max_lines = (inner.height / line_h).floor().max(1.0) as usize;
            for (li, line) in ctx.state.scratchpad_text.lines().take(max_lines).enumerate() {
                let ly = inner.y + li as f32 * line_h;
                ctx.text.draw_text(
                    ctx.buf,
                    line,
                    RectF::new(inner.x, ly, inner.width, line_h),
                    TextStyle::new(10.5 * u, TextWeight::Regular, ctx.text_pri(0.94)),
                );
            }
        }
    }
}

fn draw_launcher(ctx: &mut ViewContext<'_>) {
    let u = ctx.u;
    for (i, item) in ctx.state.launcher.iter().take(8).enumerate() {
        let Some(rect) = ctx.find_hit(ControlId::LauncherRun(i)) else {
            continue;
        };
        let hov = ctx.hovered(ControlId::LauncherRun(i));
        let prs = ctx.pressed(ControlId::LauncherRun(i));
        draw_round_rect(
            ctx.buf,
            rect,
            12.0 * u,
            ctx.surface_chip(if prs { 2.1 } else if hov { 1.65 } else { 0.95 }),
            Some((
                if hov { ctx.accent(0.55) } else { ctx.border_hairline(0.65) },
                1.0 * u,
            )),
        );
        let icon = Icon::from_launcher_key(&item.icon_key);
        let ic_y = rect.y + rect.height * 0.39;
        draw_icon(
            ctx.buf,
            icon,
            rect.center().x,
            ic_y,
            (18.0 * u).min(rect.height * 0.38),
            if hov { ctx.accent(0.98) } else { ctx.text_pri(0.90) },
        );
        let lbl_rect = RectF::new(
            rect.x + 4.0 * u,
            rect.bottom() - 22.0 * u,
            (rect.width - 8.0 * u).max(0.0),
            18.0 * u,
        );
        ctx.text.draw_text(
            ctx.buf,
            &item.label,
            lbl_rect,
            TextStyle::new(10.0 * u, TextWeight::Medium, ctx.text_pri(0.90)).align(TextAlign::Center),
        );
    }

    // Compact Quick Utilities strip (`Lock`, `Sleep`, `DND`, `Pick`, `OCR`).
    let utils = [
        (ControlId::UtilLock, Icon::Lock, "Lock", false),
        (ControlId::UtilSleep, Icon::Moon, "Sleep", false),
        (ControlId::UtilDnd, Icon::Bell, "DND", ctx.state.dnd_active),
        (ControlId::UtilColorPicker, Icon::Dropper, "Pick", false),
        (ControlId::UtilOcr, Icon::ScanText, "OCR", false),
    ];
    for (id, icon, label, active) in utils {
        let Some(rect) = ctx.find_hit(id) else {
            continue;
        };
        let hov = ctx.hovered(id);
        draw_round_rect(
            ctx.buf,
            rect,
            rect.height * 0.5,
            if active {
                ctx.accent(0.28)
            } else if hov {
                ctx.surface_chip(1.75)
            } else {
                ctx.surface_chip(0.90)
            },
            Some((if active { ctx.accent(0.55) } else { ctx.border_hairline(0.60) }, 1.0 * u)),
        );
        let ic_col = if active { ctx.accent(0.98) } else if hov { ctx.text_pri(0.96) } else { ctx.text_sec(0.84) };
        if rect.width >= 48.0 * u {
            draw_icon(ctx.buf, icon, rect.x + 11.0 * u, rect.center().y, 10.5 * u, ic_col);
            ctx.text.draw_text(
                ctx.buf,
                label,
                RectF::new(rect.x + 19.0 * u, rect.y, (rect.width - 23.0 * u).max(0.0), rect.height),
                TextStyle::new(9.0 * u, TextWeight::Medium, if active { ctx.text_pri(0.98) } else { ctx.text_pri(0.84) }),
            );
        } else {
            draw_icon(ctx.buf, icon, rect.center().x, rect.center().y, 11.0 * u, ic_col);
        }
        // Subtle color swatch dot on `Pick` button when `last_picked_color` is populated.
        if id == ControlId::UtilColorPicker
            && let Some(ref hex) = ctx.state.last_picked_color
            && let Some(swatch) = ColorRgba::from_hex(hex)
        {
            draw_round_rect(
                ctx.buf,
                RectF::from_center(rect.right() - 7.0 * u, rect.center().y, 6.0 * u, 6.0 * u),
                3.0 * u,
                swatch.with_alpha(ctx.alpha),
                Some((ctx.border_hairline(0.8), 0.75 * u)),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Reusable tactile SDF micro-widgets
// ---------------------------------------------------------------------------

/// Tactile glass slider track with live accent fill & optional specular thumb knob.
#[allow(clippy::too_many_arguments)]
fn draw_slider_track(
    buf: &mut PixelBuffer,
    rect: RectF,
    value: f32,
    fill_color: ColorRgba,
    track_color: ColorRgba,
    light: bool,
    u: f32,
    hovered: bool,
    pressed: bool,
) {
    let v = value.clamp(0.0, 1.0);
    let r = rect.height * 0.5;
    draw_round_rect(buf, rect, r, track_color, None);
    if v > 0.005 {
        let fw = (rect.width * v).max(rect.height.min(rect.width));
        let fill_rect = RectF::new(rect.x, rect.y, fw, rect.height);
        draw_round_rect(buf, fill_rect, r, fill_color, None);
    }
    if hovered || pressed || rect.height >= 6.5 * u {
        let knob_r = (rect.height * 0.72 + if pressed { 1.4 * u } else if hovered { 0.8 * u } else { 0.0 })
            .max(3.5 * u);
        let kx = (rect.x + rect.width * v).clamp(rect.x + r, rect.right() - r);
        let ky = rect.center().y;
        let knob_rect = RectF::from_center(kx, ky, knob_r * 2.0, knob_r * 2.0);
        let k_fill = if light {
            ColorRgba::from_rgb_u8(255, 255, 255).with_alpha(0.96 * fill_color.a.max(0.5))
        } else {
            ColorRgba::from_rgb_u8(250, 244, 238).with_alpha(0.96 * fill_color.a.max(0.5))
        };
        draw_round_rect(
            buf,
            knob_rect,
            knob_r,
            k_fill,
            Some((ColorRgba::new(0.0, 0.0, 0.0, 0.22 * k_fill.a), 1.0 * u)),
        );
    }
}

/// Smooth SDF circular progress ring with rounded caps.
#[allow(clippy::too_many_arguments)]
fn draw_progress_ring(
    buf: &mut PixelBuffer,
    cx: f32,
    cy: f32,
    radius: f32,
    thick: f32,
    progress: f32,
    track: ColorRgba,
    fill: ColorRgba,
) {
    let half_t = thick * 0.5;
    let pad = half_t + 2.0;
    let x0 = (cx - radius - pad).floor().max(0.0) as i32;
    let y0 = (cy - radius - pad).floor().max(0.0) as i32;
    let x1 = (cx + radius + pad).ceil().min(buf.width as f32) as i32;
    let y1 = (cy + radius + pad).ceil().min(buf.height as f32) as i32;
    let bw = buf.width as usize;
    let sweep = progress.clamp(0.0, 1.0) * std::f32::consts::TAU;
    let start = -std::f32::consts::FRAC_PI_2;

    let min_r = (radius - half_t - 1.5).max(0.0);
    let max_r = radius + half_t + 1.5;
    let min_r2 = min_r * min_r;
    let max_r2 = max_r * max_r;

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let dy = py - cy;
        let dy2 = dy * dy;
        let row = y as usize * bw;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let dx = px - cx;
            let d2 = dx * dx + dy2;
            if d2 < min_r2 || d2 > max_r2 {
                continue;
            }
            let dist = d2.sqrt();
            let td = (dist - radius).abs() - half_t;
            let tcov = sd_coverage(td);
            let mut p = buf.pixels[row + x as usize];
            if tcov > 0.002 {
                p = blend_over_straight(p, track, tcov);
            }
            if sweep > 0.005 {
                let fd = sd_arc(px, py, cx, cy, radius, half_t, start, sweep);
                let fcov = sd_coverage(fd);
                if fcov > 0.002 {
                    p = blend_over_straight(p, fill, fcov);
                }
            }
            buf.pixels[row + x as usize] = p;
        }
    }
}

/// Live organic equalizer visualizer (`Bars`, `Wave`, `Dots`, `Minimal`) reacting gently to `now_ms`.
#[allow(clippy::too_many_arguments)]
fn draw_equalizer(
    buf: &mut PixelBuffer,
    rect: RectF,
    now_ms: u64,
    playing: bool,
    primary: ColorRgba,
    secondary: ColorRgba,
    bars: usize,
    style: EqStyle,
    u: f32,
) {
    if bars == 0 || rect.width < 6.0 || rect.height < 4.0 {
        return;
    }
    let t = (now_ms as f32) * 0.0042;
    match style {
        EqStyle::Bars => {
            let gap = (2.2 * u).max(1.0);
            let bw = ((rect.width - gap * (bars - 1) as f32) / bars as f32).max(1.5);
            for i in 0..bars {
                let fi = i as f32;
                let level = eq_level(t, fi, playing);
                let bh = (rect.height * level).max(bw);
                let bx = rect.x + (bw + gap) * fi;
                let by = rect.y + (rect.height - bh) * 0.5;
                let col = primary.lerp(secondary, fi / (bars.max(2) - 1) as f32 * 0.45);
                draw_round_rect(buf, RectF::new(bx, by, bw, bh), bw * 0.5, col, None);
            }
        }
        EqStyle::Dots => {
            let gap = (2.6 * u).max(1.2);
            let d = ((rect.width - gap * (bars - 1) as f32) / bars as f32)
                .clamp(2.2 * u, (rect.height * 0.46).max(2.2 * u));
            let travel = (rect.height - d).max(0.0);
            let total_w = d * bars as f32 + gap * (bars - 1) as f32;
            let start_x = rect.x + (rect.width - total_w) * 0.5;
            for i in 0..bars {
                let fi = i as f32;
                let level = eq_level(t, fi, playing);
                let cx = start_x + (d + gap) * fi + d * 0.5;
                let cy = rect.bottom() - d * 0.5 - level * travel * 0.88;
                let col = primary.lerp(secondary, fi / (bars.max(2) - 1) as f32 * 0.40);
                draw_glow_dot(buf, cx, cy, d * 0.5, col, u * 0.65);
            }
        }
        EqStyle::Wave => {
            let segs = 12usize;
            let cy = rect.center().y;
            let amp = if playing { rect.height * 0.40 } else { rect.height * 0.12 };
            let stroke_r = (1.15 * u).clamp(0.85, 2.0);
            let mut px = [0.0f32; 13];
            let mut py = [0.0f32; 13];
            for i in 0..=segs {
                let u_t = i as f32 / segs as f32;
                px[i] = rect.x + u_t * rect.width;
                let env = (u_t * std::f32::consts::PI).sin();
                let wave = (u_t * 6.5 - t * 1.45).sin() * 0.7 + (u_t * 11.0 + t * 1.9).cos() * 0.3;
                py[i] = cy + wave * amp * env;
            }
            let x0 = (rect.x - stroke_r - 1.0).floor().max(0.0) as i32;
            let y0 = (rect.y - stroke_r - 1.0).floor().max(0.0) as i32;
            let x1 = (rect.right() + stroke_r + 1.0).ceil().min(buf.width as f32) as i32;
            let y1 = (rect.bottom() + stroke_r + 1.0).ceil().min(buf.height as f32) as i32;
            let bw = buf.width as usize;
            let inv_w = 1.0 / rect.width.max(1.0);
            for y in y0..y1 {
                let fy = y as f32 + 0.5;
                let row = y as usize * bw;
                for x in x0..x1 {
                    let fx = x as f32 + 0.5;
                    let mut min_d = f32::INFINITY;
                    let si = (((fx - rect.x) * inv_w) * segs as f32).floor().clamp(0.0, (segs - 1) as f32) as usize;
                    let lo = si.saturating_sub(1);
                    let hi = (si + 2).min(segs);
                    for s in lo..hi {
                        min_d = min_d.min(sd_segment(fx, fy, px[s], py[s], px[s + 1], py[s + 1]));
                    }
                    let cov = sd_coverage(min_d - stroke_r);
                    if cov > 0.002 {
                        let col = primary.lerp(secondary, ((fx - rect.x) * inv_w).clamp(0.0, 1.0) * 0.45);
                        buf.pixels[row + x as usize] =
                            blend_over_straight(buf.pixels[row + x as usize], col, cov);
                    }
                }
            }
        }
        EqStyle::Minimal => {
            let pulse = if playing {
                0.42 + 0.54 * ((t * 1.65).sin() * 0.5 + 0.5)
            } else {
                0.38
            };
            let w = (rect.width * pulse).max(4.0 * u);
            let h = (2.6 * u).max(2.0);
            draw_round_rect(
                buf,
                RectF::from_center(rect.center().x, rect.center().y, w, h),
                h * 0.5,
                primary.with_alpha(primary.a * (if playing { 0.96 } else { 0.60 })),
                None,
            );
        }
    }
}

#[inline]
fn eq_level(t: f32, fi: f32, playing: bool) -> f32 {
    if playing {
        let w1 = (t * (1.25 + fi * 0.22) + fi * 1.15).sin() * 0.5 + 0.5;
        let w2 = (t * (2.1 - fi * 0.14) + fi * 2.4).cos() * 0.5 + 0.5;
        (0.24 + 0.72 * (w1 * 0.65 + w2 * 0.35)).clamp(0.18, 1.0)
    } else {
        0.22 + (fi * 1.1).sin().abs() * 0.14
    }
}

/// Thin anti-aliased sparkline with subtle gradient area wash & leading dot, strictly clipped to `rect`.
fn draw_sparkline(
    buf: &mut PixelBuffer,
    rect: RectF,
    history: &SparkHistory,
    series: &[f32; SPARK_CAP],
    color: ColorRgba,
    u: f32,
) {
    if rect.width < 6.0 || rect.height < 6.0 {
        return;
    }
    let n = history.len();
    if n < 2 {
        // Subtle flat baseline when telemetry has not yet accumulated 2 samples.
        draw_hairline_h(buf, rect.x, rect.right(), rect.bottom() - 2.0 * u, color.mul_alpha(0.32), 1.0 * u);
        return;
    }

    let x1 = rect.right().ceil().min(buf.width as f32) as i32;
    let y1 = rect.bottom().ceil().min(buf.height as f32) as i32;
    let bw = buf.width as usize;
    let step_x = rect.width / (SPARK_CAP - 1).max(1) as f32;
    let offset_x = rect.right() - step_x * (n - 1) as f32;
    let stroke_r = (0.85 * u).clamp(0.65, 1.4);

    // Precompute sample points on stack (zero heap alloc!) and track tight vertical bound.
    let mut pts_x = [0.0f32; SPARK_CAP];
    let mut pts_y = [0.0f32; SPARK_CAP];
    let mut min_y = rect.bottom();
    for i in 0..n {
        let val = history.get(series, i).clamp(0.0, 1.0);
        pts_x[i] = offset_x + i as f32 * step_x;
        let py = rect.bottom() - 2.0 * u - val * (rect.height - 4.0 * u);
        pts_y[i] = py;
        if py < min_y {
            min_y = py;
        }
    }
    let y0 = (min_y - stroke_r - 1.5).floor().max(rect.y).max(0.0) as i32;
    let x0 = (pts_x[0] - stroke_r - 1.0).floor().max(rect.x).max(0.0) as i32;

    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        let row = py as usize * bw;
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            if fx < pts_x[0] - stroke_r {
                continue;
            }
            // Locate nearest segment horizontally.
            let seg = (((fx - offset_x) / step_x).floor() as isize).clamp(0, (n - 2) as isize) as usize;
            let ax = pts_x[seg];
            let ay = pts_y[seg];
            let bx = pts_x[seg + 1];
            let by = pts_y[seg + 1];

            let mut p = buf.pixels[row + px as usize];
            // Soft area wash beneath interpolated line.
            if fx >= pts_x[0] && fx <= pts_x[n - 1] {
                let t = ((fx - ax) / (bx - ax).max(1e-4)).clamp(0.0, 1.0);
                let ly = ay + (by - ay) * t;
                if fy >= ly {
                    let depth = 1.0 - ((fy - ly) / (rect.bottom() - ly).max(1.0)).clamp(0.0, 1.0);
                    p = blend_over_straight(p, color, depth * depth * 0.19);
                }
            }

            // Crisp AA stroke against neighboring segments for continuous joins.
            let mut min_d = sd_segment(fx, fy, ax, ay, bx, by);
            if seg > 0 && fx - ax < stroke_r + 1.5 {
                min_d = min_d.min(sd_segment(fx, fy, pts_x[seg - 1], pts_y[seg - 1], ax, ay));
            }
            if seg + 2 < n && bx - fx < stroke_r + 1.5 {
                min_d = min_d.min(sd_segment(fx, fy, bx, by, pts_x[seg + 2], pts_y[seg + 2]));
            }
            let cov = sd_coverage(min_d - stroke_r);
            if cov > 0.002 {
                p = blend_over_straight(p, color, cov * 0.92);
            }
            buf.pixels[row + px as usize] = p;
        }
    }

    // Crisp leading peak dot on latest sample.
    let lx = pts_x[n - 1];
    let ly = pts_y[n - 1];
    draw_glow_dot(buf, lx, ly, (1.9 * u).max(1.5), color, u);
}

/// Subtle warm ember/status dot with restrained soft halo.
fn draw_glow_dot(buf: &mut PixelBuffer, cx: f32, cy: f32, r: f32, color: ColorRgba, u: f32) {
    let halo_r = r + 3.0 * u;
    let x0 = (cx - halo_r).floor().max(0.0) as i32;
    let y0 = (cy - halo_r).floor().max(0.0) as i32;
    let x1 = (cx + halo_r).ceil().min(buf.width as f32) as i32;
    let y1 = (cy + halo_r).ceil().min(buf.height as f32) as i32;
    let bw = buf.width as usize;

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row = y as usize * bw;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d = sd_circle(px, py, cx, cy, r);
            let mut p = buf.pixels[row + x as usize];
            if d > 0.0 && d < halo_r - r {
                let t = 1.0 - d / (halo_r - r);
                p = blend_over_straight(p, color, t * t * 0.24);
            }
            let cov = sd_coverage(d);
            if cov > 0.002 {
                p = blend_over_straight(p, color, cov);
            }
            buf.pixels[row + x as usize] = p;
        }
    }
}

fn volume_icon(vol: f32, muted: bool) -> Icon {
    if muted || vol <= 0.005 {
        Icon::SpeakerMute
    } else if vol < 0.45 {
        Icon::SpeakerLow
    } else {
        Icon::SpeakerHigh
    }
}

fn tab_icon(mode: IslandMode) -> Icon {
    match mode {
        IslandMode::ExpandedMedia => Icon::MusicNote,
        IslandMode::QuickControls => Icon::SpeakerHigh,
        IslandMode::Telemetry => Icon::Activity,
        IslandMode::Timer => Icon::Timer,
        IslandMode::Clipboard => Icon::Clipboard,
        IslandMode::Shelf => Icon::Folder,
        IslandMode::Notes => Icon::Note,
        IslandMode::Launcher => Icon::Terminal,
        _ => Icon::ChevronRight,
    }
}

fn short_app_name(app_id: &str) -> &str {
    let base = app_id.rsplit(['\\', '/', '!']).next().unwrap_or(app_id);
    base.strip_suffix(".exe").unwrap_or(base)
}

fn format_mmss(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

fn format_rate(kbps: f32) -> String {
    let k = kbps.max(0.0);
    if k >= 1024.0 {
        format!("{:.1}M", k / 1024.0)
    } else if k >= 100.0 {
        format!("{:.0}K", k)
    } else {
        format!("{:.1}K", k)
    }
}
