//! L'écran d'accueil : les dossiers suivis, à ouvrir ou à extraire en PDF ensemble.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{self, RichText, Vec2};
use gitword_store::Store;

use crate::theme::ORANGE;

/// Ce qu'on montre d'un dossier sur l'accueil.
#[derive(Clone, Default)]
pub struct FolderInfo {
    pub exists: bool,
    pub tracked: bool,
    pub docs: usize,
    pub versions: usize,
    /// Dernière version nommée (ex. « Version 2.0 ») et sa date.
    pub last_tag: Option<(String, i64)>,
}

/// Ce que l'utilisateur a demandé sur l'accueil.
pub enum Action {
    Open(PathBuf),
    /// Le dossier a été renommé (ancien chemin, nouveau chemin).
    Renamed(PathBuf, PathBuf),
    Add,
    Extract(Vec<PathBuf>),
}

#[derive(Default)]
pub struct Home {
    folders: Vec<PathBuf>,
    selected: BTreeSet<PathBuf>,
    info: HashMap<PathBuf, FolderInfo>,
    info_rx: Option<Receiver<Vec<(PathBuf, FolderInfo)>>>,
    /// Renommage en cours : dossier et nouveau nom.
    renaming: Option<(PathBuf, String)>,
    rename_error: Option<String>,
}

impl Home {
    pub fn load() -> Self {
        let folders = config_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<Vec<PathBuf>>(&b).ok())
            .unwrap_or_default();
        Home {
            folders,
            ..Default::default()
        }
    }

    fn save(&self) {
        if let Some(p) = config_path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(b) = serde_json::to_vec_pretty(&self.folders) {
                let _ = std::fs::write(p, b);
            }
        }
    }

    /// Met un dossier en tête de la liste (le dernier ouvert en premier).
    pub fn remember(&mut self, path: &Path) {
        self.folders.retain(|f| f != path);
        self.folders.insert(0, path.to_path_buf());
        self.save();
        self.info.clear();
    }

    /// Relit les informations des dossiers (en arrière-plan).
    pub fn refresh(&mut self, ctx: &egui::Context) {
        if self.info_rx.is_some() {
            return;
        }
        let folders = self.folders.clone();
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let infos = folders
                .into_iter()
                .map(|f| {
                    let i = folder_info(&f);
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
        if self.info.is_empty() && !self.folders.is_empty() {
            self.refresh(ui.ctx());
        }
        let mut action = None;
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.heading("Mes dossiers");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Ajouter un dossier…").clicked() {
                    action = Some(Action::Add);
                }
            });
        });
        ui.add_space(8.0);
        if self.folders.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Aucun dossier pour l'instant.").size(16.0));
                ui.label(
                    "Ajoute un dossier de documents Word pour commencer à suivre ses versions.",
                );
            });
            return action;
        }

        let mut remove = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(ui.available_height() - 70.0)
            .show(ui, |ui| {
                for f in self.folders.clone() {
                    let info = self.info.get(&f).cloned();
                    crate::theme::card(ui.visuals())
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let mut on = self.selected.contains(&f);
                                if ui
                                    .checkbox(&mut on, "")
                                    .on_hover_text("Choisir ce dossier pour « Extraire en PDF »")
                                    .changed()
                                {
                                    if on {
                                        self.selected.insert(f.clone());
                                    } else {
                                        self.selected.remove(&f);
                                    }
                                }
                                ui.vertical(|ui| {
                                    let name = f.file_name().map_or_else(
                                        || f.display().to_string(),
                                        |n| n.to_string_lossy().into_owned(),
                                    );
                                    ui.label(RichText::new(name).strong().size(15.0));
                                    ui.label(RichText::new(f.display().to_string()).small().weak());
                                    ui.label(describe(info.as_ref()));
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .button("Retirer de la liste")
                                            .on_hover_text(
                                                "Le dossier et son historique ne sont pas touchés.",
                                            )
                                            .clicked()
                                        {
                                            remove = Some(f.clone());
                                        }
                                        let exists = info.as_ref().is_none_or(|i| i.exists);
                                        if ui
                                            .add_enabled(
                                                exists && !busy,
                                                egui::Button::new("Renommer…"),
                                            )
                                            .clicked()
                                        {
                                            let name =
                                                f.file_name().map_or_else(String::new, |n| {
                                                    n.to_string_lossy().into_owned()
                                                });
                                            self.renaming = Some((f.clone(), name));
                                            self.rename_error = None;
                                        }
                                        if ui
                                            .add_enabled(exists, egui::Button::new("Ouvrir"))
                                            .clicked()
                                        {
                                            action = Some(Action::Open(f.clone()));
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0);
                }
            });
        if let Some(r) = remove {
            self.folders.retain(|f| *f != r);
            self.selected.remove(&r);
            self.save();
        }

        if let Some(a) = self.rename_window(ui.ctx()) {
            action = Some(a);
        }

        ui.separator();
        ui.horizontal(|ui| {
            let n = self.selected.len();
            if ui.small_button("Tout choisir").clicked() {
                self.selected = self.folders.iter().cloned().collect();
            }
            if ui.small_button("Aucun").clicked() {
                self.selected.clear();
            }
            ui.add_space(12.0);
            let label = RichText::new(format!("Extraire en PDF ({n} dossier{})", if n > 1 { "s" } else { "" }))
                .color(egui::Color32::WHITE)
                .strong();
            if ui
                .add_enabled(
                    n > 0 && !busy,
                    egui::Button::new(label).fill(ORANGE).min_size(Vec2::new(0.0, 30.0)),
                )
                .on_hover_text("Met en PDF la dernière version nommée (ex. « Version 2.0 ») de chaque document des dossiers choisis.")
                .clicked()
            {
                action = Some(Action::Extract(self.selected.iter().cloned().collect()));
            }
        });
        action
    }
}

impl Home {
    fn rename_window(&mut self, ctx: &egui::Context) -> Option<Action> {
        let (path, text) = self.renaming.as_mut()?;
        let (mut close, mut go) = (false, false);
        egui::Window::new("Renommer le dossier")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label("Nouveau nom du dossier (son historique le suit) :");
                ui.add(egui::TextEdit::singleline(text).desired_width(320.0));
                ui.label(
                    RichText::new("Ferme d'abord les documents de ce dossier ouverts dans Word.")
                        .small()
                        .weak(),
                );
                if let Some(e) = &self.rename_error {
                    ui.colored_label(egui::Color32::from_rgb(0xdc, 0x26, 0x26), e);
                }
                ui.horizontal(|ui| {
                    if ui.button("Annuler").clicked() {
                        close = true;
                    }
                    if ui.button(RichText::new("Renommer").strong()).clicked() {
                        go = true;
                    }
                });
            });
        let mut out = None;
        if go {
            let name = text.trim().to_string();
            let target = path.with_file_name(&name);
            if name.is_empty() || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
                self.rename_error = Some("Ce nom n'est pas permis.".into());
            } else if target == *path {
                close = true;
            } else if target.exists() {
                self.rename_error = Some(format!("« {name} » existe déjà à cet endroit."));
            } else {
                match std::fs::rename(&*path, &target) {
                    Ok(()) => {
                        let old = path.clone();
                        for f in &mut self.folders {
                            if *f == old {
                                *f = target.clone();
                            }
                        }
                        if self.selected.remove(&old) {
                            self.selected.insert(target.clone());
                        }
                        self.save();
                        self.info.clear();
                        out = Some(Action::Renamed(old, target));
                        close = true;
                    }
                    Err(e) => {
                        self.rename_error = Some(format!(
                            "Impossible de renommer (un document est peut-être ouvert) : {e}"
                        ))
                    }
                }
            }
        }
        if close {
            self.renaming = None;
        }
        out
    }
}

fn describe(info: Option<&FolderInfo>) -> RichText {
    let Some(i) = info else {
        return RichText::new("…").weak();
    };
    if !i.exists {
        return RichText::new("Dossier introuvable (déplacé ou renommé ? Ajoute-le à nouveau)")
            .color(egui::Color32::from_rgb(0xdc, 0x26, 0x26));
    }
    if !i.tracked {
        return RichText::new("Pas encore suivi").weak();
    }
    let mut s = format!(
        "{} document{} · {} sauvegarde{}",
        i.docs,
        if i.docs > 1 { "s" } else { "" },
        i.versions,
        if i.versions > 1 { "s" } else { "" }
    );
    match &i.last_tag {
        Some((t, when)) => s.push_str(&format!(
            " · dernière version nommée : {t} ({})",
            day(*when)
        )),
        None => s.push_str(" · aucune version nommée"),
    }
    RichText::new(s)
}

fn day(secs: i64) -> String {
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%d/%m/%Y")
                .to_string()
        })
        .unwrap_or_default()
}

fn folder_info(f: &Path) -> FolderInfo {
    let exists = f.is_dir();
    let Some(store) = exists.then(|| Store::open(f)).flatten() else {
        return FolderInfo {
            exists,
            ..Default::default()
        };
    };
    let versions = store.versions().unwrap_or_default();
    FolderInfo {
        exists,
        tracked: true,
        docs: versions.first().map_or(0, |v| v.files.len()),
        versions: versions.len(),
        last_tag: versions
            .iter()
            .find_map(|v| v.tag.clone().map(|t| (t, v.created))),
    }
}

/// Où l'on retient la liste des dossiers.
fn config_path() -> Option<PathBuf> {
    Some(config_dir()?.join("dossiers.json"))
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
