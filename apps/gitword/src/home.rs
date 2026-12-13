//! L'écran d'accueil : les documents et dossiers ouverts récemment, un dossier ouvert avec
//! ses documents Word (chacun a son propre historique), et l'export en PDF de plusieurs
//! documents d'un coup.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{self, Color32, RichText, Vec2};
use gitword_store::Store;

use crate::theme::ORANGE;

/// Combien de documents et dossiers récents on retient.
const MAX_RECENT: usize = 16;

/// Ce qu'on montre d'un document (ou d'un dossier) de la liste.
#[derive(Clone, Default)]
pub struct DocInfo {
    pub exists: bool,
    pub versions: usize,
    /// Date de la dernière version.
    pub last: Option<i64>,
    /// Pour un dossier : nombre de documents Word dedans.
    pub docs: usize,
}

/// Ce que l'utilisateur a demandé sur l'accueil.
pub enum Action {
    /// Ouvrir ce document (et le dossier d'où il vient, s'il y en a un).
    Open(PathBuf, Option<PathBuf>),
    Pick,
    PickFolder,
    /// Mettre ces documents en PDF.
    Pdf(Vec<PathBuf>),
}

#[derive(Default)]
pub struct Home {
    recent: Vec<PathBuf>,
    /// Le dossier ouvert (sa liste de documents), sinon la liste des récents.
    pub folder: Option<PathBuf>,
    folder_docs: Vec<PathBuf>,
    /// Documents (ou dossiers) cochés pour l'export en PDF.
    checked: BTreeSet<PathBuf>,
    info: HashMap<PathBuf, DocInfo>,
    info_rx: Option<Receiver<Vec<(PathBuf, DocInfo)>>>,
    /// Renommage en cours : chemin et nouveau nom.
    renaming: Option<(PathBuf, String)>,
    rename_error: Option<String>,
}

impl Home {
    pub fn load() -> Self {
        let recent = config_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<Vec<PathBuf>>(&b).ok())
            .unwrap_or_default();
        Home {
            recent,
            ..Default::default()
        }
    }

    fn save(&self) {
        if let Some(p) = config_path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(b) = serde_json::to_vec_pretty(&self.recent) {
                let _ = std::fs::write(p, b);
            }
        }
    }

    /// Met un document ou un dossier en tête de la liste (le dernier ouvert en premier).
    pub fn remember(&mut self, path: &Path) {
        self.recent.retain(|f| f != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(MAX_RECENT);
        self.save();
        self.info.clear();
    }

    fn forget(&mut self, path: &Path) {
        self.recent.retain(|f| f != path);
        self.checked.remove(path);
        self.save();
    }

    /// Montre ce dossier et ses documents Word.
    pub fn open_folder(&mut self, dir: &Path) {
        self.remember(dir);
        self.folder = Some(dir.to_path_buf());
        self.folder_docs = word_files(dir);
        self.checked.clear();
        self.info.clear();
    }

    pub fn close_folder(&mut self) {
        self.folder = None;
        self.checked.clear();
        self.info.clear();
    }

    /// Les lignes affichées : les documents du dossier ouvert, sinon les récents.
    fn rows(&self) -> Vec<PathBuf> {
        match &self.folder {
            Some(_) => self.folder_docs.clone(),
            None => self.recent.clone(),
        }
    }

    /// Relit les informations des lignes (en arrière-plan).
    fn refresh(&mut self, ctx: &egui::Context) {
        if self.info_rx.is_some() {
            return;
        }
        let rows = self.rows();
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let infos = rows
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
        if self.info.is_empty() && !self.rows().is_empty() {
            self.refresh(ui.ctx());
        }
        let mut action = None;
        self.rename_window(ui.ctx());

        if let Some(dir) = self.folder.clone() {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| {
                ui.set_max_width(760.0);
                ui.horizontal(|ui| {
                    if ui.button("← Accueil").clicked() {
                        self.close_folder();
                    }
                    ui.add_space(8.0);
                    let name = dir
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| dir.display().to_string());
                    ui.label(crate::theme::strong(name, 20.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Actualiser").clicked() {
                            self.folder_docs = word_files(&dir);
                            self.info.clear();
                        }
                    });
                });
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{} · chaque document a son propre historique",
                            dir.display()
                        ))
                        .small()
                        .weak(),
                    )
                    .truncate(),
                );
                ui.add_space(10.0);
                if self.folder_docs.is_empty() {
                    ui.add_space(30.0);
                    ui.label(RichText::new("Aucun document Word dans ce dossier.").weak());
                    return;
                }
                self.list(ui, busy, true, &mut action);
            });
            return action;
        }

        ui.add_space(30.0);
        ui.vertical_centered(|ui| {
            crate::logo::logo(ui, 60.0);
            ui.add_space(6.0);
            ui.label(crate::theme::strong("Git Word", 26.0));
            ui.label(
                RichText::new("Toutes les versions de tes documents Word, côte à côte.")
                    .size(15.0)
                    .weak(),
            );
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                // Les deux boutons, centrés.
                let w = 300.0 + 240.0 + ui.spacing().item_spacing.x;
                ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
                let button = egui::Button::new(
                    crate::theme::strong("Ouvrir un document Word…", 16.0).color(Color32::WHITE),
                )
                .fill(ORANGE)
                .corner_radius(10.0)
                .min_size(Vec2::new(300.0, 44.0));
                if ui.add_enabled(!busy, button).clicked() {
                    action = Some(Action::Pick);
                }
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(crate::theme::strong("Ouvrir un dossier…", 15.0))
                            .corner_radius(10.0)
                            .min_size(Vec2::new(240.0, 44.0)),
                    )
                    .clicked()
                {
                    action = Some(Action::PickFolder);
                }
            });
            ui.label(RichText::new("ou glisse un document ici").small().weak());
        });

        if !self.recent.is_empty() {
            ui.add_space(22.0);
            ui.vertical_centered(|ui| {
                ui.set_max_width(760.0);
                ui.horizontal(|ui| ui.label(RichText::new("Récents").weak()));
                ui.add_space(2.0);
                self.list(ui, busy, false, &mut action);
            });
        }
        action
    }

    /// La liste en cartes : case à cocher (export PDF), nom, état, et les actions Ouvrir,
    /// Renommer, PDF, Retirer.
    fn list(
        &mut self,
        ui: &mut egui::Ui,
        busy: bool,
        in_folder: bool,
        action: &mut Option<Action>,
    ) {
        let now = chrono::Utc::now().timestamp();
        let mut forget = None;
        let mut open_dir = None;
        let rows = self.rows();
        egui::ScrollArea::vertical()
            .id_salt("liste-accueil")
            .max_height((ui.available_height() - 56.0).max(120.0))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for path in &rows {
                    let info = self.info.get(path).cloned();
                    let is_dir = path.is_dir();
                    let exists = info.as_ref().is_none_or(|i| i.exists);
                    egui::Frame::new()
                        .fill(ui.visuals().window_fill)
                        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let mut on = self.checked.contains(path);
                                if ui
                                    .add_enabled(exists, egui::Checkbox::without_text(&mut on))
                                    .changed()
                                {
                                    if on {
                                        self.checked.insert(path.clone());
                                    } else {
                                        self.checked.remove(path);
                                    }
                                }
                                ui.vertical(|ui| {
                                    let name = path
                                        .file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_default();
                                    let name = if is_dir { format!("📁 {name}") } else { name };
                                    let title = crate::theme::strong(name, 15.0);
                                    ui.label(if exists { title } else { title.weak() });
                                    let mut sub = describe(info.as_ref(), now);
                                    if !in_folder && let Some(p) = path.parent() {
                                        sub = format!("{sub}   ·   {}", p.display());
                                    }
                                    ui.add(
                                        egui::Label::new(RichText::new(sub).small().weak())
                                            .truncate(),
                                    );
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if !in_folder && ui.button("Retirer").clicked() {
                                            forget = Some(path.clone());
                                        }
                                        if ui
                                            .add_enabled(exists && !busy, egui::Button::new("PDF"))
                                            .clicked()
                                        {
                                            *action = Some(Action::Pdf(vec![path.clone()]));
                                        }
                                        if ui
                                            .add_enabled(
                                                exists && !busy,
                                                egui::Button::new("Renommer…"),
                                            )
                                            .clicked()
                                        {
                                            let name = path
                                                .file_name()
                                                .map(|n| n.to_string_lossy().into_owned())
                                                .unwrap_or_default();
                                            self.renaming = Some((path.clone(), name));
                                            self.rename_error = None;
                                        }
                                        let open = egui::Button::new(
                                            RichText::new("Ouvrir").color(Color32::WHITE),
                                        )
                                        .fill(ORANGE);
                                        if ui.add_enabled(exists && !busy, open).clicked() {
                                            if is_dir {
                                                open_dir = Some(path.clone());
                                            } else {
                                                *action = Some(Action::Open(
                                                    path.clone(),
                                                    self.folder.clone(),
                                                ));
                                            }
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0);
                }
            });
        if let Some(p) = forget {
            self.forget(&p);
        }
        if let Some(d) = open_dir {
            self.open_folder(&d);
            return;
        }

        // Export en PDF de ce qui est coché.
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let present: Vec<PathBuf> = rows
                .iter()
                .filter(|p| self.info.get(*p).is_none_or(|i| i.exists))
                .cloned()
                .collect();
            if ui.button("Tout cocher").clicked() {
                self.checked.extend(present.iter().cloned());
            }
            if ui.button("Aucun").clicked() {
                self.checked.clear();
            }
            ui.add_space(10.0);
            let n = self.checked.len();
            let label = RichText::new(format!("Exporter en PDF ({n})"))
                .color(Color32::WHITE)
                .strong();
            if ui
                .add_enabled(
                    n > 0 && !busy,
                    egui::Button::new(label)
                        .fill(ORANGE)
                        .min_size(Vec2::new(0.0, 30.0)),
                )
                .clicked()
            {
                *action = Some(Action::Pdf(self.checked.iter().cloned().collect()));
            }
            ui.label(
                RichText::new(
                    "Le document tel qu'il est enregistré ; un dossier donne tous ses documents.",
                )
                .small()
                .weak(),
            );
        });
    }

    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some((path, text)) = self.renaming.as_mut() else {
            return;
        };
        let (mut close, mut go) = (false, false);
        let what = if path.is_dir() {
            "le dossier"
        } else {
            "le document"
        };
        egui::Window::new(format!("Renommer {what}"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label("Nouveau nom (son historique le suit) :");
                let r = ui.add(egui::TextEdit::singleline(text).desired_width(320.0));
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go = true;
                }
                ui.label(RichText::new("Ferme-le d'abord dans Word.").small().weak());
                if let Some(e) = &self.rename_error {
                    ui.colored_label(Color32::from_rgb(0xdc, 0x26, 0x26), e);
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
        if go {
            let old = path.clone();
            let mut name = text.trim().to_string();
            if !old.is_dir() && !name.to_lowercase().ends_with(".docx") {
                name.push_str(".docx");
            }
            match rename(&old, &name) {
                Ok(new) => {
                    for list in [&mut self.recent, &mut self.folder_docs] {
                        for f in list.iter_mut() {
                            if *f == old {
                                *f = new.clone();
                            }
                        }
                    }
                    if self.checked.remove(&old) {
                        self.checked.insert(new);
                    }
                    self.save();
                    self.info.clear();
                    close = true;
                }
                Err(e) => self.rename_error = Some(e),
            }
        }
        if close {
            self.renaming = None;
        }
    }
}

/// Renomme un document (son historique le suit) ou un dossier.
fn rename(old: &Path, name: &str) -> Result<PathBuf, String> {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
    {
        return Err("Ce nom n'est pas permis.".into());
    }
    let new = old.with_file_name(name);
    if new == old {
        return Ok(new);
    }
    if new.exists() {
        return Err(format!("« {name} » existe déjà à cet endroit."));
    }
    let tracked = old.parent().and_then(Store::open).filter(|_| old.is_file());
    let done = match (tracked, old.file_name().and_then(|n| n.to_str())) {
        (Some(store), Some(from)) => store.rename_document(from, name).map_err(|e| e.to_string()),
        _ => std::fs::rename(old, &new).map_err(|e| e.to_string()),
    };
    done.map(|_| new)
        .map_err(|e| format!("Impossible de renommer (ouvert dans Word ?) : {e}"))
}

fn describe(info: Option<&DocInfo>, now: i64) -> String {
    match info {
        None => String::new(),
        Some(i) if !i.exists => "introuvable".into(),
        Some(i) if i.docs > 0 => format!(
            "{} document{} Word",
            i.docs,
            if i.docs > 1 { "s" } else { "" }
        ),
        Some(DocInfo {
            versions: n @ 1..,
            last: Some(t),
            ..
        }) => format!(
            "{n} version{} · {}",
            if *n > 1 { "s" } else { "" },
            crate::app::ago(now - t)
        ),
        Some(_) => "pas encore suivi".into(),
    }
}

/// Vrai pour un document Word (.docx), hors fichiers verrou de Word (`~$…`).
pub fn is_word(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("docx"))
        && !p
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("~$"))
}

/// Les documents Word d'un dossier (sans les sous-dossiers), par nom.
pub fn word_files(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file() && is_word(p))
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    out
}

fn doc_info(f: &Path) -> DocInfo {
    if f.is_dir() {
        return DocInfo {
            exists: true,
            docs: word_files(f).len(),
            ..Default::default()
        };
    }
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

/// Où l'on retient la liste des documents et dossiers récents.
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
