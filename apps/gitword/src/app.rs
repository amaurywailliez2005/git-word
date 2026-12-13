//! La fenêtre principale : documents et historique à gauche, comparaison à droite.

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
    advanced: bool,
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
    /// Ligne du choix des versions dépliée dans l'en-tête de comparaison.
    versions_open: bool,

    save_name: String,
    save_comment: String,
    tag_dialog: Option<TagDialog>,
    restore_dialog: Option<RestoreDialog>,
    rename_dialog: Option<RenameDialog>,
    history_query: String,
    /// Filtres de la comparaison du texte : cacher texte, tableaux, images.
    hide: [bool; 3],
    /// Document à mettre à la corbeille (confirmation).
    trash_dialog: Option<String>,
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
    updating: Option<std::sync::mpsc::Receiver<String>>,
}

impl App {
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
            advanced: crate::home::config_dir()
                .and_then(|d| std::fs::read_to_string(d.join("mode.txt")).ok())
                .is_some_and(|t| t.trim() == "avance"),
            ..Default::default()
        }
    }

    fn open_folder(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.home.remember(&path);
        self.show_home = false;
        self.folder = Some(path.clone());
        self.only = None;
        self.state = None;
        self.selected = None;
        self.diff = None;
        self.notice = None;
        self.watch(ctx, &path);
        self.job = Some(jobs::analyse(ctx, path, false));
    }

    /// Ouvre un seul document : son dossier est suivi sans les sous-dossiers (sauf s'il
    /// a déjà un historique complet), et seul ce document est affiché.
    fn open_document(&mut self, ctx: &egui::Context, file: PathBuf) {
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
        self.open_folder(ctx, dir);
        self.only = Some(name.clone());
        self.selected = Some(name);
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
            let relevant = ev.paths.iter().any(|p| {
                !p.components()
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
                        if self.save_comment.trim().is_empty() {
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
                            self.job = Some(jobs::analyse(ctx, f, true));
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

    fn select(&mut self, ctx: &egui::Context, rel: String) {
        let (l, r) = self.default_sides(&rel);
        self.selected = Some(rel);
        self.left = Some(l);
        self.right = Some(r);
        self.start_diff(ctx);
    }

    fn start_diff(&mut self, ctx: &egui::Context) {
        let (Some(folder), Some(rel), Some(l), Some(r)) =
            (&self.folder, &self.selected, self.left, self.right)
        else {
            return;
        };
        self.diff_stamp = stamp(&folder.join(rel));
        self.pages.clear();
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
        if self.left.is_none() || self.right.is_none() {
            let (l, r) = self.default_sides(&rel);
            self.left = Some(l);
            self.right = Some(r);
            self.start_diff(ctx);
            return;
        }
        let uses_now = self.left == Some(Side::Now) || self.right == Some(Side::Now);
        if uses_now && stamp(&folder.join(&rel)) != self.diff_stamp {
            self.start_diff(ctx);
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
        let ext = if kind == jobs::ExportKind::Word {
            "docx"
        } else {
            "pdf"
        };
        let name = jobs::export_name(
            rel,
            version.as_ref(),
            if review { "_Relecture" } else { "" },
            ext,
        );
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
fn ago(secs: i64) -> String {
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
fn segmented(ui: &mut egui::Ui, advanced: &mut bool) -> bool {
    let mut changed = false;
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 34.0), egui::Sense::hover());
    let v = ui.visuals();
    ui.painter().rect(
        rect,
        8.0,
        v.window_fill,
        v.widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );
    let half = rect.width() / 2.0;
    for (i, label) in ["Simple", "Avancé"].into_iter().enumerate() {
        let on = *advanced == (i == 1);
        let r = egui::Rect::from_min_size(
            rect.min + Vec2::new(i as f32 * half, 0.0),
            Vec2::new(half, rect.height()),
        )
        .shrink(3.0);
        let resp = ui.interact(r, ui.make_persistent_id(("mode", i)), egui::Sense::click());
        if on {
            ui.painter().rect_filled(r, 6.0, ORANGE);
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(r, 6.0, ORANGE.gamma_multiply(0.08));
        }
        ui.painter().text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::new(14.0, crate::theme::strong_family()),
            if on {
                Color32::WHITE
            } else {
                ui.visuals().weak_text_color()
            },
        );
        if resp.clicked() && !on {
            *advanced = i == 1;
            changed = true;
        }
    }
    changed
}

fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.18))
        .corner_radius(8.0)
        .inner_margin(Vec2::new(6.0, 1.0))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .size(11.0)
                    .family(crate::theme::strong_family())
                    .color(color),
            );
        });
}

impl eframe::App for App {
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
            let (tx, rx) = std::sync::mpsc::channel();
            let c = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(gitword_update::check());
                c.request_repaint();
            });
            self.update_rx = Some(rx);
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
            if path.is_file() {
                self.open_document(&ctx, path);
            } else {
                self.open_folder(&ctx, path);
            }
        }
        if let Some(rx) = &self.update_rx
            && let Ok(r) = rx.try_recv()
        {
            self.update_rx = None;
            if let Ok(gitword_update::Check::Available(u)) = r {
                self.update = Some(u);
            }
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
            if settled || t.elapsed() >= every {
                self.touched.store(0, Ordering::Relaxed);
                self.job = Some(jobs::analyse(&ctx, folder.clone(), true));
            } else if touched > 0 {
                ctx.request_repaint_after(SETTLE);
            } else {
                ctx.request_repaint_after(every - t.elapsed().min(every));
            }
        }

        self.rail(ui, &ctx);
        self.top_bar(ui, &ctx);
        self.status_bar(ui);
        if self.show_home || self.folder.is_none() {
            let busy = self.busy();
            let mut action = None;
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(900.0);
                action = self.home.show(ui, busy);
            });
            match action {
                Some(crate::home::Action::Open(p)) => self.open_folder(&ctx, p),
                Some(crate::home::Action::Renamed(old, new)) => {
                    if self.folder.as_ref() == Some(&old) {
                        self.folder = Some(new.clone());
                        self.watch(&ctx, &new);
                        self.job = Some(jobs::analyse(&ctx, new, true));
                    }
                }
                Some(crate::home::Action::Add) => {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.open_folder(&ctx, p);
                    }
                }
                Some(crate::home::Action::Extract(folders)) => {
                    if let Some(dest) = rfd::FileDialog::new()
                        .set_title("Où enregistrer les PDF ?")
                        .pick_folder()
                    {
                        self.job = Some(jobs::extract_pdfs(&ctx, folders, dest));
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
    /// Barre d'icônes à gauche : navigation et thème.
    fn rail(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use crate::icons::{Icon, rail_button};
        let frame = egui::Frame::new()
            .fill(ui.visuals().window_fill)
            .inner_margin(egui::Margin::symmetric(4, 10))
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke);
        egui::Panel::left("rail")
            .exact_size(78.0)
            .resizable(false)
            .frame(frame)
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    logo(ui, 34.0);
                });
                ui.add_space(10.0);
                ui.spacing_mut().item_spacing.y = 4.0;
                let home_on = self.show_home || self.folder.is_none();
                if rail_button(ui, Icon::Home, "Accueil", ORANGE, home_on).clicked() {
                    self.show_home = true;
                }
                if self.folder.is_some()
                    && rail_button(
                        ui,
                        if self.only.is_some() {
                            Icon::File
                        } else {
                            Icon::Folder
                        },
                        if self.only.is_some() {
                            "Document"
                        } else {
                            "Dossier"
                        },
                        ORANGE,
                        !home_on,
                    )
                    .clicked()
                {
                    self.show_home = false;
                }
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);
                let blue = Color32::from_rgb(0x25, 0x63, 0xeb);
                let violet = Color32::from_rgb(0x7c, 0x3a, 0xed);
                let r = rail_button(ui, Icon::Folder, "Ouvrir", blue, false);
                let mut pick = 0;
                egui::Popup::menu(&r).show(|ui| {
                    if ui.button("Un document Word…").clicked() {
                        pick = 1;
                    }
                    if ui.button("Un dossier entier…").clicked() {
                        pick = 2;
                    }
                });
                if pick == 1
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("Word", &["docx"])
                        .pick_file()
                {
                    self.open_document(ctx, path);
                }
                if pick == 2
                    && let Some(path) = rfd::FileDialog::new().pick_folder()
                {
                    self.open_folder(ctx, path);
                }
                let tracked = self.state.as_ref().is_some_and(|s| s.tracked);
                if tracked
                    && !self.busy()
                    && rail_button(ui, Icon::Tag, "Version", violet, self.tag_dialog.is_some())
                        .clicked()
                {
                    self.tag_dialog = Some(TagDialog {
                        text: next_tag(self.versions()),
                    });
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    let (icon, label) = if self.light {
                        (Icon::Moon, "Sombre")
                    } else {
                        (Icon::Sun, "Clair")
                    };
                    let amber = Color32::from_rgb(0xd9, 0x77, 0x06);
                    if rail_button(ui, icon, label, amber, false).clicked() {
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
                });
            });
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, _ctx: &egui::Context) {
        let bar = egui::Frame::new()
            .fill(ui.visuals().window_fill)
            .inner_margin(egui::Margin::symmetric(14, 0))
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke);
        egui::Panel::top("barre")
            .exact_size(52.0)
            .frame(bar)
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(crate::theme::strong("Git", 17.0));
                    ui.label(crate::theme::strong("Word", 17.0).color(ORANGE));
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.add_space(14.0);
                    if let Some(folder) = &self.folder {
                        // Pastille du dossier (ou du document) ouvert.
                        let (icon, name) = match &self.only {
                            Some(o) => (crate::icons::Icon::File, o.clone()),
                            None => (
                                crate::icons::Icon::Folder,
                                folder
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| folder.display().to_string()),
                            ),
                        };
                        egui::Frame::new()
                            .fill(ORANGE.gamma_multiply(0.10))
                            .stroke(egui::Stroke::new(1.0, ORANGE.gamma_multiply(0.6)))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::symmetric(10, 5))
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
                            .response
                            .on_hover_text(folder.display().to_string());
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.updating.is_some() {
                            ui.spinner();
                            ui.label("Installation de la mise à jour…");
                        } else if let Some(u) = &self.update
                            && ui
                                .add(
                                    egui::Button::new(
                                        crate::theme::strong(
                                            format!("Mise à jour {} disponible", u.version),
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

    /// Barre d'état en bas : état des documents, tâche en cours, messages.
    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::new()
            .fill(ui.visuals().window_fill)
            .inner_margin(egui::Margin::symmetric(14, 5))
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke);
        let green = Color32::from_rgb(0x16, 0xa3, 0x4a);
        let red = Color32::from_rgb(0xdc, 0x26, 0x26);
        egui::Panel::bottom("etat").frame(frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                if let Some(job) = &self.job
                    && !job.silent
                {
                    ui.spinner();
                    ui.label(&job.progress);
                } else if let Some(state) = &self.state
                    && !self.show_home
                {
                    let n = self.shown_changes();
                    if !state.tracked {
                        ui.label(RichText::new("Pas encore suivi").color(ORANGE_DARK));
                    } else if n == 0 {
                        ui.label(RichText::new("✔ Tout est sauvegardé").color(green));
                    } else {
                        ui.label(
                            RichText::new(if self.only.is_some() {
                                "● Modifié, pas encore enregistré".to_string()
                            } else {
                                format!("● {n} document(s) modifié(s)")
                            })
                            .color(ORANGE_DARK),
                        );
                    }
                    ui.label(
                        RichText::new(format!("{} sauvegarde(s)", state.versions.len())).weak(),
                    );
                    ui.label(
                        RichText::new(if self.watcher.is_some() {
                            "Suit les changements de Word"
                        } else {
                            "Vérifie toutes les 5 s"
                        })
                        .weak(),
                    );
                }
                if let Some((text, ok)) = &self.notice {
                    ui.label(RichText::new(text).color(if *ok { green } else { red }));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("Git Word {}", app_version())).weak());
                });
            });
        });
    }

    fn left_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut summary_request: Option<Job> = None;
        let side = egui::Frame::new()
            .fill(ui.visuals().window_fill)
            .inner_margin(egui::Margin::symmetric(14, 6))
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke);
        egui::Panel::left("gauche")
            .default_size(340.0)
            .min_size(280.0)
            .frame(side)
            .show(ui, |ui| {
                ui.add_space(8.0);
                let Some(state) = &self.state else { return };
                let tracked = state.tracked;
                let modified: Vec<String> = state
                    .status
                    .iter()
                    .filter(|(r, s)| {
                        **s != Status::Unchanged && self.only.as_ref().is_none_or(|o| o == *r)
                    })
                    .map(|(r, _)| r.clone())
                    .collect();
                let changes = modified.len();

                // Bascule Simple / Avancé.
                if segmented(ui, &mut self.advanced)
                    && let Some(d) = crate::home::config_dir()
                {
                    let _ = std::fs::create_dir_all(&d);
                    let _ = std::fs::write(
                        d.join("mode.txt"),
                        if self.advanced { "avance" } else { "simple" },
                    );
                }
                ui.label(
                    RichText::new(if self.advanced {
                        "Tu nommes et commentes chaque version."
                    } else {
                        "Un clic enregistre une version de tes documents."
                    })
                    .small()
                    .weak(),
                );
                ui.add_space(6.0);

                // Encadré d'état.
                let green = Color32::from_rgb(0x16, 0xa3, 0x4a);
                let (tint, text) = if !tracked {
                    (ORANGE, "Pas encore suivi.".to_string())
                } else if changes == 0 {
                    (green, "Tout est à jour.".to_string())
                } else if self.only.is_some() {
                    (ORANGE, "Modifié depuis la dernière version.".to_string())
                } else if changes == 1 {
                    (ORANGE, "1 document modifié.".to_string())
                } else {
                    (ORANGE, format!("{changes} documents modifiés."))
                };
                let mut open_doc = None;
                egui::Frame::new()
                    .fill(tint.gamma_multiply(0.10))
                    .stroke(egui::Stroke::new(1.0, tint.gamma_multiply(0.45)))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let name = match &self.only {
                                Some(o) => o.clone(),
                                None => self
                                    .folder
                                    .as_ref()
                                    .and_then(|f| f.file_name())
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default(),
                            };
                            ui.add(egui::Label::new(RichText::new(name).small().weak()).truncate());
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Label::new(RichText::new("↻ Actualiser").small())
                                                .sense(egui::Sense::click()),
                                        )
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        self.touched.store(1, Ordering::Relaxed);
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        ui.label(RichText::new(text).size(15.0));
                        if self.only.is_none() && !self.advanced {
                            for rel in modified.iter().take(6) {
                                let name = rel.rsplit('/').next().unwrap_or(rel);
                                if ui
                                    .add(
                                        egui::Label::new(
                                            RichText::new(format!("• {name}")).color(ORANGE_DARK),
                                        )
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    open_doc = Some(rel.clone());
                                }
                            }
                            if modified.len() > 6 {
                                ui.label(
                                    RichText::new(format!("… et {} autres", modified.len() - 6))
                                        .small()
                                        .weak(),
                                );
                            }
                        }
                    });
                if let Some(rel) = open_doc {
                    self.select(ctx, rel);
                }
                ui.add_space(8.0);

                // Nom et commentaire, en mode avancé seulement.
                if tracked && self.advanced {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.save_name)
                            .hint_text("Nom de la version (ex. Nouveaux tarifs)")
                            .desired_width(f32::INFINITY),
                    );
                    ui.add(
                        egui::TextEdit::multiline(&mut self.save_comment)
                            .hint_text("Commentaire (facultatif)")
                            .desired_rows(2)
                            .desired_width(f32::INFINITY),
                    );
                    if ui
                        .add_enabled(
                            changes > 0 && !self.busy(),
                            egui::Button::new("Résumer les changements").small(),
                        )
                        .on_hover_text(
                            "Écrit dans le commentaire ce qui a changé, document par document",
                        )
                        .clicked()
                        && let (Some(f), Some(st)) = (self.folder.clone(), self.state.as_ref())
                    {
                        summary_request = Some(jobs::summarize(
                            ctx,
                            f,
                            st.status.clone(),
                            st.meta.clone(),
                            st.versions.first().cloned(),
                        ));
                    }
                    ui.add_space(4.0);
                }

                // Le gros bouton.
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
                if ui.add_enabled(enabled, button).clicked()
                    && let Some(f) = self.folder.clone()
                {
                    let (name, comment) = if !tracked {
                        ("Première version".to_string(), String::new())
                    } else if self.save_name.trim().is_empty() {
                        (default_save_name(), self.save_comment.clone())
                    } else {
                        (self.save_name.clone(), self.save_comment.clone())
                    };
                    self.job = Some(jobs::save(ctx, f, name, comment, None));
                }
                ui.add_space(12.0);

                if self.only.is_none() && (self.advanced || !tracked) {
                    self.documents_list(ui, ctx);
                    ui.add_space(10.0);
                }
                if tracked {
                    self.history_list(ui, ctx);
                }
            });
        if let Some(job) = summary_request {
            self.job = Some(job);
        }
    }

    fn documents_list(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(state) = &self.state else { return };
        ui.label(
            RichText::new(if self.only.is_some() {
                "DOCUMENT".to_string()
            } else {
                format!("DOCUMENTS ({})", state.scan.files.len())
            })
            .small()
            .strong()
            .weak(),
        );
        // Documents présents, puis documents supprimés depuis la dernière sauvegarde.
        let meta = &state.meta;
        let mut rows: Vec<(String, Status, bool)> = state
            .scan
            .files
            .iter()
            .map(|f| {
                (
                    f.relative.clone(),
                    state
                        .status
                        .get(&f.relative)
                        .copied()
                        .unwrap_or(Status::Unchanged),
                    f.open_in_word,
                )
            })
            .collect();
        rows.extend(
            state
                .status
                .iter()
                .filter(|(_, s)| **s == Status::Deleted)
                .map(|(r, s)| (r.clone(), *s, false)),
        );
        if let Some(o) = &self.only {
            rows.retain(|(r, _, _)| r == o);
        }
        // Les documents modifiés, nouveaux ou supprimés d'abord : on les voit tout de suite.
        rows.sort_by_key(|(_, s, _)| *s == Status::Unchanged);
        let doc_statuses: Vec<Option<DocStatus>> = rows
            .iter()
            .map(|(r, _, _)| meta.statuses.get(r).copied())
            .collect();
        let mut clicked = None;
        let row_h = 26.0;
        egui::ScrollArea::vertical()
            .id_salt("docs")
            .max_height(ui.available_height() * 0.55)
            .auto_shrink([false, true])
            .show_rows(ui, row_h, rows.len(), |ui, range| {
                for (i, (rel, st, open)) in rows[range.clone()].iter().enumerate() {
                    let doc_status = doc_statuses[range.start + i];
                    ui.horizontal(|ui| {
                        let sel = self.selected.as_deref() == Some(rel.as_str());
                        let name = rel.rsplit('/').next().unwrap_or(rel);
                        let r = ui.add(
                            egui::Button::selectable(sel, name)
                                .right_text("")
                                .truncate()
                                .frame_when_inactive(false)
                                .min_size(Vec2::new(ui.available_width() - 90.0, row_h - 4.0)),
                        );
                        if r.clicked() {
                            clicked = Some(rel.clone());
                        }
                        r.on_hover_text(rel.as_str());
                        if let Some((t, c)) = status_badge(*st) {
                            badge(ui, t, c);
                        } else if let Some(d) = doc_status {
                            badge(ui, d.label(), crate::theme::doc_status_color(d));
                        }
                        if *open {
                            ui.label(RichText::new("✎").color(ORANGE_DARK))
                                .on_hover_text("Ouvert dans Word");
                        }
                    });
                }
            });
        if let Some(rel) = clicked {
            self.select(ctx, rel);
        }
    }

    fn history_list(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let trashed = self.state.as_ref().map(|s| s.trashed()).unwrap_or_default();
        if self.advanced && !trashed.is_empty() {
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
        if self.advanced {
            ui.add(
                egui::TextEdit::singleline(&mut self.history_query)
                    .hint_text("Rechercher une version")
                    .desired_width(f32::INFINITY),
            );
        }
        let q = self.history_query.trim().to_lowercase();
        let selected = self.selected.clone();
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
                    if self.advanced && !q.is_empty() {
                        let hay = format!(
                            "{} {} {} {}",
                            v.name,
                            v.comment,
                            v.tag.as_deref().unwrap_or(""),
                            date(v.created)
                        )
                        .to_lowercase();
                        if !hay.contains(&q) {
                            continue;
                        }
                    }
                    shown += 1;
                    let row = ui
                        .scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
                            ui.set_width(ui.available_width());
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(crate::theme::strong(v.name.as_str(), 14.0));
                                if let Some(t) = &v.tag
                                    && t != &v.name
                                {
                                    badge(ui, t, Color32::from_rgb(0xb4, 0x53, 0x09));
                                } else if v.tag.is_some() {
                                    badge(ui, "version", Color32::from_rgb(0xb4, 0x53, 0x09));
                                }
                            });
                            let mut sub = ago(now - v.created);
                            if i == 0 {
                                sub.push_str(" · version actuelle");
                            }
                            ui.label(RichText::new(sub).small().weak());
                            if self.advanced && !v.comment.is_empty() {
                                ui.label(RichText::new(&v.comment).small().italics());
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
        if let Some(id) = compare {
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
        let summary = ready.map(|d| d.summary.sentence());

        // Barre compacte : Pages / Texte, le résumé, la navigation et le choix des versions.
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.text_mode, false, "Pages");
            ui.selectable_value(&mut self.text_mode, true, "Texte");
            if let Some(s) = &summary {
                ui.separator();
                ui.label(RichText::new(s).strong());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let arrow = if self.versions_open { "⏶" } else { "⏷" };
                let text = format!(
                    "{}  →  {}  {arrow}",
                    self.version_label(l),
                    self.version_label(r)
                );
                if ui
                    .add(egui::Button::new(RichText::new(text).small()))
                    .clicked()
                {
                    self.versions_open = !self.versions_open;
                }
                if summary.is_some() && !self.text_mode {
                    ui.separator();
                    self.pages.nav(ui);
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
                if let Side::Saved(id) = l {
                    if open_in_word {
                        ui.label(
                            RichText::new("Ferme Word pour revenir à la version de gauche.")
                                .color(ORANGE_DARK),
                        );
                    } else if ui
                        .add_enabled(
                            !self.busy(),
                            egui::Button::new("↶ Revenir à la version de gauche…"),
                        )
                        .clicked()
                    {
                        self.restore_dialog = Some(RestoreDialog {
                            rel: rel.clone(),
                            id,
                            label: self.version_label(l),
                        });
                    }
                }
            });
        }
        // Seul un vrai choix dans les menus change la comparaison.
        if (l, r) != before {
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
        if diff.summary.is_empty() {
            ui.label(RichText::new("Le texte et les images sont identiques entre ces deux versions (la mise en forme a peut-être changé).").weak());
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
                    _ => jobs::save(ctx, f, tag.clone(), self.save_comment.clone(), Some(tag)),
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
                    ui.label("Git Word va se fermer, s'installer et se relancer.");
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
                            self.job =
                                Some(jobs::save(ctx, f, name, self.save_comment.clone(), None));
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

        if let Some(d) = &self.restore_dialog {
            let modified = self.status_of(&d.rel) != Status::Unchanged;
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
                    ui.horizontal(|ui| {
                        if ui.button("Annuler").clicked() {
                            close = true;
                        }
                        if ui.button(RichText::new("Revenir à cette version").strong()).clicked() {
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
