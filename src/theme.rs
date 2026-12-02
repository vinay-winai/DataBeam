use egui::epaint::CornerRadius;
use egui::{
    Color32, FontDefinitions, FontFamily, FontId, Shadow, Stroke, Style, Theme, ThemePreference,
    Vec2, Visuals,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
    System,
}

impl ThemeMode {
    pub const ALL: [Self; 3] = [Self::Light, Self::Dark, Self::System];

    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::System => "Follow system",
        }
    }
}

impl From<ThemeMode> for ThemePreference {
    fn from(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::Light,
            ThemeMode::Dark => Self::Dark,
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
        bg_window: Color32::from_rgb(8, 8, 8),
        bg_panel: Color32::from_rgb(12, 12, 12),
        bg_card: Color32::from_rgb(18, 18, 18),
        bg_card_hover: Color32::from_rgb(28, 28, 28),
        bg_input: Color32::from_rgb(14, 14, 14),
        bg_button_muted: Color32::from_rgb(190, 190, 190),
        bg_clear_btn: Color32::from_rgb(180, 115, 115),
        progress_track: Color32::from_rgba_premultiplied(255, 255, 255, 14),
        text_primary: Color32::from_rgb(245, 245, 245),
        text_secondary: Color32::from_rgb(220, 220, 220),
        text_muted: Color32::from_rgb(165, 165, 165),
        border_subtle: Color32::from_rgb(66, 66, 66),
        success_text: SUCCESS,
        warning_text: WARNING,
        error_text: ERROR,
        notification_orange: NOTIFICATION_ORANGE,
        drag_overlay_fill: Color32::from_rgba_premultiplied(255, 140, 0, 24),
        drag_overlay_stroke: Color32::from_rgba_premultiplied(255, 140, 0, 110),
        drag_overlay_text: Color32::from_rgba_premultiplied(255, 190, 120, 220),
    };

    pub const LIGHT: Self = Self {
        dark: false,
        bg_window: Color32::from_rgb(245, 247, 250),
        bg_panel: Color32::from_rgb(235, 238, 244),
        bg_card: Color32::from_rgb(255, 255, 255),
        bg_card_hover: Color32::from_rgb(236, 240, 246),
        bg_input: Color32::from_rgb(244, 246, 250),
        bg_button_muted: Color32::from_rgb(214, 220, 230),
        bg_clear_btn: Color32::from_rgb(220, 155, 155),
        progress_track: Color32::from_rgba_premultiplied(15, 23, 42, 26),
        text_primary: Color32::from_rgb(20, 23, 28),
        text_secondary: Color32::from_rgb(64, 71, 84),
        text_muted: Color32::from_rgb(102, 110, 124),
        border_subtle: Color32::from_rgb(202, 209, 220),
        success_text: Color32::from_rgb(16, 122, 40),
        warning_text: Color32::from_rgb(172, 92, 8),
        error_text: Color32::from_rgb(196, 43, 43),
        notification_orange: Color32::from_rgb(214, 66, 36),
        drag_overlay_fill: Color32::from_rgba_premultiplied(214, 66, 36, 22),
        drag_overlay_stroke: Color32::from_rgba_premultiplied(214, 66, 36, 150),
        drag_overlay_text: Color32::from_rgb(168, 52, 24),
    };

    pub const fn for_theme(dark: bool) -> Self {
        if dark {
            Self::DARK
        } else {
            Self::LIGHT
        }
    }

    pub fn for_ui(ui: &egui::Ui) -> Self {
        Self::for_theme(ui.visuals().dark_mode)
    }

    pub fn for_ctx(ctx: &egui::Context) -> Self {
        Self::for_theme(matches!(ctx.theme(), Theme::Dark))
    }
}

/// Paint the badge inside the button's top-right corner.
pub fn notification_dot(ui: &egui::Ui, response: &egui::Response) {
    let center = response.rect.right_top() + egui::vec2(-7.0, 7.0);
    ui.painter()
        .circle_filled(center, 3.0, Palette::for_ui(ui).notification_orange);
}

// ── Spacing & Sizing ───────────────────────────────────────────────
pub const CARD_ROUNDING: CornerRadius = CornerRadius::same(10);
pub const BUTTON_ROUNDING: CornerRadius = CornerRadius::same(8);
pub const INPUT_ROUNDING: CornerRadius = CornerRadius::same(6);
pub const PILL_ROUNDING: CornerRadius = CornerRadius::same(20);

pub const SPACING: Vec2 = Vec2::new(10.0, 8.0);

// ── Style Application ──────────────────────────────────────────────

pub fn configure_fonts(ctx: &egui::Context) {
    let fonts = FontDefinitions::default();
    ctx.set_fonts(fonts);
}

pub fn build_style(dark: bool) -> Style {
    let p = Palette::for_theme(dark);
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
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text_secondary);
    visuals.widgets.noninteractive.corner_radius = BUTTON_ROUNDING;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);

    visuals.widgets.inactive.bg_fill = p.bg_card;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.inactive.corner_radius = BUTTON_ROUNDING;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);

    visuals.widgets.hovered.bg_fill = p.bg_card_hover;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.hovered.corner_radius = BUTTON_ROUNDING;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_BLUE);

    if dark {
        visuals.widgets.active.bg_fill = ACCENT_BLUE;
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    } else {
        // egui derives strong_text_color() from widgets.active.fg_stroke.
        visuals.widgets.active.bg_fill = Color32::from_rgb(244, 212, 205);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_BLUE);
    }
    visuals.widgets.active.corner_radius = BUTTON_ROUNDING;

    visuals.widgets.open.bg_fill = p.bg_card_hover;
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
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
    style.spacing.button_padding = Vec2::new(14.0, 6.0);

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

pub fn apply_theme_mode(ctx: &egui::Context, mode: ThemeMode) {
    ctx.set_style_of(Theme::Light, build_style(false));
    ctx.set_style_of(Theme::Dark, build_style(true));
    ctx.options_mut(|opt| {
        opt.fallback_theme = Theme::Light;
        opt.theme_preference = mode.into();
    });
    let active_dark = matches!(ctx.theme(), Theme::Dark);
    ctx.set_style(build_style(active_dark));
}

pub fn apply_theme(ctx: &egui::Context) {
    apply_theme_mode(ctx, ThemeMode::default());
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
    fn light_theme_is_default_and_system_falls_back_to_light() {
        let ctx = egui::Context::default();
        apply_theme(&ctx);
        assert_eq!(ctx.theme(), Theme::Light);
        assert!(!ctx.style().visuals.dark_mode);

        apply_theme_mode(&ctx, ThemeMode::System);
        assert_eq!(ctx.theme(), Theme::Light);

        apply_theme_mode(&ctx, ThemeMode::Dark);
        assert_eq!(ctx.theme(), Theme::Dark);
        assert!(ctx.style().visuals.dark_mode);
    }

    #[test]
    fn selection_and_text_styles_keep_readable_contrast_in_both_themes() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let ctx = egui::Context::default();
            apply_theme_mode(&ctx, mode);
            let p = Palette::for_ctx(&ctx);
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
            'µ', '·', '×', '—', '’', '…', '↗', '↻', '⏹', '⚙', '⚡', '✅', '❌',
            '🆕', '🏠', '🐊', '📁', '📂', '📄', '📋', '📡', '📤', '📥',
            '🔄', '🔧', '🔳', '🕒', '🚀',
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
