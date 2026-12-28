//! Full customizable configuration schema, material presets, and TOML persistence.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{ClipboardEntry, ColorRgba, LauncherItem};

pub const CURRENT_SCHEMA_VERSION: u32 = 1;

/// Built-in liquid & rust-glass surface presets (20 curated designer-grade skins).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GlassPreset {
    #[default]
    RustGlass,
    LiquidObsidian,
    CopperFrost,
    FrostedClear,
    MinimalDark,
    CatppuccinMocha,
    NordFrost,
    TokyoNight,
    GruvboxWarm,
    RosePine,
    TitaniumBrushed,
    AmberCrt,
    InkPaper,
    EmeraldForest,
    MidnightOled,
    DraculaGlass,
    SolarizedDark,
    MonokaiPro,
    SakuraFrost,
    SapphireDepth,
}

impl GlassPreset {
    pub const ALL: &'static [GlassPreset] = &[
        GlassPreset::RustGlass,
        GlassPreset::LiquidObsidian,
        GlassPreset::CopperFrost,
        GlassPreset::FrostedClear,
        GlassPreset::MinimalDark,
        GlassPreset::CatppuccinMocha,
        GlassPreset::NordFrost,
        GlassPreset::TokyoNight,
        GlassPreset::GruvboxWarm,
        GlassPreset::RosePine,
        GlassPreset::TitaniumBrushed,
        GlassPreset::AmberCrt,
        GlassPreset::InkPaper,
        GlassPreset::EmeraldForest,
        GlassPreset::MidnightOled,
        GlassPreset::DraculaGlass,
        GlassPreset::SolarizedDark,
        GlassPreset::MonokaiPro,
        GlassPreset::SakuraFrost,
        GlassPreset::SapphireDepth,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::RustGlass => "Rust Glass",
            Self::LiquidObsidian => "Liquid Obsidian",
            Self::CopperFrost => "Copper Frost",
            Self::FrostedClear => "Frosted Clear",
            Self::MinimalDark => "Minimal Dark",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::NordFrost => "Nord Frost",
            Self::TokyoNight => "Tokyo Night",
            Self::GruvboxWarm => "Gruvbox Warm",
            Self::RosePine => "Rosé Pine",
            Self::TitaniumBrushed => "Titanium Brushed",
            Self::AmberCrt => "Amber CRT",
            Self::InkPaper => "Ink Paper",
            Self::EmeraldForest => "Emerald Forest",
            Self::MidnightOled => "Midnight OLED",
            Self::DraculaGlass => "Dracula Glass",
            Self::SolarizedDark => "Solarized Dark",
            Self::MonokaiPro => "Monokai Pro",
            Self::SakuraFrost => "Sakura Frost",
            Self::SapphireDepth => "Sapphire Depth",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::RustGlass => "rust_glass",
            Self::LiquidObsidian => "liquid_obsidian",
            Self::CopperFrost => "copper_frost",
            Self::FrostedClear => "frosted_clear",
            Self::MinimalDark => "minimal_dark",
            Self::CatppuccinMocha => "catppuccin_mocha",
            Self::NordFrost => "nord_frost",
            Self::TokyoNight => "tokyo_night",
            Self::GruvboxWarm => "gruvbox_warm",
            Self::RosePine => "rose_pine",
            Self::TitaniumBrushed => "titanium_brushed",
            Self::AmberCrt => "amber_crt",
            Self::InkPaper => "ink_paper",
            Self::EmeraldForest => "emerald_forest",
            Self::MidnightOled => "midnight_oled",
            Self::DraculaGlass => "dracula_glass",
            Self::SolarizedDark => "solarized_dark",
            Self::MonokaiPro => "monokai_pro",
            Self::SakuraFrost => "sakura_frost",
            Self::SapphireDepth => "sapphire_depth",
        }
    }

    /// Baseline physically-inspired shader parameters for this preset.
    pub fn material_params(self) -> MaterialParams {
        let base = match self {
            // Deep oxidized iron-glass with warm rust-copper Fresnel rim & caustic sheen.
            Self::RustGlass => (
                ColorRgba::from_rgb_u8(28, 17, 14),
                ColorRgba::from_rgb_u8(54, 24, 16),
                ColorRgba::from_rgb_u8(224, 114, 62),
                ColorRgba::from_rgb_u8(242, 162, 108),
                ColorRgba::from_rgb_u8(250, 242, 236),
                ColorRgba::from_rgb_u8(196, 172, 158),
                0.86, 0.72, true, 0.52, 0.045, 0.36, 0.78, 0.28, 0.56,
            ),
            // Smoked volcanic obsidian with subtle cool-silver liquid rim.
            Self::LiquidObsidian => (
                ColorRgba::from_rgb_u8(11, 13, 17),
                ColorRgba::from_rgb_u8(22, 26, 34),
                ColorRgba::from_rgb_u8(130, 174, 255),
                ColorRgba::from_rgb_u8(190, 212, 245),
                ColorRgba::from_rgb_u8(244, 247, 252),
                ColorRgba::from_rgb_u8(158, 170, 188),
                0.88, 0.80, true, 0.08, 0.025, 0.28, 0.82, 0.34, 0.62,
            ),
            // Brushed warm copper frost over smoky bronze glass.
            Self::CopperFrost => (
                ColorRgba::from_rgb_u8(46, 29, 22),
                ColorRgba::from_rgb_u8(84, 48, 34),
                ColorRgba::from_rgb_u8(240, 160, 102),
                ColorRgba::from_rgb_u8(252, 206, 162),
                ColorRgba::from_rgb_u8(255, 248, 242),
                ColorRgba::from_rgb_u8(216, 188, 168),
                0.78, 0.88, true, 0.38, 0.055, 0.42, 0.74, 0.24, 0.48,
            ),
            // High-translucency liquid clear glass for bright desktop contrast.
            Self::FrostedClear => (
                ColorRgba::from_rgb_u8(228, 234, 242),
                ColorRgba::from_rgb_u8(204, 214, 228),
                ColorRgba::from_rgb_u8(212, 92, 48),
                ColorRgba::from_rgb_u8(255, 255, 255),
                ColorRgba::from_rgb_u8(22, 24, 30),
                ColorRgba::from_rgb_u8(74, 82, 96),
                0.62, 0.92, true, 0.04, 0.030, 0.50, 0.90, 0.22, 0.36,
            ),
            // Ultra-minimal matte dark shell (lowest visual noise & lowest draw cost).
            Self::MinimalDark => (
                ColorRgba::from_rgb_u8(12, 12, 14),
                ColorRgba::from_rgb_u8(18, 18, 22),
                ColorRgba::from_rgb_u8(230, 118, 68),
                ColorRgba::from_rgb_u8(84, 84, 92),
                ColorRgba::from_rgb_u8(242, 242, 245),
                ColorRgba::from_rgb_u8(152, 152, 162),
                0.94, 0.25, false, 0.0, 0.012, 0.08, 0.32, 0.14, 0.44,
            ),
            // Catppuccin Mocha — cozy slate-espresso with soft mauve accent.
            Self::CatppuccinMocha => (
                ColorRgba::from_rgb_u8(30, 30, 46),
                ColorRgba::from_rgb_u8(24, 24, 37),
                ColorRgba::from_rgb_u8(203, 166, 247),
                ColorRgba::from_rgb_u8(180, 190, 254),
                ColorRgba::from_rgb_u8(205, 214, 244),
                ColorRgba::from_rgb_u8(166, 173, 200),
                0.90, 0.76, true, 0.04, 0.024, 0.24, 0.68, 0.26, 0.58,
            ),
            // Nord Frost — calm Arctic polar night with ice-blue frost highlight.
            Self::NordFrost => (
                ColorRgba::from_rgb_u8(46, 52, 64),
                ColorRgba::from_rgb_u8(59, 66, 82),
                ColorRgba::from_rgb_u8(136, 192, 208),
                ColorRgba::from_rgb_u8(216, 222, 233),
                ColorRgba::from_rgb_u8(236, 239, 244),
                ColorRgba::from_rgb_u8(181, 192, 208),
                0.86, 0.84, true, 0.02, 0.028, 0.30, 0.72, 0.22, 0.50,
            ),
            // Tokyo Night — deep indigo storm with restrained periwinkle-blue glow.
            Self::TokyoNight => (
                ColorRgba::from_rgb_u8(26, 27, 38),
                ColorRgba::from_rgb_u8(36, 40, 59),
                ColorRgba::from_rgb_u8(122, 162, 247),
                ColorRgba::from_rgb_u8(169, 177, 214),
                ColorRgba::from_rgb_u8(192, 202, 245),
                ColorRgba::from_rgb_u8(138, 148, 184),
                0.90, 0.78, true, 0.05, 0.022, 0.32, 0.76, 0.30, 0.60,
            ),
            // Gruvbox Warm — earthy dark charcoal with muted burnt-orange warmth.
            Self::GruvboxWarm => (
                ColorRgba::from_rgb_u8(40, 40, 40),
                ColorRgba::from_rgb_u8(60, 56, 54),
                ColorRgba::from_rgb_u8(224, 134, 66),
                ColorRgba::from_rgb_u8(213, 196, 161),
                ColorRgba::from_rgb_u8(235, 219, 178),
                ColorRgba::from_rgb_u8(189, 174, 147),
                0.92, 0.62, true, 0.28, 0.042, 0.22, 0.58, 0.20, 0.56,
            ),
            // Rosé Pine — velvety twilight plum with muted rose and iris sheen.
            Self::RosePine => (
                ColorRgba::from_rgb_u8(25, 23, 36),
                ColorRgba::from_rgb_u8(38, 35, 58),
                ColorRgba::from_rgb_u8(235, 188, 186),
                ColorRgba::from_rgb_u8(196, 167, 231),
                ColorRgba::from_rgb_u8(224, 222, 244),
                ColorRgba::from_rgb_u8(144, 140, 170),
                0.89, 0.78, true, 0.10, 0.026, 0.28, 0.72, 0.28, 0.58,
            ),
            // Titanium Brushed — precision anodized gunmetal with crisp steel bevel.
            Self::TitaniumBrushed => (
                ColorRgba::from_rgb_u8(43, 46, 51),
                ColorRgba::from_rgb_u8(63, 68, 77),
                ColorRgba::from_rgb_u8(184, 194, 204),
                ColorRgba::from_rgb_u8(228, 232, 236),
                ColorRgba::from_rgb_u8(244, 246, 248),
                ColorRgba::from_rgb_u8(182, 190, 199),
                0.89, 0.68, true, 0.12, 0.052, 0.34, 0.84, 0.16, 0.54,
            ),
            // Amber CRT — warm phosphor-tube glass with restrained vintage glow.
            Self::AmberCrt => (
                ColorRgba::from_rgb_u8(25, 19, 12),
                ColorRgba::from_rgb_u8(42, 31, 18),
                ColorRgba::from_rgb_u8(240, 164, 66),
                ColorRgba::from_rgb_u8(245, 196, 120),
                ColorRgba::from_rgb_u8(252, 232, 197),
                ColorRgba::from_rgb_u8(196, 160, 107),
                0.92, 0.56, true, 0.34, 0.050, 0.44, 0.74, 0.14, 0.62,
            ),
            // Ink Paper — matte light ceramic / e-ink shell for light-mode desktops.
            Self::InkPaper => (
                ColorRgba::from_rgb_u8(242, 239, 233),
                ColorRgba::from_rgb_u8(229, 224, 214),
                ColorRgba::from_rgb_u8(184, 80, 50),
                ColorRgba::from_rgb_u8(255, 255, 255),
                ColorRgba::from_rgb_u8(31, 29, 26),
                ColorRgba::from_rgb_u8(98, 92, 83),
                0.96, 0.22, false, 0.04, 0.038, 0.12, 0.42, 0.16, 0.34,
            ),
            // Emerald Forest — deep botanical pine glass with soft sage specular rim.
            Self::EmeraldForest => (
                ColorRgba::from_rgb_u8(16, 30, 25),
                ColorRgba::from_rgb_u8(27, 51, 42),
                ColorRgba::from_rgb_u8(93, 187, 146),
                ColorRgba::from_rgb_u8(167, 223, 197),
                ColorRgba::from_rgb_u8(230, 244, 238),
                ColorRgba::from_rgb_u8(159, 192, 177),
                0.88, 0.74, true, 0.16, 0.032, 0.30, 0.70, 0.22, 0.56,
            ),
            // Midnight OLED — pure #000000 stealth notch for maximum contrast & zero glare.
            Self::MidnightOled => (
                ColorRgba::from_rgb_u8(0, 0, 0),
                ColorRgba::from_rgb_u8(6, 6, 8),
                ColorRgba::from_rgb_u8(212, 212, 216),
                ColorRgba::from_rgb_u8(46, 46, 52),
                ColorRgba::from_rgb_u8(245, 245, 247),
                ColorRgba::from_rgb_u8(148, 148, 156),
                1.00, 0.00, false, 0.0, 0.0, 0.0, 0.18, 0.12, 0.30,
            ),
            // Dracula Glass — smoked charcoal-violet with soft lavender accent & crisp rim.
            Self::DraculaGlass => (
                ColorRgba::from_rgb_u8(40, 42, 54),
                ColorRgba::from_rgb_u8(52, 55, 70),
                ColorRgba::from_rgb_u8(189, 147, 249),
                ColorRgba::from_rgb_u8(226, 217, 248),
                ColorRgba::from_rgb_u8(248, 248, 242),
                ColorRgba::from_rgb_u8(182, 186, 212),
                0.89, 0.78, true, 0.06, 0.026, 0.30, 0.76, 0.30, 0.58,
            ),
            // Solarized Dark — calm deep ocean teal with muted cyan accent.
            Self::SolarizedDark => (
                ColorRgba::from_rgb_u8(0, 43, 54),
                ColorRgba::from_rgb_u8(7, 54, 66),
                ColorRgba::from_rgb_u8(42, 161, 152),
                ColorRgba::from_rgb_u8(147, 161, 161),
                ColorRgba::from_rgb_u8(238, 232, 213),
                ColorRgba::from_rgb_u8(147, 161, 161),
                0.91, 0.70, true, 0.08, 0.032, 0.24, 0.64, 0.22, 0.54,
            ),
            // Monokai Pro — matte warm obsidian-ash with refined warm gold highlight.
            Self::MonokaiPro => (
                ColorRgba::from_rgb_u8(45, 42, 46),
                ColorRgba::from_rgb_u8(64, 62, 65),
                ColorRgba::from_rgb_u8(255, 216, 102),
                ColorRgba::from_rgb_u8(242, 238, 230),
                ColorRgba::from_rgb_u8(252, 252, 250),
                ColorRgba::from_rgb_u8(193, 192, 192),
                0.91, 0.64, true, 0.14, 0.036, 0.26, 0.66, 0.20, 0.56,
            ),
            // Sakura Frost — soft dusky-blush light frosted glass with dark plum-charcoal ink.
            Self::SakuraFrost => (
                ColorRgba::from_rgb_u8(247, 236, 239),
                ColorRgba::from_rgb_u8(236, 216, 222),
                ColorRgba::from_rgb_u8(194, 78, 114),
                ColorRgba::from_rgb_u8(255, 255, 255),
                ColorRgba::from_rgb_u8(45, 32, 40),
                ColorRgba::from_rgb_u8(110, 84, 98),
                0.84, 0.86, true, 0.05, 0.028, 0.34, 0.78, 0.22, 0.34,
            ),
            // Sapphire Depth — rich deep oceanic navy-sapphire with crisp cerulean rim.
            Self::SapphireDepth => (
                ColorRgba::from_rgb_u8(14, 28, 54),
                ColorRgba::from_rgb_u8(24, 45, 84),
                ColorRgba::from_rgb_u8(93, 169, 246),
                ColorRgba::from_rgb_u8(184, 215, 252),
                ColorRgba::from_rgb_u8(236, 244, 255),
                ColorRgba::from_rgb_u8(155, 181, 214),
                0.88, 0.82, true, 0.06, 0.028, 0.38, 0.84, 0.30, 0.58,
            ),
        };
        let (
            tint,
            tint_secondary,
            accent,
            rim,
            text_primary,
            text_secondary,
            opacity,
            blur_strength,
            use_system_acrylic,
            rust_patina,
            noise_grain,
            caustic_intensity,
            fresnel_strength,
            album_art_bleed,
            shadow_strength,
        ) = base;
        MaterialParams {
            tint,
            tint_secondary,
            accent,
            rim,
            text_primary,
            text_secondary,
            opacity,
            blur_strength,
            use_system_acrylic,
            rust_patina,
            noise_grain,
            caustic_intensity,
            fresnel_strength,
            album_art_bleed,
            shadow_strength,
            corner_radius_override: None,
            corner_style: CornerStyle::default(),
            border_style: BorderStyle::default(),
            texture_grain: 0.35,
            idle_opacity: 1.0,
            accent_from_artwork: true,
            eq_style: EqStyle::default(),
            ambient_breathing: false,
        }
    }
}

/// Spring motion feel preset controlling liquid deformation and settle speed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AnimationStyle {
    #[default]
    Liquid,
    Silk,
    Snappy,
    Jelly,
    Reduced,
}

impl AnimationStyle {
    pub const ALL: &'static [AnimationStyle] = &[
        AnimationStyle::Liquid,
        AnimationStyle::Silk,
        AnimationStyle::Snappy,
        AnimationStyle::Jelly,
        AnimationStyle::Reduced,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Liquid => "Liquid",
            Self::Silk => "Silk",
            Self::Snappy => "Snappy",
            Self::Jelly => "Jelly",
            Self::Reduced => "Reduced",
        }
    }

    /// Returns `(stiffness, damping_ratio, mass, stretch_amount, squash_amount, reduce_motion)`.
    pub fn params(self) -> (f32, f32, f32, f32, f32, bool) {
        match self {
            Self::Liquid => (340.0, 0.82, 1.00, 0.22, 0.14, false),
            Self::Silk => (260.0, 0.98, 1.05, 0.12, 0.08, false),
            Self::Snappy => (580.0, 0.90, 0.88, 0.16, 0.10, false),
            Self::Jelly => (320.0, 0.50, 1.00, 0.34, 0.22, false),
            Self::Reduced => (420.0, 1.00, 1.00, 0.00, 0.00, true),
        }
    }

    pub fn apply_to(self, cfg: &mut PhysicsConfig) {
        let (k, z, m, st, sq, rm) = self.params();
        cfg.animation_style = self;
        cfg.stiffness = k;
        cfg.damping_ratio = z;
        cfg.mass = m;
        cfg.stretch_amount = st;
        cfg.squash_amount = sq;
        cfg.reduce_motion = rm;
    }
}

/// Visual equalizer style rendered in compact & expanded media views.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EqStyle {
    #[default]
    Bars,
    Wave,
    Dots,
    Minimal,
}

impl EqStyle {
    pub const ALL: &'static [EqStyle] = &[
        EqStyle::Bars,
        EqStyle::Wave,
        EqStyle::Dots,
        EqStyle::Minimal,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bars => "Bars",
            Self::Wave => "Wave",
            Self::Dots => "Dots",
            Self::Minimal => "Minimal",
        }
    }
}

/// Corner curvature profile for the island capsule SDF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CornerStyle {
    #[default]
    Squircle,
    Rounded,
    Sharp,
    Capsule,
}

impl CornerStyle {
    pub const ALL: &'static [CornerStyle] = &[
        CornerStyle::Squircle,
        CornerStyle::Rounded,
        CornerStyle::Sharp,
        CornerStyle::Capsule,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Squircle => "Squircle",
            Self::Rounded => "Rounded",
            Self::Sharp => "Sharp",
            Self::Capsule => "Capsule",
        }
    }
}

/// Outer edge rim treatment for the island shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BorderStyle {
    #[default]
    Fresnel,
    Hairline,
    Glow,
    None,
}

impl BorderStyle {
    pub const ALL: &'static [BorderStyle] = &[
        BorderStyle::Fresnel,
        BorderStyle::Hairline,
        BorderStyle::Glow,
        BorderStyle::None,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Fresnel => "Fresnel",
            Self::Hairline => "Hairline",
            Self::Glow => "Glow",
            Self::None => "None",
        }
    }
}

/// Content layout density displayed when collapsed in `Compact` mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CompactStyle {
    #[default]
    Full,
    Minimal,
    Clock,
    Waveform,
    Battery,
}

impl CompactStyle {
    pub const ALL: &'static [CompactStyle] = &[
        CompactStyle::Full,
        CompactStyle::Minimal,
        CompactStyle::Clock,
        CompactStyle::Waveform,
        CompactStyle::Battery,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "Full",
            Self::Minimal => "Minimal",
            Self::Clock => "Clock",
            Self::Waveform => "Waveform",
            Self::Battery => "Battery",
        }
    }
}

/// Resolved material parameters consumed directly by the renderer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialParams {
    pub tint: ColorRgba,
    pub tint_secondary: ColorRgba,
    pub accent: ColorRgba,
    pub rim: ColorRgba,
    pub text_primary: ColorRgba,
    pub text_secondary: ColorRgba,
    pub opacity: f32,
    pub blur_strength: f32,
    pub use_system_acrylic: bool,
    pub rust_patina: f32,
    pub noise_grain: f32,
    pub caustic_intensity: f32,
    pub fresnel_strength: f32,
    pub album_art_bleed: f32,
    pub shadow_strength: f32,
    pub corner_radius_override: Option<f32>,
    pub corner_style: CornerStyle,
    pub border_style: BorderStyle,
    pub texture_grain: f32,
    pub idle_opacity: f32,
    pub accent_from_artwork: bool,
    pub eq_style: EqStyle,
    pub ambient_breathing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PillStyle {
    #[default]
    FloatingPill,
    NotchAttached,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MonitorTarget {
    #[default]
    Primary,
    Cursor,
    Index(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AnchorHorizontal {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FpsCap {
    Eco30,
    #[default]
    Balanced60,
    Fluid120,
    Adaptive,
}

impl FpsCap {
    pub fn label(self) -> &'static str {
        match self {
            Self::Eco30 => "Eco (30 FPS)",
            Self::Balanced60 => "Balanced (60 FPS)",
            Self::Fluid120 => "Fluid (120 FPS)",
            Self::Adaptive => "Adaptive",
        }
    }

    pub fn target_hz(self, monitor_hz: u32) -> u32 {
        let m = monitor_hz.clamp(30, 240);
        match self {
            Self::Eco30 => 30,
            Self::Balanced60 => 60.min(m.max(60)),
            Self::Fluid120 => 120,
            Self::Adaptive => m,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MaterialConfig {
    pub preset: GlassPreset,
    /// When `true`, preset color & effect values are used directly unless overridden below.
    pub opacity: f32,
    pub blur_strength: f32,
    pub use_system_acrylic: bool,
    pub tint_hex: String,
    pub accent_hex: String,
    pub rim_hex: String,
    pub rust_patina: f32,
    pub noise_grain: f32,
    pub caustic_intensity: f32,
    pub fresnel_strength: f32,
    pub album_art_bleed: f32,
    pub shadow_strength: f32,
    pub corner_radius_override: Option<f32>,
    pub corner_style: CornerStyle,
    pub border_style: BorderStyle,
    pub texture_grain: f32,
    pub idle_opacity: f32,
    pub accent_from_artwork: bool,
    pub eq_style: EqStyle,
    pub ambient_breathing: bool,
}

impl Default for MaterialConfig {
    fn default() -> Self {
        let p = GlassPreset::RustGlass.material_params();
        Self {
            preset: GlassPreset::RustGlass,
            opacity: p.opacity,
            blur_strength: p.blur_strength,
            use_system_acrylic: p.use_system_acrylic,
            tint_hex: p.tint.to_hex_rgb(),
            accent_hex: p.accent.to_hex_rgb(),
            rim_hex: p.rim.to_hex_rgb(),
            rust_patina: p.rust_patina,
            noise_grain: p.noise_grain,
            caustic_intensity: p.caustic_intensity,
            fresnel_strength: p.fresnel_strength,
            album_art_bleed: p.album_art_bleed,
            shadow_strength: p.shadow_strength,
            corner_radius_override: None,
            corner_style: p.corner_style,
            border_style: p.border_style,
            texture_grain: p.texture_grain,
            idle_opacity: p.idle_opacity,
            accent_from_artwork: p.accent_from_artwork,
            eq_style: p.eq_style,
            ambient_breathing: p.ambient_breathing,
        }
    }
}

impl MaterialConfig {
    /// Copies preset defaults into every material field (preserving shape/idle preferences).
    pub fn apply_preset(&mut self, preset: GlassPreset) {
        let p = preset.material_params();
        self.preset = preset;
        self.opacity = p.opacity;
        self.blur_strength = p.blur_strength;
        self.use_system_acrylic = p.use_system_acrylic;
        self.tint_hex = p.tint.to_hex_rgb();
        self.accent_hex = p.accent.to_hex_rgb();
        self.rim_hex = p.rim.to_hex_rgb();
        self.rust_patina = p.rust_patina;
        self.noise_grain = p.noise_grain;
        self.caustic_intensity = p.caustic_intensity;
        self.fresnel_strength = p.fresnel_strength;
        self.album_art_bleed = p.album_art_bleed;
        self.shadow_strength = p.shadow_strength;
        self.corner_radius_override = p.corner_radius_override;
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutConfig {
    pub style: PillStyle,
    pub compact_style: CompactStyle,
    pub monitor: MonitorTarget,
    pub anchor: AnchorHorizontal,
    /// Horizontal offset in logical pixels from anchor position.
    pub offset_x: f32,
    /// Vertical offset in logical pixels from top edge (ignored/clamped in NotchAttached).
    pub offset_y: f32,
    /// Global UI scale multiplier (`0.75..=2.0`).
    pub scale: f32,
    pub compact_width: f32,
    pub compact_height: f32,
    pub expanded_width: f32,
    pub expanded_height: f32,
    pub corner_radius: f32,
    /// Transparent canvas margin in logical pixels around the pill for shadow/stretch/glow.
    pub margin_px: f32,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            style: PillStyle::FloatingPill,
            compact_style: CompactStyle::Full,
            monitor: MonitorTarget::Primary,
            anchor: AnchorHorizontal::Center,
            offset_x: 0.0,
            offset_y: 8.0,
            scale: 1.0,
            compact_width: 196.0,
            compact_height: 36.0,
            expanded_width: 440.0,
            expanded_height: 148.0,
            corner_radius: 18.0,
            margin_px: 24.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhysicsConfig {
    pub stiffness: f32,
    pub damping_ratio: f32,
    pub mass: f32,
    pub stretch_amount: f32,
    pub squash_amount: f32,
    pub hover_lift: f32,
    pub hover_expand_delay_ms: u32,
    pub collapse_delay_ms: u32,
    pub fps_cap: FpsCap,
    pub animation_style: AnimationStyle,
    pub reduce_motion: bool,
}

impl Default for PhysicsConfig {
    fn default() -> Self {
        Self {
            stiffness: 340.0,
            damping_ratio: 0.82,
            mass: 1.0,
            stretch_amount: 0.22,
            squash_amount: 0.14,
            hover_lift: 1.5,
            hover_expand_delay_ms: 140,
            collapse_delay_ms: 320,
            fps_cap: FpsCap::Balanced60,
            animation_style: AnimationStyle::Liquid,
            reduce_motion: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BehaviorConfig {
    pub always_on_top: bool,
    pub click_through_when_idle: bool,
    pub fullscreen_auto_hide: bool,
    pub auto_start: bool,
    pub start_hidden: bool,
    pub show_tray_icon: bool,
    pub expand_on_hover: bool,
    pub expand_on_media_change: bool,
    pub expand_on_volume_change: bool,
    pub audio_hud_duration_ms: u32,
    pub telemetry_interval_ms: u32,
    pub pause_telemetry_when_idle: bool,
    pub show_clock_when_idle: bool,
    #[serde(alias = "use_24h_clock")]
    pub clock_24h: bool,
    pub show_seconds: bool,
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        Self {
            always_on_top: true,
            click_through_when_idle: false,
            fullscreen_auto_hide: true,
            auto_start: false,
            start_hidden: false,
            show_tray_icon: true,
            expand_on_hover: true,
            expand_on_media_change: true,
            expand_on_volume_change: true,
            audio_hud_duration_ms: 1800,
            telemetry_interval_ms: 1000,
            pause_telemetry_when_idle: true,
            show_clock_when_idle: true,
            clock_24h: true,
            show_seconds: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherEntryConfig {
    pub label: String,
    pub command: String,
    pub icon_key: String,
}

fn default_launcher_items() -> Vec<LauncherEntryConfig> {
    vec![
        LauncherEntryConfig {
            label: "Terminal".to_string(),
            command: "wt.exe".to_string(),
            icon_key: "terminal".to_string(),
        },
        LauncherEntryConfig {
            label: "Explorer".to_string(),
            command: "explorer.exe".to_string(),
            icon_key: "folder".to_string(),
        },
        LauncherEntryConfig {
            label: "Task Mgr".to_string(),
            command: "taskmgr.exe".to_string(),
            icon_key: "activity".to_string(),
        },
        LauncherEntryConfig {
            label: "Settings".to_string(),
            command: "ms-settings:".to_string(),
            icon_key: "gear".to_string(),
        },
    ]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModulesConfig {
    pub media: bool,
    pub audio: bool,
    pub power: bool,
    pub telemetry: bool,
    pub notifications: bool,
    pub timer: bool,
    pub clipboard: bool,
    pub launcher: bool,
    pub privacy_dots: bool,
    pub bluetooth_battery: bool,
    pub audio_switcher: bool,
    pub app_mixer: bool,
    pub file_shelf: bool,
    pub quick_utils: bool,
    pub lyrics: bool,
    pub pomodoro: bool,
    pub scratchpad: bool,
    pub ocr: bool,
    pub clipboard_max_items: usize,
    pub launcher_items: Vec<LauncherEntryConfig>,
}

impl Default for ModulesConfig {
    fn default() -> Self {
        Self {
            media: true,
            audio: true,
            power: true,
            telemetry: true,
            notifications: true,
            timer: true,
            clipboard: true,
            launcher: true,
            privacy_dots: true,
            bluetooth_battery: true,
            audio_switcher: true,
            app_mixer: true,
            file_shelf: true,
            quick_utils: true,
            lyrics: true,
            pomodoro: true,
            scratchpad: true,
            ocr: true,
            clipboard_max_items: 8,
            launcher_items: default_launcher_items(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub schema_version: u32,
    pub material: MaterialConfig,
    pub layout: LayoutConfig,
    pub physics: PhysicsConfig,
    pub behavior: BehaviorConfig,
    pub modules: ModulesConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            material: MaterialConfig::default(),
            layout: LayoutConfig::default(),
            physics: PhysicsConfig::default(),
            behavior: BehaviorConfig::default(),
            modules: ModulesConfig::default(),
        }
    }
}

impl Config {
    /// Clamps every numeric and structural field into safe, usable ranges.
    pub fn validate(&mut self) {
        self.schema_version = CURRENT_SCHEMA_VERSION;

        let preset_defaults = self.material.preset.material_params();
        if ColorRgba::from_hex(&self.material.tint_hex).is_none() {
            self.material.tint_hex = preset_defaults.tint.to_hex_rgb();
        }
        if ColorRgba::from_hex(&self.material.accent_hex).is_none() {
            self.material.accent_hex = preset_defaults.accent.to_hex_rgb();
        }
        if ColorRgba::from_hex(&self.material.rim_hex).is_none() {
            self.material.rim_hex = preset_defaults.rim.to_hex_rgb();
        }
        self.material.opacity = self.material.opacity.clamp(0.15, 1.0);
        self.material.blur_strength = self.material.blur_strength.clamp(0.0, 1.0);
        self.material.rust_patina = self.material.rust_patina.clamp(0.0, 1.0);
        self.material.noise_grain = self.material.noise_grain.clamp(0.0, 0.25);
        self.material.caustic_intensity = self.material.caustic_intensity.clamp(0.0, 1.0);
        self.material.fresnel_strength = self.material.fresnel_strength.clamp(0.0, 1.0);
        self.material.album_art_bleed = self.material.album_art_bleed.clamp(0.0, 1.0);
        self.material.shadow_strength = self.material.shadow_strength.clamp(0.0, 1.0);
        self.material.texture_grain = self.material.texture_grain.clamp(0.0, 1.0);
        self.material.idle_opacity = self.material.idle_opacity.clamp(0.2, 1.0);
        self.material.corner_radius_override = self
            .material
            .corner_radius_override
            .map(|r| r.clamp(0.0, 64.0));

        self.layout.scale = self.layout.scale.clamp(0.75, 2.0);
        self.layout.offset_x = self.layout.offset_x.clamp(-1200.0, 1200.0);
        self.layout.offset_y = self.layout.offset_y.clamp(-40.0, 400.0);
        self.layout.compact_width = self.layout.compact_width.clamp(110.0, 420.0);
        self.layout.compact_height = self.layout.compact_height.clamp(26.0, 64.0);
        self.layout.expanded_width = self
            .layout
            .expanded_width
            .clamp(self.layout.compact_width.max(280.0), 760.0);
        self.layout.expanded_height = self
            .layout
            .expanded_height
            .clamp(self.layout.compact_height.max(92.0), 340.0);
        self.layout.corner_radius = self.layout.corner_radius.clamp(0.0, 48.0);
        self.layout.margin_px = self.layout.margin_px.clamp(8.0, 64.0);

        self.physics.stiffness = self.physics.stiffness.clamp(60.0, 1200.0);
        self.physics.damping_ratio = self.physics.damping_ratio.clamp(0.35, 1.6);
        self.physics.mass = self.physics.mass.clamp(0.3, 4.0);
        self.physics.stretch_amount = self.physics.stretch_amount.clamp(0.0, 0.6);
        self.physics.squash_amount = self.physics.squash_amount.clamp(0.0, 0.45);
        self.physics.hover_lift = self.physics.hover_lift.clamp(0.0, 8.0);
        self.physics.hover_expand_delay_ms = self.physics.hover_expand_delay_ms.clamp(0, 1500);
        self.physics.collapse_delay_ms = self.physics.collapse_delay_ms.clamp(50, 3000);

        self.behavior.audio_hud_duration_ms = self.behavior.audio_hud_duration_ms.clamp(600, 8000);
        self.behavior.telemetry_interval_ms = self.behavior.telemetry_interval_ms.clamp(250, 10_000);

        self.modules.clipboard_max_items = self.modules.clipboard_max_items.clamp(1, 32);
        if self.modules.launcher_items.len() > 12 {
            self.modules.launcher_items.truncate(12);
        }
    }

    /// Resolves the active preset combined with any user color/scalar overrides.
    pub fn effective_material(&self) -> MaterialParams {
        let mut p = self.material.preset.material_params();
        if let Some(c) = ColorRgba::from_hex(&self.material.tint_hex) {
            p.tint = c;
            // Derive a harmonious secondary tint slightly lifted from primary tint.
            p.tint_secondary = ColorRgba::new(
                (c.r * 1.18 + 0.04).min(1.0),
                (c.g * 1.14 + 0.03).min(1.0),
                (c.b * 1.10 + 0.03).min(1.0),
                c.a,
            );
        }
        if let Some(c) = ColorRgba::from_hex(&self.material.accent_hex) {
            p.accent = c;
        }
        if let Some(c) = ColorRgba::from_hex(&self.material.rim_hex) {
            p.rim = c;
        }
        p.opacity = self.material.opacity;
        p.blur_strength = self.material.blur_strength;
        p.use_system_acrylic = self.material.use_system_acrylic;
        p.rust_patina = self.material.rust_patina;
        p.noise_grain = self.material.noise_grain;
        p.caustic_intensity = self.material.caustic_intensity;
        p.fresnel_strength = self.material.fresnel_strength;
        p.album_art_bleed = self.material.album_art_bleed;
        p.shadow_strength = self.material.shadow_strength;
        p.corner_radius_override = self.material.corner_radius_override;
        p.corner_style = self.material.corner_style;
        p.border_style = self.material.border_style;
        p.texture_grain = self.material.texture_grain;
        p.idle_opacity = self.material.idle_opacity;
        p.accent_from_artwork = self.material.accent_from_artwork;
        p.eq_style = self.material.eq_style;
        p.ambient_breathing = self.material.ambient_breathing;
        p
    }

    /// Exports the current material & compact appearance as a shareable skin TOML file
    /// under `%APPDATA%\rust-island\skins\<slug>.toml`.
    pub fn export_skin_toml(&self, name: &str) -> Result<PathBuf, String> {
        let dir = skins_dir();
        self.export_skin_toml_to_dir(name, &dir)
    }

    pub fn export_skin_toml_to_dir(&self, name: &str, dir: &Path) -> Result<PathBuf, String> {
        let display_name = name.trim();
        let display_name = if display_name.is_empty() {
            self.material.preset.label()
        } else {
            display_name
        };
        let slug = sanitize_skin_slug(display_name);
        fs::create_dir_all(dir)
            .map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
        let mut clean = self.clone();
        clean.validate();
        let skin = SkinFile {
            schema_version: CURRENT_SCHEMA_VERSION,
            name: display_name.to_string(),
            material: clean.material,
            compact_style: Some(clean.layout.compact_style),
        };
        let body = toml::to_string_pretty(&skin)
            .map_err(|e| format!("failed to serialize skin: {e}"))?;
        let path = dir.join(format!("{slug}.toml"));
        let tmp = dir.join(format!("{slug}.toml.tmp"));
        fs::write(&tmp, body).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(&tmp, &path)
            .map_err(|e| format!("failed to commit {}: {e}", path.display()))?;
        Ok(path)
    }

    /// Imports and validates a shareable skin TOML file.
    pub fn import_skin_toml(path: &Path) -> Result<SkinFile, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read skin {}: {e}", path.display()))?;
        let mut skin: SkinFile = toml::from_str(&raw)
            .map_err(|e| format!("invalid skin TOML in {}: {e}", path.display()))?;
        let mut probe = Config {
            material: skin.material,
            ..Config::default()
        };
        probe.validate();
        skin.material = probe.material;
        skin.schema_version = CURRENT_SCHEMA_VERSION;
        Ok(skin)
    }

    /// Applies an imported `SkinFile` onto this config and validates bounds.
    pub fn apply_skin(&mut self, skin: &SkinFile) {
        self.material = skin.material.clone();
        if let Some(cs) = skin.compact_style {
            self.layout.compact_style = cs;
        }
        self.validate();
    }

    /// Converts config launcher entries into runtime `LauncherItem` snapshots.
    pub fn runtime_launcher_items(&self) -> Vec<LauncherItem> {
        self.modules
            .launcher_items
            .iter()
            .enumerate()
            .map(|(i, item)| LauncherItem {
                id: format!("launch-{i}"),
                label: item.label.clone(),
                command: item.command.clone(),
                icon_key: item.icon_key.clone(),
            })
            .collect()
    }
}

/// Portable shareable skin definition stored under `%APPDATA%\rust-island\skins\*.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SkinFile {
    pub schema_version: u32,
    pub name: String,
    pub material: MaterialConfig,
    pub compact_style: Option<CompactStyle>,
}

impl Default for SkinFile {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            name: "Custom Skin".to_string(),
            material: MaterialConfig::default(),
            compact_style: None,
        }
    }
}

fn sanitize_skin_slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_sep = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "custom_skin".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

/// Base application data directory: `%APPDATA%\rust-island`.
pub fn app_data_dir() -> PathBuf {
    if let Some(base) = dirs::config_dir() {
        base.join("rust-island")
    } else if let Some(appdata) = std::env::var_os("APPDATA") {
        PathBuf::from(appdata).join("rust-island")
    } else {
        PathBuf::from(".")
    }
}

/// Auto-saved scratchpad note file: `%APPDATA%\rust-island\scratchpad.txt`.
pub fn scratchpad_path() -> PathBuf {
    app_data_dir().join("scratchpad.txt")
}

/// Persisted drag-and-drop shelf list: `%APPDATA%\rust-island\shelf.toml`.
pub fn shelf_path() -> PathBuf {
    app_data_dir().join("shelf.toml")
}

/// Persisted restart-proof clipboard history: `%APPDATA%\rust-island\clipboard_history.toml`.
pub fn clipboard_history_path() -> PathBuf {
    app_data_dir().join("clipboard_history.toml")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
struct ClipboardHistoryFile {
    #[serde(default)]
    items: Vec<ClipboardHistoryItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ClipboardHistoryItem {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    preview: String,
    full_text: String,
    #[serde(default)]
    copied_ms: u64,
    #[serde(default)]
    pinned: bool,
}

/// Loads persisted clipboard history from TOML. Never panics; returns empty vec on missing/corrupt files.
pub fn load_clipboard_history(path: &Path) -> Vec<ClipboardEntry> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(file) = toml::from_str::<ClipboardHistoryFile>(&raw) else {
        return Vec::new();
    };
    file.items
        .into_iter()
        .filter(|e| !e.full_text.is_empty())
        .map(|e| ClipboardEntry {
            id: e.id,
            preview: e.preview,
            full_text: e.full_text,
            copied_ms: e.copied_ms,
            pinned: e.pinned,
        })
        .collect()
}

/// Atomically persists clipboard history to TOML via temp-file write + rename.
pub fn save_clipboard_history(path: &Path, items: &[ClipboardEntry]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let file = ClipboardHistoryFile {
        items: items
            .iter()
            .filter(|e| !e.full_text.is_empty())
            .map(|e| ClipboardHistoryItem {
                id: e.id,
                preview: e.preview.clone(),
                full_text: e.full_text.clone(),
                copied_ms: e.copied_ms,
                pinned: e.pinned,
            })
            .collect(),
    };
    let body = toml::to_string_pretty(&file)
        .map_err(|e| format!("failed to serialize clipboard history: {e}"))?;
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, body).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)
        .map_err(|e| format!("failed to commit {}: {e}", path.display()))?;
    Ok(())
}

/// Directory for user-exported/imported skin TOML files: `%APPDATA%\rust-island\skins`.
pub fn skins_dir() -> PathBuf {
    if let Some(base) = dirs::config_dir() {
        base.join("rust-island").join("skins")
    } else if let Some(appdata) = std::env::var_os("APPDATA") {
        PathBuf::from(appdata).join("rust-island").join("skins")
    } else {
        PathBuf::from("skins")
    }
}

/// Default config file location: `%APPDATA%\rust-island\config.toml`.
pub fn config_path() -> PathBuf {
    if let Some(base) = dirs::config_dir() {
        base.join("rust-island").join("config.toml")
    } else if let Some(appdata) = std::env::var_os("APPDATA") {
        PathBuf::from(appdata).join("rust-island").join("config.toml")
    } else {
        PathBuf::from("config.toml")
    }
}

pub fn load_from_path(path: &Path) -> Result<Config, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let mut cfg: Config =
        toml::from_str(&raw).map_err(|e| format!("invalid TOML in {}: {e}", path.display()))?;
    cfg.validate();
    Ok(cfg)
}

pub fn save_to_path(cfg: &Config, path: &Path) -> Result<(), String> {
    let mut clean = cfg.clone();
    clean.validate();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let body = toml::to_string_pretty(&clean)
        .map_err(|e| format!("failed to serialize config: {e}"))?;
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, body).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)
        .map_err(|e| format!("failed to commit {}: {e}", path.display()))?;
    Ok(())
}

/// Loads config from default location, creating a default TOML file on first launch.
/// Never panics: returns defaults plus human-readable warnings on errors.
pub fn load() -> (Config, Vec<String>) {
    let path = config_path();
    let mut warnings = Vec::new();
    if !path.exists() {
        let mut cfg = Config::default();
        cfg.validate();
        if let Err(e) = save_to_path(&cfg, &path) {
            warnings.push(format!("Could not create default config: {e}"));
        }
        return (cfg, warnings);
    }
    match load_from_path(&path) {
        Ok(cfg) => (cfg, warnings),
        Err(e) => {
            warnings.push(format!("{e}; falling back to defaults"));
            let mut cfg = Config::default();
            cfg.validate();
            (cfg, warnings)
        }
    }
}

pub fn save(cfg: &Config) -> Result<PathBuf, String> {
    let path = config_path();
    save_to_path(cfg, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_20_presets_unique_and_serde_roundtrip() {
        assert_eq!(GlassPreset::ALL.len(), 20);
        let mut slugs = HashSet::new();
        let mut labels = HashSet::new();
        for &preset in GlassPreset::ALL {
            assert!(!preset.label().is_empty());
            assert!(slugs.insert(preset.slug()));
            assert!(labels.insert(preset.label()));

            let mut cfg = Config::default();
            cfg.material.apply_preset(preset);
            let encoded = toml::to_string(&cfg).expect("serialize config");
            let decoded: Config = toml::from_str(&encoded).expect("deserialize config");
            assert_eq!(decoded.material.preset, preset);
        }
        let ink = GlassPreset::InkPaper.material_params();
        assert!(ink.tint.r > 0.9 && ink.text_primary.r < 0.2);
        let sakura = GlassPreset::SakuraFrost.material_params();
        assert!(sakura.tint.r > 0.9 && sakura.text_primary.r < 0.25);
        let oled = GlassPreset::MidnightOled.material_params();
        assert_eq!(oled.tint.to_hex_rgb(), "#000000");
    }

    #[test]
    fn legacy_toml_without_new_fields_loads_with_defaults() {
        let legacy = r#"
schema_version = 1
[material]
preset = "rust_glass"
opacity = 0.80
[behavior]
clock_24h = false
"#;
        let mut cfg: Config = toml::from_str(legacy).expect("legacy toml parses");
        cfg.validate();
        assert_eq!(cfg.material.corner_style, CornerStyle::Squircle);
        assert_eq!(cfg.material.border_style, BorderStyle::Fresnel);
        assert_eq!(cfg.material.eq_style, EqStyle::Bars);
        assert!(!cfg.material.ambient_breathing);
        assert_eq!(cfg.physics.animation_style, AnimationStyle::Liquid);
        assert_eq!(cfg.layout.compact_style, CompactStyle::Full);
        assert!((cfg.material.texture_grain - 0.35).abs() < 1e-5);
        assert!((cfg.material.idle_opacity - 1.0).abs() < 1e-5);
        assert!(cfg.material.accent_from_artwork);
        assert!(!cfg.behavior.clock_24h);
        assert!(!cfg.behavior.show_seconds);
    }

    #[test]
    fn skin_export_import_and_apply_roundtrip() {
        let dir = std::env::temp_dir().join("rust_island_skin_test");
        let _ = fs::remove_dir_all(&dir);
        let mut cfg = Config::default();
        cfg.material.apply_preset(GlassPreset::RosePine);
        cfg.material.corner_style = CornerStyle::Sharp;
        cfg.material.border_style = BorderStyle::Hairline;
        cfg.material.texture_grain = 0.72;
        cfg.material.idle_opacity = 0.65;
        cfg.layout.compact_style = CompactStyle::Clock;

        let path = cfg
            .export_skin_toml_to_dir("Evening Rose!", &dir)
            .expect("export skin");
        assert!(path.file_name().unwrap().to_string_lossy().contains("evening_rose"));

        let imported = Config::import_skin_toml(&path).expect("import skin");
        assert_eq!(imported.name, "Evening Rose!");
        assert_eq!(imported.material.preset, GlassPreset::RosePine);
        assert_eq!(imported.material.corner_style, CornerStyle::Sharp);
        assert_eq!(imported.compact_style, Some(CompactStyle::Clock));

        let mut target = Config::default();
        target.apply_skin(&imported);
        assert_eq!(target.material.border_style, BorderStyle::Hairline);
        assert_eq!(target.layout.compact_style, CompactStyle::Clock);
        assert!((target.material.idle_opacity - 0.65).abs() < 1e-5);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clipboard_history_atomic_roundtrip_and_corrupt_fallback() {
        let dir = std::env::temp_dir().join("rust_island_clipboard_test");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("clipboard_history.toml");

        assert!(load_clipboard_history(&path).is_empty());

        let entries = vec![
            ClipboardEntry {
                id: 7,
                preview: "hello world".to_string(),
                full_text: "hello\nworld".to_string(),
                copied_ms: 12345,
                pinned: true,
            },
            ClipboardEntry {
                id: 8,
                preview: "rust-island".to_string(),
                full_text: "rust-island".to_string(),
                copied_ms: 67890,
                pinned: false,
            },
        ];
        save_clipboard_history(&path, &entries).expect("save clipboard history");
        let loaded = load_clipboard_history(&path);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].id, 7);
        assert_eq!(loaded[0].full_text, "hello\nworld");
        assert!(loaded[0].pinned);
        assert_eq!(loaded[1].preview, "rust-island");

        fs::write(&path, "not valid [[[ toml").expect("write corrupt");
        assert!(load_clipboard_history(&path).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
