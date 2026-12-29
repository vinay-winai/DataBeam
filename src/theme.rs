use egui::epaint::CornerRadius;
use egui::{
    Color32, FontDefinitions, FontFamily, FontId, Shadow, Stroke, Style, Theme, ThemePreference,
    Vec2, Visuals,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Light,
    Dark,
    Original,
    #[default]
    System,
}

impl ThemeMode {
    pub const ALL: [Self; 4] = [Self::System, Self::Light, Self::Dark, Self::Original];

    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::Original => "Original (black)",
            Self::System => "Follow system",
        }
    }
}

impl From<ThemeMode> for ThemePreference {
    fn from(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::Light,
            ThemeMode::Dark | ThemeMode::Original => Self::Dark,
            ThemeMode::System => Self::System,
        }
    }
}

// Engine accent colors and toast fill colors stay bright across themes.
pub const ACCENT_BLUE: Color32 = Color32::from_rgb(214, 66, 36);
pub const CROC_COLOR: Color32 = Color32::from_rgb(87, 214, 36);
pub const SENDME_COLOR: Color32 = Color32::from_rgb(11, 131, 230);
pub const EAZYSENDME_COLOR: Color32 = Color32::from_rgb(214, 66, 36);

pub const SUCCESS: Color32 = Color32::from_rgb(87, 214, 36);
pub const WARNING: Color32 = Color32::from_rgb(255, 190, 95);
pub const ERROR: Color32 = Color32::from_rgb(255, 100, 100);
pub const NOTIFICATION_ORANGE: Color32 = Color32::from_rgb(255, 77, 0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum SemanticTone {
    Primary,
    Secondary,
    Info,
    Success,
    Warning,
    Destructive,
    Ghost,
}

#[derive(Debug, Clone, Copy)]
pub struct ToneColors {
    pub fill: Color32,
    pub border: Color32,
    pub text: Color32,
    pub has_border: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub bg_window: Color32,
    pub bg_panel: Color32,
    pub bg_card: Color32,
    pub bg_card_hover: Color32,
    pub bg_input: Color32,
    pub bg_button_muted: Color32,
    pub bg_clear_btn: Color32,
    pub progress_track: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub border_subtle: Color32,
    pub success_text: Color32,
    pub warning_text: Color32,
    pub error_text: Color32,
    pub notification_orange: Color32,
    pub drag_overlay_fill: Color32,
    pub drag_overlay_stroke: Color32,
    pub drag_overlay_text: Color32,
}

impl Palette {
    pub const DARK: Self = Self {
        dark: true,
        bg_window: Color32::from_rgb(13, 15, 20),
        bg_panel: Color32::from_rgb(19, 22, 29),
        bg_card: Color32::from_rgb(24, 28, 36),
        bg_card_hover: Color32::from_rgb(34, 40, 51),
        bg_input: Color32::from_rgb(16, 19, 25),
        bg_button_muted: Color32::from_rgb(44, 51, 64),
        bg_clear_btn: Color32::from_rgb(156, 56, 62),
        // Linear-premultiplied alpha equivalents so egui renders translucent fills without additive washout.
        progress_track: Color32::from_rgba_premultiplied(32, 36, 44, 60),
        text_primary: Color32::from_rgb(242, 245, 249),
        text_secondary: Color32::from_rgb(206, 213, 224),
        text_muted: Color32::from_rgb(152, 162, 179),
        border_subtle: Color32::from_rgb(48, 56, 70),
        success_text: SUCCESS,
        warning_text: WARNING,
        error_text: ERROR,
        notification_orange: NOTIFICATION_ORANGE,
        drag_overlay_fill: Color32::from_rgba_premultiplied(86, 44, 0, 24),
        drag_overlay_stroke: Color32::from_rgba_premultiplied(175, 94, 0, 110),
        drag_overlay_text: Color32::from_rgba_premultiplied(239, 178, 112, 220),
    };

    pub const ORIGINAL: Self = Self {
        dark: true,
        bg_window: Color32::from_rgb(8, 8, 8),
        bg_panel: Color32::from_rgb(12, 12, 12),
        bg_card: Color32::from_rgb(18, 18, 18),
        bg_card_hover: Color32::from_rgb(28, 28, 28),
        bg_input: Color32::from_rgb(14, 14, 14),
        bg_button_muted: Color32::from_rgb(48, 48, 48),
        bg_clear_btn: Color32::from_rgb(180, 115, 115),
        // Linear-premultiplied alpha equivalents so egui renders translucent fills without additive washout.
        progress_track: Color32::from_rgba_premultiplied(105, 105, 105, 36),
        text_primary: Color32::from_rgb(245, 245, 245),
        text_secondary: Color32::from_rgb(220, 220, 220),
        text_muted: Color32::from_rgb(165, 165, 165),
        border_subtle: Color32::from_rgb(66, 66, 66),
        success_text: SUCCESS,
        warning_text: WARNING,
        error_text: ERROR,
        notification_orange: NOTIFICATION_ORANGE,
        drag_overlay_fill: Color32::from_rgba_premultiplied(86, 44, 0, 24),
        drag_overlay_stroke: Color32::from_rgba_premultiplied(175, 94, 0, 110),
        drag_overlay_text: Color32::from_rgba_premultiplied(239, 178, 112, 220),
    };

    pub const LIGHT: Self = Self {
        dark: false,
        bg_window: Color32::from_rgb(243, 245, 249),
        bg_panel: Color32::from_rgb(233, 237, 244),
        bg_card: Color32::from_rgb(255, 255, 255),
        bg_card_hover: Color32::from_rgb(237, 241, 247),
        bg_input: Color32::from_rgb(244, 246, 250),
        bg_button_muted: Color32::from_rgb(218, 224, 235),
        bg_clear_btn: Color32::from_rgb(214, 92, 92),
        progress_track: Color32::from_rgba_premultiplied(4, 8, 16, 36),
        text_primary: Color32::from_rgb(20, 23, 28),
        text_secondary: Color32::from_rgb(64, 71, 84),
        text_muted: Color32::from_rgb(98, 108, 124),
        border_subtle: Color32::from_rgb(204, 212, 224),
        success_text: Color32::from_rgb(16, 122, 40),
        warning_text: Color32::from_rgb(172, 92, 8),
        error_text: Color32::from_rgb(196, 43, 43),
        notification_orange: Color32::from_rgb(214, 66, 36),
        drag_overlay_fill: Color32::from_rgba_premultiplied(68, 15, 5, 22),
        drag_overlay_stroke: Color32::from_rgba_premultiplied(169, 50, 26, 150),
        drag_overlay_text: Color32::from_rgb(168, 52, 24),
    };

    pub fn for_visuals(visuals: &Visuals) -> Self {
        if !visuals.dark_mode {
            Self::LIGHT
        } else if visuals.panel_fill == Self::ORIGINAL.bg_window {
            Self::ORIGINAL
        } else {
            Self::DARK
        }
    }

    pub fn for_ui(ui: &egui::Ui) -> Self {
        Self::for_visuals(ui.visuals())
    }

    /// High-contrast foreground variant of an engine/brand accent for text and thin icons.
    pub fn engine_text_color(&self, color: Color32) -> Color32 {
        if !self.dark {
            if color == CROC_COLOR {
                Color32::from_rgb(26, 128, 12)
            } else if color == SENDME_COLOR {
                Color32::from_rgb(8, 92, 168)
            } else if color == EAZYSENDME_COLOR || color == ACCENT_BLUE {
                Color32::from_rgb(184, 48, 22)
            } else {
                color
            }
        } else if color == EAZYSENDME_COLOR || color == ACCENT_BLUE {
            Color32::from_rgb(245, 118, 86)
        } else if color == SENDME_COLOR {
            Color32::from_rgb(96, 178, 245)
        } else {
            color
        }
    }

    pub fn for_ctx(ctx: &egui::Context) -> Self {
        if !matches!(ctx.theme(), Theme::Dark) {
            Self::LIGHT
        } else if ctx.style().visuals.panel_fill == Self::ORIGINAL.bg_window {
            Self::ORIGINAL
        } else {
            Self::DARK
        }
    }

    pub fn tone(self, tone: SemanticTone) -> ToneColors {
        if self.dark {
            match tone {
                SemanticTone::Primary => ToneColors {
                    fill: ACCENT_BLUE,
                    border: ACCENT_BLUE,
                    text: contrast_text_color(ACCENT_BLUE),
                    has_border: false,
                },
                SemanticTone::Secondary => ToneColors {
                    fill: Color32::from_rgb(36, 43, 56),
                    border: Color32::from_rgb(68, 80, 100),
                    text: self.text_primary,
                    has_border: true,
                },
                SemanticTone::Info => ToneColors {
                    fill: Color32::from_rgb(21, 40, 60),
                    border: Color32::from_rgb(46, 106, 158),
                    text: Color32::from_rgb(132, 201, 255),
                    has_border: true,
                },
                SemanticTone::Success => ToneColors {
                    fill: Color32::from_rgb(22, 44, 32),
                    border: Color32::from_rgb(46, 125, 74),
                    text: Color32::from_rgb(116, 232, 155),
                    has_border: true,
                },
                SemanticTone::Warning => ToneColors {
                    fill: Color32::from_rgb(48, 38, 23),
                    border: Color32::from_rgb(140, 99, 36),
                    text: Color32::from_rgb(255, 208, 123),
                    has_border: true,
                },
                SemanticTone::Destructive => ToneColors {
                    fill: Color32::from_rgb(48, 26, 30),
                    border: Color32::from_rgb(112, 54, 62),
                    text: Color32::from_rgb(255, 146, 154),
                    has_border: true,
                },
                SemanticTone::Ghost => ToneColors {
                    fill: Color32::TRANSPARENT,
                    border: self.border_subtle,
                    text: self.text_secondary,
                    has_border: true,
                },
            }
        } else {
            match tone {
                SemanticTone::Primary => ToneColors {
                    fill: ACCENT_BLUE,
                    border: ACCENT_BLUE,
                    text: contrast_text_color(ACCENT_BLUE),
                    has_border: false,
                },
                SemanticTone::Secondary => ToneColors {
                    fill: Color32::from_rgb(235, 239, 246),
                    border: Color32::from_rgb(196, 204, 218),
                    text: self.text_primary,
                    has_border: true,
                },
                SemanticTone::Info => ToneColors {
                    fill: Color32::from_rgb(227, 240, 252),
                    border: Color32::from_rgb(122, 174, 224),
                    text: Color32::from_rgb(16, 84, 146),
                    has_border: true,
                },
                SemanticTone::Success => ToneColors {
                    fill: Color32::from_rgb(228, 246, 234),
                    border: Color32::from_rgb(114, 184, 138),
                    text: Color32::from_rgb(18, 96, 48),
                    has_border: true,
                },
                SemanticTone::Warning => ToneColors {
                    fill: Color32::from_rgb(253, 241, 217),
                    border: Color32::from_rgb(214, 162, 72),
                    text: Color32::from_rgb(126, 72, 0),
                    has_border: true,
                },
                SemanticTone::Destructive => ToneColors {
                    fill: Color32::from_rgb(252, 233, 235),
                    border: Color32::from_rgb(214, 128, 136),
                    text: Color32::from_rgb(156, 32, 44),
                    has_border: true,
                },
                SemanticTone::Ghost => ToneColors {
                    fill: Color32::TRANSPARENT,
                    border: self.border_subtle,
                    text: self.text_secondary,
                    has_border: true,
                },
            }
        }
    }
}

/// Paint the badge inside the button's top-right corner.
pub fn notification_dot(ui: &egui::Ui, response: &egui::Response) {
    let center = response.rect.right_top() + egui::vec2(-7.0, 7.0);
    ui.painter()
        .circle_filled(center, 3.0, Palette::for_ui(ui).notification_orange);
}

/// Pick black or white foreground ink with the higher WCAG contrast against `bg`.
pub fn contrast_text_color(bg: Color32) -> Color32 {
    fn channel(v: u8) -> f32 {
        let s = v as f32 / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    }
    let lum = 0.2126 * channel(bg.r()) + 0.7152 * channel(bg.g()) + 0.0722 * channel(bg.b());
    let vs_white = 1.05 / (lum + 0.05);
    let vs_black = (lum + 0.05) / 0.05;
    if vs_black >= vs_white { Color32::BLACK } else { Color32::WHITE }
}

// ── Spacing & Sizing ───────────────────────────────────────────────
pub const CARD_ROUNDING: CornerRadius = CornerRadius::same(14);
pub const BUTTON_ROUNDING: CornerRadius = CornerRadius::same(10);
pub const INPUT_ROUNDING: CornerRadius = CornerRadius::same(8);
pub const PILL_ROUNDING: CornerRadius = CornerRadius::same(20);

pub const SPACING: Vec2 = Vec2::new(10.0, 8.0);

// ── Style Application ──────────────────────────────────────────────

pub fn configure_fonts(ctx: &egui::Context) {
    let fonts = FontDefinitions::default();
    ctx.set_fonts(fonts);
}

pub fn build_style_for(p: Palette) -> Style {
    let dark = p.dark;
    let mut style = Style::default();
    let mut visuals = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    visuals.window_fill = p.bg_panel;
    visuals.window_stroke = Stroke::new(1.0_f32, p.border_subtle);
    visuals.window_shadow = Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 80 } else { 32 }),
    };
    visuals.window_corner_radius = CARD_ROUNDING;

    visuals.panel_fill = p.bg_window;

    visuals.widgets.noninteractive.bg_fill = p.bg_card;
    visuals.widgets.noninteractive.weak_bg_fill = p.bg_card;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text_secondary);
    visuals.widgets.noninteractive.corner_radius = BUTTON_ROUNDING;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);

    visuals.widgets.inactive.bg_fill = p.bg_card;
    visuals.widgets.inactive.weak_bg_fill = p.bg_card;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.inactive.corner_radius = BUTTON_ROUNDING;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);

    visuals.widgets.hovered.bg_fill = p.bg_card_hover;
    visuals.widgets.hovered.weak_bg_fill = p.bg_card_hover;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.hovered.corner_radius = BUTTON_ROUNDING;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_BLUE);

    if dark {
        visuals.widgets.active.bg_fill = ACCENT_BLUE;
        visuals.widgets.active.weak_bg_fill = ACCENT_BLUE;
        // egui derives strong_text_color() from widgets.active.fg_stroke.
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    } else {
        // egui derives strong_text_color() from widgets.active.fg_stroke.
        visuals.widgets.active.bg_fill = Color32::from_rgb(244, 212, 205);
        visuals.widgets.active.weak_bg_fill = Color32::from_rgb(244, 212, 205);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_BLUE);
    }
    visuals.widgets.active.corner_radius = BUTTON_ROUNDING;

    visuals.widgets.open.bg_fill = p.bg_card_hover;
    visuals.widgets.open.weak_bg_fill = p.bg_card_hover;
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT_BLUE);
    visuals.widgets.open.corner_radius = BUTTON_ROUNDING;

    if dark {
        visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(214, 66, 36, 145);
        visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    } else {
        visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(214, 66, 36, 56);
        visuals.selection.stroke = Stroke::new(1.0_f32, p.text_primary);
    }

    visuals.extreme_bg_color = p.bg_input;
    visuals.faint_bg_color = p.bg_card;
    visuals.striped = true;

    style.visuals = visuals;
    style.spacing.item_spacing = SPACING;
    style.spacing.window_margin = egui::Margin::same(16);
    style.spacing.button_padding = Vec2::new(15.0, 7.0);

    style.text_styles.insert(
        egui::TextStyle::Heading,
        FontId::new(20.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Body,
        FontId::new(14.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        FontId::new(13.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        FontId::new(12.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        FontId::new(13.0, FontFamily::Monospace),
    );

    style
}

pub fn apply_theme_mode_with_system_fallback(
    ctx: &egui::Context,
    mode: ThemeMode,
    system_fallback: Option<Theme>,
) {
    let dark_palette = if mode == ThemeMode::Original {
        Palette::ORIGINAL
    } else {
        Palette::DARK
    };
    ctx.set_style_of(Theme::Light, build_style_for(Palette::LIGHT));
    ctx.set_style_of(Theme::Dark, build_style_for(dark_palette));
    ctx.options_mut(|opt| {
        opt.fallback_theme = system_fallback.unwrap_or(Theme::Light);
        opt.theme_preference = mode.into();
    });
    let active_palette = if matches!(ctx.theme(), Theme::Dark) {
        dark_palette
    } else {
        Palette::LIGHT
    };
    ctx.set_style(build_style_for(active_palette));
}

pub fn apply_theme_mode(ctx: &egui::Context, mode: ThemeMode) {
    apply_theme_mode_with_system_fallback(ctx, mode, cached_system_fallback());
}

#[cfg(test)]
pub fn apply_theme(ctx: &egui::Context) {
    apply_theme_mode(ctx, ThemeMode::default());
}

#[cfg(any(test, target_os = "linux"))]
pub(crate) fn parse_portal_color_scheme(output: &str) -> Option<Option<Theme>> {
    let cleaned = output
        .trim()
        .trim_matches(|c| matches!(c, '(' | ')' | '<' | '>' | ',' | ' '))
        .trim();
    if cleaned.is_empty() {
        return None;
    }
    let value = if let Some((_, rest)) = cleaned.split_once("uint32") {
        rest.split(|c: char| !c.is_ascii_digit()).find(|s| !s.is_empty())?
    } else {
        let mut tokens = cleaned.split_whitespace();
        match (tokens.next(), tokens.next(), tokens.next()) {
            (Some("v"), Some("u"), Some(val)) if tokens.next().is_none() => val,
            (Some("u"), Some(val), None) => val,
            (Some(val), None, None) => val,
            _ => return None,
        }
    };
    match value {
        "1" => Some(Some(Theme::Dark)),
        "2" => Some(Some(Theme::Light)),
        "0" => Some(None),
        _ => None,
    }
}

#[cfg(any(test, target_os = "linux"))]
pub(crate) fn parse_gnome_color_scheme(output: &str) -> Option<Option<Theme>> {
    let cleaned = output.trim().trim_matches(|c| matches!(c, '\'' | '"'));
    match cleaned.to_ascii_lowercase().as_str() {
        "prefer-dark" => Some(Some(Theme::Dark)),
        "prefer-light" => Some(Some(Theme::Light)),
        "default" => Some(None),
        _ => None,
    }
}

#[cfg(any(test, target_os = "linux"))]
pub(crate) fn parse_theme_name_hint(output: &str) -> Option<Theme> {
    let cleaned = output.trim().trim_matches(|c| matches!(c, '\'' | '"')).trim();
    if cleaned.is_empty() {
        return None;
    }
    let lower = cleaned.to_ascii_lowercase();
    let is_dark = lower.ends_with("dark")
        || lower.contains("-dark-")
        || lower.contains("_dark_")
        || lower.contains(":dark-");
    Some(if is_dark { Theme::Dark } else { Theme::Light })
}

#[cfg(target_os = "linux")]
static LINUX_SYSTEM_THEME: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

#[cfg(target_os = "linux")]
fn encode_theme(theme: Option<Theme>) -> u8 {
    match theme {
        None => 0,
        Some(Theme::Light) => 1,
        Some(Theme::Dark) => 2,
    }
}

#[cfg(target_os = "linux")]
fn decode_theme(code: u8) -> Option<Theme> {
    match code {
        1 => Some(Theme::Light),
        2 => Some(Theme::Dark),
        _ => None,
    }
}

fn cached_system_fallback() -> Option<Theme> {
    #[cfg(target_os = "linux")]
    {
        if cfg!(test) {
            return None;
        }
        decode_theme(LINUX_SYSTEM_THEME.load(std::sync::atomic::Ordering::Relaxed))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn host_command(program: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    if let Some(appdir) = std::env::var_os("APPDIR") {
        let appdir_str = appdir.to_string_lossy();
        if let Ok(ld_path) = std::env::var("LD_LIBRARY_PATH") {
            let filtered: Vec<&str> = ld_path
                .split(':')
                .filter(|entry| !entry.is_empty() && !entry.starts_with(appdir_str.as_ref()))
                .collect();
            if filtered.is_empty() {
                cmd.env_remove("LD_LIBRARY_PATH");
            } else {
                cmd.env("LD_LIBRARY_PATH", filtered.join(":"));
            }
        }
    }
    cmd
}

#[cfg(target_os = "linux")]
fn run_host_query(program: &str, args: &[&str]) -> Option<String> {
    // Bounded like tray.rs::linux_has_tray_host: probe helpers can hang on a
    // wedged session bus, and this chain must never block the caller forever.
    use std::{process::Stdio, time::Duration};
    let mut child = host_command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    child.wait_with_output().ok();
                    return None;
                }
                let output = child.wait_with_output().ok()?;
                return Some(String::from_utf8_lossy(&output.stdout).trim().to_string());
            }
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub fn probe_linux_system_theme() -> Option<Theme> {
    // 1. XDG Desktop Portal (`org.freedesktop.portal.Settings.Read`): standard on Ubuntu/GNOME, KDE, and modern compositors.
    let busctl_portal = run_host_query(
        "busctl",
        &[
            "--user",
            "call",
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Settings",
            "Read",
            "ss",
            "org.freedesktop.appearance",
            "color-scheme",
        ],
    )
    .and_then(|out| parse_portal_color_scheme(&out));
    if let Some(Some(theme)) = busctl_portal {
        return Some(theme);
    }

    if busctl_portal.is_none() {
        let gdbus_portal = run_host_query(
            "gdbus",
            &[
                "call",
                "--session",
                "--dest",
                "org.freedesktop.portal.Desktop",
                "--object-path",
                "/org/freedesktop/portal/desktop",
                "--method",
                "org.freedesktop.portal.Settings.Read",
                "org.freedesktop.appearance",
                "color-scheme",
            ],
        )
        .and_then(|out| parse_portal_color_scheme(&out));
        if let Some(Some(theme)) = gdbus_portal {
            return Some(theme);
        }
    }

    // 2. GNOME / Ubuntu GSettings fallback when portal reports no preference or is unavailable.
    if let Some(Some(theme)) = run_host_query(
        "gsettings",
        &["get", "org.gnome.desktop.interface", "color-scheme"],
    )
    .and_then(|out| parse_gnome_color_scheme(&out))
    {
        return Some(theme);
    }
    if let Some(theme) =
        run_host_query("gsettings", &["get", "org.gnome.desktop.interface", "gtk-theme"])
            .and_then(|out| parse_theme_name_hint(&out))
    {
        return Some(theme);
    }

    // 3. KDE Plasma fallback.
    for tool in ["kreadconfig6", "kreadconfig5"] {
        if let Some(theme) =
            run_host_query(tool, &["--group", "General", "--key", "ColorScheme"])
                .and_then(|out| parse_theme_name_hint(&out))
        {
            return Some(theme);
        }
    }

    // 4. Explicit GTK_THEME env var fallback.
    if let Ok(gtk_theme) = std::env::var("GTK_THEME") {
        if let Some(theme) = parse_theme_name_hint(&gtk_theme) {
            return Some(theme);
        }
    }

    None
}

#[cfg(not(target_os = "linux"))]
#[derive(Default)]
pub struct SystemThemeWatcher;

#[cfg(not(target_os = "linux"))]
impl SystemThemeWatcher {
    pub fn ensure_started(&mut self, _ctx: &egui::Context) {}

    pub fn poll(&mut self, _ctx: &egui::Context, _mode: ThemeMode) -> bool {
        false
    }

    #[cfg(test)]
    pub fn defer_for_test(&mut self) {}
}

#[cfg(target_os = "linux")]
#[derive(Default)]
pub struct SystemThemeWatcher {
    started: bool,
    last_applied: Option<Theme>,
    was_focused: bool,
    recheck_tx: Option<std::sync::mpsc::SyncSender<()>>,
    monitor_child: std::sync::Arc<std::sync::Mutex<Option<std::process::Child>>>,
}

#[cfg(target_os = "linux")]
impl Drop for SystemThemeWatcher {
    fn drop(&mut self) {
        self.recheck_tx.take();
        if let Ok(mut guard) = self.monitor_child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn spawn_portal_theme_monitor(
    recheck_tx: std::sync::mpsc::SyncSender<()>,
    monitor_child: std::sync::Arc<std::sync::Mutex<Option<std::process::Child>>>,
) {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    std::thread::Builder::new()
        .name("databeam-linux-theme-dbus".to_string())
        .spawn(move || {
            let candidates: [(&str, &[&str]); 2] = [
                (
                    "gdbus",
                    &[
                        "monitor",
                        "--session",
                        "--dest",
                        "org.freedesktop.portal.Desktop",
                        "--object-path",
                        "/org/freedesktop/portal/desktop",
                    ],
                ),
                (
                    "dbus-monitor",
                    &[
                        "--session",
                        "type='signal',interface='org.freedesktop.portal.Settings',member='SettingChanged'",
                    ],
                ),
            ];
            for (program, args) in candidates {
                let mut cmd = host_command(program);
                cmd.args(args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());
                // Ensure the monitor subprocess never outlives DataBeam.
                unsafe {
                    cmd.pre_exec(|| {
                        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                        Ok(())
                    });
                }
                let Ok(mut child) = cmd.spawn() else {
                    continue;
                };
                let Some(stdout) = child.stdout.take() else {
                    let _ = child.kill();
                    let _ = child.wait();
                    continue;
                };
                if let Ok(mut guard) = monitor_child.lock() {
                    *guard = Some(child);
                }
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    if line.contains("color-scheme") || line.contains("gtk-theme") {
                        let _ = recheck_tx.try_send(());
                    }
                }
                if let Ok(mut guard) = monitor_child.lock() {
                    if let Some(mut exited) = guard.take() {
                        let _ = exited.wait();
                    }
                }
                break;
            }
        })
        .ok();
}

#[cfg(target_os = "linux")]
impl SystemThemeWatcher {
    #[cfg(test)]
    pub fn defer_for_test(&mut self) {
        self.started = true;
        self.recheck_tx = None;
    }

    pub fn ensure_started(&mut self, ctx: &egui::Context) {
        use std::sync::atomic::{AtomicU8, Ordering};

        if self.started {
            return;
        }
        self.started = true;

        let (recheck_tx, recheck_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<()>(1);
        // 0 = waiting on initial wait, 1 = probe finished in time, 2 = 80ms wait timed out.
        let init_state = std::sync::Arc::new(AtomicU8::new(0));
        self.recheck_tx = Some(recheck_tx.clone());
        let monitor_child = self.monitor_child.clone();
        let worker_recheck_tx = recheck_tx;
        let worker_init_state = std::sync::Arc::clone(&init_state);
        let wake_ctx = ctx.clone();

        if std::thread::Builder::new()
            .name("databeam-linux-theme".to_string())
            .spawn(move || {
                let initial = probe_linux_system_theme();
                LINUX_SYSTEM_THEME.store(encode_theme(initial), Ordering::Relaxed);
                let _ = init_tx.try_send(());
                if worker_init_state
                    .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                    && initial.is_some()
                {
                    wake_ctx.request_repaint();
                }

                spawn_portal_theme_monitor(worker_recheck_tx, monitor_child);

                while recheck_rx.recv().is_ok() {
                    // Coalesce bursty D-Bus notifications before re-querying.
                    while recheck_rx.try_recv().is_ok() {}
                    let updated = probe_linux_system_theme();
                    let encoded = encode_theme(updated);
                    let previous = LINUX_SYSTEM_THEME.swap(encoded, Ordering::Relaxed);
                    if previous != encoded {
                        wake_ctx.request_repaint();
                    }
                }
            })
            .is_ok()
        {
            // Give the first fast D-Bus/GSettings probe up to 80 ms so frame 1 opens in the right theme when responsive.
            if init_rx.recv_timeout(std::time::Duration::from_millis(80)).is_err() {
                let _ = init_state.compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire);
            }
        }
        self.last_applied = cached_system_fallback();
    }

    pub fn poll(&mut self, ctx: &egui::Context, mode: ThemeMode) -> bool {
        let focused = ctx.input(|i| i.focused);
        let focus_gained = focused && !self.was_focused;
        self.was_focused = focused;

        if mode != ThemeMode::System {
            self.last_applied = cached_system_fallback();
            return false;
        }

        self.ensure_started(ctx);
        if focus_gained {
            if let Some(tx) = &self.recheck_tx {
                let _ = tx.try_send(());
            }
        }

        let current = cached_system_fallback();
        if current != self.last_applied {
            self.last_applied = current;
            apply_theme_mode(ctx, mode);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relative_luminance(c: Color32) -> f32 {
        fn channel(v: u8) -> f32 {
            let s = v as f32 / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }

    fn contrast_ratio(a: Color32, b: Color32) -> f32 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn follow_system_theme_is_default_and_falls_back_to_light() {
        assert_eq!(ThemeMode::default(), ThemeMode::System);
        let ctx = egui::Context::default();
        apply_theme(&ctx);
        assert_eq!(ctx.theme(), Theme::Light);
        assert!(!ctx.style().visuals.dark_mode);

        apply_theme_mode(&ctx, ThemeMode::Light);
        assert_eq!(ctx.theme(), Theme::Light);

        apply_theme_mode(&ctx, ThemeMode::Dark);
        assert_eq!(ctx.theme(), Theme::Dark);
        assert!(ctx.style().visuals.dark_mode);
    }

    #[test]
    fn system_mode_uses_explicit_fallback_when_native_system_theme_is_absent() {
        let ctx = egui::Context::default();
        apply_theme_mode_with_system_fallback(&ctx, ThemeMode::System, Some(Theme::Dark));
        assert_eq!(ctx.theme(), Theme::Dark);
        assert!(ctx.style().visuals.dark_mode);

        apply_theme_mode_with_system_fallback(&ctx, ThemeMode::System, Some(Theme::Light));
        assert_eq!(ctx.theme(), Theme::Light);
        assert!(!ctx.style().visuals.dark_mode);

        apply_theme_mode_with_system_fallback(&ctx, ThemeMode::Light, Some(Theme::Dark));
        assert_eq!(ctx.theme(), Theme::Light);
    }

    #[test]
    fn linux_system_theme_parsers_handle_portal_gnome_and_theme_names() {
        assert_eq!(parse_portal_color_scheme("v u 1\n"), Some(Some(Theme::Dark)));
        assert_eq!(parse_portal_color_scheme("(<<uint32 1>>,)"), Some(Some(Theme::Dark)));
        assert_eq!(parse_portal_color_scheme("(<uint32 2>,)"), Some(Some(Theme::Light)));
        assert_eq!(parse_portal_color_scheme("v u 2"), Some(Some(Theme::Light)));
        assert_eq!(parse_portal_color_scheme("(<<uint32 0>>,)"), Some(None));
        assert_eq!(parse_portal_color_scheme("Error: org.freedesktop.DBus.Error"), None);

        assert_eq!(parse_gnome_color_scheme("'prefer-dark'\n"), Some(Some(Theme::Dark)));
        assert_eq!(parse_gnome_color_scheme("'prefer-light'"), Some(Some(Theme::Light)));
        assert_eq!(parse_gnome_color_scheme("'default'"), Some(None));
        assert_eq!(parse_gnome_color_scheme(""), None);

        assert_eq!(parse_theme_name_hint("'Yaru-dark'"), Some(Theme::Dark));
        assert_eq!(parse_theme_name_hint("'Orchis-Dark-Compact'"), Some(Theme::Dark));
        assert_eq!(parse_theme_name_hint("Adwaita:dark"), Some(Theme::Dark));
        assert_eq!(parse_theme_name_hint("BreezeDark"), Some(Theme::Dark));
        assert_eq!(parse_theme_name_hint("'Yaru'"), Some(Theme::Light));
        assert_eq!(parse_theme_name_hint("BreezeLight"), Some(Theme::Light));
        assert_eq!(parse_theme_name_hint("''"), None);
    }

    #[test]
    fn selection_and_text_styles_keep_readable_contrast_in_both_themes() {
        for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Original] {
            let ctx = egui::Context::default();
            apply_theme_mode(&ctx, mode);
            let p = Palette::for_ctx(&ctx);
            if mode == ThemeMode::Original {
                assert_eq!(p.bg_window, Palette::ORIGINAL.bg_window);
            } else if mode == ThemeMode::Dark {
                assert_eq!(p.bg_window, Palette::DARK.bg_window);
            }
            let sel = ctx.style().visuals.selection;
            let lin = egui::Rgba::from(sel.bg_fill);
            assert!(lin.r() <= lin.a() + 1e-3 && lin.g() <= lin.a() + 1e-3 && lin.b() <= lin.a() + 1e-3);

            let effective_bg = p.bg_panel.blend(sel.bg_fill);
            let contrast = contrast_ratio(sel.stroke.color, effective_bg);
            assert!(
                contrast >= 4.5,
                "{mode:?} selection contrast too low ({contrast:.2}): fg={:?}, bg={effective_bg:?}",
                sel.stroke.color
            );
            assert!(contrast_ratio(p.text_primary, p.bg_card) >= 7.0);
            assert!(contrast_ratio(ctx.style().visuals.strong_text_color(), p.bg_card) >= 7.0);
            assert!(contrast_ratio(p.text_muted, p.bg_card) >= 4.5);
            assert!(contrast_ratio(p.warning_text, p.bg_card) >= 4.5);
            assert!(contrast_ratio(p.success_text, p.bg_card) >= 4.5);
            assert!(contrast_ratio(p.error_text, p.bg_card) >= 4.5);

            for tone in [
                SemanticTone::Primary,
                SemanticTone::Secondary,
                SemanticTone::Info,
                SemanticTone::Success,
                SemanticTone::Warning,
                SemanticTone::Destructive,
                SemanticTone::Ghost,
            ] {
                let tc = p.tone(tone);
                let bg = if tc.fill == Color32::TRANSPARENT { p.bg_card } else { tc.fill };
                let ratio = contrast_ratio(tc.text, bg);
                assert!(ratio >= 4.5, "{mode:?} {tone:?} contrast too low ({ratio:.2})");
            }

            for (name, c) in [
                ("progress_track", p.progress_track),
                ("drag_overlay_fill", p.drag_overlay_fill),
                ("drag_overlay_stroke", p.drag_overlay_stroke),
                ("drag_overlay_text", p.drag_overlay_text),
            ] {
                let rgba = egui::Rgba::from(c);
                assert!(
                    rgba.r() <= rgba.a() + 1e-2
                        && rgba.g() <= rgba.a() + 1e-2
                        && rgba.b() <= rgba.a() + 1e-2,
                    "{mode:?} {name} must be premultiplied (rgb <= alpha), got {rgba:?}"
                );
            }
        }
    }

    #[test]
    fn bundled_fonts_render_all_ui_glyphs_without_missing_squares() {
        let ctx = egui::Context::default();
        configure_fonts(&ctx);
        apply_theme(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 200.0));
        let mut missing = Vec::new();
        let proportional_glyphs = [
            'µ', '·', '•', '×', '—', '’', '…', '↗', '↻', '⏹', '⚙', '⚡', '✅', '❌',
            '🆕', '🏠', '🐊', '📁', '📂', '📄', '📋', '📡', '📤', '📥',
            '🔄', '🔧', '🔳', '🕒', '🚀', '🔗',
        ];
        let monospace_glyphs = ['·', '…', '◐', '◓', '◑', '◒'];
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                ctx.fonts(|fonts| {
                    let prop = FontId::proportional(14.0);
                    let mono = FontId::monospace(13.0);
                    for ch in proportional_glyphs {
                        if !fonts.has_glyph(&prop, ch) {
                            missing.push(format!("U+{:04X} '{ch}' (proportional)", ch as u32));
                        }
                    }
                    for ch in monospace_glyphs {
                        if !fonts.has_glyph(&mono, ch) {
                            missing.push(format!("U+{:04X} '{ch}' (monospace)", ch as u32));
                        }
                    }
                });
            },
        );
        assert!(missing.is_empty(), "Missing glyphs in bundled egui fonts: {missing:?}");
    }
}
