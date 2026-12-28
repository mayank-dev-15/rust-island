//! Logical-to-physical DPI-aware multi-monitor layout, mode sizing, and exact
//! rounded-rect/squircle hit-testing (owned by `liquid`).
//!
//! Coordinates contract:
//! - `IslandTarget` and `MorphSnapshot` are in **logical pixels (96 DPI basis)**.
//! - `LayoutFrame::pill_rect_px`, `LayoutFrame::slots`, and `LayoutFrame::hits`
//!   are in **window-local physical pixels** matching `PixelBuffer`.
//! - `compute_window_placement` returns virtual-desktop **physical pixels**.

use crate::config::{AnchorHorizontal, Config, MonitorTarget, PillStyle};
use crate::model::{
    ControlId, HitRegion, IslandMode, IslandState, MonitorInfo, PointF, RectF, SizeF,
};
use crate::physics::MorphSnapshot;

/// Target logical geometry for a given `IslandMode`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IslandTarget {
    pub mode: IslandMode,
    pub size: SizeF,
    pub radius: f32,
    pub offset_x: f32,
    pub offset_y: f32,
}

/// Named content rectangles in window-local **physical pixels** for the renderer.
#[derive(Clone, Debug, Default)]
pub struct ContentSlots {
    pub header_bar: RectF,
    pub tab_bar: RectF,
    pub body: RectF,
    pub artwork: RectF,
    pub title: RectF,
    pub subtitle: RectF,
    pub progress_bar: RectF,
    pub controls_row: RectF,
    pub primary_value: RectF,
    pub list_area: RectF,
    pub trailing_badge: RectF,
}

/// Complete layout frame computed once per render pass.
#[derive(Clone, Debug)]
pub struct LayoutFrame {
    /// Required host window client size in physical pixels (includes shadow/glow/overshoot margin).
    pub window_size_px: SizeF,
    pub dpi_scale: f32,
    pub pill_rect_logical: RectF,
    pub pill_rect_px: RectF,
    pub corner_radius_px: f32,
    pub hits: Vec<HitRegion>,
    pub slots: ContentSlots,
}

/// Safely converts a Win32 DPI value into a scale factor (`96 -> 1.0`, `120 -> 1.25`, etc.).
#[inline]
pub fn monitor_dpi_scale(dpi: u32) -> f32 {
    (dpi.clamp(48, 480) as f32) / 96.0
}

/// Selects the target monitor according to `MonitorTarget`, safely falling back
/// to the primary (or first available) monitor if an index is disconnected.
pub fn select_monitor<'a>(
    monitors: &'a [MonitorInfo],
    target: MonitorTarget,
    cursor_px: Option<PointF>,
) -> Option<&'a MonitorInfo> {
    if monitors.is_empty() {
        return None;
    }
    let primary = || {
        monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| monitors.first())
    };
    match target {
        MonitorTarget::Primary => primary(),
        MonitorTarget::Index(idx) => monitors
            .iter()
            .find(|m| m.index == idx)
            .or_else(|| monitors.get(idx))
            .or_else(primary),
        MonitorTarget::Cursor => {
            if let Some(pt) = cursor_px
                && pt.x.is_finite()
                && pt.y.is_finite()
            {
                if let Some(hit) = monitors.iter().find(|m| m.bounds_px.contains(pt)) {
                    return Some(hit);
                }
                monitors
                    .iter()
                    .min_by(|a, b| {
                        let ac = a.bounds_px.center();
                        let bc = b.bounds_px.center();
                        let da = (ac.x - pt.x).hypot(ac.y - pt.y);
                        let db = (bc.x - pt.x).hypot(bc.y - pt.y);
                        da.total_cmp(&db)
                    })
                    .or_else(primary)
            } else {
                primary()
            }
        }
    }
}

/// Same as `select_monitor`, returning `MonitorInfo::default()` if list is empty.
pub fn select_monitor_or_default(
    monitors: &[MonitorInfo],
    target: MonitorTarget,
    cursor_px: Option<PointF>,
) -> MonitorInfo {
    select_monitor(monitors, target, cursor_px)
        .cloned()
        .unwrap_or_default()
}

/// Returns the ordered list of tab modes displayed in expanded header bars.
pub fn tab_modes_for_config(cfg: &Config, active_mode: IslandMode) -> Vec<IslandMode> {
    let candidates = [
        (IslandMode::ExpandedMedia, cfg.modules.media),
        (
            IslandMode::QuickControls,
            cfg.modules.audio || cfg.modules.power || cfg.modules.audio_switcher || cfg.modules.app_mixer,
        ),
        (IslandMode::Telemetry, cfg.modules.telemetry),
        (IslandMode::Timer, cfg.modules.timer || cfg.modules.pomodoro),
        (IslandMode::Clipboard, cfg.modules.clipboard),
        (IslandMode::Shelf, cfg.modules.file_shelf),
        (IslandMode::Notes, cfg.modules.scratchpad),
        (
            IslandMode::Launcher,
            cfg.modules.launcher || cfg.modules.quick_utils || cfg.modules.ocr,
        ),
    ];
    let mut tabs: Vec<IslandMode> = candidates
        .iter()
        .filter_map(|&(m, enabled)| if enabled { Some(m) } else { None })
        .collect();
    if active_mode.is_expanded()
        && !matches!(active_mode, IslandMode::Notification)
        && !tabs.contains(&active_mode)
    {
        tabs.insert(0, active_mode);
    }
    if tabs.is_empty() {
        tabs.push(IslandMode::ExpandedMedia);
    }
    tabs
}

/// Computes target logical size, corner radius, and anchor offset for `mode`.
pub fn target_for_mode(mode: IslandMode, state: &IslandState, cfg: &Config) -> IslandTarget {
    let s = cfg.layout.scale.clamp(0.75, 2.0);
    let base_r = cfg
        .material
        .corner_radius_override
        .unwrap_or(cfg.layout.corner_radius);
    let offset_y = match cfg.layout.style {
        PillStyle::NotchAttached => 0.0,
        PillStyle::FloatingPill => cfg.layout.offset_y * s,
    };
    let show_lyrics_strip =
        cfg.modules.lyrics && (!state.lyrics.lines.is_empty() || state.lyrics.loading);
    let media_h = cfg.layout.expanded_height + if show_lyrics_strip { 34.0 } else { 0.0 };
    let controls_h = match (cfg.modules.audio_switcher, cfg.modules.app_mixer) {
        (true, true) => 216.0,
        (true, false) => 168.0,
        (false, true) => 196.0,
        (false, false) => 138.0,
    };
    let launcher_h = if cfg.modules.quick_utils || cfg.modules.ocr {
        184.0
    } else {
        152.0
    };
    let (w, h, r) = match mode {
        IslandMode::Hidden => (cfg.layout.compact_width * 0.52, 6.0, 3.0),
        IslandMode::Compact => (
            cfg.layout.compact_width,
            cfg.layout.compact_height,
            base_r.min(cfg.layout.compact_height * 0.5),
        ),
        IslandMode::Notification => ((cfg.layout.expanded_width * 0.88).max(300.0), 78.0, 22.0),
        IslandMode::ExpandedMedia => (cfg.layout.expanded_width, media_h, 28.0),
        IslandMode::QuickControls => (cfg.layout.expanded_width, controls_h, 26.0),
        IslandMode::Telemetry => (cfg.layout.expanded_width, 150.0, 26.0),
        IslandMode::Timer => ((cfg.layout.expanded_width * 0.92).max(340.0), 148.0, 26.0),
        IslandMode::Clipboard => (cfg.layout.expanded_width, 196.0, 26.0),
        IslandMode::Shelf => (cfg.layout.expanded_width, 196.0, 26.0),
        IslandMode::Notes => (cfg.layout.expanded_width, 192.0, 26.0),
        IslandMode::Launcher => (cfg.layout.expanded_width, launcher_h, 26.0),
    };
    let final_r = cfg
        .material
        .corner_radius_override
        .unwrap_or(r)
        .clamp(0.0, h * 0.5)
        * s;

    IslandTarget {
        mode,
        size: SizeF::new(w * s, h * s),
        radius: final_r,
        offset_x: cfg.layout.offset_x * s,
        offset_y,
    }
}

/// Computes safe transparent margin (logical px) around the pill to guarantee
/// drop shadows, Fresnel glow, hover lift, and elastic bounce NEVER clip.
fn effective_margin_logical(cfg: &Config) -> f32 {
    let s = cfg.layout.scale.clamp(0.75, 2.0);
    let shadow_glow_min = 16.0 + cfg.material.shadow_strength.clamp(0.0, 1.0) * 10.0;
    let lift_min = cfg.physics.hover_lift.clamp(0.0, 8.0) + 6.0;
    cfg.layout.margin_px.max(shadow_glow_min).max(lift_min) * s
}

/// Computes full physical-pixel layout, named content slots, and disjoint hit regions.
pub fn compute_layout(
    state: &IslandState,
    morph: &MorphSnapshot,
    cfg: &Config,
    dpi: u32,
) -> LayoutFrame {
    let dpi_scale = monitor_dpi_scale(dpi);
    let s = cfg.layout.scale.clamp(0.75, 2.0);
    let u = s * dpi_scale; // 1 logical config unit -> physical px

    let margin_l = effective_margin_logical(cfg);
    let pill_w_l = (morph.width * morph.scale_x).max(16.0);
    let pill_h_l = (morph.height * morph.scale_y).max(6.0);

    // Extra breathing room inside the DIB for liquid slosh & drag pull.
    let slosh_pad_l = (morph.drag_offset_x.abs() + morph.slosh_offset.abs()).clamp(0.0, 48.0 * s);
    let drag_y_pad_l = morph.drag_offset_y.abs().clamp(0.0, 48.0 * s);

    let side_margin_l = margin_l + slosh_pad_l;
    let top_margin_l = match cfg.layout.style {
        PillStyle::NotchAttached => 0.0,
        PillStyle::FloatingPill => margin_l + drag_y_pad_l,
    };
    let bottom_margin_l = margin_l + drag_y_pad_l;

    let win_w_l = pill_w_l + side_margin_l * 2.0;
    let win_h_l = pill_h_l + top_margin_l + bottom_margin_l;

    let lift_l = match cfg.layout.style {
        PillStyle::NotchAttached => 0.0,
        PillStyle::FloatingPill => morph.hover_lift.clamp(0.0, top_margin_l * 0.5),
    };
    let shift_x_l = (morph.slosh_offset + morph.drag_offset_x).clamp(-slosh_pad_l, slosh_pad_l);
    let shift_y_l = morph.drag_offset_y.clamp(-drag_y_pad_l, drag_y_pad_l) - lift_l;

    let pill_rect_logical = RectF::new(
        side_margin_l + shift_x_l,
        top_margin_l + shift_y_l,
        pill_w_l,
        pill_h_l,
    );
    let pill_rect_px = RectF::new(
        pill_rect_logical.x * dpi_scale,
        pill_rect_logical.y * dpi_scale,
        pill_rect_logical.width * dpi_scale,
        pill_rect_logical.height * dpi_scale,
    );
    let corner_radius_px = (morph.radius * dpi_scale).clamp(0.0, pill_rect_px.height * 0.5);

    let mut slots = ContentSlots::default();
    // PillBody is always index 0 (lowest priority in reverse hit-test order).
    let mut hits = vec![HitRegion {
        id: ControlId::PillBody,
        rect: pill_rect_px,
        tooltip: None,
    }];

    let mode = if morph.active_mode == state.mode {
        state.mode
    } else {
        morph.active_mode
    };

    populate_mode_layout(mode, state, cfg, pill_rect_px, u, &mut slots, &mut hits);

    LayoutFrame {
        window_size_px: SizeF::new((win_w_l * dpi_scale).ceil(), (win_h_l * dpi_scale).ceil()),
        dpi_scale,
        pill_rect_logical,
        pill_rect_px,
        corner_radius_px,
        hits,
        slots,
    }
}

/// Builds the common top header bar (tab pills + Pin / Settings / Close utility icons)
/// for expanded modes and returns the remaining body rectangle beneath it.
fn build_expanded_header(
    mode: IslandMode,
    cfg: &Config,
    pill: RectF,
    u: f32,
    slots: &mut ContentSlots,
    hits: &mut Vec<HitRegion>,
) -> RectF {
    let pad_x = 14.0 * u;
    let pad_top = 10.0 * u;
    let pad_bot = 12.0 * u;
    let inner = RectF::new(
        pill.x + pad_x,
        pill.y + pad_top,
        (pill.width - pad_x * 2.0).max(0.0),
        (pill.height - pad_top - pad_bot).max(0.0),
    );
    let header_h = (22.0 * u).min(inner.height);
    let header = RectF::new(inner.x, inner.y, inner.width, header_h);
    slots.header_bar = header;

    // Right-side utility buttons (Close, Settings, Pin) — disjoint from tab strip.
    let util_btn = (20.0 * u).min(header_h);
    let util_gap = 4.0 * u;
    let util_total = util_btn * 3.0 + util_gap * 2.0;
    let util_x0 = (header.right() - util_total).max(header.x);
    let util_y = header.y + (header_h - util_btn) * 0.5;

    let pin_rect = RectF::new(util_x0, util_y, util_btn, util_btn);
    let settings_rect = RectF::new(util_x0 + util_btn + util_gap, util_y, util_btn, util_btn);
    let close_rect = RectF::new(
        util_x0 + (util_btn + util_gap) * 2.0,
        util_y,
        util_btn,
        util_btn,
    );

    if util_x0 > header.x + 24.0 * u {
        hits.push(HitRegion {
            id: ControlId::PinToggle,
            rect: pin_rect,
            tooltip: Some("Pin expanded"),
        });
        hits.push(HitRegion {
            id: ControlId::OpenSettings,
            rect: settings_rect,
            tooltip: Some("Settings"),
        });
        hits.push(HitRegion {
            id: ControlId::CloseOverlay,
            rect: close_rect,
            tooltip: Some("Collapse"),
        });
    }

    // Left-side tab strip occupying strictly the space before utility buttons.
    let tab_bar_w = (util_x0 - header.x - 8.0 * u).max(0.0);
    let tab_bar = RectF::new(header.x, header.y, tab_bar_w, header_h);
    slots.tab_bar = tab_bar;

    let tabs = tab_modes_for_config(cfg, mode);
    if !tabs.is_empty() && tab_bar.width >= 32.0 * u {
        let max_tabs = tabs.len();
        let gap = if max_tabs > 6 { 3.0 * u } else { 4.0 * u };
        let tab_w = ((tab_bar.width - gap * (max_tabs.saturating_sub(1) as f32))
            / max_tabs as f32)
            .clamp(22.0 * u, 60.0 * u);
        let tab_h = (20.0 * u).min(tab_bar.height);
        let tab_y = tab_bar.y + (tab_bar.height - tab_h) * 0.5;
        let mut x = tab_bar.x;
        for tab_mode in tabs {
            if x + tab_w > tab_bar.right() + 0.5 {
                break;
            }
            hits.push(HitRegion {
                id: ControlId::Tab(tab_mode),
                rect: RectF::new(x, tab_y, tab_w, tab_h),
                tooltip: Some(tab_mode.short_label()),
            });
            x += tab_w + gap;
        }
    }

    let body_top = header.bottom() + 8.0 * u;
    let body = RectF::new(
        inner.x,
        body_top,
        inner.width,
        (inner.bottom() - body_top).max(0.0),
    );
    slots.body = body;
    body
}

fn populate_mode_layout(
    mode: IslandMode,
    state: &IslandState,
    cfg: &Config,
    pill: RectF,
    u: f32,
    slots: &mut ContentSlots,
    hits: &mut Vec<HitRegion>,
) {
    match mode {
        IslandMode::Hidden => {
            slots.body = pill;
        }
        IslandMode::Compact => {
            let pad_x = 11.0 * u;
            let inner = pill.inset(pad_x, 4.0 * u);
            slots.body = inner;
            slots.header_bar = inner;
            let icon_s = (20.0 * u).min(inner.height);
            let badge_w = (44.0 * u).min(inner.width * 0.32);
            let mid_x = inner.x + icon_s + 8.0 * u;
            let mid_w = (inner.right() - badge_w - 6.0 * u - mid_x).max(0.0);

            slots.artwork = RectF::new(inner.x, inner.y + (inner.height - icon_s) * 0.5, icon_s, icon_s);
            slots.title = RectF::new(mid_x, inner.y, mid_w, inner.height);
            slots.trailing_badge = RectF::new(inner.right() - badge_w, inner.y, badge_w, inner.height);
        }
        IslandMode::Notification => {
            let inner = pill.inset(14.0 * u, 10.0 * u);
            slots.body = inner;
            let art_s = (42.0 * u).min(inner.height);
            let dismiss_s = (22.0 * u).min(inner.height);
            let art_y = inner.y + (inner.height - art_s) * 0.5;
            slots.artwork = RectF::new(inner.x, art_y, art_s, art_s);

            let dismiss_rect = RectF::new(
                inner.right() - dismiss_s,
                inner.y + (inner.height - dismiss_s) * 0.5,
                dismiss_s,
                dismiss_s,
            );
            slots.trailing_badge = dismiss_rect;
            hits.push(HitRegion {
                id: ControlId::NotificationDismiss,
                rect: dismiss_rect,
                tooltip: Some("Dismiss"),
            });

            let text_x = slots.artwork.right() + 10.0 * u;
            let text_w = (dismiss_rect.x - 8.0 * u - text_x).max(0.0);
            let title_h = (20.0 * u).min(inner.height * 0.42);
            let sub_h = (16.0 * u).min(inner.height * 0.34);
            slots.title = RectF::new(text_x, inner.y + 2.0 * u, text_w, title_h);
            slots.subtitle = RectF::new(text_x, slots.title.bottom() + 2.0 * u, text_w, sub_h);
            slots.progress_bar = RectF::new(
                text_x,
                (inner.bottom() - 8.0 * u).max(slots.subtitle.bottom() + 2.0 * u),
                text_w,
                (6.0 * u).min(inner.height),
            );
        }
        IslandMode::ExpandedMedia => {
            let body = build_expanded_header(mode, cfg, pill, u, slots, hits);
            if body.width < 20.0 * u || body.height < 20.0 * u {
                return;
            }
            let show_lyrics_strip =
                cfg.modules.lyrics && (!state.lyrics.lines.is_empty() || state.lyrics.loading);
            let lyrics_h = if show_lyrics_strip {
                (28.0 * u).min(body.height * 0.30)
            } else {
                0.0
            };
            let main_h = if show_lyrics_strip {
                (body.height - lyrics_h - 6.0 * u).max(20.0 * u)
            } else {
                body.height
            };
            let main_bottom = body.y + main_h;
            if show_lyrics_strip && lyrics_h >= 14.0 * u {
                slots.list_area = RectF::new(
                    body.x,
                    body.bottom() - lyrics_h,
                    body.width,
                    lyrics_h,
                );
            }

            let art_s = (main_h * 0.78).clamp(42.0 * u, 70.0 * u);
            slots.artwork = RectF::new(body.x, body.y, art_s, art_s);

            let right_x = slots.artwork.right() + 12.0 * u;
            let right_w = (body.right() - right_x).max(0.0);

            // Top text row + trailing equalizer badge.
            let eq_w = (28.0 * u).min(right_w * 0.2);
            slots.trailing_badge = RectF::new(body.right() - eq_w, body.y + 2.0 * u, eq_w, 22.0 * u);
            let text_w = (slots.trailing_badge.x - 6.0 * u - right_x).max(0.0);
            slots.title = RectF::new(right_x, body.y, text_w, 20.0 * u);
            slots.subtitle = RectF::new(right_x, slots.title.bottom() + 2.0 * u, text_w, 16.0 * u);

            // Controls row positioned along bottom of right pane (above optional lyrics strip).
            let ctrl_h = (28.0 * u).min(main_h * 0.4);
            let ctrl_y = (main_bottom - ctrl_h).max(slots.subtitle.bottom() + 4.0 * u);
            let ctrl_row = RectF::new(right_x, ctrl_y, right_w, ctrl_h);
            slots.controls_row = ctrl_row;

            // Seek bar occupies the strip between subtitle and controls row.
            let seek_h = (12.0 * u).min((ctrl_y - slots.subtitle.bottom()).max(8.0 * u));
            let seek_y = slots.subtitle.bottom() + ((ctrl_y - slots.subtitle.bottom() - seek_h) * 0.5).max(0.0);
            let seek_rect = RectF::new(right_x, seek_y, right_w, seek_h);
            slots.progress_bar = seek_rect;
            if seek_rect.width >= 32.0 * u && seek_rect.height >= 4.0 * u {
                hits.push(HitRegion {
                    id: ControlId::MediaSeekBar,
                    rect: seek_rect,
                    tooltip: Some("Seek"),
                });
            }

            // Transport buttons centered cleanly + optional LyricsToggle left + VolumeMute right.
            let btn_s = (26.0 * u).min(ctrl_h);
            let play_s = (30.0 * u).min(ctrl_h);
            let gap = 10.0 * u;
            let lyrics_w = if cfg.modules.lyrics { 44.0 * u } else { 0.0 };
            let lyrics_h = (22.0 * u).min(ctrl_h);
            let lyrics_rect = RectF::new(
                ctrl_row.x,
                ctrl_row.y + (ctrl_row.height - lyrics_h) * 0.5,
                lyrics_w,
                lyrics_h,
            );

            let transport_w = btn_s * 2.0 + play_s + gap * 2.0;
            let left_reserved = if cfg.modules.lyrics {
                lyrics_w + 8.0 * u
            } else {
                0.0
            };
            let right_reserved = btn_s + 8.0 * u;
            let avail_w = (ctrl_row.width - left_reserved - right_reserved).max(0.0);
            let tx = ctrl_row.x + left_reserved + ((avail_w - transport_w) * 0.5).max(0.0);
            let by = ctrl_row.y + (ctrl_row.height - btn_s) * 0.5;
            let py = ctrl_row.y + (ctrl_row.height - play_s) * 0.5;

            let prev_rect = RectF::new(tx, by, btn_s, btn_s);
            let play_rect = RectF::new(prev_rect.right() + gap, py, play_s, play_s);
            let next_rect = RectF::new(play_rect.right() + gap, by, btn_s, btn_s);
            let mute_rect = RectF::new(ctrl_row.right() - btn_s, by, btn_s, btn_s);

            if cfg.modules.lyrics && lyrics_rect.right() + 4.0 * u <= prev_rect.x {
                hits.push(HitRegion {
                    id: ControlId::LyricsToggle,
                    rect: lyrics_rect,
                    tooltip: Some("Toggle lyrics"),
                });
            }
            hits.push(HitRegion {
                id: ControlId::MediaPrev,
                rect: prev_rect,
                tooltip: Some("Previous"),
            });
            hits.push(HitRegion {
                id: ControlId::MediaPlayPause,
                rect: play_rect,
                tooltip: Some("Play / Pause"),
            });
            hits.push(HitRegion {
                id: ControlId::MediaNext,
                rect: next_rect,
                tooltip: Some("Next"),
            });
            if mute_rect.x >= next_rect.right() + 4.0 * u {
                hits.push(HitRegion {
                    id: ControlId::VolumeMute,
                    rect: mute_rect,
                    tooltip: Some("Mute"),
                });
            }
        }
        IslandMode::QuickControls => {
            let body = build_expanded_header(mode, cfg, pill, u, slots, hits);
            let row_h = (30.0 * u).min(body.height * 0.45);
            let vol_row = RectF::new(body.x, body.y + 2.0 * u, body.width, row_h);
            slots.controls_row = vol_row;

            let mute_s = (26.0 * u).min(row_h);
            let mute_rect = RectF::new(vol_row.x, vol_row.y + (row_h - mute_s) * 0.5, mute_s, mute_s);
            hits.push(HitRegion {
                id: ControlId::VolumeMute,
                rect: mute_rect,
                tooltip: Some("Mute / Unmute"),
            });

            let val_w = (46.0 * u).min(vol_row.width * 0.18);
            slots.primary_value = RectF::new(vol_row.right() - val_w, vol_row.y, val_w, row_h);

            let slider_x = mute_rect.right() + 10.0 * u;
            let slider_w = (slots.primary_value.x - 10.0 * u - slider_x).max(0.0);
            let slider_h = (22.0 * u).min(row_h);
            let slider_rect = RectF::new(
                slider_x,
                vol_row.y + (row_h - slider_h) * 0.5,
                slider_w,
                slider_h,
            );
            slots.progress_bar = slider_rect;
            if slider_rect.width >= 40.0 * u {
                hits.push(HitRegion {
                    id: ControlId::VolumeSlider,
                    rect: slider_rect,
                    tooltip: Some("Volume"),
                });
            }

            let mut cursor_y = vol_row.bottom() + 8.0 * u;

            if cfg.modules.audio_switcher || cfg.modules.app_mixer {
                // Output device switcher chip strip (up to 3 active render devices).
                if cfg.modules.audio_switcher && cursor_y + 22.0 * u <= body.bottom() + 0.5 {
                    let chip_h = (22.0 * u).min((body.bottom() - cursor_y).max(0.0));
                    let dev_count = state.audio_devices.len().min(3);
                    if dev_count > 0 {
                        let gap = 6.0 * u;
                        let chip_w =
                            ((body.width - gap * (dev_count - 1) as f32) / dev_count as f32)
                                .max(0.0);
                        for i in 0..dev_count {
                            let rect = RectF::new(
                                body.x + (chip_w + gap) * i as f32,
                                cursor_y,
                                chip_w,
                                chip_h,
                            );
                            hits.push(HitRegion {
                                id: ControlId::AudioDeviceSelect(i),
                                rect,
                                tooltip: Some("Switch output"),
                            });
                        }
                    }
                    slots.trailing_badge = RectF::new(body.x, cursor_y, body.width, chip_h);
                    cursor_y += chip_h + 8.0 * u;
                }

                // Per-app volume mixer rows (up to 3 sessions).
                let rem_h = (body.bottom() - cursor_y).max(0.0);
                slots.list_area = RectF::new(body.x, cursor_y, body.width, rem_h);
                if cfg.modules.app_mixer && rem_h >= 18.0 * u {
                    let max_rows = 3usize;
                    let row_gap = 5.0 * u;
                    let app_row_h =
                        ((rem_h - row_gap * (max_rows - 1) as f32) / max_rows as f32)
                            .clamp(16.0 * u, 24.0 * u);
                    let visible = state.app_sessions.len().min(max_rows);
                    let app_mute_s = (20.0 * u).min(app_row_h);
                    let label_w = (92.0 * u).min(body.width * 0.28);
                    for i in 0..visible {
                        let ry = cursor_y + (app_row_h + row_gap) * i as f32;
                        if ry + app_row_h > body.bottom() + 0.5 {
                            break;
                        }
                        let mute_r = RectF::new(
                            body.x,
                            ry + (app_row_h - app_mute_s) * 0.5,
                            app_mute_s,
                            app_mute_s,
                        );
                        hits.push(HitRegion {
                            id: ControlId::AppMuteToggle(i),
                            rect: mute_r,
                            tooltip: Some("Mute app"),
                        });
                        let sx = mute_r.right() + 8.0 * u + label_w + 8.0 * u;
                        let sw = (body.right() - sx).max(0.0);
                        let sh = (16.0 * u).min(app_row_h);
                        if sw >= 36.0 * u {
                            hits.push(HitRegion {
                                id: ControlId::AppVolumeSlider(i),
                                rect: RectF::new(sx, ry + (app_row_h - sh) * 0.5, sw, sh),
                                tooltip: Some("App volume"),
                            });
                        }
                    }
                }
                slots.title = RectF::new(body.x, cursor_y, body.width * 0.6, (18.0 * u).min(rem_h));
                slots.subtitle = RectF::new(
                    body.x,
                    (cursor_y + 18.0 * u).min(body.bottom()),
                    body.width,
                    (16.0 * u).min(rem_h),
                );
            } else {
                let info_h = (body.bottom() - cursor_y).max(0.0);
                slots.list_area = RectF::new(body.x, cursor_y, body.width, info_h);
                slots.title = RectF::new(body.x, cursor_y, body.width * 0.65, (20.0 * u).min(info_h));
                slots.subtitle = RectF::new(
                    body.x,
                    (cursor_y + 20.0 * u).min(body.bottom()),
                    body.width,
                    (18.0 * u).min(info_h),
                );
                slots.trailing_badge = RectF::new(
                    body.right() - 88.0 * u,
                    cursor_y,
                    88.0 * u,
                    (26.0 * u).min(info_h),
                );
            }
        }
        IslandMode::Telemetry => {
            let body = build_expanded_header(mode, cfg, pill, u, slots, hits);
            slots.list_area = body;
            let gap = 8.0 * u;
            let card_w = ((body.width - gap * 2.0) / 3.0).max(0.0);
            slots.primary_value = RectF::new(body.x, body.y, card_w, body.height);
            slots.title = RectF::new(body.x + card_w + gap, body.y, card_w, body.height);
            slots.trailing_badge = RectF::new(body.x + (card_w + gap) * 2.0, body.y, card_w, body.height);
        }
        IslandMode::Timer => {
            let body = build_expanded_header(mode, cfg, pill, u, slots, hits);
            let ring_s = (body.height * 0.86).clamp(48.0 * u, 76.0 * u);
            slots.artwork = RectF::new(
                body.x,
                body.y + (body.height - ring_s) * 0.5,
                ring_s,
                ring_s,
            );

            let right_x = slots.artwork.right() + 14.0 * u;
            let right_w = (body.right() - right_x).max(0.0);
            let val_h = (30.0 * u).min(body.height * 0.36);
            slots.primary_value = RectF::new(right_x, body.y, right_w * 0.58, val_h);

            // Start/Pause + Reset on top right.
            let btn_h = (26.0 * u).min(val_h);
            let reset_w = (30.0 * u).min(right_w * 0.14);
            let start_w = (56.0 * u).min(right_w * 0.24);
            let reset_rect = RectF::new(body.right() - reset_w, body.y + 2.0 * u, reset_w, btn_h);
            let start_rect = RectF::new(reset_rect.x - 6.0 * u - start_w, body.y + 2.0 * u, start_w, btn_h);
            hits.push(HitRegion {
                id: ControlId::TimerStartPause,
                rect: start_rect,
                tooltip: Some("Start / Pause"),
            });
            hits.push(HitRegion {
                id: ControlId::TimerReset,
                rect: reset_rect,
                tooltip: Some("Reset"),
            });

            // Middle row: phase subtitle left + optional Pomodoro controls right.
            let mid_y = slots.primary_value.bottom() + 4.0 * u;
            let mid_h = (22.0 * u).min((body.bottom() - mid_y).max(0.0));
            if cfg.modules.pomodoro && mid_h >= 16.0 * u {
                let skip_w = (38.0 * u).min(right_w * 0.18);
                let pomo_w = (58.0 * u).min(right_w * 0.26);
                let skip_rect = RectF::new(body.right() - skip_w, mid_y, skip_w, mid_h);
                let pomo_rect = RectF::new(skip_rect.x - 6.0 * u - pomo_w, mid_y, pomo_w, mid_h);
                let sub_w = (pomo_rect.x - 6.0 * u - right_x).max(0.0);
                slots.subtitle = RectF::new(right_x, mid_y, sub_w, mid_h);
                hits.push(HitRegion {
                    id: ControlId::PomodoroToggle,
                    rect: pomo_rect,
                    tooltip: Some("Toggle Pomodoro"),
                });
                hits.push(HitRegion {
                    id: ControlId::PomodoroSkip,
                    rect: skip_rect,
                    tooltip: Some("Skip phase"),
                });
            } else {
                slots.subtitle = RectF::new(right_x, mid_y, right_w * 0.65, mid_h);
            }

            // Bottom preset pills: 1m, 5m, 15m, 25m.
            let presets: [u32; 4] = [60, 300, 900, 1500];
            let p_h = (24.0 * u).min(body.height * 0.30);
            let p_y = (body.bottom() - p_h).max(mid_y + mid_h + 4.0 * u);
            let p_gap = 6.0 * u;
            let p_w = ((right_w - p_gap * 3.0) / 4.0).max(0.0);
            slots.controls_row = RectF::new(right_x, p_y, right_w, p_h);
            if p_y + p_h <= body.bottom() + 0.5 {
                for (i, &secs) in presets.iter().enumerate() {
                    let rect = RectF::new(right_x + (p_w + p_gap) * i as f32, p_y, p_w, p_h);
                    hits.push(HitRegion {
                        id: ControlId::TimerPreset(secs),
                        rect,
                        tooltip: Some("Preset"),
                    });
                }
            }
        }
        IslandMode::Clipboard => {
            let body = build_expanded_header(mode, cfg, pill, u, slots, hits);
            // Clear button aligned right of subtitle row.
            let top_h = (20.0 * u).min(body.height * 0.22);
            let clear_w = (54.0 * u).min(body.width * 0.22);
            slots.title = RectF::new(body.x, body.y, (body.width - clear_w - 8.0 * u).max(0.0), top_h);
            let clear_rect = RectF::new(body.right() - clear_w, body.y, clear_w, top_h);
            hits.push(HitRegion {
                id: ControlId::ClipboardClear,
                rect: clear_rect,
                tooltip: Some("Clear history"),
            });

            let list_y = body.y + top_h + 6.0 * u;
            let list = RectF::new(body.x, list_y, body.width, (body.bottom() - list_y).max(0.0));
            slots.list_area = list;

            let max_rows = 4usize;
            let gap = 4.0 * u;
            let row_h = ((list.height - gap * (max_rows - 1) as f32) / max_rows as f32).max(0.0);
            let visible = state.clipboard.len().min(max_rows);
            for i in 0..visible {
                let rect = RectF::new(list.x, list.y + (row_h + gap) * i as f32, list.width, row_h);
                hits.push(HitRegion {
                    id: ControlId::ClipboardCopy(i),
                    rect,
                    tooltip: Some("Copy"),
                });
            }
        }
        IslandMode::Shelf => {
            let body = build_expanded_header(mode, cfg, pill, u, slots, hits);
            let top_h = (20.0 * u).min(body.height * 0.22);
            let clear_w = (54.0 * u).min(body.width * 0.22);
            slots.title = RectF::new(
                body.x,
                body.y,
                (body.width - clear_w - 8.0 * u).max(0.0),
                top_h,
            );
            let clear_rect = RectF::new(body.right() - clear_w, body.y, clear_w, top_h);
            hits.push(HitRegion {
                id: ControlId::ShelfClear,
                rect: clear_rect,
                tooltip: Some("Clear shelf"),
            });

            let list_y = body.y + top_h + 6.0 * u;
            let list = RectF::new(body.x, list_y, body.width, (body.bottom() - list_y).max(0.0));
            slots.list_area = list;

            let max_rows = 4usize;
            let gap = 4.0 * u;
            let row_h = ((list.height - gap * (max_rows - 1) as f32) / max_rows as f32).max(0.0);
            let visible = state.shelf_items.len().min(max_rows);
            let btn_gap = 4.0 * u;
            let remove_w = (22.0 * u).min(list.width * 0.10);
            let reveal_w = (24.0 * u).min(list.width * 0.10);
            for i in 0..visible {
                let ry = list.y + (row_h + gap) * i as f32;
                let remove_rect = RectF::new(list.right() - remove_w, ry, remove_w, row_h);
                let reveal_rect = RectF::new(remove_rect.x - btn_gap - reveal_w, ry, reveal_w, row_h);
                let open_w = (reveal_rect.x - btn_gap - list.x).max(0.0);
                if open_w >= 24.0 * u {
                    hits.push(HitRegion {
                        id: ControlId::ShelfOpen(i),
                        rect: RectF::new(list.x, ry, open_w, row_h),
                        tooltip: Some("Open item"),
                    });
                }
                hits.push(HitRegion {
                    id: ControlId::ShelfReveal(i),
                    rect: reveal_rect,
                    tooltip: Some("Reveal in Explorer"),
                });
                hits.push(HitRegion {
                    id: ControlId::ShelfRemove(i),
                    rect: remove_rect,
                    tooltip: Some("Remove"),
                });
            }
        }
        IslandMode::Notes => {
            let body = build_expanded_header(mode, cfg, pill, u, slots, hits);
            let top_h = (22.0 * u).min(body.height * 0.24);
            let btn_gap = 6.0 * u;
            let clear_w = (48.0 * u).min(body.width * 0.18);
            let copy_w = (48.0 * u).min(body.width * 0.18);
            let clear_rect = RectF::new(body.right() - clear_w, body.y, clear_w, top_h);
            let copy_rect = RectF::new(clear_rect.x - btn_gap - copy_w, body.y, copy_w, top_h);
            slots.title = RectF::new(
                body.x,
                body.y,
                (copy_rect.x - 8.0 * u - body.x).max(0.0),
                top_h,
            );
            hits.push(HitRegion {
                id: ControlId::ScratchpadCopy,
                rect: copy_rect,
                tooltip: Some("Copy note"),
            });
            hits.push(HitRegion {
                id: ControlId::ScratchpadClear,
                rect: clear_rect,
                tooltip: Some("Clear note"),
            });

            let area_y = body.y + top_h + 6.0 * u;
            let area = RectF::new(body.x, area_y, body.width, (body.bottom() - area_y).max(0.0));
            slots.list_area = area;
            if area.height >= 16.0 * u && area.width >= 32.0 * u {
                hits.push(HitRegion {
                    id: ControlId::ScratchpadInput,
                    rect: area,
                    tooltip: Some("Edit scratchpad"),
                });
            }
        }
        IslandMode::Launcher => {
            let body = build_expanded_header(mode, cfg, pill, u, slots, hits);
            let has_utils = cfg.modules.quick_utils || cfg.modules.ocr;
            let util_h = if has_utils {
                (26.0 * u).min(body.height * 0.34)
            } else {
                0.0
            };
            let grid_bottom = if has_utils {
                (body.bottom() - util_h - 8.0 * u).max(body.y)
            } else {
                body.bottom()
            };
            let grid = RectF::new(body.x, body.y, body.width, (grid_bottom - body.y).max(0.0));
            slots.list_area = grid;

            let count = state.launcher.len().min(8);
            if count > 0 && grid.height >= 16.0 * u {
                let cols = count.clamp(1, 4);
                let rows = count.div_ceil(cols);
                let gap = 8.0 * u;
                let tile_w = ((grid.width - gap * (cols - 1) as f32) / cols as f32).max(0.0);
                let tile_h = ((grid.height - gap * (rows - 1) as f32) / rows as f32).max(0.0);
                for i in 0..count {
                    let col = i % cols;
                    let row = i / cols;
                    let rect = RectF::new(
                        grid.x + (tile_w + gap) * col as f32,
                        grid.y + (tile_h + gap) * row as f32,
                        tile_w,
                        tile_h,
                    );
                    hits.push(HitRegion {
                        id: ControlId::LauncherRun(i),
                        rect,
                        tooltip: Some("Launch"),
                    });
                }
            }

            if has_utils && util_h >= 16.0 * u {
                let strip_y = body.bottom() - util_h;
                let strip = RectF::new(body.x, strip_y, body.width, util_h);
                slots.controls_row = strip;

                let mut util_buttons: Vec<(ControlId, &'static str)> = Vec::with_capacity(5);
                if cfg.modules.quick_utils {
                    util_buttons.push((ControlId::UtilLock, "Lock PC"));
                    util_buttons.push((ControlId::UtilSleep, "Sleep"));
                    util_buttons.push((ControlId::UtilDnd, "Do Not Disturb"));
                    util_buttons.push((ControlId::UtilColorPicker, "Color Picker"));
                }
                if cfg.modules.ocr {
                    util_buttons.push((ControlId::UtilOcr, "Region OCR"));
                }
                if !util_buttons.is_empty() {
                    let u_gap = 6.0 * u;
                    let u_w = ((strip.width - u_gap * (util_buttons.len() - 1) as f32)
                        / util_buttons.len() as f32)
                        .max(0.0);
                    for (i, (id, tip)) in util_buttons.into_iter().enumerate() {
                        hits.push(HitRegion {
                            id,
                            rect: RectF::new(
                                strip.x + (u_w + u_gap) * i as f32,
                                strip.y,
                                u_w,
                                strip.height,
                            ),
                            tooltip: Some(tip),
                        });
                    }
                }
            }
        }
    }
}

/// Computes the host HWND position and size in virtual-desktop **physical pixels**,
/// keeping the pill visually anchored identically regardless of margin/overshoot size.
pub fn compute_window_placement(frame: &LayoutFrame, monitor: &MonitorInfo, cfg: &Config) -> RectF {
    let dpi_scale = monitor.dpi_scale();
    let s = cfg.layout.scale.clamp(0.75, 2.0);
    let offset_x_px = cfg.layout.offset_x * s * dpi_scale;
    let offset_y_px = match cfg.layout.style {
        PillStyle::NotchAttached => 0.0,
        PillStyle::FloatingPill => cfg.layout.offset_y * s * dpi_scale,
    };
    let edge_pad_px = 12.0 * dpi_scale;
    let b = monitor.bounds_px;
    let w = frame.window_size_px.width;
    let h = frame.window_size_px.height;
    let pill = frame.pill_rect_px;

    let x = match cfg.layout.anchor {
        AnchorHorizontal::Left => b.x + edge_pad_px + offset_x_px - pill.x,
        AnchorHorizontal::Center => b.x + b.width * 0.5 + offset_x_px - (pill.x + pill.width * 0.5),
        AnchorHorizontal::Right => b.right() - edge_pad_px + offset_x_px - pill.right(),
    };
    let y = match cfg.layout.style {
        PillStyle::NotchAttached => b.y - pill.y,
        PillStyle::FloatingPill => b.y + offset_y_px - pill.y,
    };

    RectF::new(x, y, w, h)
}

/// Analytic rounded-rectangle signed distance test (negative inside, zero on boundary).
#[inline]
pub fn rounded_rect_sdf(rect: RectF, radius: f32, p: PointF) -> f32 {
    let r = radius.clamp(0.0, rect.width.min(rect.height) * 0.5);
    let cx = rect.x + rect.width * 0.5;
    let cy = rect.y + rect.height * 0.5;
    let hx = (rect.width * 0.5 - r).max(0.0);
    let hy = (rect.height * 0.5 - r).max(0.0);
    let dx = ((p.x - cx).abs() - hx).max(0.0);
    let dy = ((p.y - cy).abs() - hy).max(0.0);
    dx.hypot(dy) - r
}

/// Exact rounded-rect containment test used for `ControlId::PillBody`.
#[inline]
pub fn point_in_rounded_rect(rect: RectF, radius: f32, p: PointF) -> bool {
    if !p.x.is_finite() || !p.y.is_finite() || rect.is_empty() {
        return false;
    }
    rounded_rect_sdf(rect, radius, p) <= 0.0
}

/// Exact superellipse / squircle containment test (Apple-style `n ≈ 4.2` corner curve).
#[inline]
pub fn point_in_squircle(rect: RectF, radius: f32, p: PointF, exponent: f32) -> bool {
    if !p.x.is_finite() || !p.y.is_finite() || rect.is_empty() {
        return false;
    }
    let n = exponent.clamp(2.0, 8.0);
    let r = radius.clamp(0.0, rect.width.min(rect.height) * 0.5);
    if r <= 0.01 {
        return rect.contains(p);
    }
    let cx = rect.x + rect.width * 0.5;
    let cy = rect.y + rect.height * 0.5;
    let hx = (rect.width * 0.5 - r).max(0.0);
    let hy = (rect.height * 0.5 - r).max(0.0);
    let dx = ((p.x - cx).abs() - hx).max(0.0);
    let dy = ((p.y - cy).abs() - hy).max(0.0);
    if dx == 0.0 && dy == 0.0 {
        return true;
    }
    (dx.powf(n) + dy.powf(n)).powf(1.0 / n) <= r
}

/// Topmost-priority hit-test against `frame.hits` in window-local physical pixels.
///
/// Interactive controls are tested strictly before `PillBody`, and `PillBody` uses
/// exact rounded-rect SDF geometry so transparent corners outside the pill return `None`.
pub fn hit_test(frame: &LayoutFrame, point_px: PointF) -> Option<ControlId> {
    if !point_px.x.is_finite() || !point_px.y.is_finite() {
        return None;
    }
    if !point_in_rounded_rect(frame.pill_rect_px, frame.corner_radius_px, point_px) {
        return None;
    }
    frame
        .hits
        .iter()
        .rev()
        .find(|region| match region.id {
            ControlId::PillBody => true,
            _ => region.rect.contains(point_px),
        })
        .map(|region| region.id)
}

/// Maps a click point along a horizontal slider/seek bar rect to `0.0..=1.0`.
#[inline]
pub fn normalized_slider_value(rect: RectF, point_px: PointF) -> f32 {
    if !point_px.x.is_finite() || rect.width <= 0.0 {
        return 0.0;
    }
    ((point_px.x - rect.x) / rect.width).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ClipboardEntry, LauncherItem};
    use crate::physics::PhysicsEngine;

    fn populated_state() -> IslandState {
        use crate::model::{AppAudioSession, AudioDeviceInfo, ShelfItem};
        let mut s = IslandState::default();
        s.clipboard = (0..4)
            .map(|i| ClipboardEntry {
                id: i as u64,
                preview: format!("Clip {i}"),
                full_text: format!("Full clip {i}"),
                copied_ms: i as u64,
                pinned: false,
            })
            .collect();
        s.launcher = (0..4)
            .map(|i| LauncherItem {
                id: format!("app-{i}"),
                label: format!("App {i}"),
                command: "cmd.exe".to_string(),
                icon_key: "terminal".to_string(),
            })
            .collect();
        s.audio_devices = (0..3)
            .map(|i| AudioDeviceInfo {
                id: format!("dev-{i}"),
                name: format!("Speaker {i}"),
                is_default: i == 0,
            })
            .collect();
        s.app_sessions = (0..3)
            .map(|i| AppAudioSession {
                id: format!("sess-{i}"),
                name: format!("App {i}"),
                volume: 0.5,
                muted: false,
            })
            .collect();
        s.shelf_items = (0..4)
            .map(|i| ShelfItem {
                path: format!("C:\\temp\\file{i}.txt"),
                name: format!("file{i}.txt"),
                is_dir: i == 0,
            })
            .collect();
        s.scratchpad_text = "Quick note".to_string();
        s
    }

    fn rects_overlap_strict(a: RectF, b: RectF) -> bool {
        let eps = 0.5;
        a.x < b.right() - eps && a.right() > b.x + eps && a.y < b.bottom() - eps && a.bottom() > b.y + eps
    }

    #[test]
    fn multi_dpi_scaling_exact_at_100_125_150_200() {
        let cfg = Config::default();
        let state = IslandState::default();
        let mut eng = PhysicsEngine::new(&cfg);
        let t = target_for_mode(IslandMode::Compact, &state, &cfg);
        eng.set_target(&t);
        eng.snap_to_target();
        let morph = eng.snapshot();

        for (dpi, expected_scale) in [(96_u32, 1.0_f32), (120, 1.25), (144, 1.5), (192, 2.0)] {
            let f = compute_layout(&state, &morph, &cfg, dpi);
            assert!((f.dpi_scale - expected_scale).abs() < 1e-5);
            assert!(
                (f.pill_rect_px.width - cfg.layout.compact_width * expected_scale).abs() < 0.05
            );
            assert!(
                (f.pill_rect_px.height - cfg.layout.compact_height * expected_scale).abs() < 0.05
            );
            // Zero clipping: pill strictly fits inside DIB window bounds.
            assert!(f.pill_rect_px.x >= 0.0);
            assert!(f.pill_rect_px.y >= 0.0);
            assert!(f.pill_rect_px.right() <= f.window_size_px.width);
            assert!(f.pill_rect_px.bottom() <= f.window_size_px.height);
        }
    }

    #[test]
    fn notch_vs_floating_and_anchors_and_offsets() {
        let state = IslandState::default();
        let mon = MonitorInfo {
            index: 0,
            device_name: "DISPLAY1".to_string(),
            bounds_px: RectF::new(0.0, 0.0, 1920.0, 1080.0),
            work_area_px: RectF::new(0.0, 0.0, 1920.0, 1032.0),
            dpi: 120, // 125% reference environment
            refresh_hz: 60,
            is_primary: true,
        };

        // Notch attached sits welded to monitor top edge (pill top == 0.0).
        let mut notch_cfg = Config::default();
        notch_cfg.layout.style = PillStyle::NotchAttached;
        notch_cfg.layout.offset_y = 20.0; // ignored in notch mode
        let mut eng = PhysicsEngine::new(&notch_cfg);
        eng.set_target(&target_for_mode(IslandMode::Compact, &state, &notch_cfg));
        eng.snap_to_target();
        let f_n = compute_layout(&state, &eng.snapshot(), &notch_cfg, mon.dpi);
        let p_n = compute_window_placement(&f_n, &mon, &notch_cfg);
        assert_eq!(f_n.pill_rect_px.y, 0.0);
        assert_eq!(p_n.y + f_n.pill_rect_px.y, 0.0);
        let pill_cx_n = p_n.x + f_n.pill_rect_px.x + f_n.pill_rect_px.width * 0.5;
        assert!((pill_cx_n - 960.0).abs() < 0.05);

        // Floating pill with left/right anchors & custom offset_x/offset_y.
        let mut fl_cfg = Config::default();
        fl_cfg.layout.style = PillStyle::FloatingPill;
        fl_cfg.layout.offset_x = 16.0;
        fl_cfg.layout.offset_y = 10.0;
        fl_cfg.layout.anchor = AnchorHorizontal::Left;
        let mut eng_f = PhysicsEngine::new(&fl_cfg);
        eng_f.set_target(&target_for_mode(IslandMode::Compact, &state, &fl_cfg));
        eng_f.snap_to_target();
        let f_l = compute_layout(&state, &eng_f.snapshot(), &fl_cfg, mon.dpi);
        let p_l = compute_window_placement(&f_l, &mon, &fl_cfg);
        // Expected pill left = 12 * 1.25 + 16 * 1.25 = 35.0 px, top = 10 * 1.25 = 12.5 px.
        assert!((p_l.x + f_l.pill_rect_px.x - 35.0).abs() < 0.05);
        assert!((p_l.y + f_l.pill_rect_px.y - 12.5).abs() < 0.05);

        fl_cfg.layout.anchor = AnchorHorizontal::Right;
        fl_cfg.layout.offset_x = -8.0;
        let p_r = compute_window_placement(&f_l, &mon, &fl_cfg);
        let pill_right = p_r.x + f_l.pill_rect_px.right();
        // Expected pill right = 1920 - 12*1.25 - 8*1.25 = 1895.0 px.
        assert!((pill_right - 1895.0).abs() < 0.05);
    }

    #[test]
    fn monitor_selection_and_disconnect_fallback() {
        let monitors = vec![
            MonitorInfo {
                index: 0,
                device_name: "MON1".to_string(),
                bounds_px: RectF::new(0.0, 0.0, 1920.0, 1080.0),
                is_primary: true,
                dpi: 120,
                ..MonitorInfo::default()
            },
            MonitorInfo {
                index: 1,
                device_name: "MON2".to_string(),
                bounds_px: RectF::new(1920.0, 0.0, 2560.0, 1440.0),
                is_primary: false,
                dpi: 144,
                ..MonitorInfo::default()
            },
        ];
        assert_eq!(
            select_monitor(&monitors, MonitorTarget::Primary, None).map(|m| m.index),
            Some(0)
        );
        assert_eq!(
            select_monitor(&monitors, MonitorTarget::Index(1), None).map(|m| m.index),
            Some(1)
        );
        // Disconnected monitor index falls back safely to primary.
        assert_eq!(
            select_monitor(&monitors, MonitorTarget::Index(99), None).map(|m| m.index),
            Some(0)
        );
        // Cursor on second monitor selects index 1.
        assert_eq!(
            select_monitor(&monitors, MonitorTarget::Cursor, Some(PointF::new(2200.0, 300.0)))
                .map(|m| m.index),
            Some(1)
        );
        assert!(select_monitor(&[], MonitorTarget::Primary, None).is_none());
    }

    #[test]
    fn all_modes_have_disjoint_hit_zones_inside_pill_and_non_clipping_margins() {
        let cfg = Config::default();
        let state = populated_state();
        let modes = [
            IslandMode::Hidden,
            IslandMode::Compact,
            IslandMode::Notification,
            IslandMode::ExpandedMedia,
            IslandMode::QuickControls,
            IslandMode::Telemetry,
            IslandMode::Timer,
            IslandMode::Clipboard,
            IslandMode::Shelf,
            IslandMode::Notes,
            IslandMode::Launcher,
        ];

        for mode in modes {
            let mut eng = PhysicsEngine::new(&cfg);
            eng.set_target(&target_for_mode(mode, &state, &cfg));
            eng.snap_to_target();
            let frame = compute_layout(&state, &eng.snapshot(), &cfg, 120);

            // Check margin breathing room (no clipping for floating pill).
            assert!(frame.pill_rect_px.x >= 16.0 * frame.dpi_scale);
            assert!(frame.pill_rect_px.y >= 16.0 * frame.dpi_scale);
            assert!(
                frame.window_size_px.width - frame.pill_rect_px.right() >= 16.0 * frame.dpi_scale
            );
            assert!(
                frame.window_size_px.height - frame.pill_rect_px.bottom() >= 16.0 * frame.dpi_scale
            );

            let interactive: Vec<&HitRegion> = frame
                .hits
                .iter()
                .filter(|h| !matches!(h.id, ControlId::PillBody))
                .collect();

            for (i, a) in interactive.iter().enumerate() {
                assert!(
                    frame.pill_rect_px.contains(a.rect.center()),
                    "mode {mode:?} control {:?} center outside pill",
                    a.id
                );
                assert_eq!(
                    hit_test(&frame, a.rect.center()),
                    Some(a.id),
                    "mode {mode:?} control {:?} occluded at its own center",
                    a.id
                );
                for b in interactive.iter().skip(i + 1) {
                    assert!(
                        !rects_overlap_strict(a.rect, b.rect),
                        "mode {mode:?} overlapping hit zones: {:?} ({:?}) vs {:?} ({:?})",
                        a.id,
                        a.rect,
                        b.id,
                        b.rect
                    );
                }
            }
        }
    }

    #[test]
    fn rounded_rect_corner_excludes_outside_hits() {
        let cfg = Config::default();
        let state = IslandState::default();
        let mut eng = PhysicsEngine::new(&cfg);
        eng.set_target(&target_for_mode(IslandMode::ExpandedMedia, &state, &cfg));
        eng.snap_to_target();
        let frame = compute_layout(&state, &eng.snapshot(), &cfg, 120);

        // Exact top-left bounding-box corner is outside the rounded corner arc.
        let corner = PointF::new(frame.pill_rect_px.x + 1.0, frame.pill_rect_px.y + 1.0);
        assert_eq!(hit_test(&frame, corner), None);
        // Center is inside the pill.
        assert!(hit_test(&frame, frame.pill_rect_px.center()).is_some());
    }

    #[test]
    fn slider_value_mapping_clamps_cleanly() {
        let bar = RectF::new(100.0, 20.0, 200.0, 12.0);
        assert_eq!(normalized_slider_value(bar, PointF::new(50.0, 26.0)), 0.0);
        assert_eq!(normalized_slider_value(bar, PointF::new(200.0, 26.0)), 0.5);
        assert_eq!(normalized_slider_value(bar, PointF::new(350.0, 26.0)), 1.0);
        assert_eq!(
            normalized_slider_value(RectF::ZERO, PointF::new(10.0, 10.0)),
            0.0
        );
    }

    #[test]
    fn shelf_notes_and_new_controls_disjoint_across_dpis() {
        let cfg = Config::default();
        let state = populated_state();
        for dpi in [96_u32, 120, 144, 192] {
            for (mode, expected_ids) in [
                (
                    IslandMode::ExpandedMedia,
                    vec![ControlId::LyricsToggle, ControlId::MediaPlayPause],
                ),
                (
                    IslandMode::QuickControls,
                    vec![
                        ControlId::AudioDeviceSelect(0),
                        ControlId::AudioDeviceSelect(2),
                        ControlId::AppMuteToggle(0),
                        ControlId::AppVolumeSlider(2),
                    ],
                ),
                (
                    IslandMode::Timer,
                    vec![ControlId::PomodoroToggle, ControlId::PomodoroSkip],
                ),
                (
                    IslandMode::Shelf,
                    vec![
                        ControlId::ShelfClear,
                        ControlId::ShelfOpen(0),
                        ControlId::ShelfReveal(0),
                        ControlId::ShelfRemove(3),
                    ],
                ),
                (
                    IslandMode::Notes,
                    vec![
                        ControlId::ScratchpadCopy,
                        ControlId::ScratchpadClear,
                        ControlId::ScratchpadInput,
                    ],
                ),
                (
                    IslandMode::Launcher,
                    vec![
                        ControlId::LauncherRun(0),
                        ControlId::UtilLock,
                        ControlId::UtilSleep,
                        ControlId::UtilDnd,
                        ControlId::UtilColorPicker,
                        ControlId::UtilOcr,
                    ],
                ),
            ] {
                let mut eng = PhysicsEngine::new(&cfg);
                eng.set_target(&target_for_mode(mode, &state, &cfg));
                eng.snap_to_target();
                let frame = compute_layout(&state, &eng.snapshot(), &cfg, dpi);

                for id in expected_ids {
                    let hit = frame.hits.iter().find(|h| h.id == id);
                    assert!(hit.is_some(), "mode {mode:?} dpi {dpi} missing {id:?}");
                    if let Some(h) = hit {
                        assert_eq!(hit_test(&frame, h.rect.center()), Some(id));
                    }
                }
                let interactive: Vec<&HitRegion> = frame
                    .hits
                    .iter()
                    .filter(|h| !matches!(h.id, ControlId::PillBody))
                    .collect();
                for (i, a) in interactive.iter().enumerate() {
                    assert!(frame.pill_rect_px.contains(a.rect.center()));
                    for b in interactive.iter().skip(i + 1) {
                        assert!(
                            !rects_overlap_strict(a.rect, b.rect),
                            "mode {mode:?} dpi {dpi} overlap {:?} vs {:?}",
                            a.id,
                            b.id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn tab_modes_gate_shelf_and_notes_flags() {
        let mut cfg = Config::default();
        let all = tab_modes_for_config(&cfg, IslandMode::ExpandedMedia);
        assert!(all.contains(&IslandMode::Shelf));
        assert!(all.contains(&IslandMode::Notes));

        cfg.modules.file_shelf = false;
        cfg.modules.scratchpad = false;
        let filtered = tab_modes_for_config(&cfg, IslandMode::ExpandedMedia);
        assert!(!filtered.contains(&IslandMode::Shelf));
        assert!(!filtered.contains(&IslandMode::Notes));
    }

    #[test]
    fn expanded_media_lyrics_slot_expands_cleanly() {
        use crate::model::{LyricLine, LyricsState};
        let cfg = Config::default();
        let mut state = IslandState::default();
        let t_no = target_for_mode(IslandMode::ExpandedMedia, &state, &cfg);
        assert_eq!(t_no.size.height, cfg.layout.expanded_height);

        state.lyrics = LyricsState {
            track_key: "artist|song".to_string(),
            lines: vec![
                LyricLine {
                    time_ms: 0,
                    text: "First line".to_string(),
                },
                LyricLine {
                    time_ms: 5000,
                    text: "Second line".to_string(),
                },
            ],
            active_index: Some(0),
            loading: false,
        };
        let t_yes = target_for_mode(IslandMode::ExpandedMedia, &state, &cfg);
        assert!(t_yes.size.height > t_no.size.height);

        let mut eng = PhysicsEngine::new(&cfg);
        eng.set_target(&t_yes);
        eng.snap_to_target();
        let frame = compute_layout(&state, &eng.snapshot(), &cfg, 120);
        assert!(frame.slots.list_area.height >= 26.0 * frame.dpi_scale);
        assert!(frame.slots.list_area.y >= frame.slots.controls_row.bottom() + 4.0);
        assert!(frame.pill_rect_px.contains(frame.slots.list_area.center()));
    }
}
