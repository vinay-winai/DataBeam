use crate::theme::*;
use egui::epaint::CornerRadius;
use egui::{
    self, Color32, FontFamily, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2,
};

#[derive(Default)]
pub struct ReceivedTextActions {
    pub copied: bool,
    pub expand: bool,
}

/// A bounded, selectable, read-only message, like Croc web's received-text card.
pub fn received_text_card(
    ui: &mut egui::Ui,
    text: &str,
    copied: bool,
    allow_expand: bool,
    max_height: f32,
    id: &'static str,
) -> ReceivedTextActions {
    let p = Palette::for_ui(ui);
    let mut actions = ReceivedTextActions::default();
    egui::Frame::NONE
        .fill(p.bg_input)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(INPUT_ROUNDING)
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("TEXT RECEIVED").size(11.0).strong().color(p.text_primary));
                    ui.label(RichText::new(crate::backend::format_size_unit(text.len() as u64))
                        .size(10.0).color(p.text_muted));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let button = egui::Button::new(
                        RichText::new(if copied { "Copied" } else { "Copy text" })
                            .size(12.0).color(if copied { contrast_text_color(SUCCESS) } else { p.text_primary })
                    ).min_size(Vec2::new(88.0, 30.0))
                        .fill(if copied { SUCCESS } else { p.bg_card_hover })
                        .stroke(Stroke::new(1.0_f32, if copied { SUCCESS } else { p.border_subtle }))
                        .corner_radius(BUTTON_ROUNDING);
                    if ui.add(button).on_hover_text("Copy the complete original message").clicked() {
                        ui.ctx().copy_text(text.to_owned());
                        ui.ctx().request_repaint_after(std::time::Duration::from_secs(2));
                        actions.copied = true;
                    }
                    if allow_expand && ui.add(egui::Button::new("Expand")
                        .min_size(Vec2::new(62.0, 30.0))).clicked() {
                        actions.expand = true;
                    }
                });
            });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);
            egui::ScrollArea::vertical()
                .id_salt(id)
                .max_height(max_height.min(ui.available_height()).max(80.0))
                .min_scrolled_height(80.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    // &str implements egui's immutable TextBuffer: selection,
                    // keyboard navigation and copy work without editing or
                    // cloning a potentially large message every frame.
                    let mut display = text;
                    ui.add(egui::TextEdit::multiline(&mut display)
                        .id_salt((id, "text"))
                        .font(FontId::monospace(13.0))
                        .text_color(p.text_primary)
                        .desired_width(f32::INFINITY)
                        .desired_rows(1)
                        .cursor_at_end(false)
                        .frame(false));
                });
        });
    actions
}

// ── Accent Button ──────────────────────────────────────────────────

pub fn accent_button(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let desired_size = Vec2::new(ui.available_width().min(280.0), 38.0);
    accent_button_sized(ui, text, color, desired_size)
}

pub fn accent_button_sized(
    ui: &mut egui::Ui,
    text: &str,
    color: Color32,
    size: Vec2,
) -> egui::Response {
    let p = Palette::for_ui(ui);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let pressed = response.is_pointer_button_down_on();
        let hovered = response.hovered();
        let enabled = ui.is_enabled();
        let bg = if !enabled {
            darken(color, 18)
        } else if pressed {
            darken(color, 20)
        } else if hovered {
            lighten(color, 22)
        } else {
            color
        };
        let border = if pressed {
            darken(color, 34)
        } else if hovered {
            lighten(color, 44)
        } else if p.dark {
            lighten(color, 20)
        } else {
            darken(color, 20)
        };
        let draw_rect = if pressed && enabled {
            rect.translate(egui::vec2(0.0, 1.0))
        } else {
            rect
        };
        ui.painter().rect_filled(draw_rect, BUTTON_ROUNDING, bg);
        ui.painter().rect_stroke(
            draw_rect,
            BUTTON_ROUNDING,
            Stroke::new(1.0_f32, border),
            StrokeKind::Inside,
        );
        let text_color = contrast_text_color(bg);
        ui.painter().text(
            draw_rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            FontId::new(12.5, FontFamily::Proportional),
            text_color,
        );
    }

    response
}

// ── Card/Panel ─────────────────────────────────────────────────────

pub fn toggle_button_sized(
    ui: &mut egui::Ui,
    text: &str,
    selected: bool,
    color: Color32,
    size: Vec2,
) -> egui::Response {
    let p = Palette::for_ui(ui);
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
        |ui| {
            ui.add(
                egui::Button::new(RichText::new(text).size(12.5).color(
                    if selected { contrast_text_color(color) } else { p.text_secondary },
                ))
                .selected(selected)
                .fill(if selected { color } else { p.bg_card })
                .stroke(Stroke::new(1.0_f32, if selected { lighten(color, 24) } else { p.border_subtle }))
                .corner_radius(BUTTON_ROUNDING)
                .min_size(size),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
        },
    ).inner
}

pub fn card_frame(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    let p = Palette::for_ui(ui);
    egui::Frame::NONE
        .fill(p.bg_card)
        .corner_radius(CARD_ROUNDING)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .shadow(egui::Shadow {
            offset: [0, 2],
            blur: 10,
            spread: 0,
            color: Color32::from_black_alpha(if p.dark { 48 } else { 14 }),
        })
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            add_contents(ui);
        });
}

// ── Status Badge ───────────────────────────────────────────────────

pub fn status_badge_width(ui: &egui::Ui, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(11.0), Color32::BLACK)
        .size()
        .x + 14.0
}

pub fn history_button(ui: &mut egui::Ui, height: f32, selected: bool) -> egui::Response {
    let p = Palette::for_ui(ui);
    let button = ui.add_sized(
        Vec2::new(28.0, height),
        egui::Button::new("").selected(selected),
    );
    button.widget_info(|| egui::WidgetInfo::labeled(
        egui::WidgetType::Button, true, "Transfer history",
    ));
    let center = button.rect.center();
    let stroke = Stroke::new(1.4_f32, if selected { Color32::BLACK } else { p.text_secondary });
    let points: Vec<_> = (0..=16)
        .map(|step| {
            let angle = std::f32::consts::PI + step as f32 * std::f32::consts::TAU * (5.0 / 96.0);
            center + Vec2::new(angle.cos(), angle.sin()) * 5.4
        })
        .collect();
    let tip = points[0];
    ui.painter().add(egui::Shape::line(points, stroke));
    ui.painter().add(egui::Shape::line(
        vec![tip + Vec2::new(-2.0, -2.4), tip, tip + Vec2::new(2.3, -2.3)],
        stroke,
    ));
    ui.painter().add(egui::Shape::line(
        vec![center + Vec2::new(0.0, -3.1), center, center + Vec2::new(2.5, 1.6)],
        stroke,
    ));
    button.on_hover_text("Transfer history")
}

pub fn status_badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    let text_galley = ui.painter().layout_no_wrap(
        text.to_string(),
        FontId::new(11.0, FontFamily::Proportional),
        Color32::BLACK,
    );
    let pill_size = Vec2::new(text_galley.size().x + 14.0, 20.0);
    let (rect, _) = ui.allocate_exact_size(pill_size, Sense::hover());

    if ui.is_rect_visible(rect) {
        let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 230);
        ui.painter().rect_filled(rect, PILL_ROUNDING, bg);
        ui.painter().galley(
            Pos2::new(
                rect.left() + 7.0,
                rect.center().y - text_galley.size().y / 2.0,
            ),
            text_galley,
            Color32::TRANSPARENT,
        );
    }
}

// ── Progress Bar ───────────────────────────────────────────────────

fn paint_progress_track(ui: &mut egui::Ui) -> Option<(Rect, CornerRadius)> {
    let p = Palette::for_ui(ui);
    let desired_size = Vec2::new(ui.available_width(), 5.0);
    let (rect, _) = ui.allocate_exact_size(desired_size, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let rounding = CornerRadius::same(3);
    ui.painter().rect_filled(rect, rounding, p.progress_track);
    Some((rect, rounding))
}

pub fn animated_progress_bar(ui: &mut egui::Ui, progress: f32, color: Color32) {
    if let Some((rect, rounding)) = paint_progress_track(ui) {
        let fill_width = rect.width() * progress.clamp(0.0, 1.0);
        if fill_width > 0.5 {
            let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_width, rect.height()));
            ui.painter().rect_filled(fill_rect, rounding, color);
        }
    }
}

/// An indeterminate/pulsing progress bar for when we don't know the progress
pub fn pulsing_progress_bar(ui: &mut egui::Ui, time: f64, color: Color32) {
    if let Some((rect, rounding)) = paint_progress_track(ui) {
        // Pulsing segment
        let cycle = (time * 0.8) % 1.0;
        let seg_width = rect.width() * 0.3;
        let x = rect.left() + (rect.width() + seg_width) * cycle as f32 - seg_width;
        let x_min = x.max(rect.left());
        let x_max = (x + seg_width).min(rect.right());
        if x_max > x_min {
            let pulse_rect = Rect::from_min_max(
                Pos2::new(x_min, rect.top()),
                Pos2::new(x_max, rect.bottom()),
            );
            let alpha = (0.5 + 0.5 * (time * 3.0).sin() as f32).clamp(0.4, 1.0);
            let pulse_color = Color32::from_rgba_unmultiplied(
                color.r(),
                color.g(),
                color.b(),
                (alpha * 220.0) as u8,
            );
            ui.painter().rect_filled(pulse_rect, rounding, pulse_color);
        }
    }
}

// ── Croc-style Transfer Panel ──────────────────────────────────────

pub struct CrocPanelData {
    pub title: String,
    pub transferred_label: String,
    pub progress: f32,
    pub percent_label: String,
    pub detail_left: Option<String>,
    pub rate_value: String,
    pub eta_value: String,
}

/// Accurate transfer panel in the style of getcroc.com: title + byte counter,
/// thick bar with right-aligned percentage, file detail row, RATE | ETA box.
pub fn croc_progress_panel(ui: &mut egui::Ui, data: &CrocPanelData, color: Color32) {
    let p = Palette::for_ui(ui);
    // Row 1: title left, transferred/total right.
    ui.horizontal(|ui| {
        ui.add(
            egui::Label::new(
                RichText::new(&data.title)
                    .size(12.0)
                    .color(p.text_primary)
                    .strong(),
            )
            .truncate(),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(&data.transferred_label)
                    .size(11.0)
                    .color(p.text_muted)
                    .monospace(),
            );
        });
    });
    ui.add_space(6.0);

    // Thick rounded bar.
    let desired_size = Vec2::new(ui.available_width(), 10.0);
    let (rect, _) = ui.allocate_exact_size(desired_size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let rounding = CornerRadius::same(5);
        ui.painter().rect_filled(
            rect,
            rounding,
            p.progress_track,
        );
        let fill_width = rect.width() * data.progress.clamp(0.0, 1.0);
        if fill_width > 0.5 {
            let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_width, rect.height()));
            ui.painter().rect_filled(fill_rect, rounding, color);
        }
    }
    ui.add_space(2.0);

    // Percentage under the right edge of the bar (horizontal keeps the row at
    // content height; a bare with_layout would consume all remaining space).
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(&data.percent_label)
                    .size(10.0)
                    .color(p.text_secondary)
                    .monospace(),
            );
        });
    });

    // File detail row: "4/7 path/file.pdf".
    if let Some(detail) = &data.detail_left {
        ui.add_space(2.0);
        ui.add(egui::Label::new(RichText::new(detail).size(10.0).color(p.text_secondary)).truncate());
    }
    ui.add_space(6.0);

    // RATE | ETA box.
    let width = ui.available_width();
    let height = 54.0;
    let (box_rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if ui.is_rect_visible(box_rect) {
        ui.painter().rect_filled(box_rect, INPUT_ROUNDING, p.bg_input);
        ui.painter().rect_stroke(
            box_rect,
            INPUT_ROUNDING,
            Stroke::new(1.0_f32, p.border_subtle),
            StrokeKind::Inside,
        );
        let mid_x = box_rect.left() + box_rect.width() / 2.0;
        ui.painter().line_segment(
            [
                Pos2::new(mid_x, box_rect.top() + 8.0),
                Pos2::new(mid_x, box_rect.bottom() - 8.0),
            ],
            Stroke::new(1.0_f32, p.border_subtle),
        );

        let draw_cell = |label: &str, value: &str, cell_left: f32| {
            ui.painter().text(
                Pos2::new(cell_left + 10.0, box_rect.top() + 9.0),
                egui::Align2::LEFT_TOP,
                label.to_uppercase(),
                FontId::new(9.0, FontFamily::Proportional),
                p.text_muted,
            );
            ui.painter().text(
                Pos2::new(cell_left + 10.0, box_rect.center().y + 3.0),
                egui::Align2::LEFT_CENTER,
                value,
                FontId::new(14.0, FontFamily::Monospace),
                p.text_primary,
            );
        };
        draw_cell("rate", &data.rate_value, box_rect.left());
        draw_cell("eta", &data.eta_value, mid_x + 8.0);
    }
}

// ── Section Header ─────────────────────────────────────────────────

pub fn section_header(ui: &mut egui::Ui, icon: &str, text: &str) {
    let p = Palette::for_ui(ui);
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).size(15.0));
        ui.label(RichText::new(text).size(14.0).color(p.text_primary).strong());
    });
}

// ── Tool Card ──────────────────────────────────────────────────────

pub fn tool_card(
    ui: &mut egui::Ui,
    name: &str,
    description: &str,
    available: bool,
    version: Option<&str>,
    color: Color32,
    selected: bool,
) -> egui::Response {
    let p = Palette::for_ui(ui);
    let mut card = egui::Frame::NONE
        .fill(if selected { p.bg_card_hover } else { p.bg_card })
        .stroke(Stroke::new(1.0_f32, if selected { color } else { p.border_subtle }))
        .corner_radius(CARD_ROUNDING)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .begin(ui);
    let content = &mut card.content_ui;
    content.set_min_width(content.available_width());
    content.horizontal_wrapped(|ui| {
        ui.label(RichText::new(name).size(14.0).strong().color(p.text_primary));
        if !available {
            ui.label(RichText::new("Unavailable").size(11.0).color(p.warning_text));
        } else if let Some(version) = version {
            ui.label(RichText::new(version).monospace().size(10.0).color(p.text_muted));
        }
    });
    content.add_space(2.0);
    content.label(RichText::new(description).size(12.0).color(p.text_secondary));

    let response = card
        .allocate_space(ui)
        .interact(Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if available && (response.hovered() || response.has_focus()) {
        card.frame.fill = p.bg_card_hover;
        card.frame.stroke.color = color;
    }
    card.frame.shadow = egui::Shadow {
        offset: [0, 2],
        blur: 8,
        spread: 0,
        color: Color32::from_black_alpha(if p.dark { 40 } else { 12 }),
    };
    card.paint(ui);
    if selected {
        let strip = Rect::from_min_size(
            response.rect.left_top() + egui::vec2(3.0, 12.0),
            Vec2::new(3.0, (response.rect.height() - 24.0).max(8.0)),
        );
        ui.painter().rect_filled(strip, CornerRadius::same(2), color);
    }
    response
}

// ── Log Output Area ────────────────────────────────────────────────

pub fn log_area(ui: &mut egui::Ui, lines: &[String], max_height: f32, stick_bottom: bool) {
    let p = Palette::for_ui(ui);
    egui::Frame::NONE
        .fill(p.bg_input)
        .corner_radius(INPUT_ROUNDING)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height(max_height)
                .auto_shrink([false; 2])
                .stick_to_bottom(stick_bottom)
                .show(ui, |ui| {
                    // Keep rendering bounded for smoother UI on long sessions.
                    let start = lines.len().saturating_sub(200);
                    for line in &lines[start..] {
                        // Allocation-free case-insensitive match (was a full
                        // to_lowercase() copy per line per frame).
                        let contains = |needle: &[u8]| {
                            line.as_bytes()
                                .windows(needle.len())
                                .any(|w| w.eq_ignore_ascii_case(needle))
                        };
                        let color = if contains(b"error") || contains(b"fail") {
                            p.error_text
                        } else if contains(b"warn") {
                            p.warning_text
                        } else if contains(b"100%")
                            || contains(b"complete")
                            || contains(b"done")
                        {
                            p.success_text
                        } else {
                            p.text_muted
                        };
                        ui.label(RichText::new(line).monospace().size(10.0).color(color));
                    }
                });
        });
}

// ── Code/Ticket Display ────────────────────────────────────────────

/// Display a code/ticket with an optional copy button. Long tickets are truncated.
pub fn code_display_with_copy(
    ui: &mut egui::Ui,
    label: &str,
    code: &str,
    color: Color32,
    marked: bool,
    show_copy: bool,
) -> bool {
    let p = Palette::for_ui(ui);
    let mut copied = false;
    let id = ui.id().with(code);
    let mut btn_text = "Copy";
    if show_copy {
        if let Some(time) = ui.data(|d| d.get_temp::<f64>(id)) {
            if ui.input(|i| i.time) - time < 2.0 {
                btn_text = "Copied";
            }
        }
    }

    egui::Frame::NONE
        .fill(color)
        .corner_radius(CARD_ROUNDING)
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(0, 0, 0, if p.dark { 70 } else { 45 }),
        ))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).size(11.0).color(Color32::BLACK));
                if show_copy {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let copy_bg = lighten(color, 28);
                        let (rect, response) = ui.allocate_exact_size(Vec2::new(72.0, 24.0), Sense::click());
                        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if ui.is_rect_visible(rect) {
                            let bg = if response.is_pointer_button_down_on() {
                                color
                            } else if response.hovered() {
                                lighten(copy_bg, 16)
                            } else {
                                copy_bg
                            };
                            ui.painter().rect_filled(rect, BUTTON_ROUNDING, bg);
                            ui.painter().rect_stroke(
                                rect,
                                BUTTON_ROUNDING,
                                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 45)),
                                StrokeKind::Inside,
                            );
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                btn_text,
                                FontId::new(12.0, FontFamily::Proportional),
                                Color32::BLACK,
                            );
                        }
                        if response.clicked() {
                            let current_time = ui.input(|i| i.time);
                            ui.ctx().copy_text(code.to_string());
                            ui.data_mut(|d| d.insert_temp(id, current_time));
                            copied = true;
                        }
                    });
                }
            });
            ui.add_space(2.0);

            // Truncate code based on available width so small windows stay usable,
            // except browser share URLs which wrap so both code and relay stay visible.
            let width = ui.available_width().max(120.0);
            let budget = ((width / 8.0) as usize).clamp(20, 72);
            let is_browser_url = !show_copy && (code.starts_with("https://") || code.starts_with("http://"));
            if is_browser_url {
                ui.add(
                    egui::Label::new(RichText::new(code).monospace().size(12.0).color(Color32::BLACK))
                        .wrap(),
                );
            } else {
                let display_code = truncate_middle(code, budget);
                let base = if marked { display_code.strip_suffix("esm") } else { None };
                if let Some(base) = base {
                    let font_id = egui::FontId::monospace(13.0);
                    let mut text = egui::text::LayoutJob::default();
                    text.append(base, 0.0, egui::TextFormat::simple(font_id.clone(), Color32::BLACK));
                    text.append("esm", 0.0, egui::TextFormat {
                        font_id, color: Color32::BLACK, background: lighten(color, 38), ..Default::default()
                    });
                    ui.label(text);
                } else {
                    ui.label(RichText::new(&display_code).monospace().size(13.0).color(Color32::BLACK));
                }
            }
        });

    copied
}

/// Display a code/ticket with a copy button. Long tickets are truncated.
#[cfg(test)]
pub fn code_display(ui: &mut egui::Ui, label: &str, code: &str, color: Color32, marked: bool) -> bool {
    code_display_with_copy(ui, label, code, color, marked, true)
}

// ── Helpers ────────────────────────────────────────────────────────

fn lighten(color: Color32, amount: u8) -> Color32 {
    Color32::from_rgb(
        color.r().saturating_add(amount),
        color.g().saturating_add(amount),
        color.b().saturating_add(amount),
    )
}

fn darken(color: Color32, amount: u8) -> Color32 {
    Color32::from_rgb(
        color.r().saturating_sub(amount),
        color.g().saturating_sub(amount),
        color.b().saturating_sub(amount),
    )
}

pub(crate) fn truncate_middle(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    if max_chars <= 10 {
        return value.chars().take(max_chars).collect();
    }
    let head = (max_chars.saturating_sub(1) * 2) / 3;
    let tail = max_chars.saturating_sub(head + 1);
    let start: String = value.chars().take(head).collect();
    let end: String = value
        .chars()
        .rev()
        .take(tail)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{start}…{end}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_display_uses_accent_card_and_black_text_in_both_themes() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let ctx = egui::Context::default();
            apply_theme_mode(&ctx, mode);
            let mut rect_fills = Vec::new();
            let mut label_colors = Vec::new();
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(480.0, 240.0));
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        code_display(ui, "EasySendMe code:", "ruin-kung-islam-esm", EAZYSENDME_COLOR, true);
                    });
                },
            );
            fn collect(shape: &egui::Shape, fills: &mut Vec<Color32>, texts: &mut Vec<(String, Color32)>) {
                match shape {
                    egui::Shape::Rect(r) => fills.push(r.fill),
                    egui::Shape::Text(t) => {
                        for sec in &t.galley.job.sections {
                            let s = t.galley.job.text[sec.byte_range.clone()].to_string();
                            let c = t.override_text_color.unwrap_or(sec.format.color);
                            texts.push((s, c));
                        }
                    }
                    egui::Shape::Vec(v) => {
                        for inner in v {
                            collect(inner, fills, texts);
                        }
                    }
                    _ => {}
                }
            }
            for ps in &out.shapes {
                collect(&ps.shape, &mut rect_fills, &mut label_colors);
            }
            assert!(
                rect_fills.contains(&EAZYSENDME_COLOR),
                "{mode:?} expected solid engine-accent card fill, got {rect_fills:?}"
            );
            assert!(
                rect_fills.contains(&lighten(EAZYSENDME_COLOR, 28)),
                "{mode:?} expected distinct lightened Copy button fill, got {rect_fills:?}"
            );
            for fill in &rect_fills {
                let lin = egui::Rgba::from(*fill);
                assert!(
                    lin.r() <= lin.a() + 1e-2 && lin.g() <= lin.a() + 1e-2 && lin.b() <= lin.a() + 1e-2,
                    "{mode:?} rectangle fill must be premultiplied, got {lin:?}"
                );
            }
            assert!(
                label_colors.iter().any(|(s, c)| s == "EasySendMe code:" && *c == Color32::BLACK),
                "{mode:?} label color mismatch: {label_colors:?}"
            );
            assert!(
                label_colors.iter().any(|(s, c)| s == "ruin-kung-islam-" && *c == Color32::BLACK),
                "{mode:?} code text color mismatch: {label_colors:?}"
            );
            assert!(
                label_colors.iter().any(|(s, c)| s == "esm" && *c == Color32::BLACK),
                "{mode:?} esm badge text color mismatch: {label_colors:?}"
            );
        }
    }
}
