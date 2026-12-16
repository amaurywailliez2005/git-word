//! Travaux longs lancés hors de la fenêtre (analyse, sauvegarde, comparaison, restauration),
//! pour qu'elle reste fluide même avec de gros documents.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use gitword_core::{Scan, scan_word_files};
use gitword_diff::Row;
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
/// Analyse le dossier. Avec `only`, tout est vu du seul point de vue de ce document : ses
/// versions à lui, et son état par rapport à sa dernière version.
pub fn analyse(ctx: &egui::Context, root: PathBuf, only: Option<String>, silent: bool) -> Job {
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
                let mut versions = store.versions().map_err(|e| e.to_string())?;
                let mut listing = listing(&root, &scan);
                if let Some(o) = &only {
                    versions.retain(|v| meta.entry_in(o, v).is_some());
                    listing.retain(|(rel, _, _)| rel == o);
                }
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
                if let Some(o) = &only {
                    status.retain(|rel, _| rel == o);
                }
                Ok(FolderState {
                    scan,
                    tracked: only.is_none() || !versions.is_empty(),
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
    only: Option<String>,
) -> Job {
    let ctx2 = ctx.clone();
    spawn(ctx, false, "Sauvegarde…", move |tx| {
        let result = (|| -> Result<String, String> {
            let store = match Store::open(&root) {
                Some(s) => s,
                None => Store::init(&root).map_err(|e| e.to_string())?,
            };
            let scan = scan_word_files(&root, &mut |_| {}).map_err(|e| e.to_string())?;
            let names: Vec<String> = scan
                .files
                .iter()
                .map(|f| f.relative.clone())
                .filter(|r| only.as_ref().is_none_or(|o| o == r))
                .collect();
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
}

pub struct PagesResult {
    pub rel: String,
    pub left: PagesSide,
    pub right: PagesSide,
    /// Affichage « continu » : les passages de gauche et de droite mis en face.
    pub rows: Vec<AlignedRow>,
    /// Affichage « pages » : les pages entières qui se correspondent, en face.
    pub page_rows: Vec<AlignedRow>,
    /// Les images de chaque côté (gauche, droite), avec ce qui leur est arrivé.
    pub images: [Vec<Img>; 2],
}

/// Ce qui est arrivé à une image entre les deux versions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImgKind {
    /// Au même endroit des deux côtés.
    Same,
    /// La même image, ailleurs dans le document (Word a pu tout décaler autour).
    Moved,
    /// Présente d'un seul côté (ajoutée, retirée ou remplacée).
    Alone,
}

/// Une image sur une page d'un côté.
#[derive(Clone, Debug, PartialEq)]
pub struct Img {
    pub page: usize,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub kind: ImgKind,
}

/// Où se trouve un point (page, hauteur) dans les rangées : (rangée, hauteur depuis le haut
/// de la rangée, en points).
pub fn locate(rows: &[AlignedRow], side: usize, page: usize, y: f32) -> Option<(usize, f32)> {
    for (i, row) in rows.iter().enumerate() {
        let strips = if side == 0 { &row.left } else { &row.right };
        let mut above = 0.0;
        for st in strips {
            if st.page == page && st.y0 <= y && y < st.y1 {
                return Some((i, above + y - st.y0));
            }
            above += st.y1 - st.y0;
        }
    }
    None
}

/// Met en face les images des deux côtés (même contenu) et repère celles qui ont bougé.
/// Une image déplacée devient un changement à elle seule ; le texte qu'elle a décalé, lui,
/// n'est pas marqué. Les rangées qui contiennent une image déplacée comptent comme changées.
pub fn match_images(
    places: [&[gitword_render::ImagePlace]; 2],
    hashes: [&[(String, u64)]; 2],
    blocks: [&std::collections::HashMap<u32, u64>; 2],
    rows: &mut [AlignedRow],
    page_rows: &mut [AlignedRow],
) -> [Vec<Img>; 2] {
    let hash_of = |side: usize, media: &str| {
        hashes[side]
            .iter()
            .find(|(n, _)| n.rsplit('/').next() == Some(media))
            .map(|(_, h)| *h)
    };
    let mut out: [Vec<Img>; 2] = Default::default();
    let mut keys: [Vec<Option<u64>>; 2] = Default::default();
    for side in 0..2 {
        for p in places[side] {
            out[side].push(Img {
                page: p.page,
                x0: p.x0,
                y0: p.y0,
                x1: p.x1,
                y1: p.y1,
                kind: ImgKind::Alone,
            });
            keys[side].push(hash_of(side, &p.media));
        }
    }
    let mut used = vec![false; out[1].len()];
    for i in 0..out[0].len() {
        let Some(h) = keys[0][i] else { continue };
        // La même image de l'autre côté : la plus proche dans l'ordre de lecture.
        let mut best: Option<(usize, usize)> = None;
        for j in 0..out[1].len() {
            if used[j] || keys[1][j] != Some(h) {
                continue;
            }
            let d = i.abs_diff(j);
            if best.is_none_or(|(_, bd)| d < bd) {
                best = Some((j, d));
            }
        }
        let Some((j, _)) = best else { continue };
        used[j] = true;
        // Déplacée si elle n'est plus ancrée au même paragraphe (même texte). Le texte décalé
        // autour d'elle ne compte pas : seule l'image change.
        let key = |side: usize, p: &gitword_render::ImagePlace| {
            p.block.and_then(|b| blocks[side].get(&b).copied())
        };
        let (ka, kb) = (key(0, &places[0][i]), key(1, &places[1][j]));
        // Les deux paragraphes d'ancrage existent des deux côtés : l'image a changé de
        // paragraphe. (Si son paragraphe a été réécrit, c'est lui le changement, pas l'image.)
        let exists =
            |side: usize, k: Option<u64>| k.is_some_and(|k| blocks[side].values().any(|v| *v == k));
        let moved = ka != kb && exists(1, ka) && exists(0, kb);
        let kind = if moved { ImgKind::Moved } else { ImgKind::Same };
        out[0][i].kind = kind;
        out[1][j].kind = kind;
    }
    // Les rangées touchées par une image déplacée, ajoutée ou retirée.
    for list in [rows, page_rows] {
        for (side, imgs) in out.iter().enumerate() {
            for im in imgs.iter().filter(|im| im.kind != ImgKind::Same) {
                if let Some((r, _)) = locate(list, side, im.page, (im.y0 + im.y1) / 2.0) {
                    list[r].changed = true;
                }
            }
        }
    }
    out
}

/// Un morceau de page : de `y0` à `y1` (en points) de la page `page`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Strip {
    pub page: usize,
    pub y0: f32,
    pub y1: f32,
}

/// Une rangée de l'affichage : ce qui est montré à gauche et à droite, à la même hauteur.
/// Un côté vide (ou plus court) laisse une zone grise : le document y est « ouvert ».
#[derive(Clone, Debug, PartialEq)]
pub struct AlignedRow {
    pub left: Vec<Strip>,
    pub right: Vec<Strip>,
    /// Les deux côtés diffèrent ici.
    pub changed: bool,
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

/// Les pages entières mises en face (affichage « pages ») ; une page est « changée » si un
/// passage changé y figure.
fn whole_pages(left: &PagesSide, right: &PagesSide, rows: &[AlignedRow]) -> Vec<AlignedRow> {
    let keys = |p: &PagesSide| p.laid.as_ref().map(|l| l.page_keys()).unwrap_or_default();
    let mut changed = [
        std::collections::HashSet::new(),
        std::collections::HashSet::new(),
    ];
    for r in rows.iter().filter(|r| r.changed) {
        changed[0].extend(r.left.iter().map(|s| s.page));
        changed[1].extend(r.right.iter().map(|s| s.page));
    }
    let whole = |p: &PagesSide, i: Option<usize>| -> Vec<Strip> {
        match (i, &p.laid) {
            (Some(i), Some(l)) => vec![Strip {
                page: i,
                y0: 0.0,
                y1: l.page_size(i).1,
            }],
            _ => Vec::new(),
        }
    };
    align_pages(&keys(left), &keys(right))
        .into_iter()
        .map(|(a, b)| AlignedRow {
            left: whole(left, a),
            right: whole(right, b),
            changed: a.is_none_or(|a| changed[0].contains(&a))
                || b.is_none_or(|b| changed[1].contains(&b))
                || a.is_none() != b.is_none(),
        })
        .collect()
}

/// Les blocs d'un côté, dans l'ordre : empreinte et morceaux de pages.
fn blocks_of(laid: &gitword_render::Laid) -> Vec<(u64, Vec<Strip>)> {
    let (bands, keys) = laid.bands();
    let mut out: Vec<(u32, u64, Vec<Strip>)> = Vec::new();
    for b in bands {
        let strip = Strip {
            page: b.page,
            y0: b.y0,
            y1: b.y1,
        };
        match out.last_mut() {
            Some((block, _, strips)) if *block == b.block => strips.push(strip),
            _ => out.push((
                b.block,
                keys.get(&b.block).copied().unwrap_or(0),
                vec![strip],
            )),
        }
    }
    out.into_iter().map(|(_, k, s)| (k, s)).collect()
}

/// Met en face les blocs identiques des deux versions (comme un diff ligne à ligne) : les
/// passages qui n'ont pas changé restent toujours à la même hauteur des deux côtés.
pub fn align_blocks(a: &[(u64, Vec<Strip>)], b: &[(u64, Vec<Strip>)]) -> Vec<AlignedRow> {
    let (n, m) = (a.len(), b.len());
    // Début et fin communs, puis plus longue sous-suite commune sur le reste.
    let mut pre = 0;
    while pre < n && pre < m && a[pre].0 == b[pre].0 {
        pre += 1;
    }
    let mut suf = 0;
    while suf < n - pre && suf < m - pre && a[n - 1 - suf].0 == b[m - 1 - suf].0 {
        suf += 1;
    }
    let (ai, bi) = (&a[pre..n - suf], &b[pre..m - suf]);
    let (p, q) = (ai.len(), bi.len());
    let mut lcs = vec![0u32; (p + 1) * (q + 1)];
    let at = |i: usize, j: usize| i * (q + 1) + j;
    for i in (0..p).rev() {
        for j in (0..q).rev() {
            lcs[at(i, j)] = if ai[i].0 == bi[j].0 {
                lcs[at(i + 1, j + 1)] + 1
            } else {
                lcs[at(i + 1, j)].max(lcs[at(i, j + 1)])
            };
        }
    }
    // Suite d'opérations : Some((i, j)) = blocs identiques, sinon retirés / ajoutés.
    let mut ops: Vec<(Option<usize>, Option<usize>)> =
        (0..pre).map(|k| (Some(k), Some(k))).collect();
    let (mut i, mut j) = (0, 0);
    while i < p || j < q {
        if i < p && j < q && ai[i].0 == bi[j].0 {
            ops.push((Some(pre + i), Some(pre + j)));
            i += 1;
            j += 1;
        } else if j >= q || (i < p && lcs[at(i + 1, j)] >= lcs[at(i, j + 1)]) {
            ops.push((Some(pre + i), None));
            i += 1;
        } else {
            ops.push((None, Some(pre + j)));
            j += 1;
        }
    }
    ops.extend((0..suf).map(|k| (Some(n - suf + k), Some(m - suf + k))));

    // Rangées : un bloc identique par rangée ; un passage changé met en face ses blocs
    // retirés et ajoutés deux à deux, le surplus d'un côté dans une dernière rangée.
    let mut rows = Vec::new();
    let mut k = 0;
    while k < ops.len() {
        if let (Some(x), Some(y)) = ops[k] {
            rows.push(AlignedRow {
                left: a[x].1.clone(),
                right: b[y].1.clone(),
                changed: false,
            });
            k += 1;
            continue;
        }
        let (mut gone, mut new) = (Vec::new(), Vec::new());
        while k < ops.len() && !matches!(ops[k], (Some(_), Some(_))) {
            match ops[k] {
                (Some(x), None) => gone.push(x),
                (None, Some(y)) => new.push(y),
                _ => {}
            }
            k += 1;
        }
        // Tout le passage changé sur une seule rangée : les deux côtés se suivent d'un bloc,
        // et seul le plus court se termine par une zone grise.
        rows.push(AlignedRow {
            left: gone.iter().flat_map(|&x| a[x].1.clone()).collect(),
            right: new.iter().flat_map(|&y| b[y].1.clone()).collect(),
            changed: true,
        });
    }
    rows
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
        return Ok(PagesSide { laid: None });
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
    let laid = gitword_render::Laid::open(&bytes)?;
    Ok(PagesSide {
        laid: Some(Arc::new(laid)),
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
        let (mut rows, _) = gitword_diff::compare(&pa, &pb, 2);
        for (title, rows_of_zone, _) in other_zones(&a, &b) {
            rows.push(Row::Section(title.to_string()));
            rows.extend(rows_of_zone);
        }
        let (ca, cb) = gitword_diff::changed_paragraphs(&pa, &pb);
        let _ = tx.send(Msg::Diff(Ok(DiffResult {
            rel: rel.clone(),
            left,
            right,
            rows,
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
                let blocks = |p: &PagesSide| p.laid.as_deref().map(blocks_of).unwrap_or_default();
                let mut rows = align_blocks(&blocks(&left), &blocks(&right));
                let mut page_rows = whole_pages(&left, &right, &rows);
                let places =
                    |p: &PagesSide| p.laid.as_deref().map(|l| l.images()).unwrap_or_default();
                let (pl, pr) = (places(&left), places(&right));
                let keys =
                    |p: &PagesSide| p.laid.as_deref().map(|l| l.bands().1).unwrap_or_default();
                let (kl, kr) = (keys(&left), keys(&right));
                let images = match_images(
                    [&pl, &pr],
                    [&ma, &mb],
                    [&kl, &kr],
                    &mut rows,
                    &mut page_rows,
                );
                Ok(PagesResult {
                    rel,
                    left,
                    right,
                    rows,
                    page_rows,
                    images,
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

/// Les paragraphes des en-têtes et pieds de page (chaque texte une seule fois : la première
/// page et les pages paires répètent souvent le même).
fn header_paras(docx: &[u8]) -> Vec<gitword_diff::Para> {
    let parts = gitword_store::docx_parts(docx, |n| {
        n.starts_with("word/header") || n.starts_with("word/footer")
    });
    let mut seen = std::collections::HashSet::new();
    parts
        .iter()
        .flat_map(|(_, xml)| gitword_diff::paragraphs(xml))
        .filter(|p| seen.insert(p.text.clone()))
        .collect()
}

fn comment_paras(docx: &[u8]) -> Vec<gitword_diff::Para> {
    gitword_store::docx_parts(docx, |n| n == "word/comments.xml")
        .first()
        .map(|(_, xml)| gitword_diff::comments(xml))
        .unwrap_or_default()
}

/// Les autres parties du document qui ont changé : (titre, lignes de la comparaison, phrase
/// pour le résumé).
fn other_zones(a: &[u8], b: &[u8]) -> Vec<(&'static str, Vec<Row>, String)> {
    let mut out = Vec::new();
    type Reader = fn(&[u8]) -> Vec<gitword_diff::Para>;
    let zones: [(&str, Reader); 2] = [
        ("En-têtes et pieds de page", header_paras),
        ("Commentaires", comment_paras),
    ];
    for (title, read) in zones {
        let (pa, pb) = (read(a), read(b));
        if pa == pb {
            continue;
        }
        let (rows, sum) = gitword_diff::compare(&pa, &pb, 1);
        let sentence = if title == "Commentaires" {
            let n = |c: usize, one: &str, many: &str| match c {
                0 => None,
                1 => Some(format!("1 {one}")),
                c => Some(format!("{c} {many}")),
            };
            [
                n(sum.added, "commentaire ajouté", "commentaires ajoutés"),
                n(sum.removed, "commentaire retiré", "commentaires retirés"),
                n(sum.changed, "commentaire modifié", "commentaires modifiés"),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ")
        } else {
            "en-tête ou pied de page modifié".to_string()
        };
        out.push((title, rows, sentence));
    }
    out
}

/// Le texte de chaque sauvegarde d'un document, pour chercher un mot dans toutes les versions.
pub fn version_texts(
    ctx: &egui::Context,
    root: PathBuf,
    rel: String,
    versions: Vec<Version>,
) -> Receiver<(String, std::collections::HashMap<u32, String>)> {
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let mut out = std::collections::HashMap::new();
        if let Some(store) = Store::open(&root) {
            let meta = store.meta();
            // Une même partie (même empreinte) n'est lue qu'une fois.
            let mut by_hash: std::collections::HashMap<String, String> = Default::default();
            for v in &versions {
                let Some(entry) = meta.entry_in(&rel, v) else {
                    continue;
                };
                let Some(part) = entry.parts.iter().find(|p| p.name == "word/document.xml") else {
                    continue;
                };
                if let Some(t) = by_hash.get(&part.hash) {
                    out.insert(v.id, t.clone());
                    continue;
                }
                let Ok(xml) = store.get(&part.hash) else {
                    continue;
                };
                let text = gitword_diff::paragraphs(&xml)
                    .iter()
                    .map(|p| p.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                by_hash.insert(part.hash.clone(), text.clone());
                out.insert(v.id, text);
            }
        }
        let _ = tx.send((rel, out));
        ctx.request_repaint();
    });
    rx
}

/// Exporte la version de droite en Word, avec les changements depuis celle de gauche en
/// suivi des modifications.
pub fn export_tracked(
    ctx: &egui::Context,
    root: PathBuf,
    rel: String,
    sides: (Side, Side),
    versions: Vec<Version>,
    dest: PathBuf,
) -> Job {
    spawn(
        ctx,
        false,
        "Export avec suivi des modifications…",
        move |tx| {
            let result = (|| -> Result<String, String> {
                let store = Store::open(&root);
                let a = docx_bytes(store.as_ref(), &root, &rel, sides.0, &versions)?;
                let b = docx_bytes(store.as_ref(), &root, &rel, sides.1, &versions)?;
                if a.is_empty() || b.is_empty() {
                    return Err("Ce document n'existe pas dans les deux versions comparées.".into());
                }
                let (xa, xb) = (xml_of(&a)?, xml_of(&b)?);
                let date = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
                let xml = gitword_diff::tracked_changes(&xa, &xb, "Git Word", &date)?;
                let docx = gitword_render::replace_document_xml(&b, &xml)?;
                write_file(&dest, &docx)
            })();
            let _ = tx.send(Msg::Exported(result));
        },
    )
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
                    let saved_docx = latest
                        .as_ref()
                        .and_then(|v| meta.entry_in(rel, v))
                        .zip(store.as_ref())
                        .and_then(|(e, s)| s.rebuild(e).ok());
                    let now_docx = std::fs::read(root.join(rel)).ok();
                    let extras: Vec<String> = match (&saved_docx, &now_docx) {
                        (Some(a), Some(b)) => other_zones(a, b)
                            .into_iter()
                            .map(|(_, _, s)| s)
                            .filter(|s| !s.is_empty())
                            .collect(),
                        _ => Vec::new(),
                    };
                    match (saved, now) {
                        (Some(a), Some(b)) => {
                            let (_, sum) = gitword_diff::compare(
                                &gitword_diff::paragraphs(&a),
                                &gitword_diff::paragraphs(&b),
                                0,
                            );
                            if !sum.is_empty() {
                                parts.push(sum.sentence());
                            }
                            parts.extend(extras);
                            if parts.is_empty() {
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
    /// Word, avec les changements en suivi des modifications.
    Tracked,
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
                ExportKind::Word | ExportKind::Tracked => docx,
                ExportKind::Pdf => gitword_render::to_pdf(&docx)?,
            };
            write_file(&dest, &bytes)
        })();
        let _ = tx.send(Msg::Exported(result));
    })
}

/// Met plusieurs documents Word en PDF dans `dest` (tels qu'ils sont enregistrés).
pub fn pdfs(ctx: &egui::Context, docs: Vec<PathBuf>, dest: PathBuf) -> Job {
    let ctx2 = ctx.clone();
    spawn(ctx, false, "Export en PDF…", move |tx| {
        let total = docs.len();
        let mut done = 0;
        let mut failed = Vec::new();
        for (i, doc) in docs.iter().enumerate() {
            let name = doc
                .file_stem()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "document".into());
            progress(
                tx,
                &ctx2,
                format!("Export en PDF… {} / {total} : {name}", i + 1),
            );
            let r = std::fs::read(doc)
                .map_err(|e| e.to_string())
                .and_then(|b| gitword_render::to_pdf(&b))
                .and_then(|pdf| {
                    // Jamais d'écrasement : « nom (2).pdf » si le PDF existe déjà.
                    let mut out = dest.join(format!("{name}.pdf"));
                    let mut k = 2;
                    while out.exists() {
                        out = dest.join(format!("{name} ({k}).pdf"));
                        k += 1;
                    }
                    std::fs::write(&out, pdf).map_err(|e| e.to_string())
                });
            match r {
                Ok(()) => done += 1,
                Err(_) => failed.push(name),
            }
        }
        let result = if failed.is_empty() {
            Ok(format!("{done} PDF créé(s) dans {}", dest.display()))
        } else {
            Err(format!(
                "{done} PDF créé(s), échec pour : {}",
                failed.join(", ")
            ))
        };
        let _ = tx.send(Msg::Exported(result.map_err(|e| e.to_string())));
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

/// Copie tout l'historique du dossier dans un seul fichier .zip.
pub fn export_history(ctx: &egui::Context, root: PathBuf, dest: PathBuf) -> Job {
    spawn(ctx, false, "Copie de l'historique…", move |tx| {
        let result = gitword_store::export_archive(&root, &dest)
            .map(|n| format!("Historique copié ({n} version(s)) dans {}", dest.display()))
            .map_err(|e| e.to_string());
        let _ = tx.send(Msg::Exported(result));
    })
}

/// Remet un historique copié avec [`export_history`] dans le dossier.
pub fn import_history(ctx: &egui::Context, root: PathBuf, src: PathBuf) -> Job {
    spawn(ctx, false, "Reprise de l'historique…", move |tx| {
        let result = gitword_store::import_archive(&root, &src)
            .map(|(n, kept)| match kept {
                Some(k) => format!(
                    "{n} version(s) reprises. L'ancien historique est gardé dans {}",
                    k.file_name().unwrap_or_default().to_string_lossy()
                ),
                None => format!("{n} version(s) reprises"),
            })
            .map_err(|e| e.to_string());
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
            // Avant tout (même la sauvegarde automatique) : Word écraserait la version remise.
            if gitword_core::is_open_in_word(&root.join(&rel)) {
                return Err(gitword_store::Error::OpenInWord(rel.clone()).to_string());
            }
            if modified {
                let scan = scan_word_files(&root, &mut |_| {}).map_err(|e| e.to_string())?;
                let names: Vec<String> = scan
                    .files
                    .iter()
                    .map(|f| f.relative.clone())
                    .filter(|r| *r == rel)
                    .collect();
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
    fn passages_mis_en_face() {
        use super::{Strip, align_blocks};
        let st = |p: usize, y: f32| {
            vec![Strip {
                page: p,
                y0: y,
                y1: y + 10.0,
            }]
        };
        let a = vec![(1, st(0, 0.0)), (2, st(0, 10.0)), (3, st(0, 20.0))];
        // Un bloc ajouté entre le premier et le deuxième, le troisième modifié.
        let b = vec![
            (1, st(0, 0.0)),
            (9, st(0, 10.0)),
            (2, st(0, 20.0)),
            (4, st(0, 30.0)),
        ];
        let rows = align_blocks(&a, &b);
        let shape: Vec<(usize, usize, bool)> = rows
            .iter()
            .map(|r| (r.left.len(), r.right.len(), r.changed))
            .collect();
        assert_eq!(
            shape,
            [(1, 1, false), (0, 1, true), (1, 1, false), (1, 1, true)]
        );
        // Le bloc 2 est à la même rangée des deux côtés.
        assert_eq!(rows[2].left[0].y0, 10.0);
        assert_eq!(rows[2].right[0].y0, 20.0);
    }
}
