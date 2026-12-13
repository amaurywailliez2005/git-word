//! Petites icônes dessinées (aucune police d'icônes à embarquer).

use eframe::egui::{self, Color32, Pos2, Shape, Stroke, pos2, vec2};

#[derive(Clone, Copy)]
pub enum Icon {
    Home,
    File,
    Folder,
    Sun,
    Moon,
    /// Étoile d'épingle, pleine quand le document est épinglé.
    Star(bool),
    Plus,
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
        Icon::Star(filled) => {
            let pts: Vec<Pos2> = (0..10)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                    let r = if i % 2 == 0 { 8.0 } else { 3.6 };
                    pt(a.cos() * r, a.sin() * r + 0.5)
                })
                .collect();
            if filled {
                // L'étoile n'est pas convexe : un éventail de triangles depuis le centre.
                let mut mesh = egui::Mesh::default();
                mesh.colored_vertex(pt(0.0, 0.5), color);
                for q in &pts {
                    mesh.colored_vertex(*q, color);
                }
                for i in 0..10u32 {
                    mesh.add_triangle(0, 1 + i, 1 + (i + 1) % 10);
                }
                p.add(Shape::mesh(mesh));
            }
            p.add(Shape::closed_line(pts, s));
        }
        Icon::Plus => {
            let s = Stroke::new(2.0, color);
            p.line_segment([pt(-6.0, 0.0), pt(6.0, 0.0)], s);
            p.line_segment([pt(0.0, -6.0), pt(0.0, 6.0)], s);
        }
    }
}

/// Un petit bouton carré avec une icône dessinée.
pub fn button(ui: &mut egui::Ui, icon: Icon, color: Color32, hover: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(26.0, 24.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let v = ui.style().interact(&r);
        if r.hovered() {
            ui.painter().rect_filled(rect, 5.0, v.bg_fill);
        }
        let bg = if r.hovered() {
            v.bg_fill
        } else {
            ui.visuals().window_fill
        };
        paint(ui.painter(), rect.center(), icon, color, bg);
    }
    r.on_hover_text(hover)
}
