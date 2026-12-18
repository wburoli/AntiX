//! Custom egui monochrome widgets: dual-thumb RangeSlider, '?' HelpBadge popover, and card frames.

use egui::{Color32, CornerRadius, Margin, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2};

use crate::constants::theme;

pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::BG_CARD)
        .stroke(Stroke::new(1.0_f32, theme::BORDER))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 6))
}

/// Single-track dual-thumb range slider (`min_val..=max_val`).
/// Returns `true` if `low` or `high` changed.
pub fn range_slider(
    ui: &mut Ui,
    id_salt: &str,
    min_val: i32,
    max_val: i32,
    low: &mut i32,
    high: &mut i32,
    height: f32,
) -> bool {
    let desired_w = ui.available_width().max(120.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(desired_w, height), Sense::click_and_drag());

    let pad = 10.0;
    let track_x0 = rect.left() + pad;
    let track_x1 = (rect.right() - pad).max(track_x0 + 1.0);
    let span = track_x1 - track_x0;
    let cy = rect.center().y;

    let range_f = (max_val - min_val).max(1) as f32;
    let val_to_x = |v: i32| -> f32 {
        track_x0 + ((v.clamp(min_val, max_val) - min_val) as f32 / range_f) * span
    };
    let x_to_val = |x: f32| -> i32 {
        let ratio = ((x - track_x0) / span).clamp(0.0, 1.0);
        (min_val as f32 + ratio * range_f).round() as i32
    };

    let active_id = ui.make_persistent_id(id_salt);
    let mut changed = false;

    if response.drag_started() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let xl = val_to_x(*low);
            let xh = val_to_x(*high);
            let thumb = if (pos.x - xl).abs() <= (pos.x - xh).abs() {
                0u8
            } else {
                1u8
            };
            ui.data_mut(|d| d.insert_temp(active_id, thumb));
            let val = x_to_val(pos.x);
            if thumb == 0 {
                let new_low = val.min(*high).clamp(min_val, max_val);
                if new_low != *low {
                    *low = new_low;
                    changed = true;
                }
            } else {
                let new_high = val.max(*low).clamp(min_val, max_val);
                if new_high != *high {
                    *high = new_high;
                    changed = true;
                }
            }
        }
    } else if response.dragged() {
        if let Some(pos) = response.interact_pointer_pos() {
            let thumb = ui.data(|d| d.get_temp::<u8>(active_id)).unwrap_or(1);
            let val = x_to_val(pos.x);
            if thumb == 0 {
                let new_low = val.min(*high).clamp(min_val, max_val);
                if new_low != *low {
                    *low = new_low;
                    changed = true;
                }
            } else {
                let new_high = val.max(*low).clamp(min_val, max_val);
                if new_high != *high {
                    *high = new_high;
                    changed = true;
                }
            }
        }
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let xl = val_to_x(*low);
        let xh = val_to_x(*high);

        painter.line_segment(
            [Pos2::new(track_x0, cy), Pos2::new(track_x1, cy)],
            Stroke::new(4.0_f32, Color32::from_rgb(0x22, 0x22, 0x29)),
        );
        painter.line_segment(
            [Pos2::new(xl, cy), Pos2::new(xh, cy)],
            Stroke::new(4.0_f32, Color32::from_rgb(0x52, 0x52, 0x5E)),
        );

        let r = 6.0;
        painter.circle(
            Pos2::new(xl, cy),
            r,
            Color32::from_rgb(0x71, 0x71, 0x7A),
            Stroke::new(1.0_f32, Color32::from_rgb(0xD4, 0xD4, 0xD8)),
        );
        painter.circle(
            Pos2::new(xh, cy),
            r,
            Color32::from_rgb(0xA1, 0xA1, 0xAA),
            Stroke::new(1.0_f32, Color32::from_rgb(0xF4, 0xF4, 0xF5)),
        );
    }

    changed
}

/// Compact '?' badge that displays a sleek monochrome tooltip on hover or click.
pub fn help_badge(ui: &mut Ui, title: &str, what: &str, how: &str, tip: Option<&str>) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let bg = if hovered { theme::BTN_HOVER } else { Color32::from_rgb(0x18, 0x18, 0x1D) };
        let fg = if hovered { theme::TEXT_PRIMARY } else { Color32::from_rgb(0x71, 0x71, 0x7A) };
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(4), bg);
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "?",
            egui::FontId::proportional(9.0),
            fg,
        );
    }
    resp.on_hover_ui(|ui| {
        ui.set_max_width(250.0);
        ui.label(egui::RichText::new(title).strong().size(11.0).color(theme::TEXT_PRIMARY));
        ui.add_space(2.0);
        ui.label(egui::RichText::new(format!("What: {what}")).size(10.0).color(theme::TEXT_MUTED));
        ui.label(egui::RichText::new(format!("How: {how}")).size(10.0).color(theme::TEXT_MUTED));
        if let Some(t) = tip {
            ui.label(egui::RichText::new(format!("Tip: {t}")).size(10.0).color(theme::TEXT_DIM));
        }
    })
}

pub fn toggle_switch(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let desired = Vec2::new(28.0, 14.0);
        let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
        if resp.clicked() {
            *on = !*on;
            resp.mark_changed();
        }
        if ui.is_rect_visible(rect) {
            let radius = rect.height() * 0.5;
            let bg = if *on {
                Color32::from_rgb(0x52, 0x52, 0x5B)
            } else {
                Color32::from_rgb(0x22, 0x22, 0x2A)
            };
            let knob_col = if *on {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_MUTED
            };
            let painter = ui.painter();
            painter.rect_filled(rect, CornerRadius::same(radius as u8), bg);
            let cx = if *on {
                rect.right() - radius
            } else {
                rect.left() + radius
            };
            painter.circle_filled(Pos2::new(cx, rect.center().y), radius - 2.0, knob_col);
        }
        let lbl_resp = ui.add(
            egui::Label::new(egui::RichText::new(label).size(10.5).color(theme::TEXT_MUTED))
                .sense(Sense::click()),
        );
        if lbl_resp.clicked() {
            *on = !*on;
            resp.mark_changed();
        }
        resp
    })
    .inner
}

#[allow(dead_code)]
fn _rect_unused(_r: Rect) {}
