use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, Visuals,
};
use rb_segment::PerfMode;

const BOLD_FAMILY: &str = "bold";

/// Active UI color theme. Defaults to Light.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMode {
    #[default]
    Paper,
    Obsidian,
}

impl ThemeMode {
    pub const fn toggle(self) -> Self {
        match self {
            Self::Paper => Self::Obsidian,
            Self::Obsidian => Self::Paper,
        }
    }

    pub const fn toggle_label(self) -> &'static str {
        match self {
            Self::Paper => "Dark",
            Self::Obsidian => "Light",
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Paper => "paper",
            Self::Obsidian => "obsidian",
        }
    }

    pub const fn palette(self) -> &'static Palette {
        match self {
            Self::Paper => &Palette::PAPER,
            Self::Obsidian => &Palette::OBSIDIAN,
        }
    }
}

/// Complete color token set matching `ui_design.md` §2 exactly.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub is_dark: bool,
    // Surfaces
    pub bg_app: Color32,
    pub bg_subtle: Color32,
    pub bg_surface: Color32,
    pub bg_surface_hover: Color32,
    pub bg_surface_active: Color32,
    pub bg_inset: Color32,
    // Hairlines & bevels
    pub border_default: Color32,
    pub border_strong: Color32,
    pub border_top_highlight: Color32,
    pub border_bottom_rim: Color32,
    pub border_inset_top: Color32,
    pub border_inset_bottom: Color32,
    // Typography
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    // Primary Signal Orange
    pub accent_primary: Color32,
    pub accent_primary_hover: Color32,
    pub accent_primary_pressed: Color32,
    pub accent_primary_top: Color32,
    pub accent_primary_rim: Color32,
    pub accent_primary_glow: Color32,
    // Semantic accents
    pub accent_success: Color32,
    pub accent_success_glow: Color32,
    pub accent_success_border: Color32,
    pub accent_info: Color32,
    pub accent_info_glow: Color32,
    pub accent_info_border: Color32,
    pub accent_error: Color32,
    pub accent_error_glow: Color32,
    // Canvas micro-dot grid
    pub grid_dot: Color32,
}

impl Palette {
    pub const PAPER: Self = Self {
        is_dark: false,
        bg_app: Color32::from_rgb(0xF7, 0xF5, 0xF2),
        bg_subtle: Color32::from_rgb(0xF0, 0xEB, 0xE3),
        bg_surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        bg_surface_hover: Color32::from_rgb(0xFA, 0xF8, 0xF5),
        bg_surface_active: Color32::from_rgb(0xEC, 0xE5, 0xDC),
        bg_inset: Color32::from_rgb(0xEB, 0xE4, 0xD8),

        border_default: Color32::from_rgb(0xD8, 0xCF, 0xC2),
        border_strong: Color32::from_rgb(0xC2, 0xB7, 0xA5),
        border_top_highlight: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        border_bottom_rim: Color32::from_rgb(0xBE, 0xB2, 0x9E),
        border_inset_top: Color32::from_rgb(0xB5, 0xA8, 0x94),
        border_inset_bottom: Color32::from_rgb(0xFF, 0xFF, 0xFF),

        text_primary: Color32::from_rgb(0x12, 0x13, 0x16),
        text_secondary: Color32::from_rgb(0x2C, 0x2F, 0x35),
        text_muted: Color32::from_rgb(0x6B, 0x72, 0x80),

        accent_primary: Color32::from_rgb(0xFF, 0x5E, 0x1F),
        accent_primary_hover: Color32::from_rgb(0xFF, 0x70, 0x38),
        accent_primary_pressed: Color32::from_rgb(0xD6, 0x3C, 0x01),
        accent_primary_top: Color32::from_rgb(0xFF, 0x85, 0x52),
        accent_primary_rim: Color32::from_rgb(0xC4, 0x32, 0x00),
        accent_primary_glow: Color32::from_rgba_unmultiplied_const(255, 94, 31, 30),

        accent_success: Color32::from_rgb(0x05, 0x96, 0x69),
        accent_success_glow: Color32::from_rgba_unmultiplied_const(5, 150, 105, 28),
        accent_success_border: Color32::from_rgba_unmultiplied_const(5, 150, 105, 90),
        accent_info: Color32::from_rgb(0x02, 0x84, 0xC7),
        accent_info_glow: Color32::from_rgba_unmultiplied_const(2, 132, 199, 28),
        accent_info_border: Color32::from_rgba_unmultiplied_const(2, 132, 199, 85),
        accent_error: Color32::from_rgb(0xDC, 0x26, 0x26),
        accent_error_glow: Color32::from_rgba_unmultiplied_const(220, 38, 38, 26),

        grid_dot: Color32::from_rgba_unmultiplied_const(18, 19, 22, 14),
    };

    pub const OBSIDIAN: Self = Self {
        is_dark: true,
        bg_app: Color32::from_rgb(0x0D, 0x0F, 0x13),
        bg_subtle: Color32::from_rgb(0x13, 0x17, 0x1E),
        bg_surface: Color32::from_rgb(0x17, 0x1B, 0x23),
        bg_surface_hover: Color32::from_rgb(0x1E, 0x23, 0x2E),
        bg_surface_active: Color32::from_rgb(0x25, 0x2B, 0x38),
        bg_inset: Color32::from_rgb(0x0A, 0x0C, 0x10),

        border_default: Color32::from_rgba_unmultiplied_const(255, 255, 255, 28),
        border_strong: Color32::from_rgba_unmultiplied_const(255, 255, 255, 46),
        border_top_highlight: Color32::from_rgba_unmultiplied_const(255, 255, 255, 42),
        border_bottom_rim: Color32::from_rgba_unmultiplied_const(0, 0, 0, 175),
        border_inset_top: Color32::from_rgba_unmultiplied_const(0, 0, 0, 190),
        border_inset_bottom: Color32::from_rgba_unmultiplied_const(255, 255, 255, 20),

        text_primary: Color32::from_rgb(0xF9, 0xFA, 0xFB),
        text_secondary: Color32::from_rgb(0xE5, 0xE7, 0xEB),
        text_muted: Color32::from_rgb(0x9C, 0xA3, 0xAF),

        accent_primary: Color32::from_rgb(0xFF, 0x5E, 0x1F),
        accent_primary_hover: Color32::from_rgb(0xFF, 0x70, 0x38),
        accent_primary_pressed: Color32::from_rgb(0xD6, 0x3C, 0x01),
        accent_primary_top: Color32::from_rgb(0xFF, 0x85, 0x52),
        accent_primary_rim: Color32::from_rgb(0xAD, 0x2B, 0x00),
        accent_primary_glow: Color32::from_rgba_unmultiplied_const(255, 94, 31, 48),

        accent_success: Color32::from_rgb(0x10, 0xB9, 0x81),
        accent_success_glow: Color32::from_rgba_unmultiplied_const(16, 185, 129, 38),
        accent_success_border: Color32::from_rgba_unmultiplied_const(16, 185, 129, 95),
        accent_info: Color32::from_rgb(0x38, 0xBD, 0xF8),
        accent_info_glow: Color32::from_rgba_unmultiplied_const(56, 189, 248, 36),
        accent_info_border: Color32::from_rgba_unmultiplied_const(56, 189, 248, 90),
        accent_error: Color32::from_rgb(0xEF, 0x44, 0x44),
        accent_error_glow: Color32::from_rgba_unmultiplied_const(239, 68, 68, 36),

        grid_dot: Color32::from_rgba_unmultiplied_const(255, 255, 255, 10),
    };
}

pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD_FAMILY.into()))
}

pub fn sans_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn mono_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

fn load_first_font(paths: &[&str]) -> Option<Vec<u8>> {
    for path in paths {
        if let Ok(bytes) = std::fs::read(path) {
            if !bytes.is_empty() {
                return Some(bytes);
            }
        }
    }
    None
}

/// Probes installed system sans/bold/mono fonts (0 KB added to AppImage) and falls back
/// cleanly to `egui`'s bundled fonts (`Ubuntu-Light`, `Hack-Regular`) if none exist.
pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let sans_candidates = [
        "/usr/share/fonts/inter/Inter-Regular.ttf",
        "/usr/share/fonts/google-inter/Inter-Regular.ttf",
        "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf",
        "/usr/share/fonts/abattis-cantarell-fonts/Cantarell-Regular.otf",
        "/usr/share/fonts/liberation-sans-fonts/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
    ];
    let bold_candidates = [
        "/usr/share/fonts/inter/Inter-Bold.ttf",
        "/usr/share/fonts/google-inter/Inter-Bold.ttf",
        "/usr/share/fonts/abattis-cantarell-fonts/Cantarell-Bold.otf",
        "/usr/share/fonts/liberation-sans-fonts/LiberationSans-Bold.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf",
    ];
    let mono_candidates = [
        "/usr/share/fonts/jetbrains-mono/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/adwaita-mono-fonts/AdwaitaMono-Regular.ttf",
        "/usr/share/fonts/liberation-mono-fonts/LiberationMono-Regular.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ];

    if let Some(bytes) = load_first_font(&sans_candidates) {
        fonts
            .font_data
            .insert("sys_sans".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "sys_sans".into());
    }

    let bold_fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut bold_chain = bold_fallback;
    if let Some(bytes) = load_first_font(&bold_candidates) {
        fonts
            .font_data
            .insert("sys_bold".into(), Arc::new(FontData::from_owned(bytes)));
        bold_chain.insert(0, "sys_bold".into());
    }
    fonts
        .families
        .insert(FontFamily::Name(BOLD_FAMILY.into()), bold_chain);

    if let Some(bytes) = load_first_font(&mono_candidates) {
        fonts
            .font_data
            .insert("sys_mono".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "sys_mono".into());
    }

    ctx.set_fonts(fonts);
}

/// Applies the active `Palette` to `egui`'s global visuals, spacing, and typography.
pub fn apply_visuals(ctx: &egui::Context, p: &Palette) {
    let mut v = if p.is_dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    v.panel_fill = Color32::TRANSPARENT;
    v.window_fill = p.bg_surface;
    v.extreme_bg_color = p.bg_inset;
    v.faint_bg_color = p.bg_subtle;
    v.override_text_color = Some(p.text_primary);
    v.window_stroke = Stroke::new(1.0, p.border_strong);
    v.window_corner_radius = CornerRadius::same(8);
    v.menu_corner_radius = CornerRadius::same(6);
    v.popup_shadow = egui::Shadow::NONE;
    v.window_shadow = egui::Shadow::NONE;
    v.selection.bg_fill = p.accent_primary_glow;
    v.selection.stroke = Stroke::new(1.0, p.accent_primary);
    v.hyperlink_color = p.accent_info;
    v.warn_fg_color = p.accent_primary;
    v.error_fg_color = p.accent_error;

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.bg_surface;
    w.noninteractive.weak_bg_fill = p.bg_subtle;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border_default);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text_secondary);
    w.noninteractive.corner_radius = CornerRadius::same(4);

    w.inactive.bg_fill = p.bg_surface;
    w.inactive.weak_bg_fill = p.bg_surface;
    w.inactive.bg_stroke = Stroke::new(1.0, p.border_default);
    w.inactive.fg_stroke = Stroke::new(1.0, p.text_primary);
    w.inactive.corner_radius = CornerRadius::same(4);

    w.hovered.bg_fill = p.bg_surface_hover;
    w.hovered.weak_bg_fill = p.bg_surface_hover;
    w.hovered.bg_stroke = Stroke::new(1.0, p.border_strong);
    w.hovered.fg_stroke = Stroke::new(1.0, p.text_primary);
    w.hovered.corner_radius = CornerRadius::same(4);

    w.active.bg_fill = p.bg_surface_active;
    w.active.weak_bg_fill = p.bg_surface_active;
    w.active.bg_stroke = Stroke::new(1.0, p.accent_primary);
    w.active.fg_stroke = Stroke::new(1.0, p.text_primary);
    w.active.corner_radius = CornerRadius::same(4);

    w.open.bg_fill = p.bg_surface_hover;
    w.open.weak_bg_fill = p.bg_surface_hover;
    w.open.bg_stroke = Stroke::new(1.0, p.border_strong);
    w.open.fg_stroke = Stroke::new(1.0, p.text_primary);
    w.open.corner_radius = CornerRadius::same(4);

    let egui_theme = if p.is_dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(egui_theme);
    ctx.set_visuals_of(egui_theme, v);

    ctx.style_mut_of(egui_theme, |s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 5.0);
        s.spacing.interact_size = egui::vec2(32.0, 26.0);
        s.spacing.scroll.bar_width = 8.0;
        s.spacing.scroll.bar_inner_margin = 2.0;
        s.spacing.scroll.bar_outer_margin = 2.0;
        s.spacing.scroll.floating = true;
        s.spacing.scroll.handle_min_length = 28.0;

        s.text_styles.insert(egui::TextStyle::Body, sans_font(14.0));
        s.text_styles
            .insert(egui::TextStyle::Button, sans_font(13.5));
        s.text_styles
            .insert(egui::TextStyle::Small, sans_font(11.5));
        s.text_styles
            .insert(egui::TextStyle::Monospace, mono_font(12.0));
        s.text_styles
            .insert(egui::TextStyle::Heading, bold_font(16.0));
    });
}

const PORTABLE_CONFIG_FILE: &str = "rustbooth.conf";
pub const MAX_CUSTOM_BGS: usize = 12;
const PATH_ENCODE_SET: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS.add(b'%');

fn config_path() -> Option<PathBuf> {
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    let exe = std::env::current_exe().ok();
    resolve_config_path_from(appimage.as_deref(), exe.as_deref())
}

/// Checks for a sibling `rustbooth.conf` beside `$APPIMAGE` or the binary (portable mode)
/// before falling back to `$XDG_CONFIG_HOME/rustbooth/rustbooth.conf`.
fn resolve_config_path_from(
    appimage_path: Option<&Path>,
    exe_path: Option<&Path>,
) -> Option<PathBuf> {
    for candidate in [
        appimage_path.and_then(Path::parent),
        exe_path.and_then(Path::parent),
    ]
    .into_iter()
    .flatten()
    {
        let portable_path = candidate.join(PORTABLE_CONFIG_FILE);
        if portable_path.exists() {
            return Some(portable_path);
        }
    }

    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Some(
                PathBuf::from(trimmed)
                    .join("rustbooth")
                    .join(PORTABLE_CONFIG_FILE),
            );
        }
    }
    let home = std::env::var("HOME").ok()?;
    if home.trim().is_empty() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("rustbooth")
            .join(PORTABLE_CONFIG_FILE),
    )
}

/// Persisted lightweight UI preferences stored in `rustbooth.conf` (portable or XDG config dir).
#[derive(Clone, Debug, PartialEq)]
pub struct UiPrefs {
    pub theme: ThemeMode,
    pub perf_mode: PerfMode,
    pub system_tray: bool,
    pub keep_running_on_close: bool,
    pub rounded_corners: bool,
    pub ui_scale: f32,
    pub custom_bgs: Vec<PathBuf>,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Paper,
            perf_mode: PerfMode::Balanced,
            system_tray: true,
            keep_running_on_close: true,
            rounded_corners: true,
            ui_scale: 1.0,
            custom_bgs: Vec::new(),
        }
    }
}

fn parse_bool(val: &str, default: bool) -> bool {
    match val.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => true,
        "false" | "0" | "no" | "off" => false,
        _ => default,
    }
}

fn parse_ui_scale(val: &str) -> f32 {
    val.trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.75, 1.75))
        .unwrap_or(1.0)
}

fn parse_prefs_config(content: &str) -> UiPrefs {
    let mut prefs = UiPrefs::default();
    for line in content.lines() {
        let line = line.trim();
        if let Some(val) = line.strip_prefix("theme=") {
            prefs.theme = match val.trim().to_ascii_lowercase().as_str() {
                "obsidian" | "dark" => ThemeMode::Obsidian,
                _ => ThemeMode::Paper,
            };
        } else if let Some(val) = line.strip_prefix("perf_mode=") {
            prefs.perf_mode = PerfMode::from_config_str(val);
        } else if let Some(val) = line.strip_prefix("system_tray=") {
            prefs.system_tray = parse_bool(val, prefs.system_tray);
        } else if let Some(val) = line.strip_prefix("keep_running_on_close=") {
            prefs.keep_running_on_close = parse_bool(val, prefs.keep_running_on_close);
        } else if let Some(val) = line.strip_prefix("rounded_corners=") {
            prefs.rounded_corners = parse_bool(val, prefs.rounded_corners);
        } else if let Some(val) = line.strip_prefix("ui_scale=") {
            prefs.ui_scale = parse_ui_scale(val);
        } else if let Some(val) = line.strip_prefix("custom_bg=") {
            let trimmed = val.trim();
            if !trimmed.is_empty() && prefs.custom_bgs.len() < MAX_CUSTOM_BGS {
                let decoded = percent_encoding::percent_decode_str(trimmed)
                    .decode_utf8_lossy()
                    .into_owned();
                if !decoded.is_empty() {
                    let path = PathBuf::from(decoded);
                    if !prefs.custom_bgs.contains(&path) {
                        prefs.custom_bgs.push(path);
                    }
                }
            }
        }
    }
    prefs
}

fn format_prefs_config(prefs: &UiPrefs) -> String {
    let scale = if prefs.ui_scale.is_finite() {
        prefs.ui_scale.clamp(0.75, 1.75)
    } else {
        1.0
    };
    let mut out = format!(
        "theme={}\nperf_mode={}\nsystem_tray={}\nkeep_running_on_close={}\nrounded_corners={}\nui_scale={scale:.2}\n",
        prefs.theme.as_str(),
        prefs.perf_mode.as_str(),
        prefs.system_tray,
        prefs.keep_running_on_close,
        prefs.rounded_corners,
    );
    for path in prefs.custom_bgs.iter().take(MAX_CUSTOM_BGS) {
        let lossy = path.to_string_lossy();
        let encoded = percent_encoding::utf8_percent_encode(&lossy, PATH_ENCODE_SET);
        out.push_str(&format!("custom_bg={encoded}\n"));
    }
    out
}

pub fn load_prefs() -> UiPrefs {
    let Some(path) = config_path() else {
        return UiPrefs::default();
    };
    std::fs::read_to_string(path)
        .map(|s| parse_prefs_config(&s))
        .unwrap_or_default()
}

pub fn save_prefs(prefs: &UiPrefs) {
    let Some(path) = config_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(err) = std::fs::create_dir_all(parent) {
                tracing::warn!("Failed to create config dir {}: {err}", parent.display());
                return;
            }
        }
    }
    let tmp_path = path.with_extension("conf.tmp");
    if let Err(err) = std::fs::write(&tmp_path, format_prefs_config(prefs)) {
        tracing::warn!("Failed to write temp config {}: {err}", tmp_path.display());
        return;
    }
    if let Err(err) = std::fs::rename(&tmp_path, &path) {
        let _ = std::fs::remove_file(&tmp_path);
        tracing::warn!("Failed to save config {}: {err}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_config_round_trips() {
        let custom = UiPrefs {
            theme: ThemeMode::Obsidian,
            perf_mode: PerfMode::Performance,
            system_tray: false,
            keep_running_on_close: false,
            rounded_corners: false,
            ui_scale: 1.25,
            custom_bgs: vec![
                PathBuf::from("/home/user/My Pics/desk 100%.png"),
                PathBuf::from("/home/user/café.webp"),
            ],
        };
        assert_eq!(parse_prefs_config(&format_prefs_config(&custom)), custom);
        assert_eq!(
            parse_prefs_config(&format_prefs_config(&UiPrefs::default())),
            UiPrefs::default()
        );
        // Backwards compatibility with older theme-only config files.
        assert_eq!(
            parse_prefs_config("theme=dark\n"),
            UiPrefs {
                theme: ThemeMode::Obsidian,
                ..UiPrefs::default()
            }
        );
        assert_eq!(parse_prefs_config(""), UiPrefs::default());
        assert_eq!(parse_prefs_config("theme=unknown\n"), UiPrefs::default());
        assert_eq!(parse_ui_scale("NaN"), 1.0);
        assert_eq!(parse_ui_scale("inf"), 1.0);
        assert_eq!(parse_ui_scale("3.0"), 1.75);
        assert_eq!(parse_ui_scale("0.2"), 0.75);
    }

    #[test]
    fn resolves_portable_config_beside_appimage() {
        let dir =
            std::env::temp_dir().join(format!("rustbooth_portable_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let portable = dir.join(PORTABLE_CONFIG_FILE);
        std::fs::write(&portable, "theme=dark\n").unwrap();
        let fake_appimage = dir.join("RustBooth-x86_64.AppImage");
        let fake_exe = Path::new("/tmp/.mount_RustBooth/usr/bin/rustbooth");
        assert_eq!(
            resolve_config_path_from(Some(&fake_appimage), Some(fake_exe)),
            Some(portable)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn theme_toggle_and_labels_are_simple() {
        assert_eq!(ThemeMode::Paper.toggle(), ThemeMode::Obsidian);
        assert_eq!(ThemeMode::Obsidian.toggle(), ThemeMode::Paper);
        assert_eq!(ThemeMode::Paper.toggle_label(), "Dark");
        assert_eq!(ThemeMode::Obsidian.toggle_label(), "Light");
    }
}
