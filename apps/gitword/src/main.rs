//! Git Word : versionnage visuel de documents Word.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Shape, Stroke, Vec2};
use gitword_core::{Scan, scan_word_files};

const ORANGE: Color32 = Color32::from_rgb(0xea, 0x58, 0x0c);
const ORANGE_DARK: Color32 = Color32::from_rgb(0xc2, 0x41, 0x0c);
const ORANGE_LIGHT: Color32 = Color32::from_rgb(0xf9, 0x73, 0x16);
const CREAM: Color32 = Color32::from_rgb(0xff, 0xf4, 0xec);

/// Intervalle entre deux vérifications silencieuses du dossier (fichiers ajoutés, Word ouvert…).
const REFRESH_EVERY: Duration = Duration::from_secs(3);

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
        Box::new(|_cc| {
            // `gitword <dossier>` ouvre directement ce dossier.
            let pending = std::env::args_os().nth(1).map(PathBuf::from);
            Ok(Box::new(App {
                pending,
                ..Default::default()
            }))
        }),
    )
}

/// Messages envoyés par le parcours en arrière-plan.
enum ScanMsg {
    Progress(usize),
    Done(std::io::Result<Scan>),
}

struct Job {
    rx: Receiver<ScanMsg>,
    found: usize,
    /// Un rafraîchissement silencieux n'affiche pas d'écran de chargement.
    silent: bool,
}

#[derive(Default)]
struct App {
    folder: Option<PathBuf>,
    scan: Option<Scan>,
    error: Option<String>,
    job: Option<Job>,
    last_scan: Option<Instant>,
    /// Dossier à ouvrir au démarrage.
    pending: Option<PathBuf>,
}

impl App {
    /// Lance le parcours du dossier dans un fil séparé : la fenêtre reste fluide.
    fn start_scan(&mut self, ctx: &egui::Context, path: PathBuf, silent: bool) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now();
            let result = scan_word_files(&path, &mut |n| {
                if last.elapsed() > Duration::from_millis(100) {
                    last = Instant::now();
                    let _ = tx.send(ScanMsg::Progress(n));
                    ctx.request_repaint();
                }
            });
            let _ = tx.send(ScanMsg::Done(result));
            ctx.request_repaint();
        });
        self.job = Some(Job {
            rx,
            found: 0,
            silent,
        });
    }

    fn poll_scan(&mut self) {
        let Some(job) = &mut self.job else { return };
        while let Ok(msg) = job.rx.try_recv() {
            match msg {
                ScanMsg::Progress(n) => job.found = n,
                ScanMsg::Done(result) => {
                    match result {
                        Ok(scan) => {
                            self.scan = Some(scan);
                            self.error = None;
                        }
                        Err(e) => {
                            self.scan = None;
                            self.error = Some(format!("Impossible de lire le dossier : {e}"));
                        }
                    }
                    self.job = None;
                    self.last_scan = Some(Instant::now());
                    return;
                }
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(path) = self.pending.take() {
            self.folder = Some(path.clone());
            self.start_scan(&ctx, path, false);
        }
        self.poll_scan();

        // Vérification silencieuse régulière, jamais pendant un parcours.
        if self.job.is_none()
            && let (Some(folder), Some(t)) = (&self.folder, self.last_scan)
        {
            if t.elapsed() >= REFRESH_EVERY {
                let folder = folder.clone();
                self.start_scan(&ctx, folder, true);
            } else {
                ctx.request_repaint_after(REFRESH_EVERY - t.elapsed());
            }
        }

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
                    self.folder = Some(path.clone());
                    self.scan = None;
                    self.start_scan(&ctx, path, false);
                }
                if let Some(folder) = &self.folder {
                    ui.label(folder.display().to_string());
                }
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(job) = &self.job
                && (!job.silent || self.scan.is_none())
            {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!(
                        "Analyse du dossier… {} document(s) Word trouvé(s)",
                        job.found
                    ));
                });
                return;
            }
            if let Some(err) = &self.error {
                ui.colored_label(Color32::RED, err);
                return;
            }
            let Some(scan) = &self.scan else {
                ui.centered_and_justified(|ui| {
                    ui.label("Ouvre un dossier de documents Word pour commencer.");
                });
                return;
            };
            ui.heading(format!("{} document(s) Word", scan.files.len()));
            if scan.skipped > 0 {
                ui.label(format!(
                    "{} élément(s) illisible(s) ignoré(s).",
                    scan.skipped
                ));
            }
            ui.add_space(8.0);
            // Seules les lignes visibles sont dessinées : fluide même avec des milliers de fichiers.
            let row_h = ui.text_style_height(&egui::TextStyle::Body) + 8.0;
            egui::ScrollArea::vertical().auto_shrink(false).show_rows(
                ui,
                row_h,
                scan.files.len(),
                |ui, range| {
                    for f in &scan.files[range] {
                        ui.horizontal(|ui| {
                            ui.set_min_height(row_h - 2.0);
                            cell(ui, 520.0, row_h, egui::Label::new(&f.relative).truncate());
                            cell(
                                ui,
                                90.0,
                                row_h,
                                egui::Label::new(format!("{:.1} Mo", f.size as f64 / 1_000_000.0)),
                            );
                            if f.open_in_word {
                                ui.colored_label(ORANGE_DARK, "Ouvert dans Word");
                            }
                        });
                    }
                },
            );
        });
    }
}

/// Une cellule de largeur fixe, texte aligné à gauche.
fn cell(ui: &mut egui::Ui, width: f32, height: f32, label: egui::Label) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, height - 2.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_width(width);
            ui.add(label);
        },
    );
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
