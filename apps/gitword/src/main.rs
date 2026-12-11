//! Git Word : versionnage visuel de documents Word.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Shape, Stroke, Vec2};
use gitword_core::{WordFile, is_open_in_word, scan_word_files};

const ORANGE: Color32 = Color32::from_rgb(0xea, 0x58, 0x0c);
const ORANGE_DARK: Color32 = Color32::from_rgb(0xc2, 0x41, 0x0c);
const ORANGE_LIGHT: Color32 = Color32::from_rgb(0xf9, 0x73, 0x16);
const CREAM: Color32 = Color32::from_rgb(0xff, 0xf4, 0xec);

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Git Word")
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([720.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Git Word",
        options,
        Box::new(|_cc| Ok(Box::<App>::default())),
    )
}

#[derive(Default)]
struct App {
    folder: Option<PathBuf>,
    files: Vec<WordFile>,
    error: Option<String>,
}

impl App {
    fn open_folder(&mut self, path: PathBuf) {
        match scan_word_files(&path) {
            Ok(files) => {
                self.files = files;
                self.error = None;
            }
            Err(e) => {
                self.files.clear();
                self.error = Some(format!("Impossible de lire le dossier : {e}"));
            }
        }
        self.folder = Some(path);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("barre").exact_size(56.0).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                logo(ui, 34.0);
                ui.label(egui::RichText::new("Git").strong().size(18.0));
                ui.label(
                    egui::RichText::new("Word")
                        .strong()
                        .size(18.0)
                        .color(ORANGE),
                );
                ui.add_space(16.0);
                if ui.button("Ouvrir un dossier…").clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_folder()
                {
                    self.open_folder(path);
                }
                if let Some(folder) = &self.folder {
                    ui.label(folder.display().to_string());
                }
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(err) = &self.error {
                ui.colored_label(Color32::RED, err);
                return;
            }
            let Some(folder) = self.folder.clone() else {
                ui.centered_and_justified(|ui| {
                    ui.label("Ouvre un dossier de documents Word pour commencer.");
                });
                return;
            };
            ui.heading(format!("{} document(s) Word", self.files.len()));
            ui.add_space(8.0);
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Grid::new("docs")
                    .striped(true)
                    .num_columns(3)
                    .spacing([24.0, 6.0])
                    .show(ui, |ui| {
                        for f in &self.files {
                            ui.label(&f.relative);
                            ui.label(format!("{:.1} Mo", f.size as f64 / 1_000_000.0));
                            if is_open_in_word(&folder.join(&f.relative)) {
                                ui.colored_label(ORANGE_DARK, "Ouvert dans Word");
                            } else {
                                ui.label("");
                            }
                            ui.end_row();
                        }
                    });
            });
        });
    }
}

/// Le logo : une montagne orange avec un petit soleil.
fn logo(ui: &mut egui::Ui, size: f32) {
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
