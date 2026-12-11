//! Le logo de Git Word.

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Shape, Stroke, Vec2};

use crate::theme::{CREAM, ORANGE, ORANGE_DARK, ORANGE_LIGHT};

/// Le logo : une montagne orange avec un petit soleil.
pub fn logo(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let p = ui.painter();
    let s = size / 64.0;
    let at = |x: f32, y: f32| Pos2::new(rect.left() + x * s, rect.top() + y * s);
    p.rect_filled(
        Rect::from_min_size(at(2.0, 2.0), Vec2::splat(60.0 * s)),
        16.0 * s,
        CREAM,
    );
    // Deux sommets, dessinés comme deux triangles.
    p.add(Shape::convex_polygon(
        vec![at(6.0, 52.0), at(24.0, 22.0), at(42.0, 52.0)],
        ORANGE,
        Stroke::NONE,
    ));
    p.add(Shape::convex_polygon(
        vec![at(24.0, 52.0), at(41.0, 26.0), at(58.0, 52.0)],
        ORANGE,
        Stroke::NONE,
    ));
    // Neige sur les sommets.
    p.add(Shape::convex_polygon(
        vec![at(24.0, 22.0), at(29.5, 31.0), at(19.5, 29.5)],
        Color32::WHITE,
        Stroke::NONE,
    ));
    p.add(Shape::convex_polygon(
        vec![at(41.0, 26.0), at(45.5, 33.0), at(37.5, 31.0)],
        Color32::WHITE,
        Stroke::NONE,
    ));
    p.circle_filled(at(48.0, 13.0), 4.5 * s, ORANGE_LIGHT);
    p.line_segment(
        [at(10.0, 56.0), at(54.0, 56.0)],
        Stroke::new(3.0 * s, ORANGE_DARK),
    );
}
