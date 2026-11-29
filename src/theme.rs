use egui::epaint::CornerRadius;
use egui::{Color32, FontDefinitions, FontFamily, FontId, Shadow, Stroke, Style, Vec2, Visuals};

// ── Color Palette (simple black + orange) ──────────────────────────
pub const BG_DARK: Color32 = Color32::from_rgb(8, 8, 8);
pub const BG_PANEL: Color32 = Color32::from_rgb(12, 12, 12);
pub const BG_CARD: Color32 = Color32::from_rgb(18, 18, 18);
pub const BG_CARD_HOVER: Color32 = Color32::from_rgb(28, 28, 28);
pub const BG_INPUT: Color32 = Color32::from_rgb(14, 14, 14);

// Core accent requested: #d64224
pub const ACCENT_BLUE: Color32 = Color32::from_rgb(214, 66, 36);

// High-contrast text colors
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(245, 245, 245);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(220, 220, 220);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(165, 165, 165);

pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(66, 66, 66);

// Engine colors:
// eazysendme = #d64224, sendme = #0b83e6, croc = #57d624
pub const CROC_COLOR: Color32 = Color32::from_rgb(87, 214, 36);
pub const SENDME_COLOR: Color32 = Color32::from_rgb(11, 131, 230);
pub const EAZYSENDME_COLOR: Color32 = Color32::from_rgb(214, 66, 36);

pub const SUCCESS: Color32 = Color32::from_rgb(87, 214, 36);
pub const WARNING: Color32 = Color32::from_rgb(255, 190, 95);
pub const ERROR: Color32 = Color32::from_rgb(255, 100, 100);
pub const NOTIFICATION_ORANGE: Color32 = Color32::from_rgb(255, 77, 0);

/// Paint the badge inside the button's top-right corner.
pub fn notification_dot(ui: &egui::Ui, response: &egui::Response) {
    let center = response.rect.right_top() + egui::vec2(-7.0, 7.0);
    ui.painter().circle_filled(center, 3.0, NOTIFICATION_ORANGE);
}

// ── Spacing & Sizing ───────────────────────────────────────────────
pub const CARD_ROUNDING: CornerRadius = CornerRadius::same(10);
pub const BUTTON_ROUNDING: CornerRadius = CornerRadius::same(8);
pub const INPUT_ROUNDING: CornerRadius = CornerRadius::same(6);
pub const PILL_ROUNDING: CornerRadius = CornerRadius::same(20);

pub const SPACING: Vec2 = Vec2::new(10.0, 8.0);

// ── Style Application ──────────────────────────────────────────────

pub fn configure_fonts(ctx: &egui::Context) {
    // We already have decent defaults from egui/eframe. 
    // If we don't have custom .ttf files to load, it is better to leave them as-is
    // or properly add to the built-in collections.
    let fonts = FontDefinitions::default();
    ctx.set_fonts(fonts);
}

pub fn apply_theme(ctx: &egui::Context) {
    let mut style = Style::default();
    let mut visuals = Visuals::dark();

    // Window
    visuals.window_fill = BG_PANEL;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.window_shadow = Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(80),
    };
    visuals.window_corner_radius = CARD_ROUNDING;

    // Panel
    visuals.panel_fill = BG_DARK;

    // Widgets — improved contrast
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    visuals.widgets.noninteractive.corner_radius = BUTTON_ROUNDING;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);

    visuals.widgets.inactive.bg_fill = BG_CARD;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = BUTTON_ROUNDING;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);

    visuals.widgets.hovered.bg_fill = BG_CARD_HOVER;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = BUTTON_ROUNDING;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_BLUE);

    visuals.widgets.active.bg_fill = ACCENT_BLUE;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.active.corner_radius = BUTTON_ROUNDING;

    visuals.widgets.open.bg_fill = BG_CARD_HOVER;
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.open.corner_radius = BUTTON_ROUNDING;

    // Selection
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(214, 66, 36, 145);
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);

    // Extreme background
    visuals.extreme_bg_color = BG_INPUT;
    visuals.faint_bg_color = BG_CARD;
    visuals.striped = true;

    style.visuals = visuals;
    style.spacing.item_spacing = SPACING;
    style.spacing.window_margin = egui::Margin::same(16);
    style.spacing.button_padding = Vec2::new(14.0, 6.0);

    // Text styles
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

    ctx.set_style(style);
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

    #[test]
    fn selection_style_keeps_readable_contrast_and_valid_alpha() {
        let ctx = egui::Context::default();
        apply_theme(&ctx);
        let sel = ctx.style().visuals.selection;
        let lin = egui::Rgba::from(sel.bg_fill);
        assert!(lin.r() <= lin.a() + 1e-3 && lin.g() <= lin.a() + 1e-3 && lin.b() <= lin.a() + 1e-3);

        let effective_bg = BG_PANEL.blend(sel.bg_fill);
        let fg_lum = relative_luminance(sel.stroke.color);
        let bg_lum = relative_luminance(effective_bg);
        let contrast = (fg_lum.max(bg_lum) + 0.05) / (fg_lum.min(bg_lum) + 0.05);
        assert!(
            contrast >= 4.5,
            "selection text contrast too low ({contrast:.2}): fg={:?}, bg={effective_bg:?}",
            sel.stroke.color
        );
    }
}
