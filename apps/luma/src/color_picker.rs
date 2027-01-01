//! 100% custom dark `egui` color picker (2D Saturation/Brightness + Hue bar + Hex input).

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Id, Mesh, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Vec2,
};

pub fn rgb_to_hsv([r, g, b]: [f32; 3]) -> [f32; 3] {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d.abs() < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    let s = if max.abs() < 1e-6 { 0.0 } else { d / max };
    [h, s, max]
}

pub fn hsv_to_rgb([h, s, v]: [f32; 3]) -> [f32; 3] {
    let c = v * s;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [(r + m).clamp(0.0, 1.0), (g + m).clamp(0.0, 1.0), (b + m).clamp(0.0, 1.0)]
}

pub fn rgb_to_color32([r, g, b]: [f32; 3], a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(
        (r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (b.clamp(0.0, 1.0) * 255.0).round() as u8,
        a,
    )
}

pub fn rgb_to_hex([r, g, b]: [f32; 3]) -> String {
    format!(
        "#{:02X}{:02X}{:02X}",
        (r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (b.clamp(0.0, 1.0) * 255.0).round() as u8
    )
}

fn parse_hex(s: &str) -> Option<[f32; 3]> {
    let clean = s.trim().trim_start_matches('#');
    if clean.len() != 6 || !clean.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()? as f32 / 255.0;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()? as f32 / 255.0;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()? as f32 / 255.0;
    Some([r, g, b])
}

/// Renders the custom dark color picker widget. Returns `true` if `rgb` changed.
pub fn show_color_picker(
    ui: &mut egui::Ui,
    label: &str,
    rgb: &mut [f32; 3],
    hex_buf: &mut String,
) -> bool {
    let mut changed = false;
    let [mut h, mut s, mut v] = rgb_to_hsv(*rgb);

    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 10))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 24)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            // Header row: label + swatch + styled dark pill hex input
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(label)
                        .size(12.0)
                        .color(Color32::from_rgb(212, 212, 216)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let pill = egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(8, 8, 12, 210))
                        .stroke(Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(255, 255, 255, 20),
                        ))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::symmetric(8, 3));
                    pill.show(ui, |ui| {
                        let edit = egui::TextEdit::singleline(hex_buf)
                            .frame(false)
                            .desired_width(64.0)
                            .font(egui::FontId::monospace(11.0))
                            .text_color(Color32::from_rgb(235, 235, 240));
                        let resp = ui.add(edit);
                        if resp.changed() {
                            if let Some(parsed) = parse_hex(hex_buf) {
                                *rgb = parsed;
                                let hsv = rgb_to_hsv(parsed);
                                h = hsv[0];
                                s = hsv[1];
                                v = hsv[2];
                                changed = true;
                            }
                        } else if !resp.has_focus() {
                            let expected = rgb_to_hex(*rgb);
                            if *hex_buf != expected {
                                *hex_buf = expected;
                            }
                        }
                    });

                    let (swatch_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                    ui.painter()
                        .circle_filled(swatch_rect.center(), 7.0, rgb_to_color32(*rgb, 255));
                    ui.painter().circle_stroke(
                        swatch_rect.center(),
                        7.0,
                        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 45)),
                    );
                });
            });

            ui.add_space(8.0);

            // 2D Saturation / Brightness texture (32x32 dynamic texture, native rounded corners)
            let width = ui.available_width();
            let sv_size = Vec2::new(width, 84.0);
            let (sv_rect, sv_resp) = ui.allocate_exact_size(sv_size, Sense::click_and_drag());

            if sv_resp.clicked() || sv_resp.dragged() {
                if let Some(pos) = sv_resp.interact_pointer_pos() {
                    s = ((pos.x - sv_rect.left()) / sv_rect.width()).clamp(0.0, 1.0);
                    v = (1.0 - (pos.y - sv_rect.top()) / sv_rect.height()).clamp(0.0, 1.0);
                    *rgb = hsv_to_rgb([h, s, v]);
                    *hex_buf = rgb_to_hex(*rgb);
                    changed = true;
                }
            }

            let sv_tex = get_or_update_sv_texture(ui.ctx(), label, h);
            egui::Image::from_texture(&sv_tex)
                .uv(Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)))
                .corner_radius(CornerRadius::same(8))
                .paint_at(ui, sv_rect);
            ui.painter().rect_stroke(
                sv_rect,
                CornerRadius::same(8),
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 24)),
                StrokeKind::Inside,
            );

            // Circular thumb rendered on top (never clipped)
            let thumb_pos = Pos2::new(
                sv_rect.left() + s * sv_rect.width(),
                sv_rect.top() + (1.0 - v) * sv_rect.height(),
            );
            ui.painter().circle_filled(thumb_pos, 6.5, rgb_to_color32(*rgb, 255));
            ui.painter().circle_stroke(thumb_pos, 6.5, Stroke::new(2.0_f32, Color32::WHITE));
            ui.painter().circle_stroke(
                thumb_pos,
                7.5,
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 180)),
            );

            ui.add_space(10.0);

            // Smooth Hue slider bar
            let (hue_rect, hue_resp) =
                ui.allocate_exact_size(Vec2::new(width, 12.0), Sense::click_and_drag());

            if hue_resp.clicked() || hue_resp.dragged() {
                if let Some(pos) = hue_resp.interact_pointer_pos() {
                    h = (((pos.x - hue_rect.left()) / hue_rect.width()).clamp(0.0, 1.0)) * 360.0;
                    *rgb = hsv_to_rgb([h, s, v]);
                    *hex_buf = rgb_to_hex(*rgb);
                    changed = true;
                }
            }

            let stops = [
                Color32::from_rgb(255, 0, 0),
                Color32::from_rgb(255, 255, 0),
                Color32::from_rgb(0, 255, 0),
                Color32::from_rgb(0, 255, 255),
                Color32::from_rgb(0, 0, 255),
                Color32::from_rgb(255, 0, 255),
                Color32::from_rgb(255, 0, 0),
            ];
            let seg_w = hue_rect.width() / 6.0;
            let mut hue_mesh = Mesh::default();
            for i in 0..6 {
                let x0 = hue_rect.left() + i as f32 * seg_w;
                let x1 = x0 + seg_w;
                let base = hue_mesh.vertices.len() as u32;
                hue_mesh.colored_vertex(Pos2::new(x0, hue_rect.top()), stops[i]);
                hue_mesh.colored_vertex(Pos2::new(x1, hue_rect.top()), stops[i + 1]);
                hue_mesh.colored_vertex(Pos2::new(x1, hue_rect.bottom()), stops[i + 1]);
                hue_mesh.colored_vertex(Pos2::new(x0, hue_rect.bottom()), stops[i]);
                hue_mesh.add_triangle(base, base + 1, base + 2);
                hue_mesh.add_triangle(base, base + 2, base + 3);
            }
            ui.painter().add(Shape::mesh(hue_mesh));
            ui.painter().rect_stroke(
                Rect::from_min_max(hue_rect.min, hue_rect.max),
                CornerRadius::same(4),
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 24)),
                StrokeKind::Outside,
            );

            let hx = hue_rect.left() + (h / 360.0) * hue_rect.width();
            let h_center = Pos2::new(hx, hue_rect.center().y);
            ui.painter().circle_filled(h_center, 6.5, Color32::WHITE);
            ui.painter().circle_stroke(
                h_center,
                6.5,
                Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 180)),
            );
        });

    changed
}

#[derive(Clone)]
struct CachedSvTex {
    hue_quantized: i32,
    texture: TextureHandle,
}

fn get_or_update_sv_texture(ctx: &egui::Context, label: &str, hue: f32) -> TextureHandle {
    const SIZE: usize = 64;
    let id = Id::new("luma_sv_tex").with(label);
    let hue_q = (hue.clamp(0.0, 360.0) * 2.0).round() as i32;

    if let Some(cached) = ctx.data(|d| d.get_temp::<CachedSvTex>(id)) {
        if cached.hue_quantized == hue_q {
            return cached.texture;
        }
    }

    let mut pixels = vec![Color32::BLACK; SIZE * SIZE];
    let denom = (SIZE - 1) as f32;
    for y in 0..SIZE {
        let v = 1.0 - (y as f32 / denom);
        for x in 0..SIZE {
            let s = x as f32 / denom;
            pixels[y * SIZE + x] = rgb_to_color32(hsv_to_rgb([hue, s, v]), 255);
        }
    }

    let img = ColorImage {
        size: [SIZE, SIZE],
        pixels,
    };
    let texture = ctx.load_texture(format!("sv_grad_{label}"), img, TextureOptions::LINEAR);
    ctx.data_mut(|d| {
        d.insert_temp(
            id,
            CachedSvTex {
                hue_quantized: hue_q,
                texture: texture.clone(),
            },
        );
    });
    texture
}
