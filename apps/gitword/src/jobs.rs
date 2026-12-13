//! Travaux longs lancés hors de la fenêtre (analyse, sauvegarde, comparaison, restauration),
//! pour qu'elle reste fluide même avec de gros documents.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use gitword_core::{Scan, scan_word_files};
use gitword_diff::{Row, Summary};
use gitword_store::{DocMeta, Status, Store, Version};

/// Tout ce qu'on sait d'un dossier après l'avoir analysé.
pub struct FolderState {
    pub scan: Scan,
    /// Vrai si le dossier a déjà un historique `.gitword`.
    pub tracked: bool,
    /// Sauvegardes, la plus récente d'abord.
    pub versions: Vec<Version>,
    pub status: BTreeMap<String, Status>,
    /// Statuts et renommages des documents.
    pub meta: DocMeta,
}

impl FolderState {
    /// Documents présents dans une sauvegarde mais plus dans le dossier (hors anciens noms
    /// de documents renommés) : la corbeille.
    pub fn trashed(&self) -> Vec<String> {
        let present: std::collections::HashSet<&str> = self
            .scan
            .files
            .iter()
            .map(|f| f.relative.as_str())
            .collect();
        let mut out: Vec<String> = self
            .versions
            .iter()
            .flat_map(|v| v.files.keys())
            .filter(|r| !present.contains(r.as_str()) && !self.meta.is_old_name(r))
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        out.sort_by_key(|r| gitword_core::natural_key(r));
        out
    }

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
    Summary(String),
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
                        meta: DocMeta::default(),
                    });
                };
                let meta = store.meta();
                let versions = store.versions().map_err(|e| e.to_string())?;
                let listing = listing(&root, &scan);
                let mut status = store.status(versions.first(), &listing);
                // Un document renommé depuis la dernière sauvegarde : il est « modifié »
                // (à sauvegarder sous son nouveau nom) et son ancien nom n'est pas « supprimé ».
                for (new, old) in &meta.renamed_from {
                    if status.get(new) == Some(&Status::Added) {
                        status.insert(new.clone(), Status::Modified);
                        if status.get(old) == Some(&Status::Deleted) {
                            status.remove(old);
                        }
                    }
                }
                Ok(FolderState {
                    scan,
                    tracked: true,
                    versions,
                    status,
                    meta,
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
                return Ok(format!("{} créée", t.trim()));
            }
            Ok(format!("« {} » sauvegardée", v.name))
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
            let store = store.ok_or("historique introuvable")?;
            let meta = store.meta();
            let Some(entry) = versions
                .iter()
                .find(|v| v.id == id)
                .and_then(|v| meta.entry_in(rel, v))
            else {
                return Ok(Vec::new());
            };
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
/// Cadre des images retirées (rouge) et ajoutées (vert).
const IMAGE_FRAME: [[u8; 3]; 2] = [[0xDC, 0x26, 0x26], [0x16, 0xA3, 0x4A]];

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
    /// Rangées affichées : la page de gauche et celle de droite mises en face
    /// (`None` quand la page n'existe que d'un côté).
    pub rows: Vec<(Option<usize>, Option<usize>)>,
}

/// Met en face les pages qui se correspondent, d'après les paragraphes qu'elles partagent.
/// Une page ajoutée ou retirée reste seule sur sa rangée, au lieu de décaler toute la suite.
pub fn align_pages(a: &[Vec<u64>], b: &[Vec<u64>]) -> Vec<(Option<usize>, Option<usize>)> {
    let (n, m) = (a.len(), b.len());
    let sim = |i: usize, j: usize| -> f32 {
        let (x, y) = (&a[i], &b[j]);
        if x.is_empty() && y.is_empty() {
            return 0.35; // pages d'images seules : on les met en face si rien ne s'y oppose
        }
        let common = x.iter().filter(|h| y.binary_search(h).is_ok()).count();
        common as f32 / x.len().max(y.len()) as f32
    };
    // Meilleur appariement dans l'ordre (comme un diff), sans croisements.
    let mut best = vec![vec![0.0f32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let s = sim(i, j);
            let pair = if s >= 0.25 {
                best[i + 1][j + 1] + s
            } else {
                f32::MIN
            };
            best[i][j] = pair.max(best[i + 1][j]).max(best[i][j + 1]);
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut rows = Vec::with_capacity(n.max(m));
    while i < n && j < m {
        let s = sim(i, j);
        if s >= 0.25 && best[i][j] == best[i + 1][j + 1] + s {
            rows.push((Some(i), Some(j)));
            i += 1;
            j += 1;
        } else if best[i][j] == best[i + 1][j] {
            rows.push((Some(i), None));
            i += 1;
        } else {
            rows.push((None, Some(j)));
            j += 1;
        }
    }
    rows.extend((i..n).map(|i| (Some(i), None)));
    rows.extend((j..m).map(|j| (None, Some(j))));
    // Deux pages seules qui se suivent (une retirée, une ajoutée) : on les met côte à côte.
    let mut out: Vec<(Option<usize>, Option<usize>)> = Vec::with_capacity(rows.len());
    for r in rows {
        match (out.last_mut(), r) {
            (Some(last @ (Some(_), None)), (None, Some(j))) => last.1 = Some(j),
            (Some(last @ (None, Some(_))), (Some(i), None)) => last.0 = Some(i),
            _ => out.push(r),
        }
    }
    out
}

fn lay_out(
    docx: &[u8],
    xml: &[u8],
    slots: &[usize],
    changed: &[usize],
    fill: [u8; 3],
    images: &std::collections::HashSet<String>,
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
    let bytes =
        gitword_render::frame_media(&bytes, images, IMAGE_FRAME[usize::from(fill == ADDED_FILL)])
            .unwrap_or(bytes);
    // (les pages marquées sont cherchées plus bas, une fois la mise en page faite)
    let laid = gitword_render::Laid::open(&bytes)?;
    let frame = IMAGE_FRAME[usize::from(fill == ADDED_FILL)];
    let pages = laid.pages_with_marks(
        (!changed.is_empty()).then_some(fill),
        (!images.is_empty()).then_some(frame),
    );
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
        // Images présentes d'un seul côté (ajoutées, retirées ou remplacées).
        let (ma, mb) = (
            gitword_render::media_hashes(&a),
            gitword_render::media_hashes(&b),
        );
        let only =
            |x: &[(String, u64)], y: &[(String, u64)]| -> std::collections::HashSet<String> {
                x.iter()
                    .filter(|(_, h)| !y.iter().any(|(_, k)| k == h))
                    .map(|(n, _)| n.clone())
                    .collect()
            };
        let (gone, new) = (only(&ma, &mb), only(&mb, &ma));
        let (l, r) = std::thread::scope(|s| {
            let l = s.spawn(|| lay_out(&a, &xa, &sa, &ca, REMOVED_FILL, &gone));
            let r = lay_out(&b, &xb, &sb, &cb, ADDED_FILL, &new);
            (
                l.join()
                    .unwrap_or_else(|_| Err("erreur de mise en page".into())),
                r,
            )
        });
        let result = match (l, r) {
            (Ok(left), Ok(right)) => {
                let keys =
                    |p: &PagesSide| p.laid.as_ref().map(|l| l.page_keys()).unwrap_or_default();
                let rows = align_pages(&keys(&left), &keys(&right));
                Ok(PagesResult {
                    rel,
                    left,
                    right,
                    rows,
                })
            }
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
    tx: Sender<(PageKey, Option<egui::ColorImage>)>,
    key: PageKey,
) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        // La conversion se fait ici, pas dans l'interface : l'image arrive prête à afficher.
        let t = std::time::Instant::now();
        let img = laid.render(page, scale).map(|img| {
            egui::ColorImage::from_rgba_unmultiplied(
                [img.width as usize, img.height as usize],
                &img.rgba,
            )
        });
        if std::env::var_os("GITWORD_DEBUG").is_some() {
            eprintln!(
                "rendu page {} à {} px : {} ms",
                page + 1,
                key.width,
                t.elapsed().as_millis()
            );
        }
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

/// Résume les changements depuis la dernière sauvegarde, document par document.
pub fn summarize(
    ctx: &egui::Context,
    root: PathBuf,
    status: BTreeMap<String, Status>,
    meta: DocMeta,
    latest: Option<Version>,
) -> Job {
    spawn(ctx, false, "Résumé des changements…", move |tx| {
        let store = Store::open(&root);
        let mut lines = Vec::new();
        let short = |rel: &str| {
            let f = rel.rsplit('/').next().unwrap_or(rel);
            f.rsplit_once('.').map_or(f, |(s, _)| s).to_string()
        };
        for (rel, st) in &status {
            let line = match st {
                Status::Unchanged => continue,
                Status::Added => "nouveau document".to_string(),
                Status::Deleted => "retiré du dossier".to_string(),
                Status::Modified => {
                    let mut parts = Vec::new();
                    if let Some(old) = meta.renamed_from.get(rel) {
                        parts.push(format!("renommé (avant : {})", short(old)));
                    }
                    let saved = latest
                        .as_ref()
                        .and_then(|v| meta.entry_in(rel, v))
                        .zip(store.as_ref())
                        .and_then(|(e, s)| s.part(e, "word/document.xml").ok());
                    let now =
                        gitword_store::read_current_part(&root.join(rel), "word/document.xml").ok();
                    match (saved, now) {
                        (Some(a), Some(b)) => {
                            let (_, sum) = gitword_diff::compare(
                                &gitword_diff::paragraphs(&a),
                                &gitword_diff::paragraphs(&b),
                                0,
                            );
                            if !sum.is_empty() {
                                parts.push(sum.sentence());
                            } else if parts.is_empty() {
                                parts.push("mise en forme modifiée".into());
                            }
                        }
                        _ => {
                            if parts.is_empty() {
                                parts.push("modifié".into());
                            }
                        }
                    }
                    parts.join(", ")
                }
            };
            lines.push(format!("• {} : {line}", short(rel)));
        }
        let _ = tx.send(Msg::Summary(lines.join("\n")));
    })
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

/// Nom d'un export : `Document_Version-2.0_2026-12-11.pdf`, `Document_Sauvegarde-7_….docx`,
/// ou `Document_Actuel_….pdf` pour le document tel qu'il est dans le dossier.
pub fn export_name(rel: &str, v: Option<&Version>, suffix: &str, ext: &str) -> String {
    let file = rel.rsplit('/').next().unwrap_or(rel);
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let label = match v {
        Some(v) => match &v.tag {
            Some(t) => {
                let t = t.trim();
                let t = t.strip_prefix("Version").unwrap_or(t).trim();
                format!("Version-{t}")
            }
            None => format!("Sauvegarde-{}", v.id),
        },
        None => "Actuel".to_string(),
    };
    let when = v
        .and_then(|v| chrono::DateTime::from_timestamp(v.created, 0))
        .map(|d| d.with_timezone(&chrono::Local))
        .unwrap_or_else(chrono::Local::now)
        .format("%Y-%m-%d");
    let clean = |s: &str| {
        s.chars()
            .map(|c| {
                if "/\\:*?\"<>|".contains(c) || c.is_whitespace() {
                    '-'
                } else {
                    c
                }
            })
            .collect::<String>()
    };
    format!("{}_{}{suffix}_{when}.{ext}", stem, clean(&label))
}

/// « Extraire en PDF » : pour chaque dossier, la dernière version nommée de chaque document
/// .docx, en PDF, dans `dest/<nom du dossier>/`.
pub fn extract_pdfs(ctx: &egui::Context, folders: Vec<PathBuf>, dest: PathBuf) -> Job {
    let ctx2 = ctx.clone();
    spawn(ctx, false, "Extraction en PDF…", move |tx| {
        let (mut done, mut failed, mut skipped) = (0usize, Vec::new(), Vec::new());
        for folder in &folders {
            let name = folder.file_name().map_or_else(
                || "Dossier".to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let Some(store) = Store::open(folder) else {
                skipped.push(format!("{name} (pas suivi)"));
                continue;
            };
            let versions = store.versions().unwrap_or_default();
            let Some(v) = versions.iter().find(|v| v.tag.is_some()) else {
                skipped.push(format!("{name} (aucune version nommée)"));
                continue;
            };
            let out_dir = dest.join(&name);
            if let Err(e) = std::fs::create_dir_all(&out_dir) {
                failed.push(format!("{name} : {e}"));
                continue;
            }
            let docs: Vec<_> = v
                .files
                .iter()
                .filter(|(rel, _)| rel.to_ascii_lowercase().ends_with(".docx"))
                .collect();
            // Plusieurs documents à la fois (chacun reste en mémoire le temps de sa mise en page).
            let workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
            let next = std::sync::atomic::AtomicUsize::new(0);
            let results = std::sync::Mutex::new(Vec::new());
            std::thread::scope(|s| {
                for _ in 0..workers {
                    s.spawn(|| {
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some((rel, entry)) = docs.get(i) else {
                                break;
                            };
                            let _ = tx.send(Msg::Progress(format!(
                                "{name} : {rel} ({}/{})",
                                i + 1,
                                docs.len()
                            )));
                            ctx2.request_repaint();
                            let r = store
                                .rebuild(entry)
                                .map_err(|e| e.to_string())
                                .and_then(|b| gitword_render::to_pdf(&b))
                                .and_then(|pdf| {
                                    let file = export_name(rel, Some(v), "", "pdf");
                                    std::fs::write(out_dir.join(file), pdf)
                                        .map_err(|e| e.to_string())
                                });
                            if let Ok(mut all) = results.lock() {
                                all.push(r.map_err(|e| format!("{rel} : {e}")));
                            }
                        }
                    });
                }
            });
            for r in results.into_inner().unwrap_or_default() {
                match r {
                    Ok(()) => done += 1,
                    Err(e) => failed.push(e),
                }
            }
        }
        let mut msg = format!("{done} PDF extrait{}", if done > 1 { "s" } else { "" });
        if !skipped.is_empty() {
            msg.push_str(&format!(" · ignorés : {}", skipped.join(", ")));
        }
        let result = if failed.is_empty() {
            Ok(msg)
        } else {
            Err(format!("{msg} · échecs : {}", failed.join(" ; ")))
        };
        let _ = tx.send(Msg::Exported(result));
    })
}

/// Sauvegarde tout le dossier si `modified` (avant une opération qui change un document).
fn save_first(store: &Store, root: &Path, modified: bool, why: &str) -> Result<(), String> {
    if !modified {
        return Ok(());
    }
    let scan = scan_word_files(root, &mut |_| {}).map_err(|e| e.to_string())?;
    let names: Vec<String> = scan.files.iter().map(|f| f.relative.clone()).collect();
    store
        .save(why, "Sauvegarde automatique", &names, &mut |_, _| {})
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Renomme un document (l'historique le suit).
pub fn rename(ctx: &egui::Context, root: PathBuf, old: String, new: String) -> Job {
    spawn(ctx, false, "Renommage…", move |tx| {
        let result = (|| -> Result<String, String> {
            let store = Store::open(&root).ok_or("historique introuvable")?;
            store
                .rename_document(&old, &new)
                .map_err(|e| e.to_string())?;
            Ok(format!("« {old} » s'appelle maintenant « {new} »"))
        })();
        let _ = tx.send(Msg::Restored(result));
    })
}

/// Met un document à la corbeille, après avoir sauvegardé l'état actuel s'il a changé.
pub fn trash(ctx: &egui::Context, root: PathBuf, rel: String, modified: bool) -> Job {
    spawn(ctx, false, "Mise à la corbeille…", move |tx| {
        let result = (|| -> Result<String, String> {
            let store = Store::open(&root).ok_or("historique introuvable")?;
            save_first(
                &store,
                &root,
                modified,
                &format!("Avant la suppression de « {rel} »"),
            )?;
            store.trash_document(&rel).map_err(|e| e.to_string())?;
            Ok(format!("« {rel} » est dans la corbeille"))
        })();
        let _ = tx.send(Msg::Restored(result));
    })
}

/// Ressort un document de la corbeille : sa dernière version sauvegardée.
pub fn untrash(ctx: &egui::Context, root: PathBuf, rel: String) -> Job {
    spawn(ctx, false, "Restauration…", move |tx| {
        let result = (|| -> Result<String, String> {
            let store = Store::open(&root).ok_or("historique introuvable")?;
            if root.join(&rel).exists() {
                return Err(format!("« {rel} » existe déjà dans le dossier"));
            }
            let versions = store.versions().map_err(|e| e.to_string())?;
            let (v, entry) = versions
                .iter()
                .find_map(|v| v.files.get(&rel).map(|e| (v, e)))
                .ok_or("Ce document n'est dans aucune sauvegarde.")?;
            store.restore(entry, &rel).map_err(|e| e.to_string())?;
            Ok(format!("« {rel} » est revenu (version « {} »)", v.name))
        })();
        let _ = tx.send(Msg::Restored(result));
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
            let meta = store.meta();
            let entry = versions
                .iter()
                .find(|v| v.id == id)
                .and_then(|v| meta.entry_in(&rel, v))
                .ok_or("Ce document n'existe pas dans cette version.")?;
            store.restore(entry, &rel).map_err(|e| e.to_string())?;
            Ok(format!("{rel} est revenu à « {label} »"))
        })();
        let _ = tx.send(Msg::Restored(result));
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn pages_mises_en_face() {
        let a = vec![vec![1, 2], vec![3, 4], vec![5, 6]];
        // Une page insérée après la première.
        let b = vec![vec![1, 2], vec![9, 10], vec![3, 4], vec![5, 6]];
        assert_eq!(
            super::align_pages(&a, &b),
            [
                (Some(0), Some(0)),
                (None, Some(1)),
                (Some(1), Some(2)),
                (Some(2), Some(3))
            ]
        );
    }

    /// Essai sur un vrai dossier : `GITWORD_ESSAI=/chemin cargo test -p gitword -- --ignored`.
    #[test]
    #[ignore]
    fn extraction_en_pdf() {
        let Some(dir) = std::env::var_os("GITWORD_ESSAI") else {
            return;
        };
        let dest = std::env::temp_dir().join("gitword-extrait");
        let _ = std::fs::remove_dir_all(&dest);
        let ctx = eframe::egui::Context::default();
        let job = super::extract_pdfs(&ctx, vec![dir.into()], dest.clone());
        loop {
            match job.rx.recv().unwrap() {
                super::Msg::Exported(r) => {
                    println!("{r:?}");
                    assert!(r.is_ok());
                    break;
                }
                super::Msg::Progress(p) => println!("{p}"),
                _ => {}
            }
        }
    }
}
