//! L'écran d'accueil : les documents Word ouverts récemment, et un gros bouton pour en
//! ouvrir un. Git Word suit un document à la fois.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{self, Color32, RichText, Vec2};
use gitword_store::Store;

use crate::theme::ORANGE;

/// Combien de documents récents on retient.
const MAX_RECENT: usize = 12;

/// Ce qu'on montre d'un document récent.
#[derive(Clone, Default)]
pub struct DocInfo {
    pub exists: bool,
    pub versions: usize,
    /// Date de la dernière version.
    pub last: Option<i64>,
}

/// Ce que l'utilisateur a demandé sur l'accueil.
pub enum Action {
    Open(PathBuf),
    Pick,
}

#[derive(Default)]
pub struct Home {
    docs: Vec<PathBuf>,
    info: HashMap<PathBuf, DocInfo>,
    info_rx: Option<Receiver<Vec<(PathBuf, DocInfo)>>>,
}

impl Home {
    pub fn load() -> Self {
        let docs = config_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<Vec<PathBuf>>(&b).ok())
            .unwrap_or_default();
        Home {
            docs,
            ..Default::default()
        }
    }

    fn save(&self) {
        if let Some(p) = config_path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(b) = serde_json::to_vec_pretty(&self.docs) {
                let _ = std::fs::write(p, b);
            }
        }
    }

    /// Met un document en tête de la liste (le dernier ouvert en premier).
    pub fn remember(&mut self, path: &Path) {
        self.docs.retain(|f| f != path);
        self.docs.insert(0, path.to_path_buf());
        self.docs.truncate(MAX_RECENT);
        self.save();
        self.info.clear();
    }

    fn forget(&mut self, path: &Path) {
        self.docs.retain(|f| f != path);
        self.save();
    }

    /// Relit les informations des documents (en arrière-plan).
    fn refresh(&mut self, ctx: &egui::Context) {
        if self.info_rx.is_some() {
            return;
        }
        let docs = self.docs.clone();
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let infos = docs
                .into_iter()
                .map(|f| {
                    let i = doc_info(&f);
                    (f, i)
                })
                .collect();
            let _ = tx.send(infos);
            ctx.request_repaint();
        });
        self.info_rx = Some(rx);
    }

    pub fn show(&mut self, ui: &mut egui::Ui, busy: bool) -> Option<Action> {
        if let Some(rx) = &self.info_rx
            && let Ok(infos) = rx.try_recv()
        {
            self.info = infos.into_iter().collect();
            self.info_rx = None;
        }
        if self.info.is_empty() && !self.docs.is_empty() {
            self.refresh(ui.ctx());
        }
        let mut action = None;

        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            crate::logo::logo(ui, 64.0);
            ui.add_space(8.0);
            ui.label(crate::theme::strong("Git Word", 26.0));
            ui.label(
                RichText::new("Toutes les versions de ton document Word, côte à côte.")
                    .size(15.0)
                    .weak(),
            );
            ui.add_space(20.0);
            let button = egui::Button::new(
                crate::theme::strong("Ouvrir un document Word…", 16.0).color(Color32::WHITE),
            )
            .fill(ORANGE)
            .corner_radius(10.0)
            .min_size(Vec2::new(300.0, 46.0));
            if ui.add_enabled(!busy, button).clicked() {
                action = Some(Action::Pick);
            }
            ui.label(RichText::new("ou glisse-le ici").small().weak());
        });

        if !self.docs.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.set_max_width(560.0);
                ui.label(RichText::new("Récents").weak());
                ui.add_space(4.0);
                let now = chrono::Utc::now().timestamp();
                let line = ui.visuals().widgets.noninteractive.bg_stroke;
                let mut forget = None;
                for path in self.docs.clone() {
                    let info = self.info.get(&path).cloned();
                    let exists = info.as_ref().is_none_or(|i| i.exists);
                    let row = ui
                        .scope_builder(
                            egui::UiBuilder::new()
                                .sense(egui::Sense::click())
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                            |ui| {
                                ui.set_width(ui.available_width());
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    let name = path
                                        .file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_default();
                                    let title = crate::theme::strong(name, 15.0);
                                    ui.label(if exists { title } else { title.weak() });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let text = match &info {
                                                Some(i) if !i.exists => "introuvable".to_string(),
                                                Some(DocInfo {
                                                    versions: n @ 1..,
                                                    last: Some(t),
                                                    ..
                                                }) => format!(
                                                    "{n} version{} · {}",
                                                    if *n > 1 { "s" } else { "" },
                                                    crate::app::ago(now - t)
                                                ),
                                                Some(_) => "pas encore suivi".to_string(),
                                                None => String::new(),
                                            };
                                            ui.label(RichText::new(text).small().weak());
                                        },
                                    );
                                });
                                let dir = path
                                    .parent()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_default();
                                ui.add(
                                    egui::Label::new(RichText::new(dir).small().weak()).truncate(),
                                );
                                ui.add_space(6.0);
                            },
                        )
                        .response;
                    if row.hovered() {
                        ui.painter().rect_filled(
                            row.rect.expand2(Vec2::new(6.0, 0.0)),
                            6.0,
                            ORANGE.gamma_multiply(0.06),
                        );
                    }
                    let row = row.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if row.clicked() && !busy {
                        if exists {
                            action = Some(Action::Open(path.clone()));
                        } else {
                            forget = Some(path.clone());
                        }
                    }
                    row.context_menu(|ui| {
                        if ui.button("Retirer de la liste").clicked() {
                            forget = Some(path.clone());
                        }
                    });
                    ui.painter()
                        .hline(row.rect.x_range(), row.rect.bottom(), line);
                }
                if let Some(p) = forget {
                    self.forget(&p);
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Clic droit sur un document pour le retirer de la liste.")
                        .small()
                        .weak(),
                );
            });
        }
        action
    }
}

/// Vrai pour un document Word (.docx).
pub fn is_word(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("docx"))
}

fn doc_info(f: &Path) -> DocInfo {
    let mut info = DocInfo {
        exists: f.is_file(),
        ..Default::default()
    };
    let (Some(dir), Some(name)) = (f.parent(), f.file_name().and_then(|n| n.to_str())) else {
        return info;
    };
    if let Some(store) = Store::open(dir)
        && let Ok(versions) = store.versions()
    {
        let meta = store.meta();
        let mine: Vec<_> = versions
            .iter()
            .filter(|v| meta.entry_in(name, v).is_some())
            .collect();
        info.versions = mine.len();
        info.last = mine.first().map(|v| v.created);
    }
    info
}

/// Où l'on retient la liste des documents récents.
fn config_path() -> Option<PathBuf> {
    Some(config_dir()?.join("documents.json"))
}

/// Le dossier des réglages de Git Word.
pub fn config_dir() -> Option<PathBuf> {
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }?;
    Some(base.join("GitWord"))
}
