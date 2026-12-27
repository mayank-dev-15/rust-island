//! Full customizable configuration schema, material presets, and TOML persistence.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{ColorRgba, LauncherItem};

pub const CURRENT_SCHEMA_VERSION: u32 = 1;

/// Built-in liquid & rust-glass surface presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GlassPreset {
    #[default]
    RustGlass,
    LiquidObsidian,
    CopperFrost,
    FrostedClear,
    MinimalDark,
}

impl GlassPreset {
    pub const ALL: &'static [GlassPreset] = &[
        GlassPreset::RustGlass,
        GlassPreset::LiquidObsidian,
        GlassPreset::CopperFrost,
        GlassPreset::FrostedClear,
        GlassPreset::MinimalDark,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::RustGlass => "Rust Glass",
            Self::LiquidObsidian => "Liquid Obsidian",
            Self::CopperFrost => "Copper Frost",
            Self::FrostedClear => "Frosted Clear",
            Self::MinimalDark => "Minimal Dark",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::RustGlass => "rust_glass",
            Self::LiquidObsidian => "liquid_obsidian",
            Self::CopperFrost => "copper_frost",
            Self::FrostedClear => "frosted_clear",
            Self::MinimalDark => "minimal_dark",
        }
    }

    /// Baseline physically-inspired shader parameters for this preset.
    pub fn material_params(self) -> MaterialParams {
        match self {
            // Deep oxidized iron-glass with warm rust-copper Fresnel rim & caustic sheen.
            Self::RustGlass => MaterialParams {
                tint: ColorRgba::from_rgb_u8(28, 17, 14),
                tint_secondary: ColorRgba::from_rgb_u8(54, 24, 16),
                accent: ColorRgba::from_rgb_u8(224, 114, 62),
                rim: ColorRgba::from_rgb_u8(242, 162, 108),
                text_primary: ColorRgba::from_rgb_u8(250, 242, 236),
                text_secondary: ColorRgba::from_rgb_u8(196, 172, 158),
                opacity: 0.86,
                blur_strength: 0.72,
                use_system_acrylic: true,
                rust_patina: 0.52,
                noise_grain: 0.045,
                caustic_intensity: 0.36,
                fresnel_strength: 0.78,
                album_art_bleed: 0.28,
                shadow_strength: 0.56,
                corner_radius_override: None,
            },
            // Smoked volcanic obsidian with subtle cool-silver liquid rim.
            Self::LiquidObsidian => MaterialParams {
                tint: ColorRgba::from_rgb_u8(11, 13, 17),
                tint_secondary: ColorRgba::from_rgb_u8(22, 26, 34),
                accent: ColorRgba::from_rgb_u8(130, 174, 255),
                rim: ColorRgba::from_rgb_u8(190, 212, 245),
                text_primary: ColorRgba::from_rgb_u8(244, 247, 252),
                text_secondary: ColorRgba::from_rgb_u8(158, 170, 188),
                opacity: 0.88,
                blur_strength: 0.80,
                use_system_acrylic: true,
                rust_patina: 0.08,
                noise_grain: 0.025,
                caustic_intensity: 0.28,
                fresnel_strength: 0.82,
                album_art_bleed: 0.34,
                shadow_strength: 0.62,
                corner_radius_override: None,
            },
            // Brushed warm copper frost over smoky bronze glass.
            Self::CopperFrost => MaterialParams {
                tint: ColorRgba::from_rgb_u8(46, 29, 22),
                tint_secondary: ColorRgba::from_rgb_u8(84, 48, 34),
                accent: ColorRgba::from_rgb_u8(240, 160, 102),
                rim: ColorRgba::from_rgb_u8(252, 206, 162),
                text_primary: ColorRgba::from_rgb_u8(255, 248, 242),
                text_secondary: ColorRgba::from_rgb_u8(216, 188, 168),
                opacity: 0.78,
                blur_strength: 0.88,
                use_system_acrylic: true,
                rust_patina: 0.38,
                noise_grain: 0.055,
                caustic_intensity: 0.42,
                fresnel_strength: 0.74,
                album_art_bleed: 0.24,
                shadow_strength: 0.48,
                corner_radius_override: None,
            },
            // High-translucency liquid clear glass for bright desktop contrast.
            Self::FrostedClear => MaterialParams {
                tint: ColorRgba::from_rgb_u8(228, 234, 242),
                tint_secondary: ColorRgba::from_rgb_u8(204, 214, 228),
                accent: ColorRgba::from_rgb_u8(212, 92, 48),
                rim: ColorRgba::from_rgb_u8(255, 255, 255),
                text_primary: ColorRgba::from_rgb_u8(22, 24, 30),
                text_secondary: ColorRgba::from_rgb_u8(74, 82, 96),
                opacity: 0.62,
                blur_strength: 0.92,
                use_system_acrylic: true,
                rust_patina: 0.04,
                noise_grain: 0.030,
                caustic_intensity: 0.50,
                fresnel_strength: 0.90,
                album_art_bleed: 0.22,
                shadow_strength: 0.36,
                corner_radius_override: None,
            },
            // Ultra-minimal matte dark shell (lowest visual noise & lowest draw cost).
            Self::MinimalDark => MaterialParams {
                tint: ColorRgba::from_rgb_u8(12, 12, 14),
                tint_secondary: ColorRgba::from_rgb_u8(18, 18, 22),
                accent: ColorRgba::from_rgb_u8(230, 118, 68),
                rim: ColorRgba::from_rgb_u8(84, 84, 92),
                text_primary: ColorRgba::from_rgb_u8(242, 242, 245),
                text_secondary: ColorRgba::from_rgb_u8(152, 152, 162),
                opacity: 0.94,
                blur_strength: 0.25,
                use_system_acrylic: false,
                rust_patina: 0.0,
                noise_grain: 0.012,
                caustic_intensity: 0.08,
                fresnel_strength: 0.32,
                album_art_bleed: 0.14,
                shadow_strength: 0.44,
                corner_radius_override: None,
            },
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
        }
    }
}

impl MaterialConfig {
    /// Copies preset defaults into every material field.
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
    pub clock_24h: bool,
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
        p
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
