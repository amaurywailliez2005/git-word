//! La fenêtre principale : documents et historique à gauche, comparaison à droite.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText, Vec2};
use gitword_store::{DocStatus, Status, Version};

use crate::jobs::{self, DiffResult, FolderState, Job, Msg, Side};
use crate::logo::logo;
use crate::system::{open_with_default_app, reveal_in_folder};
use crate::theme::{ORANGE, ORANGE_DARK, status_badge};

/// Intervalle entre deux vérifications silencieuses du dossier.
/// Sans surveillance des fichiers (ou en secours), revérification toutes les 60 s.
const REFRESH_EVERY: Duration = Duration::from_secs(60);
/// Après un changement de fichier, on attend que Word ait fini d'écrire.
const SETTLE: Duration = Duration::from_millis(800);
/// Écart minimal entre deux analyses déclenchées par Word.
const MIN_BETWEEN: Duration = Duration::from_secs(4);

/// Rappel d'enregistrer une version : à partir de tant de paragraphes changés…
const NUDGE_PARAGRAPHS: usize = 15;
/// … ou quand la dernière version a tant de jours et que le document a bougé.
const NUDGE_DAYS: i64 = 7;

const SAVE_KEY: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::S);
const OPEN_KEY: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::O);
pub const NEXT_KEY: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::ALT, egui::Key::ArrowDown);
pub const PREV_KEY: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::ALT, egui::Key::ArrowUp);

/// Un raccourci écrit comme sur ce système (« Ctrl+S », « ⌘S »).
pub fn shortcut_text(ctx: &egui::Context, k: &egui::KeyboardShortcut) -> String {
    ctx.format_shortcut(k)
}

struct TagDialog {
    text: String,
}

struct RenameDialog {
    rel: String,
    text: String,
}

struct RestoreDialog {
    rel: String,
    id: u32,
    label: String,
}

#[derive(Default)]
pub struct App {
    pending: Option<PathBuf>,
    folder: Option<PathBuf>,
    /// Surveillance du dossier : prévient quand un document est enregistré.
    watcher: Option<notify::RecommendedWatcher>,
    /// Moment (ms depuis le lancement) du dernier changement vu, 0 s'il n'y en a pas en attente.
    touched: Arc<AtomicU64>,
    started: Option<Instant>,
    state: Option<FolderState>,
    error: Option<String>,
    job: Option<Job>,
    last_check: Option<Instant>,

    selected: Option<String>,
    /// Un seul document affiché (ouvert avec « Ouvrir un document… »).
    only: Option<String>,
    /// Mode avancé : nom, commentaire, liste complète, recherche, corbeille.
    left: Option<Side>,
    right: Option<Side>,
    diff_job: Option<Job>,
    diff: Option<DiffResult>,
    diff_error: Option<String>,
    /// Taille et date du document au moment de la dernière comparaison.
    diff_stamp: Option<(u64, i128)>,
    /// Les vraies pages côte à côte.
    pages: crate::pageview::PageView,
    pages_error: Option<String>,
    /// Vrai : comparaison du texte seul ; faux : les pages.
    text_mode: bool,
    /// Le dossier d'où l'on a ouvert le document, pour y revenir.
    from_folder: Option<PathBuf>,
    /// Les documents ouverts, en onglets dans la barre du haut (document, dossier d'origine).
    tabs: Vec<(PathBuf, Option<PathBuf>)>,
    /// Les versions comparées ont été choisies par Git Word (pas par l'utilisateur) : elles
    /// suivent l'état du document (dernière version ↔ maintenant dès qu'il est modifié).
    auto_sides: bool,
    /// Ligne du choix des versions dépliée dans l'en-tête de comparaison.
    versions_open: bool,

    save_name: String,
    save_comment: String,
    /// Sauvegarde qui attend le résumé automatique des changements (son nom).
    save_after_summary: Option<String>,
    tag_dialog: Option<TagDialog>,
    restore_dialog: Option<RestoreDialog>,
    rename_dialog: Option<RenameDialog>,
    history_query: String,
    /// Texte de chaque version du document choisi (document, nombre de versions, textes).
    texts: Option<(String, usize, HashMap<u32, String>)>,
    texts_req: Option<(String, usize)>,
    texts_rx: Option<std::sync::mpsc::Receiver<(String, HashMap<u32, String>)>>,
    /// Résultat de la recherche dans le texte : (recherche, document, extrait par version).
    search_hits: Option<(String, String, HashMap<u32, String>)>,
    /// Filtres de la comparaison du texte : cacher texte, tableaux, images.
    hide: [bool; 3],
    /// Document à mettre à la corbeille (confirmation).
    trash_dialog: Option<String>,
    /// Historique exporté à importer à la place de celui du dossier (confirmation).
    import_dialog: Option<PathBuf>,
    notice: Option<(String, bool)>,
    /// L'écran d'accueil (les dossiers suivis) est affiché.
    show_home: bool,
    home: crate::home::Home,
    /// Thème clair (sinon sombre), retenu entre deux lancements.
    light: bool,
    theme_applied: bool,
    /// Fermeture demandée alors que des changements ne sont pas sauvegardés.
    close_dialog: bool,
    allow_close: bool,
    quit_after_save: bool,
    /// Vérification des mises à jour (en arrière-plan, au démarrage).
    update_rx: Option<std::sync::mpsc::Receiver<Result<gitword_update::Check, String>>>,
    update: Option<gitword_update::Update>,
    update_dialog: bool,
    /// Dernière recherche de mise à jour.
    update_checked: Option<Instant>,
    updating: Option<std::sync::mpsc::Receiver<String>>,
}

impl App {
    /// Cherche et télécharge une mise à jour, en arrière-plan.
    fn check_update(&mut self, ctx: &egui::Context) {
        let (tx, rx) = std::sync::mpsc::channel();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(gitword_update::check_and_download());
            c.request_repaint();
        });
        self.update_rx = Some(rx);
        self.update_checked = Some(Instant::now());
    }

    /// Documents modifiés que l'utilisateur voit : seulement le sien en mode « un document ».
    fn shown_changes(&self) -> usize {
        self.state.as_ref().map_or(0, |s| {
            s.status
                .iter()
                .filter(|(r, st)| {
                    **st != Status::Unchanged && self.only.as_ref().is_none_or(|o| o == *r)
                })
                .count()
        })
    }

    pub fn new(pending: Option<PathBuf>) -> Self {
        App {
            show_home: pending.is_none(),
            pending,
            home: crate::home::Home::load(),
            light: crate::home::config_dir()
                .and_then(|d| std::fs::read_to_string(d.join("theme.txt")).ok())
                .is_some_and(|t| t.trim() == "clair"),
            ..Default::default()
        }
    }

    fn open_folder(&mut self, ctx: &egui::Context, path: PathBuf, only: Option<String>) {
        self.show_home = false;
        self.folder = Some(path.clone());
        self.selected = only.clone();
        self.only = only;
        self.state = None;
        self.diff = None;
        self.left = None;
        self.right = None;
        self.auto_sides = true;
        self.pages.clear();
        self.notice = None;
        self.watch(ctx, &path);
        self.job = Some(jobs::analyse(ctx, path, self.only.clone(), false));
    }

    /// Ferme le dernier onglet : retour à l'accueil.
    fn close_document(&mut self) {
        self.watcher = None;
        self.folder = None;
        self.only = None;
        self.state = None;
        self.selected = None;
        self.diff = None;
        self.diff_job = None;
        self.left = None;
        self.right = None;
        self.from_folder = None;
        self.pages.clear();
        self.show_home = true;
    }

    /// Ouvre un seul document : son dossier est suivi sans les sous-dossiers (sauf s'il
    /// a déjà un historique complet), et seul ce document est affiché.
    fn open_document(&mut self, ctx: &egui::Context, file: PathBuf, from: Option<PathBuf>) {
        let (Some(dir), Some(name)) = (
            file.parent().map(|p| p.to_path_buf()),
            file.file_name().and_then(|n| n.to_str()).map(String::from),
        ) else {
            return;
        };
        if gitword_store::Store::open(&dir).is_none()
            && let Err(e) = gitword_core::make_flat(&dir)
        {
            self.notice = Some((format!("Impossible de préparer le dossier : {e}"), false));
            return;
        }
        // Un document déplacé hors de Git Word : on retrouve son historique à son ancienne place.
        let mut found = None;
        if let Some(old) = self.home.moved_from(&file) {
            match crate::home::take_history(&old, &file) {
                Ok(n) if n > 0 => {
                    self.home.moved(&old, &file);
                    self.tabs.retain(|(f, _)| *f != old);
                    found = Some((
                        format!(
                            "Historique retrouvé : {n} version{} reprise{} de « {} ».",
                            if n > 1 { "s" } else { "" },
                            if n > 1 { "s" } else { "" },
                            old.parent()
                                .map(|p| p.display().to_string())
                                .unwrap_or_default()
                        ),
                        true,
                    ));
                }
                Ok(_) => {}
                Err(e) => {
                    found = Some((format!("Historique non repris : {e}"), false));
                }
            }
        }
        self.home.remember(&file);
        match self.tabs.iter_mut().find(|(f, _)| *f == file) {
            Some(t) => t.1 = from.clone().or(t.1.take()),
            None => self.tabs.push((file.clone(), from.clone())),
        }
        self.from_folder = from.or_else(|| {
            self.tabs
                .iter()
                .find(|(f, _)| *f == file)
                .and_then(|t| t.1.clone())
        });
        // Seul ce document : l'analyse ne regarde que lui (son historique à lui seul).
        self.open_folder(ctx, dir, Some(name));
        if found.is_some() {
            self.notice = found;
        }
    }

    /// Surveille le dossier : un enregistrement dans Word relance l'analyse, sans relire
    /// tout le dossier à intervalle régulier.
    fn watch(&mut self, ctx: &egui::Context, path: &std::path::Path) {
        use notify::Watcher;
        let started = *self.started.get_or_insert_with(Instant::now);
        let touched = self.touched.clone();
        let c = ctx.clone();
        let w = notify::recommended_watcher(move |ev: notify::Result<notify::Event>| {
            let Ok(ev) = ev else { return };
            // Une simple lecture (par Git Word lui-même, l'antivirus, OneDrive…) n'est pas un
            // changement : sinon chaque lecture relancerait une analyse, sans fin.
            if matches!(ev.kind, notify::EventKind::Access(_)) {
                return;
            }
            let relevant = ev.paths.iter().any(|p| {
                !p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("~$"))
                    && !p
                        .components()
                        .any(|c| c.as_os_str() == gitword_core::STORE_DIR)
                    && p.extension().is_some_and(|e| {
                        let e = e.to_string_lossy().to_ascii_lowercase();
                        e == "docx" || e == "doc"
                    })
            });
            if relevant {
                let now = started.elapsed().as_millis().max(1) as u64;
                touched.store(now, Ordering::Relaxed);
                c.request_repaint_after(SETTLE);
            }
        });
        self.watcher = w.ok().and_then(|mut w| {
            let mode = if gitword_core::is_flat(path) {
                notify::RecursiveMode::NonRecursive
            } else {
                notify::RecursiveMode::Recursive
            };
            w.watch(path, mode).ok()?;
            Some(w)
        });
    }

    fn busy(&self) -> bool {
        self.job.as_ref().is_some_and(|j| !j.silent)
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(job) = &mut self.job {
            while let Ok(msg) = job.rx.try_recv() {
                match msg {
                    Msg::Progress(p) => job.progress = p,
                    Msg::Folder(r) => {
                        self.job = None;
                        self.last_check = Some(Instant::now());
                        match r {
                            Ok(state) => {
                                self.state = Some(state);
                                if let (Some(o), None) = (&self.only, &self.selected) {
                                    self.selected = Some(o.clone());
                                }
                                self.error = None;
                                self.refresh_diff_if_needed(ctx);
                            }
                            Err(e) => self.error = Some(e),
                        }
                        break;
                    }
                    Msg::Summary(text) => {
                        self.job = None;
                        if let (Some(name), Some(f)) =
                            (self.save_after_summary.take(), self.folder.clone())
                        {
                            // Le commentaire de la version dit tout seul ce qui a changé.
                            self.job =
                                Some(jobs::save(ctx, f, name, text, None, self.only.clone()));
                        } else if self.save_comment.trim().is_empty() {
                            self.save_comment = text;
                        } else {
                            self.save_comment = format!("{}\n{text}", self.save_comment.trim_end());
                        }
                        break;
                    }
                    Msg::Exported(r) => {
                        self.job = None;
                        let ok = r.is_ok();
                        self.notice =
                            Some((r.unwrap_or_else(|e| format!("Échec de l'export : {e}")), ok));
                        break;
                    }
                    Msg::Saved(r) | Msg::Restored(r) => {
                        self.job = None;
                        let ok = r.is_ok();
                        self.notice = Some((r.unwrap_or_else(|e| format!("Échec : {e}")), ok));
                        if ok && self.quit_after_save {
                            self.allow_close = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if ok {
                            self.save_name.clear();
                            self.save_comment.clear();
                            // Les côtés comparés dépendent des sauvegardes : on les recalcule.
                            self.left = None;
                            self.right = None;
                            self.diff_stamp = None;
                        }
                        if let Some(f) = self.folder.clone() {
                            self.job = Some(jobs::analyse(ctx, f, self.only.clone(), true));
                        }
                        break;
                    }
                    Msg::Diff(_) | Msg::Pages(_) => {}
                }
            }
        }
        if let Some(job) = &mut self.diff_job {
            while let Ok(msg) = job.rx.try_recv() {
                match msg {
                    Msg::Progress(p) => job.progress = p,
                    Msg::Diff(r) => match r {
                        // Le texte est prêt ; les pages suivent.
                        Ok(d) => {
                            self.diff = Some(d);
                            self.diff_error = None;
                        }
                        Err(e) => {
                            self.diff_job = None;
                            self.diff = None;
                            self.diff_error = Some(e);
                            break;
                        }
                    },
                    Msg::Pages(r) => {
                        self.diff_job = None;
                        match r {
                            Ok(p) => self.pages.set(p),
                            Err(e) => self.pages_error = Some(e),
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    fn versions(&self) -> &[Version] {
        self.state.as_ref().map_or(&[], |s| s.versions.as_slice())
    }

    /// Le document `rel` dans une sauvegarde, en suivant ses anciens noms.
    fn entry<'a>(&self, rel: &str, v: &'a Version) -> Option<&'a gitword_store::FileEntry> {
        match &self.state {
            Some(s) => s.meta.entry_in(rel, v),
            None => v.files.get(rel),
        }
    }

    fn status_of(&self, rel: &str) -> Status {
        self.state
            .as_ref()
            .and_then(|s| s.status.get(rel).copied())
            .unwrap_or(Status::Unchanged)
    }

    /// Ce qu'on compare par défaut : la dernière sauvegarde avec le document actuel s'il a changé,
    /// sinon le dernier changement enregistré.
    fn default_sides(&self, rel: &str) -> (Side, Side) {
        let versions = self.versions();
        let Some(latest) = versions.first() else {
            return (Side::Now, Side::Now);
        };
        match self.status_of(rel) {
            Status::Unchanged => {
                let current = self.entry(rel, latest).map(|e| e.hash.clone());
                let older = versions
                    .iter()
                    .skip(1)
                    .find(|v| self.entry(rel, v).map(|e| e.hash.clone()) != current);
                match older {
                    Some(o) => (Side::Saved(o.id), Side::Saved(latest.id)),
                    None => (Side::Saved(latest.id), Side::Now),
                }
            }
            _ => (Side::Saved(latest.id), Side::Now),
        }
    }

    fn start_diff(&mut self, ctx: &egui::Context) {
        self.pages.clear();
        self.refresh_diff(ctx);
    }

    /// Recalcule la comparaison en laissant l'ancienne à l'écran jusqu'à l'arrivée de la nouvelle.
    fn refresh_diff(&mut self, ctx: &egui::Context) {
        let (Some(folder), Some(rel), Some(l), Some(r)) =
            (&self.folder, &self.selected, self.left, self.right)
        else {
            return;
        };
        self.diff_stamp = stamp(&folder.join(rel));
        self.pages_error = None;
        self.diff_job = Some(jobs::diff(
            ctx,
            folder.clone(),
            rel.clone(),
            l,
            r,
            self.versions().to_vec(),
        ));
    }

    /// Après une analyse : met la comparaison à jour si le document a bougé ou si les côtés ont changé.
    fn refresh_diff_if_needed(&mut self, ctx: &egui::Context) {
        let (Some(folder), Some(rel)) = (&self.folder, self.selected.clone()) else {
            return;
        };
        let (l, r) = self.default_sides(&rel);
        let auto_changed = self.auto_sides && (self.left, self.right) != (Some(l), Some(r));
        if self.left.is_none() || self.right.is_none() || auto_changed {
            self.left = Some(l);
            self.right = Some(r);
            self.auto_sides = true;
            // On garde les pages à l'écran jusqu'à l'arrivée des nouvelles : pas de flash.
            self.refresh_diff(ctx);
            return;
        }
        let uses_now = self.left == Some(Side::Now) || self.right == Some(Side::Now);
        if uses_now && stamp(&folder.join(&rel)) != self.diff_stamp {
            self.refresh_diff(ctx);
        }
    }

    /// Demande où enregistrer, puis lance l'export.
    fn start_export(
        &mut self,
        ctx: &egui::Context,
        folder: &std::path::Path,
        rel: &str,
        kind: jobs::ExportKind,
        side: Side,
        review: bool,
    ) {
        let version = match side {
            Side::Saved(id) => self.versions().iter().find(|v| v.id == id).cloned(),
            Side::Now => None,
        };
        let ext = if kind == jobs::ExportKind::Pdf {
            "pdf"
        } else {
            "docx"
        };
        let suffix = if review {
            "_Relecture"
        } else if kind == jobs::ExportKind::Tracked {
            "_Suivi-des-modifications"
        } else {
            ""
        };
        let name = jobs::export_name(rel, version.as_ref(), suffix, ext);
        let start_dir = folder
            .join(rel)
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default();
        let Some(dest) = rfd::FileDialog::new()
            .set_directory(start_dir)
            .set_file_name(name)
            .add_filter(if ext == "pdf" { "PDF" } else { "Word" }, &[ext])
            .save_file()
        else {
            return;
        };
        self.job = Some(if review {
            match self.pages.review_laid(rel) {
                Some(laid) => jobs::export_review(ctx, laid, dest),
                None => return,
            }
        } else if kind == jobs::ExportKind::Tracked {
            let (l, r) = self.default_sides(rel);
            let sides = (self.left.unwrap_or(l), self.right.unwrap_or(r));
            jobs::export_tracked(
                ctx,
                folder.to_path_buf(),
                rel.to_string(),
                sides,
                self.versions().to_vec(),
                dest,
            )
        } else {
            jobs::export(
                ctx,
                folder.to_path_buf(),
                rel.to_string(),
                side,
                self.versions().to_vec(),
                kind,
                dest,
            )
        });
    }

    /// Rappel doux d'enregistrer une version : beaucoup de paragraphes changés depuis la
    /// dernière, ou dernière version ancienne alors que le document a bougé.
    fn save_nudge(&self) -> Option<String> {
        let state = self.state.as_ref()?;
        if !state.tracked || self.shown_changes() == 0 {
            return None;
        }
        let latest = state.versions.first()?;
        let changed = self
            .diff
            .as_ref()
            .filter(|d| {
                Some(&d.rel) == self.selected.as_ref()
                    && d.left == Side::Saved(latest.id)
                    && d.right == Side::Now
            })
            .map_or(0, |d| {
                d.rows
                    .iter()
                    .filter(|r| {
                        matches!(
                            r,
                            gitword_diff::Row::Added(_)
                                | gitword_diff::Row::Removed(_)
                                | gitword_diff::Row::Changed { .. }
                        )
                    })
                    .count()
            });
        let days = (chrono::Utc::now().timestamp() - latest.created) / 86_400;
        if changed >= NUDGE_PARAGRAPHS {
            Some(format!(
                "Beaucoup de changements depuis la dernière version ({changed} paragraphes). \
                 Pense à en enregistrer une."
            ))
        } else if days >= NUDGE_DAYS {
            Some(format!(
                "Ta dernière version date de {days} jours. Pense à en enregistrer une."
            ))
        } else {
            None
        }
    }

    /// Recherche de `q` dans le texte de chaque version du document choisi. Le texte des
    /// versions est lu une fois, hors de la fenêtre. Vrai tant que cette lecture est en cours.
    fn refresh_text_search(&mut self, ctx: &egui::Context, q: &str) -> bool {
        if let Some(rx) = &self.texts_rx
            && let Ok((rel, map)) = rx.try_recv()
        {
            let n = self.texts_req.take().map_or(0, |r| r.1);
            self.texts = Some((rel, n, map));
            self.texts_rx = None;
            self.search_hits = None;
        }
        let (Some(rel), Some(folder)) = (self.selected.clone(), self.folder.clone()) else {
            return false;
        };
        if q.chars().count() < 2 {
            return false;
        }
        let n = self.versions().len();
        let ready = self.texts.as_ref().is_some_and(|t| t.0 == rel && t.1 == n);
        if !ready {
            if self.texts_req.as_ref() != Some(&(rel.clone(), n)) {
                self.texts_req = Some((rel.clone(), n));
                self.texts_rx = Some(jobs::version_texts(
                    ctx,
                    folder,
                    rel,
                    self.versions().to_vec(),
                ));
            }
            return true;
        }
        let fresh = self
            .search_hits
            .as_ref()
            .is_some_and(|h| h.0 == q && h.1 == rel);
        if !fresh && let Some((_, _, texts)) = &self.texts {
            let hits = texts
                .iter()
                .filter_map(|(id, t)| snippet(t, q).map(|s| (*id, s)))
                .collect();
            self.search_hits = Some((q.to_string(), rel, hits));
        }
        false
    }

    /// « Enregistrer une version » (bouton ou Ctrl+S) : commence le suivi, ou enregistre une
    /// version dont le commentaire résume les changements.
    fn start_save(&mut self, ctx: &egui::Context) {
        let (Some(state), Some(f)) = (&self.state, self.folder.clone()) else {
            return;
        };
        if self.busy() || (state.tracked && self.shown_changes() == 0) {
            return;
        }
        if !state.tracked {
            self.job = Some(jobs::save(
                ctx,
                f,
                "Première version".to_string(),
                String::new(),
                None,
                self.only.clone(),
            ));
            return;
        }
        let name = if self.save_name.trim().is_empty() {
            default_save_name()
        } else {
            self.save_name.trim().to_string()
        };
        // D'abord le résumé des changements, qui devient le commentaire.
        let job = jobs::summarize(
            ctx,
            f,
            state.status.clone(),
            state.meta.clone(),
            state.versions.first().cloned(),
        );
        self.save_after_summary = Some(name);
        self.job = Some(job);
    }

    /// Raccourcis clavier : Ctrl+S enregistre une version, Alt+↓ / Alt+↑ passent d'un
    /// changement à l'autre, Ctrl+O ouvre un document, Échap ferme la fenêtre ouverte.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        let dialog_open = self.tag_dialog.is_some()
            || self.restore_dialog.is_some()
            || self.rename_dialog.is_some()
            || self.trash_dialog.is_some()
            || self.import_dialog.is_some()
            || self.close_dialog
            || self.update_dialog;
        if dialog_open {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                self.tag_dialog = None;
                self.restore_dialog = None;
                self.rename_dialog = None;
                self.trash_dialog = None;
                self.import_dialog = None;
                self.close_dialog = false;
                self.quit_after_save = false;
                self.update_dialog = false;
            }
            return;
        }
        if ctx.input_mut(|i| i.consume_shortcut(&OPEN_KEY))
            && !self.busy()
            && let Some(path) = pick_word()
        {
            self.open_document(ctx, path, None);
        }
        if self.show_home || self.folder.is_none() {
            return;
        }
        if ctx.input_mut(|i| i.consume_shortcut(&SAVE_KEY)) {
            self.start_save(ctx);
        }
        if !self.text_mode {
            if ctx.input_mut(|i| i.consume_shortcut(&NEXT_KEY)) {
                self.pages.next_change();
            }
            if ctx.input_mut(|i| i.consume_shortcut(&PREV_KEY)) {
                self.pages.prev_change();
            }
        }
    }

    fn version_label(&self, side: Side) -> String {
        match side {
            Side::Now => "Maintenant (dans le dossier)".to_string(),
            Side::Saved(id) => self
                .versions()
                .iter()
                .find(|v| v.id == id)
                .map(version_label)
                .unwrap_or_else(|| format!("Sauvegarde {id}")),
        }
    }
}

/// Un extrait du texte autour de la première occurrence de `q` (déjà en minuscules).
fn snippet(text: &str, q: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let at = lower.find(q)?;
    // Les minuscules gardent presque toujours la longueur ; sinon on montre l'extrait en minuscules.
    let src = if lower.len() == text.len() && text.is_char_boundary(at) {
        text
    } else {
        lower.as_str()
    };
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    let pos = chars.iter().position(|(i, _)| *i >= at).unwrap_or(0);
    let qlen = q.chars().count();
    let from = pos.saturating_sub(40);
    let to = (pos + qlen + 60).min(chars.len());
    let mut out: String = chars[from..to]
        .iter()
        .map(|(_, c)| if *c == '\n' { ' ' } else { *c })
        .collect();
    out = out.trim().to_string();
    if from > 0 {
        out.insert(0, '…');
    }
    if to < chars.len() {
        out.push('…');
    }
    Some(out)
}

fn stamp(path: &std::path::Path) -> Option<(u64, i128)> {
    std::fs::metadata(path)
        .ok()
        .map(|m| (m.len(), gitword_store::mtime_of(&m)))
}

fn version_label(v: &Version) -> String {
    let mut s = String::new();
    if let Some(t) = &v.tag {
        s.push_str(t);
        if v.name != *t {
            s.push_str(" · ");
            s.push_str(&v.name);
        }
    } else {
        s.push_str(&v.name);
    }
    let d = date(v.created);
    // « Sauvegarde du 11/12/2026 12:14 » contient déjà sa date.
    if !v.name.contains(&d) {
        s.push_str(" — ");
        s.push_str(&d);
    }
    s
}

/// La version installée (celle de Velopack), sinon celle du code.
fn app_version() -> &'static str {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| {
        gitword_update::current_version().unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
    })
}

fn date(secs: i64) -> String {
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%d/%m/%Y %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// « il y a 3 jours », comme dans un historique Git.
/// Demande un document Word à ouvrir.
/// Un onglet de document dans la barre du haut : (le nom, la croix pour le fermer).
fn doc_tab(ui: &mut egui::Ui, i: usize, name: &str, on: bool) -> (egui::Response, egui::Response) {
    let font = egui::FontId::proportional(14.5);
    let color = if on {
        ORANGE_DARK
    } else {
        ui.visuals().text_color()
    };
    let mut job = egui::text::LayoutJob::simple_singleline(name.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(190.0);
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let size = Vec2::new(10.0 + 18.0 + 6.0 + galley.size().x + 4.0 + 22.0 + 4.0, 32.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let x_rect = egui::Rect::from_min_size(
        egui::pos2(rect.max.x - 26.0, rect.min.y),
        Vec2::new(26.0, rect.height()),
    );
    let main_rect = egui::Rect::from_min_max(rect.min, egui::pos2(x_rect.min.x, rect.max.y));
    let id = ui.make_persistent_id(("onglet", i));
    let main = ui
        .interact(main_rect, id.with("doc"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let x = ui
        .interact(x_rect, id.with("fermer"), egui::Sense::click())
        .on_hover_text("Fermer");
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let (fill, stroke) = if on {
            (ORANGE.gamma_multiply(0.10), ORANGE.gamma_multiply(0.6))
        } else if main.hovered() || x.hovered() {
            (
                ui.visuals().widgets.hovered.weak_bg_fill,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            )
        } else {
            (
                Color32::TRANSPARENT,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            )
        };
        p.rect(
            rect,
            8.0,
            fill,
            egui::Stroke::new(1.0, stroke),
            egui::StrokeKind::Inside,
        );
        let icon_color = if on {
            ORANGE
        } else {
            ui.visuals().weak_text_color()
        };
        crate::icons::paint(
            p,
            egui::pos2(rect.min.x + 19.0, rect.center().y),
            crate::icons::Icon::File,
            icon_color,
            Color32::TRANSPARENT,
        );
        p.galley(
            egui::pos2(rect.min.x + 34.0, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        let c = x_rect.center();
        if x.hovered() {
            p.circle_filled(c, 9.0, ui.visuals().widgets.hovered.bg_fill);
        }
        let xc = if x.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        let s = egui::Stroke::new(1.4, xc);
        p.line_segment([c + Vec2::new(-3.5, -3.5), c + Vec2::new(3.5, 3.5)], s);
        p.line_segment([c + Vec2::new(-3.5, 3.5), c + Vec2::new(3.5, -3.5)], s);
    }
    (main, x)
}

fn pick_word() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Quel document Word suivre ?")
        .add_filter("Word", &["docx"])
        .pick_file()
}

pub fn ago(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        0..60 => "à l'instant".into(),
        60..3600 => format!("il y a {} min", secs / 60),
        3600..7200 => "il y a 1 heure".into(),
        7200..86400 => format!("il y a {} heures", secs / 3600),
        86400..172800 => "hier".into(),
        _ if secs < 31 * 86400 => format!("il y a {} jours", secs / 86400),
        _ if secs < 62 * 86400 => "le mois dernier".into(),
        _ => format!("il y a {} mois", secs / (30 * 86400)),
    }
}

/// Bascule « Simple | Avancé ». Renvoie vrai si elle a changé.
fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.18))
        .corner_radius(8.0)
        .inner_margin(Vec2::new(6.0, 1.0))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .size(11.0)
                        .family(crate::theme::strong_family())
                        .color(color),
                )
                .extend(),
            );
        });
}

impl eframe::App for App {
    /// À la fermeture, une mise à jour téléchargée s'installe toute seule.
    fn on_exit(&mut self) {
        if let Some(u) = &self.update
            && self.updating.is_none()
        {
            gitword_update::apply_on_exit(u);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let started = Instant::now();
        let t0 = Instant::now();
        self.poll(ui.ctx());
        let polled = t0.elapsed().as_millis();
        self.frame(ui);
        if polled > 8 && std::env::var_os("GITWORD_DEBUG").is_some() {
            eprintln!("messages lents : {polled} ms");
        }
        if std::env::var_os("GITWORD_DEBUG").is_some() && started.elapsed().as_millis() > 8 {
            eprintln!("image lente : {} ms", started.elapsed().as_millis());
        }
    }
}

impl App {
    fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.theme_applied {
            // Une seule fois au démarrage : vérifier les mises à jour.
            self.check_update(&ctx);
            ctx.set_theme(if self.light {
                egui::Theme::Light
            } else {
                egui::Theme::Dark
            });
            self.theme_applied = true;
        }
        // Rappel : des changements ne sont pas sauvegardés.
        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close
            && self.state.as_ref().is_some_and(|s| s.tracked)
            && self.shown_changes() > 0
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_dialog = true;
        }
        if let Some(path) = self.pending.take() {
            if path.is_dir() {
                self.home.open_folder(&path);
            } else if path.is_file() {
                self.open_document(&ctx, path, None);
            }
        }
        // Un document Word lâché sur la fenêtre s'ouvre, où qu'on soit.
        if let Some(p) = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .find(|p| crate::home::is_word(p))
        }) && !self.busy()
        {
            self.open_document(&ctx, p, None);
        }
        self.shortcuts(&ctx);
        if let Some(rx) = &self.update_rx
            && let Ok(r) = rx.try_recv()
        {
            self.update_rx = None;
            if let Ok(gitword_update::Check::Available(u)) = r {
                self.notice = Some((
                    format!(
                        "Mise à jour {} téléchargée : elle s'installera à la fermeture.",
                        u.version
                    ),
                    true,
                ));
                self.update = Some(u);
            }
        }
        // Revérifie de temps en temps : une version publiée pendant qu'on travaille arrive aussi.
        if self.update.is_none()
            && self.update_rx.is_none()
            && self
                .update_checked
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(3 * 3600))
        {
            self.check_update(&ctx);
        }
        if let Some(rx) = &self.updating
            && let Ok(err) = rx.try_recv()
        {
            self.updating = None;
            self.notice = Some((format!("Mise à jour impossible : {err}"), false));
        }

        // Vérification silencieuse régulière : on voit les changements faits dans Word.
        if self.job.is_none()
            && let (Some(folder), Some(t)) = (&self.folder, self.last_check)
        {
            let touched = self.touched.load(Ordering::Relaxed);
            let now = self.started.map_or(0, |s| s.elapsed().as_millis() as u64);
            let settled = touched > 0 && now.saturating_sub(touched) >= SETTLE.as_millis() as u64;
            // Sans surveillance (dossier réseau…), on revérifie plus souvent.
            let every = if self.watcher.is_some() {
                REFRESH_EVERY
            } else {
                Duration::from_secs(5)
            };
            // Word (et l'enregistrement automatique de OneDrive) écrit souvent : au plus une
            // analyse toutes les quelques secondes.
            let calm = t.elapsed() >= MIN_BETWEEN;
            if (settled && calm) || t.elapsed() >= every {
                self.touched.store(0, Ordering::Relaxed);
                self.job = Some(jobs::analyse(&ctx, folder.clone(), self.only.clone(), true));
            } else if touched > 0 {
                ctx.request_repaint_after(SETTLE.max(MIN_BETWEEN.saturating_sub(t.elapsed())));
            } else {
                ctx.request_repaint_after(every - t.elapsed().min(every));
            }
        }

        self.top_bar(ui, &ctx);
        self.status_bar(ui);
        if self.show_home || self.folder.is_none() {
            let busy = self.busy();
            let mut action = None;
            egui::CentralPanel::default().show(ui, |ui| {
                action = self.home.show(ui, busy);
            });
            match action {
                Some(crate::home::Action::Open(p, dir)) => {
                    self.open_document(&ctx, p, dir);
                }
                Some(crate::home::Action::Pick) => {
                    if let Some(p) = pick_word() {
                        self.open_document(&ctx, p, None);
                    }
                }
                Some(crate::home::Action::PickFolder) => {
                    if let Some(d) = rfd::FileDialog::new()
                        .set_title("Quel dossier de documents Word ?")
                        .pick_folder()
                    {
                        self.home.open_folder(&d);
                    }
                }
                Some(crate::home::Action::Notice(text, ok)) => {
                    self.notice = Some((text, ok));
                }
                Some(crate::home::Action::Pdf(paths)) => {
                    // Un dossier coché donne tous ses documents Word.
                    let mut docs = Vec::new();
                    for p in paths {
                        if p.is_dir() {
                            docs.extend(crate::home::word_files(&p));
                        } else {
                            docs.push(p);
                        }
                    }
                    if !docs.is_empty()
                        && let Some(dest) = rfd::FileDialog::new()
                            .set_title("Où enregistrer les PDF ?")
                            .pick_folder()
                    {
                        self.job = Some(jobs::pdfs(&ctx, docs, dest));
                    }
                }
                None => {}
            }
            self.dialogs(&ctx);
            return;
        }
        if self.folder.is_some() && self.state.is_some() {
            self.left_panel(ui, &ctx);
        }
        let canvas = egui::Frame::central_panel(ui.style()).fill(if ui.visuals().dark_mode {
            Color32::from_rgb(0x15, 0x14, 0x13)
        } else {
            Color32::from_rgb(0xec, 0xea, 0xe6)
        });
        egui::CentralPanel::default()
            .frame(canvas)
            .show(ui, |ui| self.central(ui, &ctx));
        self.dialogs(&ctx);
    }
}

impl App {
    /// Change de thème et s'en souvient.
    fn toggle_theme(&mut self, ctx: &egui::Context) {
        self.light = !self.light;
        ctx.set_theme(if self.light {
            egui::Theme::Light
        } else {
            egui::Theme::Dark
        });
        if let Some(d) = crate::home::config_dir() {
            let _ = std::fs::create_dir_all(&d);
            let _ = std::fs::write(
                d.join("theme.txt"),
                if self.light { "clair" } else { "sombre" },
            );
        }
    }

    /// Petit bouton lune / soleil.
    fn theme_button(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use crate::icons::Icon;
        let (r, resp) = ui.allocate_exact_size(Vec2::splat(32.0), egui::Sense::click());
        if resp.hovered() {
            ui.painter()
                .rect_filled(r, 8.0, ui.visuals().widgets.hovered.weak_bg_fill);
        }
        crate::icons::paint(
            ui.painter(),
            r.center(),
            if self.light { Icon::Moon } else { Icon::Sun },
            Color32::from_rgb(0xd9, 0x77, 0x06),
            ui.visuals().window_fill,
        );
        if resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.toggle_theme(ctx);
        }
    }

    /// L'unique barre du haut : logo, document ouvert (un clic pour en ouvrir un autre),
    /// mise à jour et thème.
    fn top_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use crate::icons::Icon;
        let bar = egui::Frame::new()
            .fill(ui.visuals().window_fill)
            .inner_margin(egui::Margin::symmetric(12, 0))
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke);
        egui::Panel::top("barre")
            .exact_size(50.0)
            .frame(bar)
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    let home = ui
                        .scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
                            ui.horizontal(|ui| {
                                logo(ui, 26.0);
                                ui.spacing_mut().item_spacing.x = 4.0;
                                // Non sélectionnables : un clic sur le nom ramène aussi à l'accueil.
                                ui.add(
                                    egui::Label::new(crate::theme::strong("Git", 17.0))
                                        .selectable(false),
                                );
                                ui.add(
                                    egui::Label::new(
                                        crate::theme::strong("Word", 17.0).color(ORANGE),
                                    )
                                    .selectable(false),
                                );
                            });
                        })
                        .response
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if home.clicked() {
                        self.show_home = true;
                    }
                    ui.add_space(16.0);

                    if self.folder.is_none() {
                        // Rien d'ouvert : l'accueil a déjà son gros bouton.
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            self.theme_button(ui, ctx);
                        });
                        return;
                    }
                    let mut pick = 0;
                    let chip = if self.only.is_some() && !self.tabs.is_empty() {
                        // Les documents ouverts, en onglets. Un clic sur un autre onglet y passe ;
                        // un clic sur l'onglet actif ouvre le menu ; la croix le ferme.
                        let current = match (&self.folder, &self.only) {
                            (Some(f), Some(o)) => Some(f.join(o)),
                            _ => None,
                        };
                        let busy = self.busy();
                        let mut switch = None;
                        let mut close = None;
                        let mut active = None;
                        let room = (ui.available_width() - 260.0).max(160.0);
                        egui::ScrollArea::horizontal()
                            .id_salt("onglets")
                            .max_width(room)
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                            )
                            .show(ui, |ui| {
                                ui.horizontal_centered(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    for (i, (file, _)) in self.tabs.iter().enumerate() {
                                        let on = current.as_ref() == Some(file);
                                        let name = file
                                            .file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_default();
                                        let (main, x) =
                                            doc_tab(ui, i, &name, on && !self.show_home);
                                        let main = main.on_hover_text(file.display().to_string());
                                        if on {
                                            if self.show_home {
                                                if main.clicked() {
                                                    self.show_home = false;
                                                }
                                            } else {
                                                active = Some(main);
                                            }
                                        } else if main.clicked() && !busy {
                                            switch = Some(i);
                                        }
                                        if x.clicked() && !busy {
                                            close = Some(i);
                                        }
                                    }
                                });
                            });
                        if crate::icons::button(
                            ui,
                            Icon::Plus,
                            ORANGE,
                            "Ouvrir un autre document Word",
                        )
                        .clicked()
                            && !busy
                        {
                            pick = 1;
                        }
                        if let Some(i) = switch {
                            let (file, from) = self.tabs[i].clone();
                            self.open_document(ctx, file, from);
                        }
                        if let Some(i) = close {
                            let was_on = current.as_ref() == Some(&self.tabs[i].0);
                            self.tabs.remove(i);
                            if was_on {
                                match self
                                    .tabs
                                    .get(i.min(self.tabs.len().saturating_sub(1)))
                                    .cloned()
                                {
                                    Some((file, from)) => self.open_document(ctx, file, from),
                                    None => self.close_document(),
                                }
                            }
                        }
                        match active {
                            Some(r) => r,
                            None => ui.allocate_response(Vec2::ZERO, egui::Sense::hover()),
                        }
                    } else {
                        // Pastille : le document (ou dossier) ouvert ; un clic ouvre le menu.
                        let (icon, name) = match (&self.folder, &self.only) {
                            (Some(_), Some(o)) => (
                                Icon::File,
                                match &self.from_folder {
                                    Some(d) => format!(
                                        "{} › {o}",
                                        d.file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_default()
                                    ),
                                    None => o.clone(),
                                },
                            ),
                            (Some(f), None) => (
                                Icon::Folder,
                                f.file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| f.display().to_string()),
                            ),
                            (None, _) => (Icon::Home, "Ouvrir…".to_string()),
                        };
                        let icon = if self.show_home { Icon::Home } else { icon };
                        let on = self.folder.is_some() && !self.show_home;
                        let chip = egui::Frame::new()
                            .fill(if on {
                                ORANGE.gamma_multiply(0.10)
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(egui::Stroke::new(1.0, ORANGE.gamma_multiply(0.6)))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (r, _) = ui.allocate_exact_size(
                                        Vec2::splat(20.0),
                                        egui::Sense::hover(),
                                    );
                                    crate::icons::paint(
                                        ui.painter(),
                                        r.center(),
                                        icon,
                                        ORANGE,
                                        Color32::TRANSPARENT,
                                    );
                                    ui.label(crate::theme::strong(name, 15.0).color(ORANGE_DARK));
                                });
                            })
                            .response;
                        ui.interact(
                            chip.rect,
                            ui.make_persistent_id("pastille"),
                            egui::Sense::click(),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                    };
                    egui::Popup::menu(&chip).show(|ui| {
                        if self.folder.is_some() && self.show_home {
                            if ui.button("Revenir au document").clicked() {
                                self.show_home = false;
                            }
                            ui.separator();
                        }
                        if ui.button("Ouvrir un autre document Word…").clicked() {
                            pick = 1;
                        }
                        if let Some(d) = &self.from_folder
                            && ui
                                .button(format!(
                                    "Revenir au dossier « {} »",
                                    d.file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_default()
                                ))
                                .clicked()
                        {
                            self.home.open_folder(&d.clone());
                            self.show_home = true;
                        }
                        if ui.button("Accueil").clicked() {
                            self.home.close_folder();
                            self.show_home = true;
                        }
                        let tracked = self.state.as_ref().is_some_and(|s| s.tracked);
                        if tracked && !self.busy() {
                            ui.separator();
                            if ui
                                .button("Marquer une version officielle (ex. 2.0)…")
                                .clicked()
                            {
                                self.tag_dialog = Some(TagDialog {
                                    text: next_tag(self.versions()),
                                });
                            }
                        }
                        if self.folder.is_some() && !self.show_home && !self.busy() {
                            ui.separator();
                            if tracked
                                && ui
                                    .button("Copier l'historique dans un fichier…")
                                    .on_hover_text(
                                        "Un seul fichier .zip avec toutes les versions, à garder \
                                         ailleurs (clé USB, autre disque) au cas où.",
                                    )
                                    .clicked()
                            {
                                pick = 2;
                            }
                            if ui
                                .button("Reprendre un historique copié…")
                                .on_hover_text(
                                    "Remet les versions d'un fichier .zip créé avec « Copier \
                                     l'historique ».",
                                )
                                .clicked()
                            {
                                pick = 3;
                            }
                        }
                    });
                    if pick == 2
                        && let Some(f) = self.folder.clone()
                    {
                        let doc = self.only.clone().unwrap_or_else(|| {
                            f.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        });
                        let stem = doc.rsplit_once('.').map_or(doc.as_str(), |(s, _)| s);
                        if let Some(dest) = rfd::FileDialog::new()
                            .set_title("Où copier l'historique ?")
                            .add_filter("Historique Git Word", &["zip"])
                            .set_file_name(format!(
                                "{stem} - historique {}.zip",
                                chrono::Local::now().format("%Y-%m-%d")
                            ))
                            .save_file()
                        {
                            self.job = Some(jobs::export_history(ctx, f, dest));
                        }
                    }
                    if pick == 3
                        && self.folder.is_some()
                        && let Some(src) = rfd::FileDialog::new()
                            .set_title("Choisis un historique copié (.zip)")
                            .add_filter("Historique Git Word", &["zip"])
                            .pick_file()
                    {
                        if self.state.as_ref().is_some_and(|s| s.tracked) {
                            self.import_dialog = Some(src);
                        } else if let Some(f) = self.folder.clone() {
                            self.job = Some(jobs::import_history(ctx, f, src));
                        }
                    }
                    if pick == 1
                        && let Some(path) = pick_word()
                    {
                        self.open_document(ctx, path, None);
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.theme_button(ui, ctx);
                        if self.updating.is_some() {
                            ui.spinner();
                            ui.label("Installation de la mise à jour…");
                        } else if let Some(u) = &self.update
                            && ui
                                .add(
                                    egui::Button::new(
                                        crate::theme::strong(
                                            format!("Redémarrer pour la {}", u.version),
                                            14.0,
                                        )
                                        .color(Color32::WHITE),
                                    )
                                    .fill(ORANGE),
                                )
                                .clicked()
                        {
                            self.update_dialog = true;
                        }
                    });
                });
            });
    }

    /// Barre du bas, discrète : tâche en cours et messages seulement.
    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::new()
            .fill(ui.visuals().window_fill)
            .inner_margin(egui::Margin::symmetric(14, 4))
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke);
        let green = Color32::from_rgb(0x16, 0xa3, 0x4a);
        let red = Color32::from_rgb(0xdc, 0x26, 0x26);
        egui::Panel::bottom("etat").frame(frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                if let Some(job) = &self.job
                    && !job.silent
                {
                    ui.spinner();
                    ui.label(&job.progress);
                }
                if let Some((text, ok)) = &self.notice {
                    ui.label(RichText::new(text).color(if *ok { green } else { red }));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("Git Word {}", app_version()))
                            .small()
                            .weak(),
                    );
                });
            });
        });
    }

    /// Le panneau de gauche, façon Git : état, un gros bouton, puis l'historique.
    fn left_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let side = egui::Frame::new()
            .fill(ui.visuals().window_fill)
            .inner_margin(egui::Margin::symmetric(14, 6))
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke);
        egui::Panel::left("gauche")
            .default_size(300.0)
            .min_size(240.0)
            .frame(side)
            .show(ui, |ui| {
                ui.add_space(8.0);
                let Some(state) = &self.state else { return };
                let tracked = state.tracked;
                let changes = self.shown_changes();

                // État, sur une ligne.
                let green = Color32::from_rgb(0x16, 0xa3, 0x4a);
                let (color, text) = if !tracked {
                    (ORANGE_DARK, "Pas encore suivi".to_string())
                } else if changes == 0 {
                    (green, "✔ Tout est enregistré".to_string())
                } else if self.only.is_some() {
                    (
                        ORANGE_DARK,
                        "● Modifié depuis la dernière version".to_string(),
                    )
                } else if changes == 1 {
                    (ORANGE_DARK, "● 1 document modifié".to_string())
                } else {
                    (ORANGE_DARK, format!("● {changes} documents modifiés"))
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(text).color(color).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Label::new(RichText::new("↻").size(16.0))
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            self.touched.store(1, Ordering::Relaxed);
                        }
                    });
                });
                if let Some(nudge) = self.save_nudge() {
                    ui.add(
                        egui::Label::new(RichText::new(nudge).small().color(ORANGE_DARK)).wrap(),
                    );
                }
                ui.add_space(8.0);

                // Nom facultatif, puis le gros bouton.
                let mut enter = false;
                if tracked {
                    let field = ui.add_enabled(
                        changes > 0,
                        egui::TextEdit::singleline(&mut self.save_name)
                            .hint_text("Nom de la version (facultatif)")
                            .desired_width(f32::INFINITY),
                    );
                    enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.add_space(4.0);
                }
                let label = if tracked {
                    "Enregistrer une version"
                } else {
                    "Commencer le suivi"
                };
                let enabled = (!tracked || changes > 0) && !self.busy();
                let button =
                    egui::Button::new(crate::theme::strong(label, 15.0).color(Color32::WHITE))
                        .fill(ORANGE)
                        .corner_radius(8.0)
                        .min_size(Vec2::new(ui.available_width(), 40.0));
                let r = ui
                    .add_enabled(enabled, button)
                    .on_hover_text(format!("Raccourci : {}", shortcut_text(ctx, &SAVE_KEY)));
                if r.clicked() || (enter && enabled) {
                    self.start_save(ctx);
                }
                ui.add_space(12.0);

                if tracked {
                    self.history_list(ui, ctx);
                }
            });
    }

    fn history_list(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let trashed = self.state.as_ref().map(|s| s.trashed()).unwrap_or_default();
        if !trashed.is_empty() {
            let mut back = None;
            egui::CollapsingHeader::new(
                RichText::new(format!("CORBEILLE ({})", trashed.len()))
                    .small()
                    .strong()
                    .weak(),
            )
            .id_salt("corbeille")
            .show(ui, |ui| {
                for rel in &trashed {
                    ui.horizontal(|ui| {
                        let name = rel.rsplit('/').next().unwrap_or(rel);
                        ui.add(egui::Label::new(name).truncate())
                            .on_hover_text(rel.as_str());
                        if ui
                            .add_enabled(!self.busy(), egui::Button::new("Restaurer").small())
                            .on_hover_text("Remet sa dernière version sauvegardée dans le dossier")
                            .clicked()
                        {
                            back = Some(rel.clone());
                        }
                    });
                }
            });
            if let (Some(rel), Some(f)) = (back, self.folder.clone()) {
                self.job = Some(jobs::untrash(ctx, f, rel));
            }
            ui.add_space(6.0);
        }
        ui.label(RichText::new("Historique").weak());
        if self.versions().len() > 1 {
            ui.add(
                egui::TextEdit::singleline(&mut self.history_query)
                    .hint_text("Rechercher (nom, date ou texte)")
                    .desired_width(f32::INFINITY),
            )
            .on_hover_text("Cherche aussi dans le texte de chaque version du document choisi.");
        }
        let q = self.history_query.trim().to_lowercase();
        let selected = self.selected.clone();
        let searching = self.refresh_text_search(ctx, &q);
        let hits: HashMap<u32, String> = self
            .search_hits
            .as_ref()
            .filter(|h| h.0 == q && Some(&h.1) == selected.as_ref())
            .map(|h| h.2.clone())
            .unwrap_or_default();
        if searching {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    RichText::new("Recherche dans le texte des versions…")
                        .small()
                        .weak(),
                );
            });
        }
        let busy = self.busy();
        let modified_now = selected
            .as_ref()
            .is_some_and(|r| self.status_of(r) != Status::Unchanged);
        let open_in_word = self.state.as_ref().is_some_and(|s| {
            s.scan
                .files
                .iter()
                .any(|f| Some(&f.relative) == selected.as_ref() && f.open_in_word)
        });
        let mut restore = None;
        let mut compare = None;
        let mut need_doc = false;
        let now = chrono::Utc::now().timestamp();
        let line = ui.visuals().widgets.noninteractive.bg_stroke;
        egui::ScrollArea::vertical()
            .id_salt("historique")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let mut shown = 0;
                for (i, v) in self.versions().iter().enumerate() {
                    if !q.is_empty() {
                        let hay = format!(
                            "{} {} {} {}",
                            v.name,
                            v.comment,
                            v.tag.as_deref().unwrap_or(""),
                            date(v.created)
                        )
                        .to_lowercase();
                        if !hay.contains(&q) && !hits.contains_key(&v.id) {
                            continue;
                        }
                    }
                    shown += 1;
                    let has_doc = selected
                        .as_ref()
                        .is_some_and(|rel| self.entry(rel, v).is_some());
                    // « Revenir » sur chaque version, sauf la version actuelle d'un document
                    // qui n'a pas bougé depuis.
                    let can_restore = has_doc && (i > 0 || modified_now);
                    let row = ui
                        .scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
                            ui.set_width(ui.available_width());
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if let Some(t) = &v.tag {
                                    badge(ui, t, Color32::from_rgb(0xb4, 0x53, 0x09));
                                }
                                if v.tag.as_deref() != Some(v.name.as_str()) {
                                    ui.add(
                                        egui::Label::new(crate::theme::strong(
                                            v.name.as_str(),
                                            14.0,
                                        ))
                                        .truncate(),
                                    );
                                }
                            });
                            // Le bouton d'abord (à droite), la date prend la place qui reste.
                            ui.allocate_ui_with_layout(
                                Vec2::new(ui.available_width(), 24.0),
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if can_restore
                                        && ui
                                            .add_enabled(
                                                !busy && !open_in_word,
                                                egui::Button::new(
                                                    RichText::new("Revenir à celle-ci").small(),
                                                ),
                                            )
                                            .on_disabled_hover_text(
                                                "Ferme d'abord le document dans Word.",
                                            )
                                            .clicked()
                                    {
                                        restore = Some(v.id);
                                    }
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            let mut sub = ago(now - v.created);
                                            if i == 0 {
                                                sub.push_str(if modified_now {
                                                    " · la dernière"
                                                } else {
                                                    " · actuelle"
                                                });
                                            }
                                            ui.add(
                                                egui::Label::new(RichText::new(sub).small().weak())
                                                    .truncate(),
                                            );
                                        },
                                    );
                                },
                            );
                            if !v.comment.is_empty() {
                                ui.add(
                                    egui::Label::new(RichText::new(&v.comment).small().italics())
                                        .truncate(),
                                );
                            }
                            if let Some(found) = hits.get(&v.id) {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("« {found} »"))
                                            .small()
                                            .color(ORANGE_DARK),
                                    )
                                    .wrap(),
                                );
                            }
                            ui.add_space(6.0);
                        })
                        .response;
                    if row.hovered() {
                        ui.painter().rect_filled(
                            row.rect.expand2(Vec2::new(4.0, 0.0)),
                            6.0,
                            ORANGE.gamma_multiply(0.06),
                        );
                    }
                    let row = row.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if row.clicked() {
                        match &selected {
                            Some(rel) if self.entry(rel, v).is_some() => compare = Some(v.id),
                            _ => need_doc = true,
                        }
                    }
                    let y = row.rect.bottom();
                    ui.painter().hline(row.rect.x_range(), y, line);
                }
                if shown == 0 && !q.is_empty() {
                    ui.label(RichText::new("Aucune version ne correspond.").weak());
                }
            });
        if need_doc {
            self.notice = Some((
                "Choisis d'abord un document modifié pour le comparer.".into(),
                false,
            ));
        }
        if let (Some(id), Some(rel)) = (restore, selected.clone()) {
            let label = self.version_label(Side::Saved(id));
            self.restore_dialog = Some(RestoreDialog { rel, id, label });
        } else if let Some(id) = compare {
            self.auto_sides = false;
            self.left = Some(Side::Saved(id));
            self.right = Some(Side::Now);
            self.start_diff(ctx);
        }
    }

    fn central(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if let Some(job) = &self.job
            && (!job.silent || self.state.is_none())
        {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(&job.progress);
            });
            if self.state.is_none() {
                return;
            }
            ui.add_space(8.0);
        }
        if let Some(err) = &self.error {
            ui.colored_label(Color32::from_rgb(0xdc, 0x26, 0x26), err);
            return;
        }
        let Some(folder) = self.folder.clone() else {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Ouvre un dossier de documents Word pour commencer.").size(16.0),
                );
            });
            return;
        };
        let Some(state) = &self.state else { return };
        let Some(rel) = self.selected.clone() else {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                if !state.tracked {
                    ui.label(RichText::new("Clique sur « Commencer le suivi » à gauche.").size(16.0));
                } else if state.changes() > 0 {
                    ui.label(
                        RichText::new(format!(
                            "{} document(s) modifié(s) depuis la dernière sauvegarde.",
                            state.changes()
                        ))
                        .size(16.0),
                    );
                    ui.label("Clique sur un document à gauche pour voir ce qui a changé.");
                } else {
                    ui.label(RichText::new("Tout est sauvegardé.").size(16.0));
                    ui.label("Modifie un document dans Word et enregistre : il apparaîtra ici en « Modifié ».");
                }
            });
            return;
        };

        let status = self.status_of(&rel);
        let open_in_word = state
            .scan
            .files
            .iter()
            .any(|f| f.relative == rel && f.open_in_word);
        let path = folder.join(&rel);
        let tracked = state.tracked;
        let doc_status = state.meta.statuses.get(&rel).copied();
        let mut status_request: Option<Option<DocStatus>> = None;
        let mut export_request: Option<(jobs::ExportKind, Side, bool)> = None;
        let mut unlock = false;

        // En-tête : nom et état, puis une seule action visible et un menu pour le reste.
        ui.horizontal(|ui| {
            let short = rel.rsplit('/').next().unwrap_or(&rel);
            ui.heading(short);
            if let Some((t, c)) = status_badge(status) {
                badge(ui, t, c);
            }
            if let Some(d) = doc_status {
                badge(ui, d.label(), crate::theme::doc_status_color(d));
            }
            if open_in_word {
                badge(ui, "Ouvert dans Word", ORANGE_DARK);
            }
            if status == Status::Deleted {
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can = !open_in_word;
                let busy = self.busy();
                ui.menu_button(RichText::new("•••").strong(), |ui| {
                    if ui.button("Afficher dans le dossier").clicked() {
                        let _ = reveal_in_folder(&path);
                    }
                    if open_in_word && ui.button("Word est déjà fermé ? Libérer le document").clicked() {
                        unlock = true;
                    }
                    if !tracked || busy {
                        return;
                    }
                    ui.menu_button("Statut", |ui| {
                        let current = doc_status;
                        let mut pick = current;
                        ui.selectable_value(&mut pick, None, "Sans statut");
                        for st in DocStatus::ALL {
                            ui.selectable_value(&mut pick, Some(st), st.label());
                        }
                        if pick != current {
                            status_request = Some(pick);
                        }
                    });
                    let side = self.right.unwrap_or(Side::Now);
                    let review = self.pages.review_laid(&rel);
                    ui.menu_button("Exporter", |ui| {
                        ui.label(
                            RichText::new(format!("Version de droite : {}", self.version_label(side)))
                                .small()
                                .weak(),
                        );
                        if ui.button("En Word (.docx)").clicked() {
                            export_request = Some((jobs::ExportKind::Word, side, false));
                        }
                        if ui.button("En PDF").clicked() {
                            export_request = Some((jobs::ExportKind::Pdf, side, false));
                        }
                        if ui
                            .button("En Word avec suivi des modifications")
                            .on_hover_text(
                                "La version de droite, avec les changements depuis celle de \
                                 gauche en suivi des modifications : à accepter ou refuser \
                                 dans Word.",
                            )
                            .clicked()
                        {
                            export_request = Some((jobs::ExportKind::Tracked, side, false));
                        }
                        let r = ui
                            .add_enabled(
                                review.is_some(),
                                egui::Button::new("PDF de relecture (changements en vert)"),
                            )
                            .on_disabled_hover_text("Ouvre d'abord la comparaison en mode « Pages ».");
                        if r.clicked() {
                            export_request = Some((jobs::ExportKind::Pdf, side, true));
                        }
                    });
                    ui.separator();
                    let r = ui
                        .add_enabled(can, egui::Button::new("Renommer…"))
                        .on_disabled_hover_text("Ferme d'abord ce document dans Word.");
                    if r.clicked() {
                        self.rename_dialog = Some(RenameDialog {
                            rel: rel.clone(),
                            text: short.to_string(),
                        });
                    }
                    let r = ui
                        .add_enabled(can, egui::Button::new("Mettre à la corbeille"))
                        .on_hover_text("Retire le document du dossier. Il reste dans l'historique et peut revenir.")
                        .on_disabled_hover_text("Ferme d'abord ce document dans Word.");
                    if r.clicked() {
                        self.trash_dialog = Some(rel.clone());
                    }
                });
                if ui.button("Ouvrir dans Word").clicked() {
                    let r = open_with_default_app(&path);
                    self.notice = Some(match r {
                        Ok(()) => ("Ouverture dans Word…".into(), true),
                        Err(e) => (format!("Impossible d'ouvrir : {e}"), false),
                    });
                }
            });
        });

        if unlock {
            self.notice = Some(match gitword_core::remove_word_lock(&path) {
                Ok(_) => {
                    self.touched.store(1, Ordering::Relaxed);
                    ("Verrou de Word retiré, le document est libre.".into(), true)
                }
                Err(_) => (
                    "Word a encore ce document ouvert. Ferme-le dans Word puis réessaie.".into(),
                    false,
                ),
            });
        }

        if let Some(st) = status_request
            && let Some(store) = gitword_store::Store::open(&folder)
        {
            match store.set_status(&rel, st) {
                Ok(()) => {
                    if let Some(s) = &mut self.state {
                        match st {
                            Some(v) => s.meta.statuses.insert(rel.clone(), v),
                            None => s.meta.statuses.remove(&rel),
                        };
                    }
                }
                Err(e) => self.notice = Some((format!("Statut non enregistré : {e}"), false)),
            }
        }
        if let Some((kind, side, review)) = export_request {
            self.start_export(ctx, &folder, &rel, kind, side, review);
        }

        if !tracked {
            ui.label("Commence le suivi pour pouvoir comparer les versions de ce document.");
            return;
        }

        // Choix des deux versions comparées.
        let versions: Vec<Version> = self
            .versions()
            .iter()
            .filter(|v| self.entry(&rel, v).is_some())
            .cloned()
            .collect();
        let mut options = vec![Side::Now];
        options.extend(versions.iter().map(|v| Side::Saved(v.id)));
        let (mut l, mut r) = (
            self.left.unwrap_or(Side::Now),
            self.right.unwrap_or(Side::Now),
        );
        let before = (l, r);
        let ready = self
            .diff
            .as_ref()
            .filter(|d| d.rel == rel && d.left == l && d.right == r && l != r);
        let ready = ready.is_some();

        // Barre compacte : Pages / Texte, le résumé, la navigation et le choix des versions.
        ui.horizontal(|ui| {
            // Trois façons de voir : tout à la suite, pages entières, texte seul.
            let mut mode = if self.text_mode {
                2
            } else if self.pages.continuous {
                0
            } else {
                1
            };
            ui.selectable_value(&mut mode, 0, "Continu");
            ui.selectable_value(&mut mode, 1, "Pages");
            ui.selectable_value(&mut mode, 2, "Texte");
            self.text_mode = mode == 2;
            if mode < 2 && self.pages.continuous != (mode == 0) {
                self.pages.continuous = mode == 0;
                self.pages.go_to_current();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let text = if self.versions_open {
                    "Fermer".to_string()
                } else {
                    format!("{}  →  {}", self.version_label(l), self.version_label(r))
                };
                if ui
                    .add(egui::Button::new(RichText::new(text).small()))
                    .clicked()
                {
                    self.versions_open = !self.versions_open;
                }
                if ready && !self.text_mode {
                    ui.separator();
                    self.pages.nav(ui);
                    if self.pages.has_images() {
                        ui.separator();
                        self.pages.image_nav(ui);
                    }
                }
            });
        });
        if self.versions_open {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Gauche").color(crate::pageview::RED));
                egui::ComboBox::from_id_salt("gauche")
                    .width(200.0)
                    .selected_text(self.version_label(l))
                    .show_ui(ui, |ui| {
                        for o in &options {
                            ui.selectable_value(&mut l, *o, self.version_label(*o));
                        }
                    });
                ui.label(RichText::new("Droite").color(crate::pageview::GREEN));
                egui::ComboBox::from_id_salt("droite")
                    .width(200.0)
                    .selected_text(self.version_label(r))
                    .show_ui(ui, |ui| {
                        for o in &options {
                            ui.selectable_value(&mut r, *o, self.version_label(*o));
                        }
                    });
            });
        }
        // Seul un vrai choix dans les menus change la comparaison.
        if (l, r) != before {
            self.auto_sides = false;
            self.left = Some(l);
            self.right = Some(r);
            self.start_diff(ctx);
        }
        if self.text_mode {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Montrer :").weak());
                for (i, name) in ["Texte", "Tableaux", "Images"].iter().enumerate() {
                    let mut on = !self.hide[i];
                    if ui.checkbox(&mut on, *name).changed() {
                        self.hide[i] = !on;
                    }
                }
            });
        }
        ui.add_space(2.0);

        if self.diff_job.is_some() && self.diff.as_ref().is_none_or(|d| d.rel != rel) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Comparaison…");
            });
        }
        if let Some(e) = &self.diff_error {
            ui.label(e);
            return;
        }
        let Some(diff) = &self.diff else { return };
        if diff.rel != rel || diff.left != l || diff.right != r {
            return;
        }
        if l == r {
            ui.label("Choisis deux versions différentes à comparer (bouton des versions, en haut à droite).");
            return;
        }
        if self.text_mode {
            crate::diffview::show(ui, &diff.rows, self.hide);
        } else if self.pages.is_for(&rel) {
            self.pages.show(ui);
        } else if let Some(e) = &self.pages_error {
            ui.label(format!("Impossible d'afficher les pages : {e}"));
            ui.label(RichText::new("Le mode « Texte seul » reste disponible.").weak());
        } else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Mise en page des deux versions…");
            });
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(d) = &mut self.tag_dialog {
            let changes = self.state.as_ref().map_or(0, |s| s.changes());
            let mut close = false;
            let mut create = false;
            egui::Window::new("Créer une version")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(
                        "Donne un nom à l'état actuel du dossier pour le retrouver facilement.",
                    );
                    if changes > 0 {
                        ui.label(
                            RichText::new(
                                "Les changements pas encore sauvegardés le seront d'abord.",
                            )
                            .color(ORANGE_DARK),
                        );
                    }
                    ui.add(egui::TextEdit::singleline(&mut d.text).desired_width(260.0));
                    ui.horizontal(|ui| {
                        if ui.button("Annuler").clicked() {
                            close = true;
                        }
                        if ui
                            .add_enabled(
                                !d.text.trim().is_empty(),
                                egui::Button::new("Créer la version"),
                            )
                            .clicked()
                        {
                            create = true;
                        }
                    });
                });
            if create && let Some(f) = self.folder.clone() {
                let tag = d.text.clone();
                let latest = self.versions().first().map(|v| v.id);
                self.job = Some(match latest {
                    Some(id) if changes == 0 => jobs::tag(ctx, f, id, tag),
                    _ => jobs::save(
                        ctx,
                        f,
                        tag.clone(),
                        self.save_comment.clone(),
                        Some(tag),
                        self.only.clone(),
                    ),
                });
                close = true;
            }
            if close {
                self.tag_dialog = None;
            }
        }

        if self.update_dialog {
            let mut close = false;
            let changes = self.state.as_ref().map_or(0, |s| s.changes());
            egui::Window::new("Mettre à jour Git Word")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    if let Some(u) = &self.update {
                        ui.label(format!("La version {} est prête.", u.version));
                        if !u.notes.trim().is_empty() {
                            egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                                ui.label(u.notes.trim());
                            });
                        }
                    }
                    ui.label("Git Word va se fermer, s'installer et se relancer. Sinon, elle s'installera toute seule à la prochaine fermeture.");
                    if changes > 0 {
                        ui.colored_label(
                            ORANGE_DARK,
                            format!("{changes} document(s) ont des changements non sauvegardés : ils restent dans le dossier, rien n'est perdu."),
                        );
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Plus tard").clicked() {
                            close = true;
                        }
                        if ui.button(RichText::new("Installer et redémarrer").strong()).clicked() {
                            if let Some(u) = self.update.take() {
                                let (tx, rx) = std::sync::mpsc::channel();
                                let c = ctx.clone();
                                std::thread::spawn(move || {
                                    if let Err(e) = gitword_update::install_and_restart(&u) {
                                        let _ = tx.send(e);
                                        c.request_repaint();
                                    }
                                });
                                self.updating = Some(rx);
                            }
                            close = true;
                        }
                    });
                });
            if close {
                self.update_dialog = false;
            }
        }

        if self.close_dialog {
            let changes = self.state.as_ref().map_or(0, |s| s.changes());
            let mut close = false;
            egui::Window::new("Changements non sauvegardés")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(format!(
                        "{changes} document(s) ont changé depuis la dernière sauvegarde."
                    ));
                    ui.label("Veux-tu sauvegarder cette version avant de quitter ?");
                    ui.horizontal(|ui| {
                        if ui.button("Annuler").clicked() {
                            close = true;
                        }
                        if ui.button("Quitter sans sauvegarder").clicked() {
                            self.allow_close = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            close = true;
                        }
                        if ui
                            .add_enabled(
                                !self.busy(),
                                egui::Button::new(RichText::new("Sauvegarder et quitter").strong()),
                            )
                            .clicked()
                            && let Some(f) = self.folder.clone()
                        {
                            let name = if self.save_name.trim().is_empty() {
                                default_save_name()
                            } else {
                                self.save_name.clone()
                            };
                            self.quit_after_save = true;
                            self.job = Some(jobs::save(
                                ctx,
                                f,
                                name,
                                self.save_comment.clone(),
                                None,
                                self.only.clone(),
                            ));
                            close = true;
                        }
                    });
                });
            if close {
                self.close_dialog = false;
            }
        }

        if let Some(d) = &mut self.rename_dialog {
            let mut close = false;
            let mut go = None;
            egui::Window::new("Renommer le document")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label("Nouveau nom (l'historique suit le document) :");
                    let r = ui.add(egui::TextEdit::singleline(&mut d.text).desired_width(320.0));
                    let ext = d.rel.rsplit_once('.').map_or("", |(_, e)| e);
                    let mut name = d.text.trim().to_string();
                    if !ext.is_empty()
                        && !name
                            .to_ascii_lowercase()
                            .ends_with(&format!(".{}", ext.to_ascii_lowercase()))
                    {
                        name = format!("{name}.{ext}");
                    }
                    let bad = name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
                        || d.text.trim().is_empty();
                    if bad && !d.text.trim().is_empty() {
                        ui.colored_label(
                            Color32::from_rgb(0xdc, 0x26, 0x26),
                            "Ces caractères ne sont pas permis : / \\ : * ? \" < > |",
                        );
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Annuler").clicked() {
                            close = true;
                        }
                        let ok = ui
                            .add_enabled(
                                !bad,
                                egui::Button::new(RichText::new("Renommer").strong()),
                            )
                            .clicked()
                            || (!bad
                                && r.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                        if ok {
                            let new = match d.rel.rsplit_once('/') {
                                Some((dir, _)) => format!("{dir}/{name}"),
                                None => name.clone(),
                            };
                            go = Some((d.rel.clone(), new));
                        }
                    });
                });
            if let (Some((old, new)), Some(f)) = (go, self.folder.clone()) {
                if old != new {
                    self.job = Some(jobs::rename(ctx, f, old, new.clone()));
                    self.selected = Some(new);
                    self.left = None;
                    self.right = None;
                }
                close = true;
            }
            if close {
                self.rename_dialog = None;
            }
        }

        if let Some(rel) = self.trash_dialog.clone() {
            let modified = self.status_of(&rel) != Status::Unchanged;
            let mut close = false;
            egui::Window::new("Mettre à la corbeille ?")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(format!("« {rel} » sera retiré du dossier."));
                    ui.label(if modified {
                        "Ses changements sont d'abord sauvegardés. Tu pourras le restaurer depuis la corbeille, en bas à gauche."
                    } else {
                        "Il reste dans l'historique : tu pourras le restaurer depuis la corbeille, en bas à gauche."
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Annuler").clicked() {
                            close = true;
                        }
                        if ui.button(RichText::new("Mettre à la corbeille").strong()).clicked()
                            && let Some(f) = self.folder.clone()
                        {
                            self.job = Some(jobs::trash(ctx, f, rel.clone(), modified));
                            self.selected = None;
                            close = true;
                        }
                    });
                });
            if close {
                self.trash_dialog = None;
            }
        }

        if let Some(d) = &self.import_dialog {
            let mut close = false;
            let mut go = false;
            egui::Window::new("Reprendre cet historique ?")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Les versions de « {} » remplaceront l'historique actuel de ce dossier.",
                        d.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    ));
                    ui.label(
                        "Rien n'est effacé : l'historique actuel est mis de côté dans un dossier \
                         caché « .gitword-avant-import-… ».",
                    );
                    ui.horizontal(|ui| {
                        if ui.button("Annuler").clicked() {
                            close = true;
                        }
                        if ui
                            .button(RichText::new("Reprendre cet historique").strong())
                            .clicked()
                        {
                            go = true;
                        }
                    });
                });
            if go && let Some(f) = self.folder.clone() {
                self.job = Some(jobs::import_history(ctx, f, d.clone()));
                close = true;
            }
            if close {
                self.import_dialog = None;
            }
        }

        if let Some(d) = &self.restore_dialog {
            let modified = self.status_of(&d.rel) != Status::Unchanged;
            let open_in_word = self.state.as_ref().is_some_and(|s| {
                s.scan
                    .files
                    .iter()
                    .any(|f| f.relative == d.rel && f.open_in_word)
            });
            let mut close = false;
            let mut go = false;
            egui::Window::new("Revenir à cette version ?")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(format!("{} sera remis exactement comme dans « {} ».", d.rel, d.label));
                    ui.label(if modified {
                        "Rien n'est perdu : l'état actuel est d'abord sauvegardé automatiquement."
                    } else {
                        "Rien n'est perdu : l'état actuel est déjà sauvegardé, tu pourras y revenir."
                    });
                    if open_in_word {
                        ui.label(
                            RichText::new(
                                "Le document est ouvert dans Word : ferme-le d'abord, sinon Word \
                                 écraserait la version remise.",
                            )
                            .color(ORANGE_DARK),
                        );
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Annuler").clicked() {
                            close = true;
                        }
                        if ui
                            .add_enabled(
                                !open_in_word,
                                egui::Button::new(
                                    RichText::new("Revenir à cette version").strong(),
                                ),
                            )
                            .clicked()
                        {
                            go = true;
                        }
                    });
                });
            if go && let Some(f) = self.folder.clone() {
                self.job = Some(jobs::restore(
                    ctx,
                    f,
                    d.rel.clone(),
                    d.id,
                    d.label.clone(),
                    modified,
                ));
                close = true;
            }
            if close {
                self.restore_dialog = None;
            }
        }
    }
}

/// Propose le numéro suivant : après « Version 1.0 », « Version 2.0 ».
/// Nom proposé quand on ne nomme pas une sauvegarde.
fn default_save_name() -> String {
    format!(
        "Sauvegarde du {}",
        chrono::Local::now().format("%d/%m/%Y %H:%M")
    )
}

fn next_tag(versions: &[Version]) -> String {
    let last = versions.iter().find_map(|v| v.tag.clone());
    let major = last
        .as_deref()
        .and_then(|t| {
            t.split(|c: char| !c.is_ascii_digit())
                .find(|s| !s.is_empty())
        })
        .and_then(|n| n.parse::<u32>().ok());
    format!("Version {}.0", major.map_or(1, |m| m + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nom_des_exports() {
        let mut v = Version {
            id: 7,
            name: "Relecture".into(),
            comment: String::new(),
            tag: Some("Version 2.0".into()),
            created: 1_765_000_000,
            files: Default::default(),
        };
        let n = jobs::export_name("cours/Carnet du chef.docx", Some(&v), "", "pdf");
        assert!(n.starts_with("Carnet du chef_Version-2.0_20"), "{n}");
        assert!(n.ends_with(".pdf"));
        v.tag = None;
        let n = jobs::export_name("Carnet.docx", Some(&v), "_Relecture", "pdf");
        assert!(n.starts_with("Carnet_Sauvegarde-7_Relecture_20"), "{n}");
        assert!(jobs::export_name("A.doc", None, "", "docx").starts_with("A_Actuel_"));
    }
}
