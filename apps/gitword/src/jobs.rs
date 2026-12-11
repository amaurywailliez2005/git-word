//! Travaux longs lancés hors de la fenêtre (analyse, sauvegarde, comparaison, restauration),
//! pour qu'elle reste fluide même avec de gros documents.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use gitword_core::{Scan, scan_word_files};
use gitword_diff::{Para, Row, Summary};
use gitword_store::{Status, Store, Version};

/// Tout ce qu'on sait d'un dossier après l'avoir analysé.
pub struct FolderState {
    pub scan: Scan,
    /// Vrai si le dossier a déjà un historique `.gitword`.
    pub tracked: bool,
    /// Sauvegardes, la plus récente d'abord.
    pub versions: Vec<Version>,
    pub status: BTreeMap<String, Status>,
}

impl FolderState {
    pub fn changes(&self) -> usize {
        self.status
            .values()
            .filter(|s| **s != Status::Unchanged)
            .count()
    }
}

/// Un côté d'une comparaison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Le document tel qu'il est dans le dossier.
    Now,
    /// Le document dans une sauvegarde.
    Saved(u32),
}

pub struct DiffResult {
    pub rel: String,
    pub left: Side,
    pub right: Side,
    pub rows: Vec<Row>,
    pub summary: Summary,
}

pub enum Msg {
    Progress(String),
    Folder(Result<FolderState, String>),
    Saved(Result<String, String>),
    Diff(Result<DiffResult, String>),
    Restored(Result<String, String>),
}

pub struct Job {
    pub rx: Receiver<Msg>,
    pub progress: String,
    /// Une vérification silencieuse n'affiche pas d'écran d'attente.
    pub silent: bool,
}

fn spawn(
    ctx: &egui::Context,
    silent: bool,
    first: &str,
    work: impl FnOnce(&Sender<Msg>) + Send + 'static,
) -> Job {
    let (tx, rx) = channel();
    let ctx2 = ctx.clone();
    std::thread::spawn(move || {
        work(&tx);
        ctx2.request_repaint();
    });
    Job {
        rx,
        progress: first.to_string(),
        silent,
    }
}

fn progress(tx: &Sender<Msg>, ctx: &egui::Context, text: String) {
    let _ = tx.send(Msg::Progress(text));
    ctx.request_repaint();
}

/// Analyse le dossier et compare avec la dernière sauvegarde.
pub fn analyse(ctx: &egui::Context, root: PathBuf, silent: bool) -> Job {
    let ctx2 = ctx.clone();
    spawn(ctx, silent, "Analyse du dossier…", move |tx| {
        let mut last = std::time::Instant::now();
        let scan = scan_word_files(&root, &mut |n| {
            if last.elapsed().as_millis() > 100 {
                last = std::time::Instant::now();
                progress(
                    tx,
                    &ctx2,
                    format!("Analyse du dossier… {n} document(s) Word trouvé(s)"),
                );
            }
        });
        let result = scan
            .map_err(|e| format!("Impossible de lire le dossier : {e}"))
            .and_then(|scan| {
                let Some(store) = Store::open(&root) else {
                    return Ok(FolderState {
                        scan,
                        tracked: false,
                        versions: Vec::new(),
                        status: BTreeMap::new(),
                    });
                };
                let versions = store.versions().map_err(|e| e.to_string())?;
                let listing = listing(&root, &scan);
                let status = store.status(versions.first(), &listing);
                Ok(FolderState {
                    scan,
                    tracked: true,
                    versions,
                    status,
                })
            });
        let _ = tx.send(Msg::Folder(result));
    })
}

fn listing(root: &Path, scan: &Scan) -> Vec<(String, u64, i128)> {
    scan.files
        .iter()
        .map(|f| {
            let mtime = std::fs::metadata(root.join(&f.relative))
                .map(|m| gitword_store::mtime_of(&m))
                .unwrap_or(0);
            (f.relative.clone(), f.size, mtime)
        })
        .collect()
}

/// Sauvegarde l'état actuel (et crée l'historique s'il n'existe pas).
pub fn save(
    ctx: &egui::Context,
    root: PathBuf,
    name: String,
    comment: String,
    tag: Option<String>,
) -> Job {
    let ctx2 = ctx.clone();
    spawn(ctx, false, "Sauvegarde…", move |tx| {
        let result = (|| -> Result<String, String> {
            let store = match Store::open(&root) {
                Some(s) => s,
                None => Store::init(&root).map_err(|e| e.to_string())?,
            };
            let scan = scan_word_files(&root, &mut |_| {}).map_err(|e| e.to_string())?;
            let names: Vec<String> = scan.files.iter().map(|f| f.relative.clone()).collect();
            let v = store
                .save(&name, &comment, &names, &mut |done, total| {
                    progress(
                        tx,
                        &ctx2,
                        format!("Sauvegarde… {done} / {total} document(s)"),
                    );
                })
                .map_err(|e| e.to_string())?;
            if let Some(t) = tag.filter(|t| !t.trim().is_empty()) {
                store.set_tag(v.id, &t).map_err(|e| e.to_string())?;
                return Ok(format!("« {} » sauvegardée comme {}", v.name, t.trim()));
            }
            Ok(format!("Version « {} » sauvegardée", v.name))
        })();
        let _ = tx.send(Msg::Saved(result));
    })
}

/// Donne un nom de version à une sauvegarde existante.
pub fn tag(ctx: &egui::Context, root: PathBuf, id: u32, tag: String) -> Job {
    spawn(ctx, false, "Création de la version…", move |tx| {
        let result = Store::open(&root)
            .ok_or_else(|| "Ce dossier n'a pas encore d'historique.".to_string())
            .and_then(|s| s.set_tag(id, &tag).map_err(|e| e.to_string()))
            .map(|_| format!("{} créée", tag.trim()));
        let _ = tx.send(Msg::Saved(result));
    })
}

fn document_xml(
    store: Option<&Store>,
    root: &Path,
    rel: &str,
    side: Side,
    versions: &[Version],
) -> Result<Vec<Para>, String> {
    let bytes = match side {
        Side::Now => {
            let path = root.join(rel);
            if !path.exists() {
                return Ok(Vec::new());
            }
            gitword_store::read_current_part(&path, "word/document.xml")
        }
        Side::Saved(id) => {
            let Some(entry) = versions
                .iter()
                .find(|v| v.id == id)
                .and_then(|v| v.files.get(rel))
            else {
                return Ok(Vec::new());
            };
            let store = store.ok_or("historique introuvable")?;
            store.part(entry, "word/document.xml")
        }
    };
    let bytes = bytes.map_err(|_| {
        "La comparaison du texte n'est possible que pour les documents .docx (pas les anciens .doc).".to_string()
    })?;
    Ok(gitword_diff::paragraphs(&bytes))
}

/// Compare deux versions d'un document.
pub fn diff(
    ctx: &egui::Context,
    root: PathBuf,
    rel: String,
    left: Side,
    right: Side,
    versions: Vec<Version>,
) -> Job {
    spawn(ctx, false, "Comparaison…", move |tx| {
        let result = (|| -> Result<DiffResult, String> {
            let store = Store::open(&root);
            let old = document_xml(store.as_ref(), &root, &rel, left, &versions)?;
            let new = document_xml(store.as_ref(), &root, &rel, right, &versions)?;
            let (rows, summary) = gitword_diff::compare(&old, &new, 2);
            Ok(DiffResult {
                rel,
                left,
                right,
                rows,
                summary,
            })
        })();
        let _ = tx.send(Msg::Diff(result));
    })
}

/// Remet un document comme dans une sauvegarde, après avoir sauvegardé l'état actuel s'il a changé.
pub fn restore(
    ctx: &egui::Context,
    root: PathBuf,
    rel: String,
    id: u32,
    label: String,
    modified: bool,
) -> Job {
    spawn(ctx, false, "Retour à la version…", move |tx| {
        let result = (|| -> Result<String, String> {
            let store = Store::open(&root).ok_or("historique introuvable")?;
            if modified {
                let scan = scan_word_files(&root, &mut |_| {}).map_err(|e| e.to_string())?;
                let names: Vec<String> = scan.files.iter().map(|f| f.relative.clone()).collect();
                store
                    .save(
                        &format!("Avant le retour à « {label} »"),
                        "Sauvegarde automatique",
                        &names,
                        &mut |_, _| {},
                    )
                    .map_err(|e| e.to_string())?;
            }
            let versions = store.versions().map_err(|e| e.to_string())?;
            let entry = versions
                .iter()
                .find(|v| v.id == id)
                .and_then(|v| v.files.get(&rel))
                .ok_or("Ce document n'existe pas dans cette version.")?;
            store.restore(entry, &rel).map_err(|e| e.to_string())?;
            Ok(format!("{rel} est revenu à « {label} »"))
        })();
        let _ = tx.send(Msg::Restored(result));
    })
}
