//! Minimalist Luma brand mark (all UI icons come from `egui-phosphor`).

use eframe::egui::{Color32, Painter, Pos2, Stroke};

/// Minimalist Luma brand mark (circle with subtle curved crescent cut matching `concept-c-v1.svg`).
pub fn draw_luma_logo(painter: &Painter, center: Pos2, radius: f32, color: Color32, bg: Color32) {
    painter.circle_filled(center, radius, color);
    let cut_center = Pos2::new(center.x + radius * 0.92, center.y + radius * 0.92);
    painter.circle_stroke(cut_center, radius * 1.12, Stroke::new(radius * 0.24, bg));
}
