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
    let desired_size = Vec2::new(ui.available_width().max(120.0), 38.0);
    accent_button_sized(ui, text, color, desired_size)
}

pub fn ghost_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    tone_button(ui, text, None, SemanticTone::Ghost, ButtonSize::Small)
}

pub fn destructive_button(ui: &mut egui::Ui, text: &str, small: bool) -> egui::Response {
    let size = if small { ButtonSize::Small } else { ButtonSize::Standard };
    tone_button(ui, text, None, SemanticTone::Destructive, size)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonSize {
    Hero,
    Standard,
    Small,
    Icon,
    Link,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum UiIcon {
    Home,
    Send,
    Receive,
    File,
    Folder,
    Text,
    Qr,
    Scan,
    Devices,
    Broadcast,
    Radar,
    History,
    Settings,
    Help,
    Copy,
    Check,
    Trash,
    Close,
    Info,
    Warning,
    Globe,
    Pin,
    Bolt,
    More,
    Layers,
    External,
}

#[cfg(test)]
impl UiIcon {
    pub const ALL: [Self; 26] = [
        Self::Home,
        Self::Send,
        Self::Receive,
        Self::File,
        Self::Folder,
        Self::Text,
        Self::Qr,
        Self::Scan,
        Self::Devices,
        Self::Broadcast,
        Self::Radar,
        Self::History,
        Self::Settings,
        Self::Help,
        Self::Copy,
        Self::Check,
        Self::Trash,
        Self::Close,
        Self::Info,
        Self::Warning,
        Self::Globe,
        Self::Pin,
        Self::Bolt,
        Self::More,
        Self::Layers,
        Self::External,
    ];
}

/// Draw crisp vector icons with `ui.painter()` so bundled fonts never show missing-glyph boxes.
pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: UiIcon, color: Color32) {
    let ppp = painter.pixels_per_point().max(1.0);
    let size_px = (rect.width().min(rect.height()) * ppp).round().max(10.0);
    let s = rect.width().min(rect.height()) / 24.0;
    let st_px = ((1.8 * s).max(1.0) * ppp).round().max(1.0);
    // Center odd-pixel strokes at k + 0.5 and even-pixel strokes at k so
    // horizontal and vertical lines land squarely on physical pixels at 1x/1.25x/2x.
    let half_px = if (st_px as i32) % 2 == 1 { 0.5 } else { 0.0 };
    let ox_px = (rect.center().x * ppp - 12.0 * s * ppp).round();
    let oy_px = (rect.center().y * ppp - 12.0 * s * ppp).round();
    let pt = |x: f32, y: f32| {
        Pos2::new(
            (ox_px + (x * s * ppp).round() + half_px) / ppp,
            (oy_px + (y * s * ppp).round() + half_px) / ppp,
        )
    };
    let pt_px = |px: f32, py: f32, bx: f32, by: f32| {
        Pos2::new((bx + px + half_px) / ppp, (by + py + half_px) / ppp)
    };
    let c = rect.center();
    let pt_c = |x: f32, y: f32| Pos2::new(c.x + (x - 12.0) * s, c.y + (y - 12.0) * s);
    let st = Stroke::new(st_px / ppp, color);
    let fill_px = |x0: f32, y0: f32, x1: f32, y1: f32, bx: f32, by: f32| {
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new((bx + x0) / ppp, (by + y0) / ppp),
                Pos2::new((bx + x1) / ppp, (by + y1) / ppp),
            ),
            CornerRadius::ZERO,
            color,
        );
    };
    let line = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment([pt(a.0, a.1), pt(b.0, b.1)], st);
    };
    let poly = |pts: &[(f32, f32)]| {
        painter.add(egui::Shape::line(pts.iter().map(|&(x, y)| pt(x, y)).collect(), st));
    };

    match icon {
        UiIcon::Home => {
            let cx = (12.0 * s * ppp).round();
            let roof_x = (8.5 * s * ppp).round();
            let wall_x = (6.0 * s * ppp).round();
            let door_x = (2.0 * s * ppp).round().max(st_px + 1.0);
            let roof_top = (4.0 * s * ppp).round();
            let roof_y = (11.5 * s * ppp).round();
            let wall_top = (10.5 * s * ppp).round();
            let bot_y = (20.0 * s * ppp).round();
            let door_top = (14.2 * s * ppp).round();
            painter.add(egui::Shape::line(
                vec![
                    pt_px(cx - roof_x, roof_y, ox_px, oy_px),
                    pt_px(cx, roof_top, ox_px, oy_px),
                    pt_px(cx + roof_x, roof_y, ox_px, oy_px),
                ],
                st,
            ));
            painter.add(egui::Shape::line(
                vec![
                    pt_px(cx - wall_x, wall_top, ox_px, oy_px),
                    pt_px(cx - wall_x, bot_y, ox_px, oy_px),
                    pt_px(cx + wall_x, bot_y, ox_px, oy_px),
                    pt_px(cx + wall_x, wall_top, ox_px, oy_px),
                ],
                st,
            ));
            painter.add(egui::Shape::line(
                vec![
                    pt_px(cx - door_x, bot_y, ox_px, oy_px),
                    pt_px(cx - door_x, door_top, ox_px, oy_px),
                    pt_px(cx + door_x, door_top, ox_px, oy_px),
                    pt_px(cx + door_x, bot_y, ox_px, oy_px),
                ],
                st,
            ));
        }
        UiIcon::Send | UiIcon::Receive => {
            let t = st_px;
            let mut w = (size_px * 0.78).round().max(9.0);
            if w > size_px {
                w = size_px.floor();
            }
            // Match width parity with stroke width so the shaft sits on exact whole pixels.
            if (w as i32) % 2 != (t as i32) % 2 {
                w = if w + 1.0 <= size_px { w + 1.0 } else { (w - 1.0).max(7.0) };
            }
            let total_h = (size_px - 1.0).max(11.0).floor();
            let bx = (rect.center().x * ppp - w * 0.5).round();
            let by = (rect.center().y * ppp - total_h * 0.5).round();
            let sx = (w - t) * 0.5;
            let cx_pos = (bx + sx + t * 0.5) / ppp;
            let tray_h = (size_px * 0.22).round().max(t + 1.0).min((total_h * 0.30).floor());
            let tray_top = total_h - tray_h;
            fill_px(0.0, tray_top, t, total_h, bx, by);
            fill_px(w - t, tray_top, w, total_h, bx, by);
            fill_px(0.0, total_h - t, w, total_h, bx, by);
            let gap = (t * 1.5).round().max(2.0);
            let arrow_bottom = (tray_top - gap).max(5.0);
            let wing = ((w - t) * 0.5 - t)
                .floor()
                .max(3.0)
                .min(((arrow_bottom - t) * 0.5).floor().max(2.0));
            if matches!(icon, UiIcon::Send) {
                let tip_y = t * 0.5;
                fill_px(sx, t, sx + t, arrow_bottom, bx, by);
                painter.add(egui::Shape::line(
                    vec![
                        Pos2::new(cx_pos - wing / ppp, (by + tip_y + wing) / ppp),
                        Pos2::new(cx_pos, (by + tip_y) / ppp),
                        Pos2::new(cx_pos + wing / ppp, (by + tip_y + wing) / ppp),
                    ],
                    st,
                ));
            } else {
                let tip_y = arrow_bottom - t * 0.5;
                fill_px(sx, 0.0, sx + t, (arrow_bottom - t).max(1.0), bx, by);
                painter.add(egui::Shape::line(
                    vec![
                        Pos2::new(cx_pos - wing / ppp, (by + tip_y - wing) / ppp),
                        Pos2::new(cx_pos, (by + tip_y) / ppp),
                        Pos2::new(cx_pos + wing / ppp, (by + tip_y - wing) / ppp),
                    ],
                    st,
                ));
            }
        }
        UiIcon::File => {
            poly(&[(6.0, 3.5), (14.5, 3.5), (18.5, 7.5), (18.5, 20.5), (6.0, 20.5), (6.0, 3.5)]);
            poly(&[(14.0, 3.5), (14.0, 8.0), (18.5, 8.0)]);
        }
        UiIcon::Folder => {
            poly(&[(3.5, 6.5), (9.5, 6.5), (11.5, 8.5), (20.5, 8.5), (20.5, 19.0), (3.5, 19.0), (3.5, 6.5)]);
        }
        UiIcon::Text => {
            let t = st_px;
            let w = (size_px * 0.68).round().max(8.0);
            let short_w = (w * 0.58).round().max(4.0);
            let h = (size_px * 0.58).round().max(7.0);
            let bx = (rect.center().x * ppp - w * 0.5).round();
            let by = (rect.center().y * ppp - h * 0.5).round();
            let mid = ((h - t) * 0.5).round();
            fill_px(0.0, 0.0, w, t, bx, by);
            fill_px(0.0, mid, w, mid + t, bx, by);
            fill_px(0.0, h - t, short_w, h, bx, by);
        }
        UiIcon::Qr => {
            let gap = if size_px >= 22.0 { 3.0 } else { 2.0 };
            let dot_gap = if size_px >= 24.0 { 2.0 } else { 1.0 };
            let mut finder = ((size_px - gap) * 0.5).floor().max(5.0);
            // Keep `finder - dot_gap` even so the 2x2 data modules stay symmetric whole pixels.
            if ((finder - dot_gap) as i32) % 2 != 0 {
                finder -= 1.0;
            }
            let border = (finder / 4.0).floor().max(1.0);
            let total = finder * 2.0 + gap;
            let bx = (rect.center().x * ppp - total * 0.5).round();
            let by = (rect.center().y * ppp - total * 0.5).round();
            let draw_finder = |fx: f32, fy: f32| {
                fill_px(fx, fy, fx + finder, fy + border, bx, by);
                fill_px(fx, fy + finder - border, fx + finder, fy + finder, bx, by);
                fill_px(fx, fy + border, fx + border, fy + finder - border, bx, by);
                fill_px(fx + finder - border, fy + border, fx + finder, fy + finder - border, bx, by);
            };
            draw_finder(0.0, 0.0);
            draw_finder(finder + gap, 0.0);
            draw_finder(0.0, finder + gap);
            let dot = ((finder - dot_gap) * 0.5).max(1.0);
            let ox2 = finder + gap;
            let oy2 = finder + gap;
            for (dx, dy) in [(0.0, 0.0), (dot + dot_gap, 0.0), (0.0, dot + dot_gap), (dot + dot_gap, dot + dot_gap)] {
                fill_px(ox2 + dx, oy2 + dy, ox2 + dx + dot, oy2 + dy + dot, bx, by);
            }
        }
        UiIcon::Scan => {
            poly(&[(4.0, 8.5), (4.0, 4.0), (8.5, 4.0)]);
            poly(&[(15.5, 4.0), (20.0, 4.0), (20.0, 8.5)]);
            poly(&[(20.0, 15.5), (20.0, 20.0), (15.5, 20.0)]);
            poly(&[(8.5, 20.0), (4.0, 20.0), (4.0, 15.5)]);
            line((5.5, 12.0), (18.5, 12.0));
        }
        UiIcon::Devices => {
            painter.rect_stroke(Rect::from_min_max(pt(3.0, 5.5), pt(15.5, 15.0)), CornerRadius::same(1), st, StrokeKind::Middle);
            line((7.0, 18.5), (12.0, 18.5));
            painter.rect_stroke(Rect::from_min_max(pt(15.5, 9.5), pt(21.0, 19.5)), CornerRadius::same(1), st, StrokeKind::Middle);
        }
        UiIcon::Broadcast => {
            painter.circle_filled(c, (1.8 * s).max(1.3), color);
            for (radius, half_arc) in [(5.0 * s, 0.8_f32), (8.6 * s, 0.85_f32)] {
                for base in [0.0_f32, std::f32::consts::PI] {
                    let pts: Vec<_> = (0..=10)
                        .map(|i| {
                            let a = base - half_arc + (i as f32 / 10.0) * (half_arc * 2.0);
                            c + Vec2::new(a.cos(), a.sin()) * radius
                        })
                        .collect();
                    painter.add(egui::Shape::line(pts, st));
                }
            }
        }
        UiIcon::Radar => {
            let outer = 8.8 * s;
            let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 88);
            let mut wedge = Vec::with_capacity(14);
            wedge.push(c);
            for i in 0..=12 {
                let a = (-75.0_f32 + i as f32 * 5.0).to_radians();
                wedge.push(c + Vec2::new(a.cos(), a.sin()) * outer);
            }
            painter.add(egui::Shape::convex_polygon(wedge, fill, Stroke::NONE));
            painter.circle_stroke(c, outer, st);
            painter.circle_stroke(c, 4.8 * s, Stroke::new((1.15 * s).max(0.85), Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 150)));
            let sweep = (-75.0_f32).to_radians();
            painter.line_segment([c, c + Vec2::new(sweep.cos(), sweep.sin()) * outer], st);
            let trail = (-15.0_f32).to_radians();
            painter.line_segment([c, c + Vec2::new(trail.cos(), trail.sin()) * outer], st);
            painter.circle_filled(c, (1.8 * s).max(1.3), color);
        }
        UiIcon::History => {
            let pts: Vec<_> = (0..=18)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU * (0.78 / 18.0);
                    c + Vec2::new(a.cos(), a.sin()) * (7.2 * s)
                })
                .collect();
            painter.add(egui::Shape::line(pts, st));
            painter.add(egui::Shape::line(vec![pt_c(6.0, 6.0), pt_c(5.2, 10.2), pt_c(9.5, 9.6)], st));
            painter.add(egui::Shape::line(vec![pt_c(12.0, 7.8), pt_c(12.0, 12.2), pt_c(15.2, 14.0)], st));
        }
        UiIcon::Settings => {
            // Continuous 8-tooth gear cog outline so it reads as Settings instead of a sun.
            let outer = 8.9 * s;
            let inner = 6.7 * s;
            let teeth = 8usize;
            let mut pts = Vec::with_capacity(teeth * 4 + 1);
            for i in 0..teeth {
                let base = i as f32 * (std::f32::consts::TAU / teeth as f32) - std::f32::consts::FRAC_PI_2;
                let step = std::f32::consts::TAU / teeth as f32;
                for (frac, r) in [(0.16, inner), (0.30, outer), (0.70, outer), (0.84, inner)] {
                    let a = base + step * frac;
                    pts.push(c + Vec2::new(a.cos(), a.sin()) * r);
                }
            }
            pts.push(pts[0]);
            painter.add(egui::Shape::line(pts, st));
            painter.circle_stroke(c, 3.0 * s, st);
        }
        UiIcon::Help => {
            painter.circle_stroke(c, 8.5 * s, st);
            painter.add(egui::Shape::line(
                [(9.5, 9.2), (10.5, 7.4), (13.3, 7.4), (14.5, 9.0), (14.0, 10.8), (12.0, 12.0), (12.0, 13.6)]
                    .into_iter()
                    .map(|(x, y)| pt_c(x, y))
                    .collect(),
                st,
            ));
            painter.circle_filled(pt_c(12.0, 16.7), (1.1 * s).max(0.9), color);
        }
        UiIcon::Copy => {
            painter.rect_stroke(Rect::from_min_max(pt(9.0, 9.0), pt(19.0, 19.5)), CornerRadius::same(1), st, StrokeKind::Middle);
            poly(&[(15.0, 9.0), (15.0, 4.8), (5.0, 4.8), (5.0, 15.0), (9.0, 15.0)]);
        }
        UiIcon::Check => {
            poly(&[(5.0, 12.5), (9.8, 17.3), (19.0, 7.2)]);
        }
        UiIcon::Trash => {
            let t = (size_px / 11.0).floor().max(1.0);
            let mut lid_w = size_px.floor();
            // Keep odd width so handle and both inner bars align symmetrically on whole pixels.
            if (lid_w as i32) % 2 == 0 {
                lid_w -= 1.0;
            }
            let total_h = (size_px - 1.0).max(11.0).floor();
            let bx = (rect.center().x * ppp - lid_w * 0.5).round();
            let by = (rect.center().y * ppp - total_h * 0.5).round();
            let can_inset = (t * 2.0).min(((lid_w - 7.0 * t) * 0.5).floor()).max(t);
            let can_l = can_inset;
            let can_r = lid_w - can_inset;
            let lid_y = (t * 2.0).round();
            let raw_hw = ((can_r - can_l) * 0.55).round().max(3.0 * t);
            let h_w = if (raw_hw as i32) % 2 != (lid_w as i32) % 2 { raw_hw + 1.0 } else { raw_hw };
            let h_l = ((lid_w - h_w) * 0.5).round();
            fill_px(h_l, 0.0, h_l + h_w, t, bx, by);
            fill_px(h_l, t, h_l + t, lid_y, bx, by);
            fill_px(h_l + h_w - t, t, h_l + h_w, lid_y, bx, by);
            fill_px(0.0, lid_y, lid_w, lid_y + t, bx, by);
            fill_px(can_l, lid_y + t, can_l + t, total_h, bx, by);
            fill_px(can_r - t, lid_y + t, can_r, total_h, bx, by);
            fill_px(can_l, total_h - t, can_r, total_h, bx, by);
            let inner_w = can_r - can_l - 2.0 * t;
            let bar_y0 = lid_y + 2.0 * t + if total_h >= 16.0 { t } else { 1.0 };
            let bar_y1 = total_h - 2.0 * t;
            if inner_w >= 5.0 * t && bar_y1 > bar_y0 {
                let offset = ((inner_w - 2.0 * t) / 3.0).floor().max(t);
                let b1 = can_l + t + offset;
                let b2 = can_r - t - offset - t;
                fill_px(b1, bar_y0, b1 + t, bar_y1, bx, by);
                fill_px(b2, bar_y0, b2 + t, bar_y1, bx, by);
            }
        }
        UiIcon::Close => {
            let arm = (5.5 * s).max(3.0 / ppp);
            painter.line_segment([Pos2::new(c.x - arm, c.y - arm), Pos2::new(c.x + arm, c.y + arm)], st);
            painter.line_segment([Pos2::new(c.x + arm, c.y - arm), Pos2::new(c.x - arm, c.y + arm)], st);
        }
        UiIcon::Info => {
            painter.circle_stroke(c, 8.5 * s, st);
            painter.circle_filled(pt_c(12.0, 8.0), (1.1 * s).max(0.9), color);
            painter.line_segment([pt_c(12.0, 11.2), pt_c(12.0, 16.8)], st);
        }
        UiIcon::Warning => {
            poly(&[(12.0, 4.2), (20.2, 18.8), (3.8, 18.8), (12.0, 4.2)]);
            line((12.0, 9.6), (12.0, 14.0));
            painter.circle_filled(pt(12.0, 16.6), (1.0 * s).max(0.85), color);
        }
        UiIcon::Globe => {
            painter.circle_stroke(c, 8.2 * s, st);
            painter.line_segment([pt_c(3.8, 12.0), pt_c(20.2, 12.0)], st);
            painter.line_segment([pt_c(12.0, 3.8), pt_c(12.0, 20.2)], st);
            let mut pts = Vec::with_capacity(25);
            for i in 0..=24 {
                let a = i as f32 * (std::f32::consts::TAU / 24.0);
                pts.push(pt_c(12.0 + a.cos() * 3.8, 12.0 + a.sin() * 8.2));
            }
            painter.add(egui::Shape::line(pts, st));
        }
        UiIcon::Bolt => {
            poly(&[
                (13.2, 3.0),
                (5.8, 13.0),
                (11.6, 13.0),
                (10.8, 21.0),
                (18.2, 11.0),
                (12.4, 11.0),
                (13.2, 3.0),
            ]);
        }
        UiIcon::Pin => {
            line((8.5, 4.0), (15.5, 4.0));
            poly(&[
                (9.5, 4.0),
                (9.0, 10.0),
                (6.5, 12.5),
                (6.5, 14.0),
                (17.5, 14.0),
                (17.5, 12.5),
                (15.0, 10.0),
                (14.5, 4.0),
            ]);
            line((12.0, 14.0), (12.0, 20.5));
        }
        UiIcon::More => {
            for x in [6.5, 12.0, 17.5] {
                painter.circle_filled(pt_c(x, 12.0), (1.6 * s).max(1.2), color);
            }
        }
        UiIcon::Layers => {
            poly(&[(12.0, 4.0), (20.5, 8.5), (12.0, 13.0), (3.5, 8.5), (12.0, 4.0)]);
            poly(&[(3.5, 13.0), (12.0, 17.5), (20.5, 13.0)]);
            poly(&[(3.5, 17.0), (12.0, 21.0), (20.5, 17.0)]);
        }
        UiIcon::External => {
            poly(&[(14.0, 4.5), (19.5, 4.5), (19.5, 10.0)]);
            line((10.5, 13.5), (19.5, 4.5));
            poly(&[(17.5, 13.0), (17.5, 19.5), (4.5, 19.5), (4.5, 6.5), (11.0, 6.5)]);
        }
    }
}

pub fn accent_icon_button(
    ui: &mut egui::Ui,
    icon: UiIcon,
    color: Color32,
    size: Vec2,
    tooltip: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), tooltip));
    if ui.is_rect_visible(rect) {
        let fill = if !ui.is_enabled() {
            darken(color, 35)
        } else if response.is_pointer_button_down_on() {
            darken(color, 18)
        } else if response.hovered() {
            lighten(color, 18)
        } else {
            color
        };
        ui.painter().rect_filled(rect, BUTTON_ROUNDING, fill);
        let fg = contrast_text_color(fill);
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(size.x.min(size.y) * 0.68));
        paint_icon(ui.painter(), icon_rect, icon, fg);
    }
    response
}

pub fn checkbox(
    ui: &mut egui::Ui,
    checked: &mut bool,
    label: &str,
    accent: Color32,
) -> egui::Response {
    let p = Palette::for_ui(ui);
    let enabled = ui.is_enabled();
    let box_size = 15.0;
    let gap = 8.0;
    let font = FontId::new(12.5, FontFamily::Proportional);
    let text_color = if enabled { p.text_primary } else { p.text_muted };
    let wrap_width = (ui.available_width() - box_size - gap).max(80.0);
    let galley = ui.painter().layout(label.to_owned(), font, text_color, wrap_width);
    let desired = Vec2::new(box_size + gap + galley.size().x, galley.size().y.max(box_size) + 2.0);
    let (rect, mut response) = ui.allocate_exact_size(desired, Sense::click());
    if enabled {
        response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.clicked() {
            *checked = !*checked;
            response.mark_changed();
        }
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, *checked, label)
    });
    if ui.is_rect_visible(rect) {
        let box_rect = Rect::from_min_size(
            Pos2::new(rect.left(), rect.center().y - box_size * 0.5),
            Vec2::splat(box_size),
        );
        let radius = CornerRadius::same(4);
        if *checked {
            let fill = if enabled { accent } else { darken(accent, 30) };
            ui.painter().rect_filled(box_rect, radius, fill);
            let inner = Rect::from_center_size(box_rect.center(), Vec2::splat(11.0));
            paint_icon(ui.painter(), inner, UiIcon::Check, contrast_text_color(fill));
        } else {
            let fill = if enabled && response.hovered() { p.bg_card_hover } else { p.bg_input };
            let border = if enabled && response.hovered() {
                accent
            } else {
                p.text_muted
            };
            ui.painter().rect_filled(box_rect, radius, fill);
            ui.painter().rect_stroke(
                box_rect,
                radius,
                Stroke::new(1.3_f32, border),
                StrokeKind::Inside,
            );
        }
        let text_pos = Pos2::new(
            box_rect.right() + gap,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, text_color);
    }
    response
}

pub fn toggle_switch(ui: &mut egui::Ui, on: bool, label: &str) -> egui::Response {
    let p = Palette::for_ui(ui);
    let label_color = if on { p.success_text } else { p.text_secondary };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;
        let lbl = ui.label(RichText::new(label).size(11.5).color(label_color));
        let desired = Vec2::new(34.0, 18.0);
        let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), on, label));
        if ui.is_rect_visible(rect) {
            let track = if on {
                Color32::from_rgb(46, 125, 74)
            } else {
                p.bg_card_hover
            };
            let stroke = if on {
                Color32::from_rgb(87, 196, 126)
            } else {
                p.border_subtle
            };
            let radius = CornerRadius::same(9);
            ui.painter().rect_filled(rect, radius, track);
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0_f32, stroke), StrokeKind::Inside);
            let knob_x = if on { rect.right() - 9.0 } else { rect.left() + 9.0 };
            let knob_color = if on { Color32::from_rgb(116, 232, 155) } else { p.text_secondary };
            let center = Pos2::new(knob_x, rect.center().y);
            let r = 6.2_f32;
            let segs = 36;
            let pts: Vec<Pos2> = (0..segs)
                .map(|i| {
                    let a = (i as f32) * std::f32::consts::TAU / (segs as f32);
                    Pos2::new(center.x + a.cos() * r, center.y + a.sin() * r)
                })
                .collect();
            ui.painter().add(egui::Shape::convex_polygon(pts, knob_color, Stroke::NONE));
        }
        resp.union(lbl)
    })
    .inner
}

pub fn tone_button_enabled(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    icon: Option<UiIcon>,
    tone: SemanticTone,
    size: ButtonSize,
) -> egui::Response {
    if !enabled {
        // Avoid nested add_enabled_ui inside horizontal_wrapped so wrapping measures directly.
        let p = Palette::for_ui(ui);
        let tc = p.tone(tone);
        let (height, font_size, pad_x, icon_size, radius) = match size {
            ButtonSize::Hero => (42.0, 13.5, 20.0, 16.0, BUTTON_ROUNDING),
            ButtonSize::Standard => (33.0, 12.5, 14.0, 15.0, BUTTON_ROUNDING),
            ButtonSize::Small => (27.0, 11.5, 11.0, 13.0, PILL_ROUNDING),
            ButtonSize::Icon | ButtonSize::Link => (27.0, 11.5, 11.0, 13.0, PILL_ROUNDING),
        };
        let galley = ui.painter().layout_no_wrap(
            label.to_owned(),
            FontId::new(font_size, FontFamily::Proportional),
            p.text_muted,
        );
        let gap = if icon.is_some() { 6.0 } else { 0.0 };
        let icon_w = if icon.is_some() { icon_size } else { 0.0 };
        let width = pad_x * 2.0 + icon_w + gap + galley.size().x;
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, false, label));
        if ui.is_rect_visible(rect) {
            if tc.fill != Color32::TRANSPARENT {
                ui.painter().rect_filled(rect, radius, p.bg_button_muted);
            }
            if tc.has_border {
                ui.painter().rect_stroke(rect, radius, Stroke::new(1.0_f32, tc.border), StrokeKind::Inside);
            }
            let content_w = icon_w + gap + galley.size().x;
            let mut x = rect.center().x - content_w * 0.5;
            if let Some(ic) = icon {
                let ir = Rect::from_center_size(Pos2::new(x + icon_size * 0.5, rect.center().y), Vec2::splat(icon_size));
                paint_icon(ui.painter(), ir, ic, p.text_muted);
                x += icon_size + gap;
            }
            ui.painter().galley(Pos2::new(x, rect.center().y - galley.size().y * 0.5), galley, p.text_muted);
        }
        return response;
    }
    tone_button(ui, label, icon, tone, size)
}

pub fn tone_button(
    ui: &mut egui::Ui,
    label: &str,
    icon: Option<UiIcon>,
    tone: SemanticTone,
    size: ButtonSize,
) -> egui::Response {
    if size == ButtonSize::Link {
        return link_button(ui, label, tone);
    }
    if size == ButtonSize::Icon {
        return icon_button(
            ui,
            icon.unwrap_or(UiIcon::More),
            tone,
            label,
            30.0,
        );
    }
    let p = Palette::for_ui(ui);
    let tc = p.tone(tone);
    let (height, font_size, pad_x, icon_size, radius) = match size {
        ButtonSize::Hero => (42.0, 13.5, 20.0, 16.0, BUTTON_ROUNDING),
        ButtonSize::Standard => (33.0, 12.5, 14.0, 15.0, BUTTON_ROUNDING),
        ButtonSize::Small => (27.0, 11.5, 11.0, 13.0, PILL_ROUNDING),
        ButtonSize::Icon | ButtonSize::Link => unreachable!(),
    };
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::new(font_size, FontFamily::Proportional),
        tc.text,
    );
    let gap = if icon.is_some() { 6.0 } else { 0.0 };
    let icon_w = if icon.is_some() { icon_size } else { 0.0 };
    let natural_w = pad_x * 2.0 + icon_w + gap + galley.size().x;
    let width = if size == ButtonSize::Hero {
        ui.available_width().min(320.0).max(natural_w)
    } else {
        natural_w
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));

    if ui.is_rect_visible(rect) {
        let enabled = ui.is_enabled();
        let pressed = response.is_pointer_button_down_on();
        let hovered = response.hovered();
        let fill = if tc.fill == Color32::TRANSPARENT {
            if pressed && enabled {
                p.bg_card_hover
            } else if hovered && enabled {
                p.bg_card_hover
            } else {
                Color32::TRANSPARENT
            }
        } else if !enabled {
            darken(tc.fill, 14)
        } else if pressed {
            darken(tc.fill, 14)
        } else if hovered {
            lighten(tc.fill, 14)
        } else {
            tc.fill
        };
        let draw_rect = if pressed && enabled {
            rect.translate(egui::vec2(0.0, 1.0))
        } else {
            rect
        };
        ui.painter().rect_filled(draw_rect, radius, fill);
        if tc.has_border {
            let stroke_col = if hovered && enabled {
                lighten(tc.border, 24)
            } else {
                tc.border
            };
            ui.painter().rect_stroke(
                draw_rect,
                radius,
                Stroke::new(1.0_f32, stroke_col),
                StrokeKind::Inside,
            );
        }
        let content_w = icon_w + gap + galley.size().x;
        let start_x = draw_rect.center().x - content_w * 0.5;
        let ink = if enabled { tc.text } else { p.text_muted };
        if let Some(ic) = icon {
            let icon_rect = Rect::from_center_size(
                Pos2::new(start_x + icon_size * 0.5, draw_rect.center().y),
                Vec2::splat(icon_size),
            );
            paint_icon(ui.painter(), icon_rect, ic, ink);
        }
        let text_galley = if enabled {
            galley
        } else {
            ui.painter().layout_no_wrap(
                label.to_owned(),
                FontId::new(font_size, FontFamily::Proportional),
                ink,
            )
        };
        ui.painter().galley(
            Pos2::new(start_x + icon_w + gap, draw_rect.center().y - text_galley.size().y * 0.5),
            text_galley,
            ink,
        );
    }
    response
}

/// Pill button matching `ButtonSize::Small` with a painted trailing dropdown chevron.
pub fn dropdown_pill(
    ui: &mut egui::Ui,
    label: &str,
    icon: UiIcon,
    tone: SemanticTone,
) -> egui::Response {
    let p = Palette::for_ui(ui);
    let tc = p.tone(tone);
    let height = 27.0;
    let font_size = 11.5;
    let pad_x = 11.0;
    let icon_size = 13.0;
    let gap = 6.0;
    let caret_w = 8.0;
    let caret_gap = 6.0;
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::new(font_size, FontFamily::Proportional),
        tc.text,
    );
    let width = pad_x * 2.0 + icon_size + gap + galley.size().x + caret_gap + caret_w;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));

    if ui.is_rect_visible(rect) {
        let enabled = ui.is_enabled();
        let pressed = response.is_pointer_button_down_on();
        let hovered = response.hovered();
        let fill = if !enabled {
            darken(tc.fill, 14)
        } else if pressed {
            darken(tc.fill, 14)
        } else if hovered {
            lighten(tc.fill, 14)
        } else {
            tc.fill
        };
        let draw_rect = if pressed && enabled {
            rect.translate(egui::vec2(0.0, 1.0))
        } else {
            rect
        };
        ui.painter().rect_filled(draw_rect, PILL_ROUNDING, fill);
        if tc.has_border {
            let stroke_col = if hovered && enabled {
                lighten(tc.border, 24)
            } else {
                tc.border
            };
            ui.painter().rect_stroke(
                draw_rect,
                PILL_ROUNDING,
                Stroke::new(1.0_f32, stroke_col),
                StrokeKind::Inside,
            );
        }
        let ink = if enabled { tc.text } else { p.text_muted };
        let mut x = draw_rect.left() + pad_x;
        let icon_rect = Rect::from_center_size(
            Pos2::new(x + icon_size * 0.5, draw_rect.center().y),
            Vec2::splat(icon_size),
        );
        paint_icon(ui.painter(), icon_rect, icon, ink);
        x += icon_size + gap;
        let text_w = galley.size().x;
        let text_pos = Pos2::new(x, draw_rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(text_pos, galley, ink);
        let cx = x + text_w + caret_gap + caret_w * 0.5;
        let cy = draw_rect.center().y;
        let caret = Stroke::new(1.4_f32, ink);
        ui.painter().line_segment([Pos2::new(cx - 3.2, cy - 1.4), Pos2::new(cx, cy + 2.0)], caret);
        ui.painter().line_segment([Pos2::new(cx, cy + 2.0), Pos2::new(cx + 3.2, cy - 1.4)], caret);
    }
    response
}

pub fn icon_button(
    ui: &mut egui::Ui,
    icon: UiIcon,
    tone: SemanticTone,
    tooltip: &str,
    size_px: f32,
) -> egui::Response {
    let p = Palette::for_ui(ui);
    let tc = p.tone(tone);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size_px), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), tooltip));
    if ui.is_rect_visible(rect) {
        let enabled = ui.is_enabled();
        let pressed = response.is_pointer_button_down_on();
        let hovered = response.hovered();
        let fill = if tc.fill == Color32::TRANSPARENT {
            if hovered && enabled { p.bg_card_hover } else { Color32::TRANSPARENT }
        } else if hovered && enabled {
            lighten(tc.fill, 14)
        } else if pressed && enabled {
            darken(tc.fill, 12)
        } else {
            tc.fill
        };
        if fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, BUTTON_ROUNDING, fill);
        }
        if tc.has_border && (tc.fill != Color32::TRANSPARENT || hovered) {
            ui.painter().rect_stroke(
                rect,
                BUTTON_ROUNDING,
                Stroke::new(1.0_f32, if hovered && enabled { lighten(tc.border, 24) } else { tc.border }),
                StrokeKind::Inside,
            );
        }
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat((size_px * 0.58).round()));
        paint_icon(ui.painter(), icon_rect, icon, if enabled { tc.text } else { p.text_muted });
    }
    response.on_hover_text(tooltip)
}

pub fn link_button(ui: &mut egui::Ui, label: &str, tone: SemanticTone) -> egui::Response {
    let p = Palette::for_ui(ui);
    let tc = p.tone(tone);
    let base_color = if tone == SemanticTone::Primary {
        p.engine_text_color(ACCENT_BLUE)
    } else {
        tc.text
    };
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::new(12.0, FontFamily::Proportional),
        base_color,
    );
    let size = Vec2::new(galley.size().x + 4.0, (galley.size().y + 6.0).max(22.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));
    if ui.is_rect_visible(rect) {
        let enabled = ui.is_enabled();
        let color = if !enabled {
            p.text_muted
        } else if response.hovered() {
            lighten(base_color, 20)
        } else {
            base_color
        };
        let text_galley = ui.painter().layout_no_wrap(
            label.to_owned(),
            FontId::new(12.0, FontFamily::Proportional),
            color,
        );
        let pos = Pos2::new(rect.left() + 2.0, rect.center().y - text_galley.size().y * 0.5);
        let text_w = text_galley.size().x;
        let text_h = text_galley.size().y;
        ui.painter().galley(pos, text_galley, color);
        if response.hovered() && enabled {
            let y = pos.y + text_h - 1.0;
            ui.painter().line_segment(
                [Pos2::new(pos.x, y), Pos2::new(pos.x + text_w, y)],
                Stroke::new(1.0_f32, color),
            );
        }
    }
    response
}

pub fn accent_button_sized(
    ui: &mut egui::Ui,
    text: &str,
    color: Color32,
    size: Vec2,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, text));

    if ui.is_rect_visible(rect) {
        let pressed = enabled && response.is_pointer_button_down_on();
        let hovered = enabled && response.hovered();
        let is_light_fill =
            (color.r() as u32 * 299 + color.g() as u32 * 587 + color.b() as u32 * 114) > 170_000;
        let bg = if !enabled {
            Palette::for_ui(ui).bg_button_muted
        } else if pressed {
            darken(color, 20)
        } else if hovered {
            if is_light_fill { darken(color, 14) } else { lighten(color, 22) }
        } else {
            color
        };
        let draw_rect = if pressed {
            rect.translate(egui::vec2(0.0, 1.0))
        } else {
            rect
        };
        // Avoid layering an inside stroke over a solid filled curve: egui's
        // double anti-aliasing makes small rounded buttons look jagged.
        let radius = if rect.height() <= 26.0 {
            CornerRadius::same(7)
        } else {
            BUTTON_ROUNDING
        };
        ui.painter().rect_filled(draw_rect, radius, bg);
        let text_color = if enabled {
            contrast_text_color(bg)
        } else {
            let p = Palette::for_ui(ui);
            if p.dark { p.text_secondary } else { p.text_primary }
        };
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

pub fn horizontal_center_row<R>(
    ui: &mut egui::Ui,
    row_height: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let width = ui.available_width().max(1.0);
    ui.allocate_ui_with_layout(
        Vec2::new(width, row_height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_height(row_height);
            add_contents(ui)
        },
    )
    .inner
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
            ui.set_min_width(ui.available_width());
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

pub fn section_header_icon(ui: &mut egui::Ui, icon: UiIcon, text: &str) {
    let p = Palette::for_ui(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
        paint_icon(ui.painter(), r, icon, p.text_secondary);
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

/// Small painted busy arc driven by `time` (no font glyph, no per-frame repaint request).
pub fn busy_arc(ui: &mut egui::Ui, time: f64, color: Color32) {
    let size = 13.0_f32;
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let center = rect.center();
    let radius = size * 0.42;
    let start = (time * 4.5) as f32;
    let sweep = std::f32::consts::PI * 1.35;
    let steps = 12;
    let pts: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let a = start + sweep * (i as f32 / steps as f32);
            Pos2::new(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect();
    ui.painter().add(egui::Shape::line(pts, Stroke::new(1.8_f32, color)));
}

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
    let is_browser_url = code.starts_with("https://") || code.starts_with("http://");
    let mut copied = false;
    let id = ui.id().with(code);
    let mut btn_text = if is_browser_url { "Copy link" } else { "Copy" };
    if show_copy {
        if let Some(time) = ui.data(|d| d.get_temp::<f64>(id)) {
            let elapsed = ui.input(|i| i.time) - time;
            if elapsed < 2.0 {
                btn_text = "Copied";
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((2.0 - elapsed).max(0.05)));
            }
        }
    }
    let text_accent = p.engine_text_color(color);
    let copy_bg = if show_copy { lighten(color, 10) } else { p.bg_button_muted };
    let copy_fg = contrast_text_color(copy_bg);

    egui::Frame::NONE
        .fill(p.bg_input)
        .corner_radius(CARD_ROUNDING)
        .stroke(Stroke::new(1.5_f32, color))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            horizontal_center_row(ui, 26.0, |ui| {
                ui.label(RichText::new(label).size(11.5).strong().color(text_accent));
                if show_copy {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let btn_w = if is_browser_url { 88.0 } else { 78.0 };
                        let (rect, response) = ui.allocate_exact_size(Vec2::new(btn_w, 26.0), Sense::click());
                        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if ui.is_rect_visible(rect) {
                            let bg = if response.is_pointer_button_down_on() {
                                darken(copy_bg, 14)
                            } else if response.hovered() {
                                lighten(copy_bg, 14)
                            } else {
                                copy_bg
                            };
                            ui.painter().rect_filled(rect, CornerRadius::same(7), bg);
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                btn_text,
                                FontId::new(12.0, FontFamily::Proportional),
                                copy_fg,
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
            ui.add_space(6.0);

            let width = ui.available_width().max(120.0);
            let is_long_ticket = code.chars().count() > 64;
            if is_browser_url {
                let resp = ui.add(
                    egui::Label::new(RichText::new(code).monospace().size(12.5).color(p.text_primary))
                        .wrap()
                        .sense(Sense::click()),
                ).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Click to copy link");
                if resp.clicked() {
                    let current_time = ui.input(|i| i.time);
                    ui.ctx().copy_text(code.to_string());
                    ui.data_mut(|d| d.insert_temp(id, current_time));
                    copied = true;
                }
            } else if is_long_ticket {
                let budget = ((width / 7.8) as usize).clamp(24, 96);
                let display_code = truncate_middle(code, budget);
                let resp = ui.add(
                    egui::Label::new(RichText::new(&display_code).monospace().size(13.0).color(p.text_primary))
                        .wrap()
                        .sense(Sense::click()),
                ).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(code);
                if resp.clicked() {
                    let current_time = ui.input(|i| i.time);
                    ui.ctx().copy_text(code.to_string());
                    ui.data_mut(|d| d.insert_temp(id, current_time));
                    copied = true;
                }
            } else {
                let len = code.chars().count();
                let font_size = if len <= 22 && width >= 300.0 {
                    22.0
                } else if len <= 30 && width >= 240.0 {
                    18.0
                } else {
                    15.0
                };
                let font_id = egui::FontId::monospace(font_size);
                let base_opt = if marked {
                    code.len().checked_sub(4).and_then(|start| {
                        let suffix = code.get(start..)?;
                        suffix.eq_ignore_ascii_case("-esm").then_some((&code[..start], suffix))
                    })
                } else {
                    None
                };
                let resp = if let Some((base, suffix)) = base_opt {
                    let mut text = egui::text::LayoutJob::default();
                    text.append(
                        base,
                        0.0,
                        egui::TextFormat {
                            font_id: font_id.clone(),
                            color: p.text_primary,
                            ..Default::default()
                        },
                    );
                    text.append(
                        suffix,
                        0.0,
                        egui::TextFormat {
                            font_id,
                            color: text_accent,
                            background: Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), if p.dark { 42 } else { 32 }),
                            ..Default::default()
                        },
                    );
                    ui.add(egui::Label::new(text).wrap().sense(Sense::click()))
                } else {
                    ui.add(
                        egui::Label::new(RichText::new(code).monospace().strong().size(font_size).color(p.text_primary))
                            .wrap()
                            .sense(Sense::click()),
                    )
                };
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Click to copy");
                if resp.clicked() {
                    let current_time = ui.input(|i| i.time);
                    ui.ctx().copy_text(code.to_string());
                    ui.data_mut(|d| d.insert_temp(id, current_time));
                    copied = true;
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
        for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Original] {
            let ctx = egui::Context::default();
            apply_theme_mode(&ctx, mode);
            let p = Palette::for_ctx(&ctx);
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
                rect_fills.contains(&p.bg_input),
                "{mode:?} expected hero card bg_input fill, got {rect_fills:?}"
            );
            assert!(
                rect_fills.contains(&lighten(EAZYSENDME_COLOR, 10)),
                "{mode:?} expected engine-accent Copy button fill, got {rect_fills:?}"
            );
            for fill in &rect_fills {
                let lin = egui::Rgba::from(*fill);
                assert!(
                    lin.r() <= lin.a() + 1e-2 && lin.g() <= lin.a() + 1e-2 && lin.b() <= lin.a() + 1e-2,
                    "{mode:?} rectangle fill must be premultiplied, got {lin:?}"
                );
            }
            assert!(
                label_colors.iter().any(|(s, c)| s == "EasySendMe code:" && *c == p.engine_text_color(EAZYSENDME_COLOR)),
                "{mode:?} label color mismatch: {label_colors:?}"
            );
            assert!(
                label_colors.iter().any(|(s, c)| s == "ruin-kung-islam" && *c == p.text_primary),
                "{mode:?} code text color mismatch: {label_colors:?}"
            );
            assert!(
                label_colors.iter().any(|(s, c)| s == "-esm" && *c == p.engine_text_color(EAZYSENDME_COLOR)),
                "{mode:?} -esm badge text color mismatch: {label_colors:?}"
            );
        }
    }

    #[test]
    fn phase1_icons_and_tone_buttons_render_in_all_themes() {
        for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Original] {
            let ctx = egui::Context::default();
            apply_theme_mode(&ctx, mode);
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let _ = tone_button(ui, "Send", Some(UiIcon::Send), SemanticTone::Primary, ButtonSize::Hero);
                        let _ = tone_button(ui, "Add files", Some(UiIcon::File), SemanticTone::Secondary, ButtonSize::Standard);
                        let _ = tone_button(ui, "Scan QR", Some(UiIcon::Scan), SemanticTone::Info, ButtonSize::Small);
                        let _ = icon_button(ui, UiIcon::Settings, SemanticTone::Ghost, "Settings", 30.0);
                        let _ = link_button(ui, "Clear all", SemanticTone::Destructive);
                        for icon in UiIcon::ALL {
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                            paint_icon(ui.painter(), r, icon, Color32::WHITE);
                        }
                    });
                },
            );
            assert!(!out.shapes.is_empty(), "{mode:?} produced no shapes");
        }
    }
}
