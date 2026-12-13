//! Petites icônes dessinées (aucune police d'icônes à embarquer).

use eframe::egui::{self, Color32, Pos2, Shape, Stroke, pos2, vec2};

#[derive(Clone, Copy)]
pub enum Icon {
    Home,
    File,
    Folder,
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
