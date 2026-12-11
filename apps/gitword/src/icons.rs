//! Petites icônes dessinées (aucune police d'icônes à embarquer).

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Shape, Stroke, Vec2, pos2, vec2};

#[derive(Clone, Copy)]
pub enum Icon {
    Home,
    File,
    Folder,
    Tag,
    Sun,
    Moon,
}

/// Dessine l'icône dans un carré de 20 × 20 centré sur `c`.
pub fn paint(p: &egui::Painter, c: Pos2, icon: Icon, color: Color32, bg: Color32) {
    let s = Stroke::new(1.6, color);
    let pt = |x: f32, y: f32| pos2(c.x + x, c.y + y);
    match icon {
        Icon::Home => {
            p.add(Shape::line(
                vec![pt(-8.0, -1.0), pt(0.0, -8.0), pt(8.0, -1.0)],
                s,
            ));
            p.add(Shape::line(
                vec![pt(-6.0, -3.0), pt(-6.0, 7.0), pt(6.0, 7.0), pt(6.0, -3.0)],
                s,
            ));
            p.add(Shape::line(
                vec![pt(-2.0, 7.0), pt(-2.0, 2.0), pt(2.0, 2.0), pt(2.0, 7.0)],
                s,
            ));
        }
        Icon::File => {
            p.add(Shape::closed_line(
                vec![
                    pt(-6.0, -8.0),
                    pt(2.0, -8.0),
                    pt(6.0, -4.0),
                    pt(6.0, 8.0),
                    pt(-6.0, 8.0),
                ],
                s,
            ));
            p.add(Shape::line(
                vec![pt(2.0, -8.0), pt(2.0, -4.0), pt(6.0, -4.0)],
                s,
            ));
            p.line_segment([pt(-3.0, 1.0), pt(3.0, 1.0)], s);
            p.line_segment([pt(-3.0, 4.5), pt(3.0, 4.5)], s);
        }
        Icon::Folder => {
            p.add(Shape::closed_line(
                vec![
                    pt(-8.0, -6.0),
                    pt(-3.0, -6.0),
                    pt(-1.0, -4.0),
                    pt(8.0, -4.0),
                    pt(8.0, 7.0),
                    pt(-8.0, 7.0),
                ],
                s,
            ));
            p.line_segment([pt(-8.0, -1.0), pt(8.0, -1.0)], s);
        }
        Icon::Tag => {
            p.add(Shape::closed_line(
                vec![
                    pt(-8.0, -8.0),
                    pt(0.0, -8.0),
                    pt(8.0, 0.0),
                    pt(0.0, 8.0),
                    pt(-8.0, 0.0),
                ],
                s,
            ));
            p.circle_stroke(pt(-3.5, -3.5), 1.6, s);
        }
        Icon::Sun => {
            p.circle_stroke(c, 3.8, s);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let d = vec2(a.cos(), a.sin());
                p.line_segment([c + d * 6.3, c + d * 8.5], s);
            }
        }
        Icon::Moon => {
            // Croissant : un disque plein, creusé par un disque de la couleur du fond.
            p.circle_filled(c, 7.5, color);
            p.circle_filled(c + vec2(3.6, -3.0), 6.4, bg);
        }
    }
}

/// Bouton de la barre latérale : tuile pastel avec icône, et libellé dessous.
pub fn rail_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    tint: Color32,
    on: bool,
) -> egui::Response {
    let size = Vec2::new(ui.available_width(), 56.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();
    let tile = Rect::from_center_size(pos2(rect.center().x, rect.top() + 18.0), Vec2::splat(36.0));
    let dark = ui.visuals().dark_mode;
    let alpha = match (on, resp.hovered(), dark) {
        (true, _, _) => 0.32,
        (_, true, _) => 0.24,
        (_, _, true) => 0.16,
        _ => 0.12,
    };
    let fond = ui.visuals().window_fill;
    let mix = |a: u8, b: u8| (a as f32 * (1.0 - alpha) + b as f32 * alpha) as u8;
    let tile_color = Color32::from_rgb(
        mix(fond.r(), tint.r()),
        mix(fond.g(), tint.g()),
        mix(fond.b(), tint.b()),
    );
    p.rect_filled(tile, 9.0, tile_color);
    paint(p, tile.center(), icon, tint, tile_color);
    let text = if on { tint } else { ui.visuals().text_color() };
    p.text(
        pos2(rect.center().x, rect.top() + 45.0),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(11.5),
        text,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}
