//! Travaux longs lancés hors de la fenêtre (analyse, sauvegarde, comparaison, restauration),
//! pour qu'elle reste fluide même avec de gros documents.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use gitword_core::{Scan, scan_word_files};
use gitword_diff::{Row, Summary};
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
    Pages(Result<PagesResult, String>),
    Restored(Result<String, String>),
    Exported(Result<String, String>),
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

/// Le .docx entier d'un côté de la comparaison (vide s'il n'existe pas de ce côté).
fn docx_bytes(
    store: Option<&Store>,
    root: &Path,
    rel: &str,
    side: Side,
    versions: &[Version],
) -> Result<Vec<u8>, String> {
    match side {
        Side::Now => {
            let path = root.join(rel);
            if !path.exists() {
                return Ok(Vec::new());
            }
            std::fs::read(&path).map_err(|e| e.to_string())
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
            store.rebuild(entry).map_err(|e| e.to_string())
        }
    }
}

fn xml_of(docx: &[u8]) -> Result<Vec<u8>, String> {
    if docx.is_empty() {
        return Ok(Vec::new());
    }
    gitword_render::document_xml(docx).map_err(|_| {
        "La comparaison n'est possible que pour les documents .docx (pas encore les anciens .doc)."
            .to_string()
    })
}

/// Fond des paragraphes retirés ou modifiés (à gauche) et ajoutés ou modifiés (à droite).
pub const REMOVED_FILL: [u8; 3] = [0xFF, 0xD2, 0xD2];
pub const ADDED_FILL: [u8; 3] = [0xC8, 0xF0, 0xD0];

fn hex(c: [u8; 3]) -> String {
    format!("{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// Un côté mis en page, avec les pages où il y a des changements.
pub struct PagesSide {
    pub laid: Option<Arc<gitword_render::Laid>>,
    pub changed: Vec<usize>,
}

pub struct PagesResult {
    pub rel: String,
    pub left: PagesSide,
    pub right: PagesSide,
}

fn lay_out(
    docx: &[u8],
    xml: &[u8],
    slots: &[usize],
    changed: &[usize],
    fill: [u8; 3],
) -> Result<PagesSide, String> {
    if docx.is_empty() {
        return Ok(PagesSide {
            laid: None,
            changed: Vec::new(),
        });
    }
    let ordinals = changed
        .iter()
        .filter_map(|&i| slots.get(i).copied())
        .collect();
    let shaded = gitword_diff::shade_paragraphs(xml, &ordinals, &hex(fill));
    let bytes = gitword_render::replace_document_xml(docx, &shaded)?;
    let laid = gitword_render::Laid::open(&bytes)?;
    let pages = if changed.is_empty() {
        Vec::new()
    } else {
        laid.pages_with_color(fill)
    };
    Ok(PagesSide {
        laid: Some(Arc::new(laid)),
        changed: pages,
    })
}

/// Compare deux versions d'un document : d'abord le texte (rapide), puis les vraies pages.
pub fn diff(
    ctx: &egui::Context,
    root: PathBuf,
    rel: String,
    left: Side,
    right: Side,
    versions: Vec<Version>,
) -> Job {
    let ctx2 = ctx.clone();
    spawn(ctx, false, "Comparaison…", move |tx| {
        let store = Store::open(&root);
        let sides = (|| -> Result<_, String> {
            let a = docx_bytes(store.as_ref(), &root, &rel, left, &versions)?;
            let b = docx_bytes(store.as_ref(), &root, &rel, right, &versions)?;
            let (xa, xb) = (xml_of(&a)?, xml_of(&b)?);
            Ok((a, b, xa, xb))
        })();
        let (a, b, xa, xb) = match sides {
            Ok(v) => v,
            Err(e) => {
                let _ = tx.send(Msg::Diff(Err(e)));
                return;
            }
        };
        let (pa, sa) = gitword_diff::paragraphs_indexed(&xa);
        let (pb, sb) = gitword_diff::paragraphs_indexed(&xb);
        let (rows, summary) = gitword_diff::compare(&pa, &pb, 2);
        let (ca, cb) = gitword_diff::changed_paragraphs(&pa, &pb);
        let _ = tx.send(Msg::Diff(Ok(DiffResult {
            rel: rel.clone(),
            left,
            right,
            rows,
            summary,
        })));
        ctx2.request_repaint();
        // Les deux mises en page en parallèle.
        let (l, r) = std::thread::scope(|s| {
            let l = s.spawn(|| lay_out(&a, &xa, &sa, &ca, REMOVED_FILL));
            let r = lay_out(&b, &xb, &sb, &cb, ADDED_FILL);
            (
                l.join()
                    .unwrap_or_else(|_| Err("erreur de mise en page".into())),
                r,
            )
        });
        let result = match (l, r) {
            (Ok(left), Ok(right)) => Ok(PagesResult { rel, left, right }),
            (Err(e), _) | (_, Err(e)) => Err(e),
        };
        let _ = tx.send(Msg::Pages(result));
    })
}

/// Rend une page en image, hors de la fenêtre.
pub fn render_page(
    ctx: &egui::Context,
    laid: Arc<gitword_render::Laid>,
    page: usize,
    scale: f32,
    tx: Sender<(PageKey, Option<gitword_render::PageImage>)>,
    key: PageKey,
) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let img = laid.render(page, scale);
        let _ = tx.send((key, img));
        ctx.request_repaint();
    });
}

/// Identifie une image de page : côté (0 gauche, 1 droite), page, largeur en pixels, génération.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageKey {
    pub side: u8,
    pub page: usize,
    pub width: u32,
    pub generation: u64,
}

/// Ce qu'on exporte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    Word,
    Pdf,
}

/// Exporte un côté (document actuel ou sauvegarde) en Word ou en PDF vers `dest`.
pub fn export(
    ctx: &egui::Context,
    root: PathBuf,
    rel: String,
    side: Side,
    versions: Vec<Version>,
    kind: ExportKind,
    dest: PathBuf,
) -> Job {
    spawn(ctx, false, "Export…", move |tx| {
        let result = (|| -> Result<String, String> {
            let store = Store::open(&root);
            let docx = docx_bytes(store.as_ref(), &root, &rel, side, &versions)?;
            if docx.is_empty() {
                return Err("Ce document n'existe pas dans cette version.".into());
            }
            let bytes = match kind {
                ExportKind::Word => docx,
                ExportKind::Pdf => gitword_render::to_pdf(&docx)?,
            };
            write_file(&dest, &bytes)
        })();
        let _ = tx.send(Msg::Exported(result));
    })
}

/// Écrit le PDF de relecture : la version de droite avec ses changements surlignés.
pub fn export_review(ctx: &egui::Context, laid: Arc<gitword_render::Laid>, dest: PathBuf) -> Job {
    spawn(ctx, false, "PDF de relecture…", move |tx| {
        let result = laid.pdf().and_then(|b| write_file(&dest, &b));
        let _ = tx.send(Msg::Exported(result));
    })
}

fn write_file(dest: &Path, bytes: &[u8]) -> Result<String, String> {
    std::fs::write(dest, bytes).map_err(|e| format!("{} : {e}", dest.display()))?;
    Ok(format!(
        "Exporté : {}",
        dest.file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    ))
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
