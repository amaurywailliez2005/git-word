//! Affichage côte à côte : l'ancienne version à gauche, la nouvelle à droite.

use eframe::egui::{self, Color32, FontId, RichText, TextFormat, text::LayoutJob};
use gitword_diff::{Para, Row, Span};

use crate::theme::{DiffColors, diff_colors};

/// Le genre d'un changement, pour les filtres : 0 texte, 1 tableau, 2 image.
fn kind(row: &Row) -> Option<usize> {
    let image_only = |p: &Para| p.images > 0 && p.text.is_empty();
    match row {
        Row::Same(_) | Row::Skipped(_) | Row::Section(_) => None,
        Row::Removed(p) | Row::Added(p) => Some(if p.in_table {
            1
        } else if image_only(p) {
            2
        } else {
            0
        }),
        Row::Changed { old, new, in_table } => Some(if *in_table {
            1
        } else if old
            .iter()
            .chain(new)
            .filter(|s| s.changed)
            .all(|s| s.text.contains("[image") || s.text.trim().is_empty())
        {
            2
        } else {
            0
        }),
    }
}

/// `hide` : cacher les changements de texte, de tableaux, d'images. Dès qu'un filtre est
/// actif, seules les lignes changées qui restent sont montrées.
pub fn show(ui: &mut egui::Ui, rows: &[Row], hide: [bool; 3]) {
    let filtered: Vec<Row>;
    let rows = if hide.iter().any(|h| *h) {
        filtered = rows
            .iter()
            .filter(|r| matches!(r, Row::Section(_)) || kind(r).is_some_and(|k| !hide[k]))
            .cloned()
            .collect();
        if filtered.is_empty() {
            ui.label(RichText::new("Aucun changement de ce genre.").weak());
            return;
        }
        &filtered[..]
    } else {
        rows
    };
    let colors = diff_colors(ui.visuals());
    let width = ui.available_width();
    let col = ((width - 24.0) / 2.0).max(200.0);
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            // Une ligne horizontale par paragraphe (pas de Grid : sa hauteur de ligne vient
            // de l'image précédente, ce qui fait chevaucher les longs paragraphes).
            ui.spacing_mut().item_spacing = egui::vec2(24.0, 6.0);
            for row in rows {
                ui.horizontal_top(|ui| match row {
                    Row::Same(p) => {
                        same(ui, p, col);
                        same(ui, p, col);
                    }
                    Row::Removed(p) => {
                        block(
                            ui,
                            col,
                            colors.removed_soft,
                            plain(p, &colors, Side::Left, ui),
                        );
                        gap(ui, col, "paragraphe supprimé");
                    }
                    Row::Added(p) => {
                        gap(ui, col, "paragraphe ajouté");
                        block(
                            ui,
                            col,
                            colors.added_soft,
                            plain(p, &colors, Side::Right, ui),
                        );
                    }
                    Row::Changed { old, new, in_table } => {
                        block(
                            ui,
                            col,
                            colors.removed_soft,
                            spans(old, *in_table, &colors, Side::Left, ui),
                        );
                        block(
                            ui,
                            col,
                            colors.added_soft,
                            spans(new, *in_table, &colors, Side::Right, ui),
                        );
                    }
                    Row::Skipped(n) => {
                        let t = RichText::new(format!("… {n} paragraphe(s) identique(s) …"))
                            .weak()
                            .italics();
                        cell(ui, col, egui::Label::new(t.clone()));
                        cell(ui, col, egui::Label::new(t));
                    }
                    Row::Section(title) => {
                        ui.add_space(10.0);
                        ui.label(RichText::new(title).strong().size(15.0));
                    }
                });
            }
        });
}

#[derive(Clone, Copy)]
enum Side {
    Left,
    Right,
}

fn same(ui: &mut egui::Ui, p: &Para, col: f32) {
    let text = if p.in_table {
        format!("▦ {}", p.display())
    } else {
        p.display()
    };
    cell(ui, col, egui::Label::new(RichText::new(text).weak()).wrap());
}

/// Une cellule de largeur fixe, alignée à gauche, aussi haute que son texte.
fn cell(ui: &mut egui::Ui, col: f32, label: egui::Label) {
    ui.allocate_ui_with_layout(
        egui::vec2(col, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(col);
            ui.add(label);
        },
    );
}

fn gap(ui: &mut egui::Ui, col: f32, text: &str) {
    cell(
        ui,
        col,
        egui::Label::new(RichText::new(text).weak().italics().size(11.0)),
    );
}

fn block(ui: &mut egui::Ui, col: f32, fill: Color32, job: LayoutJob) {
    egui::Frame::new()
        .fill(fill)
        .corner_radius(4.0)
        .inner_margin(6.0)
        .show(ui, |ui| {
            ui.set_width(col - 12.0);
            ui.add(egui::Label::new(job).wrap());
        });
}

fn base_format(ui: &egui::Ui) -> TextFormat {
    TextFormat {
        font_id: FontId::proportional(14.0),
        color: ui.visuals().text_color(),
        ..Default::default()
    }
}

fn marked(ui: &egui::Ui, colors: &DiffColors, side: Side) -> TextFormat {
    let mut f = base_format(ui);
    match side {
        Side::Left => {
            f.background = colors.removed_bg;
            f.color = colors.removed_fg;
            f.strikethrough = egui::Stroke::new(1.5, colors.removed_fg);
        }
        Side::Right => {
            f.background = colors.added_bg;
            f.color = colors.added_fg;
            f.underline = egui::Stroke::new(1.5, colors.added_fg);
        }
    }
    f
}

fn plain(p: &Para, colors: &DiffColors, side: Side, ui: &egui::Ui) -> LayoutJob {
    let mut job = LayoutJob::default();
    if p.in_table {
        job.append("▦ ", 0.0, base_format(ui));
    }
    job.append(&p.display(), 0.0, marked(ui, colors, side));
    job
}

fn spans(
    spans: &[Span],
    in_table: bool,
    colors: &DiffColors,
    side: Side,
    ui: &egui::Ui,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    if in_table {
        job.append("▦ ", 0.0, base_format(ui));
    }
    for s in spans {
        let f = if s.changed {
            marked(ui, colors, side)
        } else {
            base_format(ui)
        };
        job.append(&s.text, 0.0, f);
    }
    job
}
