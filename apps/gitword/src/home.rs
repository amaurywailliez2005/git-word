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
const MAX_RECENT: usize = 60;

/// Ce qu'on retient entre deux lancements.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Saved {
    recent: Vec<PathBuf>,
    #[serde(default)]
    pinned: Vec<PathBuf>,
}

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
    /// Un message à montrer (réussi ou non).
    Notice(String, bool),
}

#[derive(Default)]
pub struct Home {
    recent: Vec<PathBuf>,
    /// Documents et dossiers épinglés : toujours en haut, jamais oubliés.
    pinned: Vec<PathBuf>,
    /// Le texte de recherche.
    query: String,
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
        let bytes = config_path().and_then(|p| std::fs::read(p).ok());
        let saved = bytes
            .as_deref()
            .and_then(|b| {
                serde_json::from_slice::<Saved>(b).ok().or_else(|| {
                    // Ancien format : la simple liste des récents.
                    serde_json::from_slice::<Vec<PathBuf>>(b)
                        .ok()
                        .map(|recent| Saved {
                            recent,
                            pinned: Vec::new(),
                        })
                })
            })
            .unwrap_or_default();
        Home {
            recent: saved.recent,
            pinned: saved.pinned,
            ..Default::default()
        }
    }

    fn save(&self) {
        if let Some(p) = config_path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let saved = Saved {
                recent: self.recent.clone(),
                pinned: self.pinned.clone(),
            };
            if let Ok(b) = serde_json::to_vec_pretty(&saved) {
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
        self.pinned.retain(|f| f != path);
        self.checked.remove(path);
        self.save();
    }

    fn toggle_pin(&mut self, path: &Path) {
        if self.pinned.iter().any(|f| f == path) {
            self.pinned.retain(|f| f != path);
        } else {
            self.pinned.push(path.to_path_buf());
        }
        self.save();
    }

    /// Un document (ou dossier) a changé de place : la liste le suit.
    fn replace_path(&mut self, old: &Path, new: &Path) {
        for list in [&mut self.recent, &mut self.pinned, &mut self.folder_docs] {
            for f in list.iter_mut() {
                if f == old {
                    *f = new.to_path_buf();
                }
            }
        }
        if self.checked.remove(old) {
            self.checked.insert(new.to_path_buf());
        }
        self.save();
    }

    /// Un document ouvert pour la première fois ici, mais qui avait un historique ailleurs :
    /// un document récent du même nom, qui n'est plus à son ancienne place (il a été déplacé
    /// dans l'Explorateur ou le Finder).
    pub fn moved_from(&self, file: &Path) -> Option<PathBuf> {
        let name = file.file_name()?;
        self.recent
            .iter()
            .chain(&self.pinned)
            .find(|old| {
                *old != file
                    && old.file_name() == Some(name)
                    && !old.exists()
                    && old
                        .parent()
                        .and_then(Store::open)
                        .is_some_and(|s| s.has_history(&name.to_string_lossy()))
            })
            .cloned()
    }

    /// Après avoir repris l'historique d'un document déplacé : l'ancienne place est oubliée.
    pub fn moved(&mut self, old: &Path, new: &Path) {
        self.recent.retain(|f| f != new);
        self.replace_path(old, new);
    }

    fn is_pinned(&self, path: &Path) -> bool {
        self.pinned.iter().any(|f| f == path)
    }

    /// Montre ce dossier et ses documents Word.
    pub fn open_folder(&mut self, dir: &Path) {
        self.remember(dir);
        self.folder = Some(dir.to_path_buf());
        self.folder_docs = word_files(dir);
        self.checked.clear();
        self.info.clear();
        self.query.clear();
    }

    pub fn close_folder(&mut self) {
        self.folder = None;
        self.query.clear();
        self.checked.clear();
        self.info.clear();
    }

    /// Toutes les lignes possibles : les documents du dossier ouvert, sinon les épinglés
    /// puis les récents. Les épinglés passent devant.
    fn rows(&self) -> Vec<PathBuf> {
        let all: Vec<PathBuf> = match &self.folder {
            Some(_) => self.folder_docs.clone(),
            None => {
                let mut v = self.pinned.clone();
                v.extend(self.recent.iter().filter(|f| !self.is_pinned(f)).cloned());
                v
            }
        };
        let (mut pinned, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|f| self.is_pinned(f));
        pinned.extend(rest);
        pinned
    }

    /// Les lignes qui répondent à la recherche.
    fn shown(&self) -> Vec<PathBuf> {
        let q = fold(self.query.trim());
        self.rows()
            .into_iter()
            .filter(|f| q.is_empty() || fold(&f.to_string_lossy()).contains(&q))
            .collect()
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
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.search(ui);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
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
                        });
                    });
                });
                ui.add_space(8.0);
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

        if !self.recent.is_empty() || !self.pinned.is_empty() {
            ui.add_space(22.0);
            ui.vertical_centered(|ui| {
                ui.set_max_width(760.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Récents").weak());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.search(ui);
                    });
                });
                ui.add_space(4.0);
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
        let mut pin = None;
        let mut moving = None;
        let mut open_dir = None;
        let rows = self.shown();
        if rows.is_empty() {
            ui.add_space(20.0);
            ui.label(
                RichText::new(format!("Rien ne correspond à « {} ».", self.query.trim())).weak(),
            );
            return;
        }
        let pinned_count = rows.iter().filter(|p| self.is_pinned(p)).count();
        egui::ScrollArea::vertical()
            .id_salt("liste-accueil")
            .max_height((ui.available_height() - 56.0).max(120.0))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (i, path) in rows.iter().enumerate() {
                    if pinned_count > 0 && (i == 0 || i == pinned_count) {
                        let head = if i == 0 { "Épinglés" } else { "Les autres" };
                        ui.add_space(if i == 0 { 0.0 } else { 6.0 });
                        ui.horizontal(|ui| ui.label(RichText::new(head).small().weak()));
                    }
                    let info = self.info.get(path).cloned();
                    let is_dir = path.is_dir();
                    let exists = info.as_ref().is_none_or(|i| i.exists);
                    let pinned = self.is_pinned(path);
                    let mut child_clicked = false;
                    let card = ui.scope_builder(
                        egui::UiBuilder::new().sense(egui::Sense::click()),
                        |ui| {
                    let hovered = ui.response().hovered();
                    egui::Frame::new()
                        .fill(if hovered {
                            ui.visuals().widgets.hovered.weak_bg_fill
                        } else {
                            ui.visuals().window_fill
                        })
                        .stroke(if hovered {
                            egui::Stroke::new(1.0, ORANGE.gamma_multiply(0.6))
                        } else {
                            ui.visuals().widgets.noninteractive.bg_stroke
                        })
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            // Les boutons d'abord, à droite, chacun dans une colonne de largeur
                            // fixe (alignés d'une carte à l'autre, une place vide s'il manque) :
                            // le nom et le chemin prennent la place qui reste.
                            ui.allocate_ui_with_layout(
                                Vec2::new(ui.available_width(), 38.0),
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let can = exists && !busy;
                                    let mut slot = |ui: &mut egui::Ui, w: f32, show: bool, b: egui::Button| {
                                        if show {
                                            let r = ui.add_enabled_ui(can, |ui| ui.add_sized([w, 28.0], b)).inner;
                                            child_clicked |= r.clicked();
                                            r.clicked()
                                        } else {
                                            // Une place vide de la même largeur (espacement compris).
                                            ui.add_space(w + ui.spacing().item_spacing.x);
                                            false
                                        }
                                    };
                                    if slot(ui, 70.0, !in_folder, egui::Button::new("Retirer")) {
                                        forget = Some(path.clone());
                                    }
                                    if slot(ui, 46.0, true, egui::Button::new("PDF")) {
                                        *action = Some(Action::Pdf(vec![path.clone()]));
                                    }
                                    if slot(ui, 98.0, !is_dir, egui::Button::new("Déplacer…")) {
                                        moving = Some(path.clone());
                                    }
                                    if slot(ui, 108.0, true, egui::Button::new("Renommer…")) {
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
                                    if slot(ui, 70.0, true, open) {
                                        if is_dir {
                                            open_dir = Some(path.clone());
                                        } else {
                                            *action = Some(Action::Open(
                                                path.clone(),
                                                self.folder.clone(),
                                            ));
                                        }
                                    }
                                    let star = if pinned {
                                        ORANGE
                                    } else {
                                        ui.visuals().weak_text_color()
                                    };
                                    let hover = if pinned {
                                        "Désépingler"
                                    } else {
                                        "Épingler en haut de la liste"
                                    };
                                    let r = crate::icons::button(
                                        ui,
                                        crate::icons::Icon::Star(pinned),
                                        star,
                                        hover,
                                    );
                                    if r.clicked() {
                                        child_clicked = true;
                                        pin = Some(path.clone());
                                    }
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            let mut on = self.checked.contains(path);
                                            let r = ui.add_enabled(
                                                exists,
                                                egui::Checkbox::without_text(&mut on),
                                            );
                                            child_clicked |= r.clicked();
                                            if r.changed() {
                                                if on {
                                                    self.checked.insert(path.clone());
                                                } else {
                                                    self.checked.remove(path);
                                                }
                                            }
                                            let (r, _) = ui.allocate_exact_size(
                                                Vec2::splat(20.0),
                                                egui::Sense::hover(),
                                            );
                                            let icon = if is_dir {
                                                crate::icons::Icon::Folder
                                            } else {
                                                crate::icons::Icon::File
                                            };
                                            crate::icons::paint(
                                                ui.painter(),
                                                r.center(),
                                                icon,
                                                ui.visuals().weak_text_color(),
                                                ui.visuals().window_fill,
                                            );
                                            ui.vertical(|ui| {
                                                let name = path
                                                    .file_name()
                                                    .map(|n| n.to_string_lossy().into_owned())
                                                    .unwrap_or_default();
                                                let title = crate::theme::strong(name, 15.0);
                                                ui.add(
                                                    egui::Label::new(if exists {
                                                        title
                                                    } else {
                                                        title.weak()
                                                    })
                                                    .truncate()
                                                    .selectable(false),
                                                );
                                                let mut sub = describe(info.as_ref(), now);
                                                if !in_folder && let Some(p) = path.parent() {
                                                    sub = format!("{sub}   ·   {}", p.display());
                                                }
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(sub).small().weak(),
                                                    )
                                                    .truncate()
                                                    .selectable(false),
                                                );
                                            });
                                        },
                                    );
                                },
                            );
                        });
                        },
                    );
                    // Un clic n'importe où sur la carte ouvre le document (ou le dossier).
                    let card = card.response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if card.clicked() && !child_clicked && exists && !busy {
                        if is_dir {
                            open_dir = Some(path.clone());
                        } else {
                            *action = Some(Action::Open(path.clone(), self.folder.clone()));
                        }
                    }
                    ui.add_space(6.0);
                }
            });
        if let Some(p) = pin {
            self.toggle_pin(&p);
        }
        if let Some(old) = moving
            && let Some(dest) = rfd::FileDialog::new()
                .set_title("Dans quel dossier mettre ce document ?")
                .set_directory(old.parent().unwrap_or(Path::new(".")))
                .pick_folder()
        {
            match move_document(&old, &dest) {
                Ok((new, n)) => {
                    self.replace_path(&old, &new);
                    if let Some(dir) = &self.folder {
                        self.folder_docs = word_files(dir);
                    }
                    self.info.clear();
                    *action = Some(Action::Notice(
                        format!(
                            "« {} » est maintenant dans « {} »{}.",
                            new.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                            dest.display(),
                            match n {
                                0 => String::new(),
                                1 => ", avec sa version".into(),
                                n => format!(", avec ses {n} versions"),
                            }
                        ),
                        true,
                    ));
                }
                Err(e) => *action = Some(Action::Notice(e, false)),
            }
        }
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

    /// Le champ de recherche (par nom ou par chemin).
    fn search(&mut self, ui: &mut egui::Ui) {
        // Dans une rangée de droite à gauche : le champ d'abord (à droite), « Effacer » ensuite.
        ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .id_salt("recherche-accueil")
                .hint_text("Rechercher un document…")
                .desired_width(220.0),
        );
        if !self.query.is_empty() && ui.small_button("Effacer").clicked() {
            self.query.clear();
        }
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

/// Déplace un document dans un autre dossier ; son historique le suit (il est recopié dans
/// l'historique du dossier d'arrivée). Renvoie la nouvelle place et le nombre de versions.
fn move_document(old: &Path, dest: &Path) -> Result<(PathBuf, usize), String> {
    let name = old.file_name().ok_or("Document sans nom.")?;
    let new = dest.join(name);
    if old.parent() == Some(dest) {
        return Ok((new, 0));
    }
    if new.exists() {
        return Err(format!(
            "Il y a déjà un « {} » dans ce dossier.",
            name.to_string_lossy()
        ));
    }
    if std::fs::rename(old, &new).is_err() {
        // Autre disque : copie, puis suppression de l'original.
        std::fs::copy(old, &new).map_err(|e| format!("Impossible de déplacer : {e}"))?;
        if let Err(e) = std::fs::remove_file(old) {
            let _ = std::fs::remove_file(&new);
            return Err(format!(
                "Impossible de déplacer (ouvert dans Word ? ferme-le d'abord) : {e}"
            ));
        }
    }
    let n = take_history(old, &new).map_err(|e| {
        format!("Le document est déplacé, mais son historique n'a pas pu suivre : {e}")
    })?;
    Ok((new, n))
}

/// Recopie l'historique du document `old` (son ancienne place) pour `new`. Rien à faire
/// s'il n'en avait pas.
pub fn take_history(old: &Path, new: &Path) -> Result<usize, String> {
    let (Some(from_dir), Some(to_dir), Some(old_name), Some(new_name)) = (
        old.parent(),
        new.parent(),
        old.file_name().and_then(|n| n.to_str()),
        new.file_name().and_then(|n| n.to_str()),
    ) else {
        return Ok(0);
    };
    let Some(from) = Store::open(from_dir).filter(|s| s.has_history(old_name)) else {
        return Ok(0);
    };
    let to = match Store::open(to_dir) {
        Some(s) => s,
        None => {
            gitword_core::make_flat(to_dir).map_err(|e| e.to_string())?;
            Store::init(to_dir).map_err(|e| e.to_string())?
        }
    };
    if to.has_history(new_name) {
        return Ok(0);
    }
    to.import_history(&from, old_name, new_name)
        .map_err(|e| e.to_string())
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

/// Pour comparer sans tenir compte des majuscules ni des accents.
fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' | 'á' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' | 'í' => 'i',
            'ô' | 'ö' | 'ó' => 'o',
            'ù' | 'û' | 'ü' | 'ú' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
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
