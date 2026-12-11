//! Git Word : versionnage visuel de documents Word.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::process::Command;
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

fn main() {
    install_crash_report();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Git Word")
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([720.0, 480.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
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
    );
    if let Err(e) = result {
        show_error(&format!(
            "Git Word n'a pas pu ouvrir sa fenêtre.\n\n{e}\n\nUn rapport a été écrit dans {}",
            crash_log_path().display()
        ));
        let _ = std::fs::write(crash_log_path(), format!("Erreur au démarrage : {e}\n"));
    }
}

fn crash_log_path() -> PathBuf {
    std::env::temp_dir().join("gitword-erreur.txt")
}

fn show_error(text: &str) {
    rfd::MessageDialog::new()
        .set_title("Git Word")
        .set_level(rfd::MessageLevel::Error)
        .set_description(text)
        .show();
}

/// Sous Windows, l'appli n'a pas de console : sans ceci, une erreur ferait disparaître
/// la fenêtre sans aucun message.
fn install_crash_report() {
    std::panic::set_hook(Box::new(|info| {
        let text = format!("Git Word s'est arrêté : {info}");
        let _ = std::fs::write(crash_log_path(), &text);
        show_error(&format!(
            "{text}\n\nUn rapport a été écrit dans {}",
            crash_log_path().display()
        ));
    }));
}

/// Ouvre un fichier avec l'application par défaut (Word pour un .docx).
fn open_with_default_app(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", ""]).arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    hide_console(&mut cmd);
    cmd.spawn().map(|_| ())
}

/// Montre le fichier dans l'Explorateur, le Finder ou le gestionnaire de fichiers.
fn reveal_in_folder(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("explorer");
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(path);
        c.arg(arg);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg("-R").arg(path);
        c
    };
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(path.parent().unwrap_or(path));
        c
    };
    hide_console(&mut cmd);
    cmd.spawn().map(|_| ())
}

#[cfg(target_os = "windows")]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
fn hide_console(_cmd: &mut Command) {}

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
    /// Document sélectionné (chemin relatif).
    selected: Option<String>,
    /// Dernière action, affichée sous les boutons.
    notice: Option<String>,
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

impl App {
    /// Panneau de droite : le document sélectionné et ce qu'on peut en faire.
    fn details_panel(&mut self, ui: &mut egui::Ui) {
        let (Some(folder), Some(scan), Some(rel)) = (&self.folder, &self.scan, &self.selected)
        else {
            return;
        };
        let Some(file) = scan.files.iter().find(|f| &f.relative == rel) else {
            return;
        };
        let path = folder.join(&file.relative);
        let mut notice = None;
        egui::Panel::right("details")
            .default_size(320.0)
            .show(ui, |ui| {
                ui.add_space(8.0);
                ui.heading(file.relative.rsplit('/').next().unwrap_or(&file.relative));
                ui.add_space(6.0);
                ui.label(format!("Taille : {:.1} Mo", file.size as f64 / 1_000_000.0));
                if let Ok(modified) = std::fs::metadata(&path).and_then(|m| m.modified())
                    && let Ok(age) = modified.elapsed()
                {
                    ui.label(format!("Modifié il y a {}", human_age(age)));
                }
                if file.open_in_word {
                    ui.colored_label(ORANGE_DARK, "Ouvert dans Word en ce moment");
                }
                ui.add_space(12.0);
                if ui.button("Ouvrir dans Word").clicked() {
                    notice = Some(match open_with_default_app(&path) {
                        Ok(()) => "Ouverture dans Word…".to_string(),
                        Err(e) => format!("Impossible d'ouvrir : {e}"),
                    });
                }
                if ui.button("Afficher dans le dossier").clicked() {
                    notice = Some(match reveal_in_folder(&path) {
                        Ok(()) => "Dossier ouvert.".to_string(),
                        Err(e) => format!("Impossible d'ouvrir le dossier : {e}"),
                    });
                }
                if let Some(n) = notice.as_ref().or(self.notice.as_ref()) {
                    ui.add_space(6.0);
                    ui.label(n);
                }
                ui.add_space(16.0);
                ui.separator();
                ui.label(
                    egui::RichText::new(
                        "Bientôt ici : l'historique des versions et la comparaison \
                     côte à côte avec la version précédente.",
                    )
                    .weak(),
                );
            });
        if notice.is_some() {
            self.notice = notice;
        }
    }
}

fn human_age(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=59 => "quelques secondes".into(),
        60..=3599 => format!("{} min", s / 60),
        3600..=86_399 => format!("{} h", s / 3600),
        _ => format!("{} jour(s)", s / 86_400),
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

        self.details_panel(ui);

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
            ui.label("Clique sur un document pour le sélectionner, double-clique pour l'ouvrir dans Word.");
            ui.add_space(8.0);
            let selected = self.selected.clone();
            let mut clicked = None;
            let mut double = None;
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
                            let is_sel = selected.as_deref() == Some(f.relative.as_str());
                            // Le texte à gauche, l'espace libre à droite.
                            let r = ui.add(
                                egui::Button::selectable(is_sel, f.relative.as_str())
                                    .right_text("")
                                    .truncate()
                                    .frame_when_inactive(false)
                                    .min_size(Vec2::new(520.0, row_h - 2.0)),
                            );
                            if r.clicked() {
                                clicked = Some(f.relative.clone());
                            }
                            if r.double_clicked() {
                                double = Some(f.relative.clone());
                            }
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
            if let Some(rel) = clicked {
                self.selected = Some(rel);
                self.notice = None;
            }
            if let (Some(rel), Some(folder)) = (double, &self.folder) {
                self.notice = Some(match open_with_default_app(&folder.join(&rel)) {
                    Ok(()) => format!("Ouverture de {rel} dans Word…"),
                    Err(e) => format!("Impossible d'ouvrir {rel} : {e}"),
                });
            }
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
