//! Cohesive subpixel-AA SDF vector icon library (zero emoji, zero bitmap assets).
//!
//! Every icon draws within a tight bounding box centered at `(cx, cy)` with pixel
//! size `size`, scaled proportionally to DPI for razor-sharp rendering at 100%-200%.

use crate::model::ColorRgba;
use crate::render::PixelBuffer;
use crate::render::material::blend_over_straight;
use crate::render::sdf::{sd_arc, sd_capsule, sd_circle, sd_coverage, sd_round_rect, sd_triangle};

/// Vector glyph identifiers shared across all island views.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Play,
    Pause,
    Next,
    Prev,
    SpeakerHigh,
    SpeakerLow,
    SpeakerMute,
    Sun,
    Battery,
    Bolt,
    Cpu,
    Ram,
    Wifi,
    Ethernet,
    Timer,
    Stopwatch,
    Bell,
    SettingsGear,
    Pin,
    PinFilled,
    ChevronRight,
    Check,
    Close,
    MusicNote,
    Clipboard,
    Terminal,
    Folder,
    Activity,
    Lock,
    Moon,
    Dropper,
    ScanText,
    FileDoc,
    Note,
    Lyrics,
    SkipForward,
}

impl Icon {
    pub fn from_launcher_key(key: &str) -> Self {
        match key.to_ascii_lowercase().as_str() {
            "terminal" | "shell" | "cmd" => Self::Terminal,
            "folder" | "explorer" | "files" => Self::Folder,
            "activity" | "taskmgr" | "system" | "cpu" => Self::Activity,
            "gear" | "settings" | "config" => Self::SettingsGear,
            "music" | "media" => Self::MusicNote,
            "timer" | "clock" => Self::Timer,
            "clip" | "clipboard" => Self::Clipboard,
            _ => Self::ChevronRight,
        }
    }
}

/// Evaluates the signed distance (negative inside) of an icon in normalized `[-1.0, 1.0]` coords.
#[inline]
fn eval_icon_sdf(icon: Icon, x: f32, y: f32) -> f32 {
    let stroke = 0.135;
    match icon {
        Icon::Play => sd_triangle(x, y, -0.42, -0.58, 0.56, 0.0, -0.42, 0.58) - 0.04,
        Icon::Pause => {
            let l = sd_round_rect(x + 0.30, y, 0.15, 0.56, 0.08);
            let r = sd_round_rect(x - 0.30, y, 0.15, 0.56, 0.08);
            l.min(r)
        }
        Icon::Next => {
            let tri = sd_triangle(x + 0.14, y, -0.40, -0.48, 0.30, 0.0, -0.40, 0.48) - 0.03;
            let bar = sd_round_rect(x - 0.44, y, 0.10, 0.48, 0.06);
            tri.min(bar)
        }
        Icon::Prev => {
            let tri = sd_triangle(x - 0.14, y, 0.40, -0.48, -0.30, 0.0, 0.40, 0.48) - 0.03;
            let bar = sd_round_rect(x + 0.44, y, 0.10, 0.48, 0.06);
            tri.min(bar)
        }
        Icon::SpeakerMute => {
            let body = speaker_body_sdf(x, y);
            let s1 = sd_capsule(x, y, 0.24, -0.26, 0.72, 0.26, 0.085);
            let s2 = sd_capsule(x, y, 0.72, -0.26, 0.24, 0.26, 0.085);
            body.min(s1).min(s2)
        }
        Icon::SpeakerLow => {
            let body = speaker_body_sdf(x, y);
            let arc1 = sd_arc(x, y, -0.02, 0.0, 0.38, 0.08, -0.78, 1.56);
            body.min(arc1)
        }
        Icon::SpeakerHigh => {
            let body = speaker_body_sdf(x, y);
            let arc1 = sd_arc(x, y, -0.02, 0.0, 0.34, 0.075, -0.75, 1.50);
            let arc2 = sd_arc(x, y, -0.02, 0.0, 0.62, 0.075, -0.82, 1.64);
            body.min(arc1).min(arc2)
        }
        Icon::Sun => {
            let mut d = sd_circle(x, y, 0.0, 0.0, 0.34);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                let ca = a.cos();
                let sa = a.sin();
                d = d.min(sd_capsule(
                    x,
                    y,
                    ca * 0.56,
                    sa * 0.56,
                    ca * 0.78,
                    sa * 0.78,
                    0.075,
                ));
            }
            d
        }
        Icon::Battery => {
            let shell = sd_round_rect(x + 0.06, y, 0.68, 0.40, 0.14).abs() - 0.085;
            let nub = sd_round_rect(x - 0.78, y, 0.08, 0.18, 0.05);
            shell.min(nub)
        }
        Icon::Bolt => {
            let t1 = sd_triangle(x, y, 0.16, -0.78, -0.44, 0.10, 0.08, 0.06);
            let t2 = sd_triangle(x, y, -0.16, 0.78, 0.44, -0.10, -0.08, -0.06);
            t1.min(t2) - 0.02
        }
        Icon::Cpu => {
            let frame = sd_round_rect(x, y, 0.46, 0.46, 0.12).abs() - 0.08;
            let core = sd_round_rect(x, y, 0.18, 0.18, 0.05);
            let mut d = frame.min(core);
            for &o in &[-0.24f32, 0.24] {
                d = d
                    .min(sd_capsule(x, y, o, -0.56, o, -0.78, 0.065))
                    .min(sd_capsule(x, y, o, 0.56, o, 0.78, 0.065))
                    .min(sd_capsule(x, y, -0.56, o, -0.78, o, 0.065))
                    .min(sd_capsule(x, y, 0.56, o, 0.78, o, 0.065));
            }
            d
        }
        Icon::Ram => {
            let body = sd_round_rect(x, y + 0.04, 0.74, 0.34, 0.10).abs() - 0.075;
            let c1 = sd_round_rect(x + 0.36, y + 0.04, 0.13, 0.15, 0.03);
            let c2 = sd_round_rect(x, y + 0.04, 0.13, 0.15, 0.03);
            let c3 = sd_round_rect(x - 0.36, y + 0.04, 0.13, 0.15, 0.03);
            let p1 = sd_capsule(x, y, -0.44, 0.42, -0.44, 0.56, 0.065);
            let p2 = sd_capsule(x, y, 0.0, 0.42, 0.0, 0.56, 0.065);
            let p3 = sd_capsule(x, y, 0.44, 0.42, 0.44, 0.56, 0.065);
            body.min(c1).min(c2).min(c3).min(p1).min(p2).min(p3)
        }
        Icon::Wifi => {
            let dot = sd_circle(x, y, 0.0, 0.52, 0.12);
            let a1 = sd_arc(x, y, 0.0, 0.50, 0.42, 0.08, -2.35, 1.56);
            let a2 = sd_arc(x, y, 0.0, 0.50, 0.76, 0.08, -2.35, 1.56);
            let a3 = sd_arc(x, y, 0.0, 0.50, 1.10, 0.08, -2.30, 1.46);
            dot.min(a1).min(a2).min(a3)
        }
        Icon::Ethernet => {
            let b1 = sd_round_rect(x, y + 0.44, 0.22, 0.18, 0.05);
            let b2 = sd_round_rect(x + 0.44, y - 0.40, 0.18, 0.18, 0.05);
            let b3 = sd_round_rect(x - 0.44, y - 0.40, 0.18, 0.18, 0.05);
            let l1 = sd_capsule(x, y, 0.0, -0.24, 0.0, 0.04, 0.07);
            let l2 = sd_capsule(x, y, -0.44, 0.04, 0.44, 0.04, 0.07);
            let l3 = sd_capsule(x, y, -0.44, 0.04, -0.44, 0.22, 0.07);
            let l4 = sd_capsule(x, y, 0.44, 0.04, 0.44, 0.22, 0.07);
            b1.min(b2).min(b3).min(l1).min(l2).min(l3).min(l4)
        }
        Icon::Timer => {
            let ring = sd_circle(x, y, 0.0, 0.08, 0.62).abs() - 0.095;
            let h1 = sd_capsule(x, y, 0.0, 0.08, 0.0, -0.26, 0.08);
            let h2 = sd_capsule(x, y, 0.0, 0.08, 0.28, 0.20, 0.08);
            let top = sd_capsule(x, y, -0.22, -0.68, 0.22, -0.68, 0.08);
            let stem = sd_capsule(x, y, 0.0, -0.56, 0.0, -0.68, 0.075);
            ring.min(h1).min(h2).min(top).min(stem)
        }
        Icon::Stopwatch => {
            let ring = sd_circle(x, y, 0.0, 0.10, 0.58).abs() - 0.095;
            let hand = sd_capsule(x, y, 0.0, 0.10, 0.26, -0.18, 0.08);
            let cap = sd_capsule(x, y, -0.18, -0.68, 0.18, -0.68, 0.085);
            ring.min(hand).min(cap)
        }
        Icon::Bell => {
            let dome = sd_arc(x, y, 0.0, -0.10, 0.38, 0.095, -std::f32::consts::PI, std::f32::consts::PI);
            let l = sd_capsule(x, y, -0.38, -0.10, -0.50, 0.36, 0.09);
            let r = sd_capsule(x, y, 0.38, -0.10, 0.50, 0.36, 0.09);
            let bot = sd_capsule(x, y, -0.56, 0.36, 0.56, 0.36, 0.09);
            let clapper = sd_circle(x, y, 0.0, 0.58, 0.12);
            dome.min(l).min(r).min(bot).min(clapper)
        }
        Icon::SettingsGear => {
            let ring = sd_circle(x, y, 0.0, 0.0, 0.44).abs() - 0.135;
            let mut d = ring;
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                let ca = a.cos();
                let sa = a.sin();
                d = d.min(sd_capsule(
                    x,
                    y,
                    ca * 0.50,
                    sa * 0.50,
                    ca * 0.72,
                    sa * 0.72,
                    0.115,
                ));
            }
            d
        }
        Icon::Pin => {
            let head = sd_capsule(x, y, -0.32, -0.52, 0.32, -0.52, 0.09);
            let body = sd_capsule(x, y, -0.26, -0.06, 0.26, -0.06, 0.09);
            let l = sd_capsule(x, y, -0.22, -0.52, -0.22, -0.06, 0.085);
            let r = sd_capsule(x, y, 0.22, -0.52, 0.22, -0.06, 0.085);
            let needle = sd_capsule(x, y, 0.0, -0.02, 0.0, 0.64, 0.08);
            head.min(body).min(l).min(r).min(needle)
        }
        Icon::PinFilled => {
            let head = sd_round_rect(x, y + 0.32, 0.30, 0.28, 0.10);
            let brim = sd_capsule(x, y, -0.40, -0.04, 0.40, -0.04, 0.10);
            let needle = sd_capsule(x, y, 0.0, 0.0, 0.0, 0.68, 0.085);
            head.min(brim).min(needle)
        }
        Icon::ChevronRight => {
            let a = sd_capsule(x, y, -0.22, -0.46, 0.26, 0.0, 0.105);
            let b = sd_capsule(x, y, 0.26, 0.0, -0.22, 0.46, 0.105);
            a.min(b)
        }
        Icon::Check => {
            let a = sd_capsule(x, y, -0.50, 0.04, -0.14, 0.42, stroke * 0.85);
            let b = sd_capsule(x, y, -0.14, 0.42, 0.54, -0.40, stroke * 0.85);
            a.min(b)
        }
        Icon::Close => {
            let a = sd_capsule(x, y, -0.42, -0.42, 0.42, 0.42, 0.105);
            let b = sd_capsule(x, y, 0.42, -0.42, -0.42, 0.42, 0.105);
            a.min(b)
        }
        Icon::MusicNote => {
            let h1 = sd_circle(x, y, -0.34, 0.44, 0.22);
            let h2 = sd_circle(x, y, 0.38, 0.30, 0.22);
            let s1 = sd_capsule(x, y, -0.16, 0.42, -0.16, -0.44, 0.08);
            let s2 = sd_capsule(x, y, 0.56, 0.28, 0.56, -0.58, 0.08);
            let beam = sd_capsule(x, y, -0.16, -0.44, 0.56, -0.58, 0.10);
            h1.min(h2).min(s1).min(s2).min(beam)
        }
        Icon::Clipboard => {
            let board = sd_round_rect(x, y - 0.08, 0.52, 0.60, 0.12).abs() - 0.085;
            let clip = sd_round_rect(x, y + 0.58, 0.24, 0.12, 0.06);
            let l1 = sd_capsule(x, y, -0.26, -0.06, 0.26, -0.06, 0.065);
            let l2 = sd_capsule(x, y, -0.26, 0.22, 0.16, 0.22, 0.065);
            board.min(clip).min(l1).min(l2)
        }
        Icon::Terminal => {
            let frame = sd_round_rect(x, y, 0.68, 0.54, 0.14).abs() - 0.085;
            let a = sd_capsule(x, y, -0.38, -0.18, -0.14, 0.04, 0.08);
            let b = sd_capsule(x, y, -0.14, 0.04, -0.38, 0.26, 0.08);
            let u = sd_capsule(x, y, 0.04, 0.26, 0.38, 0.26, 0.08);
            frame.min(a).min(b).min(u)
        }
        Icon::Folder => {
            let base = sd_round_rect(x, y - 0.10, 0.68, 0.44, 0.12).abs() - 0.085;
            let tab = sd_capsule(x, y, -0.52, -0.44, -0.08, -0.44, 0.085);
            base.min(tab)
        }
        Icon::Activity => {
            let p1 = sd_capsule(x, y, -0.74, 0.08, -0.38, 0.08, 0.09);
            let p2 = sd_capsule(x, y, -0.38, 0.08, -0.14, -0.52, 0.09);
            let p3 = sd_capsule(x, y, -0.14, -0.52, 0.18, 0.54, 0.09);
            let p4 = sd_capsule(x, y, 0.18, 0.54, 0.42, 0.08, 0.09);
            let p5 = sd_capsule(x, y, 0.42, 0.08, 0.74, 0.08, 0.09);
            p1.min(p2).min(p3).min(p4).min(p5)
        }
        Icon::Lock => {
            let body = sd_round_rect(x, y - 0.18, 0.54, 0.42, 0.12);
            let shackle = sd_arc(x, y + 0.18, 0.0, -0.22, 0.34, 0.095, -std::f32::consts::PI, std::f32::consts::PI);
            let l = sd_capsule(x, y, -0.34, -0.22, -0.34, -0.02, 0.095);
            let r = sd_capsule(x, y, 0.34, -0.22, 0.34, -0.02, 0.095);
            body.min(shackle).min(l).min(r)
        }
        Icon::Moon => {
            let outer = sd_circle(x, y, -0.04, 0.0, 0.62);
            let inner = sd_circle(x, y, 0.28, -0.22, 0.54);
            outer.max(-inner)
        }
        Icon::Dropper => {
            let shaft = sd_capsule(x, y, -0.44, 0.44, 0.32, -0.32, 0.14);
            let tip = sd_capsule(x, y, -0.62, 0.62, -0.40, 0.40, 0.075);
            let collar = sd_capsule(x, y, 0.04, -0.30, 0.34, 0.0, 0.10);
            let bulb = sd_circle(x, y, 0.46, -0.46, 0.20);
            shaft.min(tip).min(collar).min(bulb)
        }
        Icon::ScanText => {
            let t = 0.085;
            let tl = sd_capsule(x, y, -0.62, -0.62, -0.28, -0.62, t)
                .min(sd_capsule(x, y, -0.62, -0.62, -0.62, -0.28, t));
            let tr = sd_capsule(x, y, 0.62, -0.62, 0.28, -0.62, t)
                .min(sd_capsule(x, y, 0.62, -0.62, 0.62, -0.28, t));
            let bl = sd_capsule(x, y, -0.62, 0.62, -0.28, 0.62, t)
                .min(sd_capsule(x, y, -0.62, 0.62, -0.62, 0.28, t));
            let br = sd_capsule(x, y, 0.62, 0.62, 0.28, 0.62, t)
                .min(sd_capsule(x, y, 0.62, 0.62, 0.62, 0.28, t));
            let l1 = sd_capsule(x, y, -0.30, -0.14, 0.30, -0.14, 0.075);
            let l2 = sd_capsule(x, y, -0.30, 0.16, 0.16, 0.16, 0.075);
            tl.min(tr).min(bl).min(br).min(l1).min(l2)
        }
        Icon::FileDoc => {
            let frame = sd_round_rect(x, y, 0.50, 0.64, 0.11).abs() - 0.08;
            let l1 = sd_capsule(x, y, -0.24, -0.18, 0.24, -0.18, 0.065);
            let l2 = sd_capsule(x, y, -0.24, 0.10, 0.24, 0.10, 0.065);
            let l3 = sd_capsule(x, y, -0.24, 0.36, 0.08, 0.36, 0.065);
            frame.min(l1).min(l2).min(l3)
        }
        Icon::Note => {
            let frame = sd_round_rect(x, y, 0.56, 0.58, 0.12).abs() - 0.08;
            let l1 = sd_capsule(x, y, -0.28, -0.22, 0.28, -0.22, 0.068);
            let l2 = sd_capsule(x, y, -0.28, 0.04, 0.28, 0.04, 0.068);
            let l3 = sd_capsule(x, y, -0.28, 0.30, 0.10, 0.30, 0.068);
            frame.min(l1).min(l2).min(l3)
        }
        Icon::Lyrics => {
            let l1 = sd_capsule(x, y, -0.58, -0.34, 0.58, -0.34, 0.09);
            let l2 = sd_capsule(x, y, -0.58, 0.0, 0.34, 0.0, 0.09);
            let l3 = sd_capsule(x, y, -0.58, 0.34, 0.50, 0.34, 0.09);
            l1.min(l2).min(l3)
        }
        Icon::SkipForward => {
            let t1 = sd_triangle(x + 0.26, y, -0.36, -0.44, 0.22, 0.0, -0.36, 0.44) - 0.03;
            let t2 = sd_triangle(x - 0.18, y, -0.36, -0.44, 0.22, 0.0, -0.36, 0.44) - 0.03;
            let bar = sd_round_rect(x - 0.52, y, 0.08, 0.44, 0.05);
            t1.min(t2).min(bar)
        }
    }
}

#[inline]
fn speaker_body_sdf(x: f32, y: f32) -> f32 {
    let base = sd_round_rect(x + 0.52, y, 0.18, 0.24, 0.06);
    let cone = sd_triangle(x, y, -0.50, 0.0, -0.04, -0.52, -0.04, 0.52) - 0.04;
    base.min(cone)
}

/// Draws a crisp anti-aliased vector icon centered at `(cx, cy)` with nominal width/height `size_px`.
pub fn draw_icon(
    buf: &mut PixelBuffer,
    icon: Icon,
    cx: f32,
    cy: f32,
    size_px: f32,
    color: ColorRgba,
) {
    if size_px < 2.0 || color.a <= 0.002 || buf.width == 0 || buf.height == 0 {
        return;
    }
    let half = size_px * 0.5;
    let inv_half = 1.0 / half;
    let pad = 1.5;
    let x0 = (cx - half - pad).floor().max(0.0) as i32;
    let y0 = (cy - half - pad).floor().max(0.0) as i32;
    let x1 = (cx + half + pad).ceil().min(buf.width as f32) as i32;
    let y1 = (cy + half + pad).ceil().min(buf.height as f32) as i32;
    let bw = buf.width as usize;

    for y in y0..y1 {
        let ny = (y as f32 + 0.5 - cy) * inv_half;
        let row = y as usize * bw;
        for x in x0..x1 {
            let nx = (x as f32 + 0.5 - cx) * inv_half;
            let dist_px = eval_icon_sdf(icon, nx, ny) * half;
            let cov = sd_coverage(dist_px);
            if cov > 0.002 {
                buf.pixels[row + x as usize] =
                    blend_over_straight(buf.pixels[row + x as usize], color, cov);
            }
        }
    }
}

/// Draws a filled battery glyph with live percentage fill bar & optional charging accent.
#[allow(clippy::too_many_arguments)]
pub fn draw_battery_icon(
    buf: &mut PixelBuffer,
    cx: f32,
    cy: f32,
    size_px: f32,
    percent: f32,
    shell_color: ColorRgba,
    fill_color: ColorRgba,
    charging: bool,
) {
    draw_icon(buf, Icon::Battery, cx, cy, size_px, shell_color);
    let pct = percent.clamp(0.0, 1.0);
    let half = size_px * 0.5;
    let max_w = size_px * 0.50;
    let fill_w = (max_w * pct).max(if pct > 0.01 { 1.5 } else { 0.0 });
    let fill_h = size_px * 0.24;
    let fx = cx - half * 0.56;
    let fy = cy - fill_h * 0.5;

    let x0 = fx.floor().max(0.0) as i32;
    let y0 = fy.floor().max(0.0) as i32;
    let x1 = (fx + fill_w).ceil().min(buf.width as f32) as i32;
    let y1 = (fy + fill_h).ceil().min(buf.height as f32) as i32;
    let bw = buf.width as usize;
    let fh_h = fill_h * 0.5;
    let fw_h = fill_w * 0.5;
    let fcx = fx + fw_h;
    let fcy = fy + fh_h;
    let fr = (fill_h * 0.24).min(fw_h);
    for y in y0..y1 {
        let py = y as f32 + 0.5 - fcy;
        let row = y as usize * bw;
        for x in x0..x1 {
            let px = x as f32 + 0.5 - fcx;
            let cov = sd_coverage(sd_round_rect(px, py, fw_h, fh_h, fr));
            if cov > 0.002 {
                buf.pixels[row + x as usize] =
                    blend_over_straight(buf.pixels[row + x as usize], fill_color, cov);
            }
        }
    }
    if charging {
        draw_icon(buf, Icon::Bolt, cx - half * 0.06, cy, size_px * 0.42, ColorRgba::WHITE.with_alpha(fill_color.a));
    }
}
