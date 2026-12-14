//! Met les pages d'un document Word en images, avec les briques de WordCraft
//! (lecture du docx, mise en page, rendu).

use std::time::Instant;

/// Une page rendue : pixels RGBA (non prémultipliés), ligne par ligne.
pub struct PageImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Un morceau horizontal d'une page qui appartient à un bloc du document (un paragraphe ou
/// un tableau de premier niveau), de son haut jusqu'au haut du bloc suivant.
#[derive(Clone, Debug, PartialEq)]
pub struct Band {
    /// Numéro du bloc dans le document (dans l'ordre de lecture).
    pub block: u32,
    pub page: usize,
    /// Haut et bas du morceau, en points depuis le haut de la page.
    pub y0: f32,
    pub y1: f32,
}

/// Une image posée sur une page (en points depuis le coin haut gauche de la page).
#[derive(Clone, Debug, PartialEq)]
pub struct ImagePlace {
    pub page: usize,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    /// Le nom du fichier de l'image dans le document (`image3.png`).
    pub media: String,
    /// Le bloc (paragraphe ou tableau de premier niveau) auquel l'image est ancrée.
    pub block: Option<u32>,
}

/// Un document mis en page, prêt à rendre ses pages une à une.
pub struct Laid {
    doc: wordcraft_doc::Document,
    layout: wordcraft_layout::DocLayout,
}

impl Laid {
    /// Lit un .docx (en mémoire) et le met en page.
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        load_office_fonts();
        let t = Instant::now();
        let converted = convert_tiffs(bytes);
        let bytes = converted.as_deref().unwrap_or(bytes);
        let doc = wordcraft_docx::read(bytes).map_err(|e| e.to_string())?;
        let layout = wordcraft_layout::layout(
            &doc,
            &mut wordcraft_layout::LayoutCache::new(),
            &wordcraft_layout::LayoutOptions::default(),
        );
        log_ms("mise en page", t);
        Ok(Self { doc, layout })
    }

    /// Pour chaque page, les empreintes des paragraphes de texte qu'elle contient : sert à
    /// mettre en face les pages qui se correspondent entre deux versions.
    pub fn page_keys(&self) -> Vec<Vec<u64>> {
        let mut keys = vec![Vec::new(); self.page_count()];
        for ((story, path), places) in &self.layout.index {
            if *story != wordcraft_doc::StoryRef::Body {
                continue;
            }
            let Some(p) = self.doc.para(*story, path) else {
                continue;
            };
            let text = p.plain_text();
            let text = text.trim();
            if text.chars().count() < 6 {
                continue;
            }
            let h = hash_bytes(text.as_bytes());
            for &(page, _) in places {
                if let Some(k) = keys.get_mut(page)
                    && k.last() != Some(&h)
                {
                    k.push(h);
                }
            }
        }
        for k in &mut keys {
            k.sort_unstable();
            k.dedup();
        }
        keys
    }

    /// Le texte des pages découpé en morceaux, un par bloc (paragraphe ou tableau) et par
    /// page, dans l'ordre de lecture, avec l'empreinte du contenu de chaque bloc. Deux
    /// versions du document se mettent ainsi en face bloc par bloc. Les en-têtes et pieds de
    /// page sont laissés de côté : un saut de page ne décale presque rien.
    pub fn bands(&self) -> (Vec<Band>, std::collections::HashMap<u32, u64>) {
        use std::collections::HashMap;
        use wordcraft_doc::StoryRef;
        use wordcraft_layout::Placed;
        let mut bands: Vec<Band> = Vec::new();
        for (page, pg) in self.layout.pages.iter().enumerate() {
            // Haut de chaque bloc sur cette page, et bas du contenu.
            let mut tops: HashMap<u32, f32> = HashMap::new();
            let mut bottom = f32::MIN;
            let mut first = f32::MAX;
            for item in &pg.items {
                let (block, y, end) = match item {
                    Placed::Lines {
                        story: StoryRef::Body,
                        path,
                        para,
                        l0,
                        l1,
                        y,
                        ..
                    } => {
                        let h = match (para.lines.get(*l0), para.lines.get(l1.saturating_sub(1))) {
                            (Some(a), Some(z)) => z.top + z.height - a.top,
                            _ => 0.0,
                        };
                        (path.0.first().copied(), *y, y + h)
                    }
                    Placed::Cell {
                        story: StoryRef::Body,
                        table,
                        rect,
                        ..
                    } => (table.0.first().copied(), rect.y, rect.y + rect.h),
                    Placed::Image {
                        story: StoryRef::Body,
                        rect,
                        ..
                    } => (None, rect.y, rect.y + rect.h),
                    _ => continue,
                };
                bottom = bottom.max(end);
                first = first.min(y);
                if let Some(b) = block {
                    let t = tops.entry(b).or_insert(y);
                    *t = t.min(y);
                }
            }
            let mut order: Vec<(f32, u32)> = tops.into_iter().map(|(b, y)| (y, b)).collect();
            order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let end = if bottom > f32::MIN {
                (bottom + 4.0).min(pg.h)
            } else {
                pg.h
            };
            if order.is_empty() {
                // Page sans texte (images seules…) : rattachée au bloc précédent.
                let block = bands.last().map_or(0, |b| b.block);
                let start = if first < f32::MAX {
                    (first - 4.0).max(0.0)
                } else {
                    0.0
                };
                bands.push(Band {
                    block,
                    page,
                    y0: start,
                    y1: end.max(start + 1.0),
                });
                continue;
            }
            for (k, &(y, block)) in order.iter().enumerate() {
                // Le premier bloc de la page commence avec ce qui est au-dessus de lui (une
                // image flottante…), sans l'en-tête.
                let y0 = if k == 0 {
                    (first.min(y) - 2.0).max(0.0)
                } else {
                    (y - 2.0).max(0.0)
                };
                let y1 = order.get(k + 1).map_or(end, |n| (n.0 - 2.0).max(0.0));
                if y1 > y0 {
                    bands.push(Band {
                        block,
                        page,
                        y0,
                        y1,
                    });
                } else if let Some(last) = bands.last_mut().filter(|l| l.page == page) {
                    // Deux blocs à la même hauteur (colonnes…) : on les garde ensemble.
                    last.y1 = last.y1.max(y1);
                }
            }
        }
        // Empreinte de chaque bloc : son texte (et ses images).
        let mut texts: HashMap<u32, Vec<(Vec<u32>, String)>> = HashMap::new();
        for (story, path) in self.layout.index.keys() {
            if *story != StoryRef::Body {
                continue;
            }
            let (Some(&b), Some(p)) = (path.0.first(), self.doc.para(*story, path)) else {
                continue;
            };
            texts
                .entry(b)
                .or_default()
                .push((path.0.clone(), p.plain_text().trim().to_string()));
        }
        let mut keys = HashMap::new();
        for band in &bands {
            keys.entry(band.block).or_insert_with(|| {
                let mut t = texts.get(&band.block).cloned().unwrap_or_default();
                t.sort();
                // Le texte seul : Word renomme ses images à chaque enregistrement et une
                // image flottante change de paragraphe d'ancrage quand on la déplace, sans
                // que le contenu change. Une image remplacée reste encadrée en couleur.
                let all: String = t.into_iter().map(|(_, s)| s + "\n").collect();
                hash_bytes(all.as_bytes())
            });
        }
        (bands, keys)
    }

    /// Les images du corps du document, page par page, dans l'ordre de lecture.
    pub fn images(&self) -> Vec<ImagePlace> {
        use wordcraft_layout::Placed;
        let mut out = Vec::new();
        for (page, pg) in self.layout.pages.iter().enumerate() {
            let mut here: Vec<ImagePlace> = pg
                .items
                .iter()
                .filter_map(|item| match item {
                    Placed::Image {
                        story: wordcraft_doc::StoryRef::Body,
                        rect,
                        media,
                        path,
                        ..
                    } if rect.w > 4.0 && rect.h > 4.0 => Some(ImagePlace {
                        page,
                        x0: rect.x,
                        y0: rect.y,
                        x1: rect.x + rect.w,
                        y1: rect.y + rect.h,
                        media: media
                            .rsplit(['/', '\\'])
                            .next()
                            .unwrap_or(media)
                            .to_string(),
                        block: path.0.first().copied(),
                    }),
                    _ => None,
                })
                .collect();
            here.sort_by(|a, b| a.y0.total_cmp(&b.y0).then(a.x0.total_cmp(&b.x0)));
            out.extend(here);
        }
        out
    }

    pub fn page_count(&self) -> usize {
        self.layout.pages.len()
    }

    /// Le document en PDF, tel qu'il est mis en page ici (avec ses éventuels surlignages).
    pub fn pdf(&self) -> Result<Vec<u8>, String> {
        wordcraft_pdf::export_layout(
            &self.doc,
            &self.layout,
            &wordcraft_pdf::PdfOptions::default(),
        )
        .map_err(|e| e.to_string())
    }

    /// Taille de la page `index`, en points.
    pub fn page_size(&self, index: usize) -> (f32, f32) {
        self.layout
            .pages
            .get(index)
            .map_or((595.0, 842.0), |p| (p.w, p.h))
    }

    /// Les pages où apparaît la couleur `rgb` (sur une surface d'au moins quelques pixels) :
    /// sert à trouver les pages où un paragraphe a été coloré comme changé.
    pub fn pages_with_color(&self, rgb: [u8; 3]) -> Vec<usize> {
        self.pages_with_marks(Some(rgb), None)
    }

    /// Pages où l'on voit un paragraphe surligné de la couleur `fill` (longue bande) ou une
    /// image encadrée de la couleur `frame` (bande plus courte).
    pub fn pages_with_marks(&self, fill: Option<[u8; 3]>, frame: Option<[u8; 3]>) -> Vec<usize> {
        let has = |p: &PageImage, rgb: [u8; 3], need: usize, tol: u8| {
            p.rgba.chunks_exact(p.width as usize * 4).any(|row| {
                let mut run = 0;
                row.as_chunks::<4>().0.iter().any(|px| {
                    let same = px[..3].iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= tol);
                    run = if same { run + 1 } else { 0 };
                    run >= need
                })
            })
        };
        (0..self.page_count())
            .filter(|&i| {
                self.render(i, 0.25).is_some_and(|p| {
                    // Un paragraphe coloré fait une longue bande de cette couleur : une image
                    // qui contient la même teinte par endroits ne compte pas.
                    let long = (p.width as usize * 3 / 10).max(8);
                    fill.is_some_and(|c| has(&p, c, long, 3))
                        || frame.is_some_and(|c| has(&p, c, 10, 14))
                })
            })
            .collect()
    }

    /// Rend la page `index` (à partir de 0) ; `scale` en pixels par point.
    pub fn render(&self, index: usize, scale: f32) -> Option<PageImage> {
        let page = self.layout.pages.get(index)?;
        let r = wordcraft_render::render_page(
            &self.doc,
            page,
            scale,
            &wordcraft_render::RenderOptions::default(),
        );
        Some(PageImage {
            width: r.width,
            height: r.height,
            rgba: r.to_straight(),
        })
    }
}

fn log_ms(what: &str, t: Instant) {
    if std::env::var_os("GITWORD_DEBUG").is_some() {
        eprintln!("{what} : {} ms", t.elapsed().as_millis());
    }
}

/// Un .docx en PDF.
pub fn to_pdf(docx: &[u8]) -> Result<Vec<u8>, String> {
    Laid::open(docx)?.pdf()
}

/// Le `word/document.xml` d'un .docx.
pub fn document_xml(docx: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(docx)).map_err(|e| e.to_string())?;
    let mut f = zip
        .by_name("word/document.xml")
        .map_err(|_| "ce fichier n'a pas de word/document.xml".to_string())?;
    let mut out = Vec::new();
    f.read_to_end(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Le même .docx avec un autre `word/document.xml` (les autres parties sont recopiées
/// sans être recompressées).
pub fn replace_document_xml(docx: &[u8], xml: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Write;
    let err = |e: zip::result::ZipError| e.to_string();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(docx)).map_err(err)?;
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::with_capacity(docx.len())));
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(err)?;
        if f.name().map_err(err)? == "word/document.xml" {
            drop(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            out.start_file("word/document.xml", opts).map_err(err)?;
            out.write_all(xml).map_err(|e| e.to_string())?;
        } else {
            out.raw_copy_file(f).map_err(err)?;
        }
    }
    Ok(out.finish().map_err(err)?.into_inner())
}

/// Répare un TIFF qui n'indique pas la longueur de sa bande d'image (Word en accepte, le
/// décodeur non) : on ajoute cette longueur, et le nombre de lignes par bande, dans un nouveau
/// répertoire de champs placé à la fin du fichier. Les données ne bougent pas.
fn repair_tiff(d: &[u8]) -> Option<Vec<u8>> {
    let le = match d.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |o: usize| -> Option<u16> {
        let b: [u8; 2] = d.get(o..o + 2)?.try_into().ok()?;
        Some(if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let u32_at = |o: usize| -> Option<u32> {
        let b: [u8; 4] = d.get(o..o + 4)?.try_into().ok()?;
        Some(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    };
    let ifd = u32_at(4)? as usize;
    let count = u16_at(ifd)? as usize;
    let mut entries: Vec<[u8; 12]> = Vec::with_capacity(count + 2);
    let (mut height, mut offsets, mut has_rows) = (0u32, None, false);
    for i in 0..count {
        let e = ifd + 2 + i * 12;
        let tag = u16_at(e)?;
        let (typ, n) = (u16_at(e + 2)?, u32_at(e + 4)?);
        match tag {
            257 => {
                height = if typ == 3 {
                    u32::from(u16_at(e + 8)?)
                } else {
                    u32_at(e + 8)?
                }
            }
            273 if n == 1 => offsets = Some(u32_at(e + 8)?),
            278 => has_rows = true,
            // Une longueur est déjà là : rien à réparer.
            279 => return None,
            _ => {}
        }
        entries.push(d.get(e..e + 12)?.try_into().ok()?);
    }
    let start = offsets?;
    let len = (d.len() as u32).checked_sub(start)?;
    let entry = |tag: u16, value: u32| {
        let mut b = [0u8; 12];
        let (t, ty, n, v) = if le {
            (
                tag.to_le_bytes(),
                4u16.to_le_bytes(),
                1u32.to_le_bytes(),
                value.to_le_bytes(),
            )
        } else {
            (
                tag.to_be_bytes(),
                4u16.to_be_bytes(),
                1u32.to_be_bytes(),
                value.to_be_bytes(),
            )
        };
        b[..2].copy_from_slice(&t);
        b[2..4].copy_from_slice(&ty);
        b[4..8].copy_from_slice(&n);
        b[8..].copy_from_slice(&v);
        b
    };
    if !has_rows {
        entries.push(entry(278, height.max(1)));
    }
    entries.push(entry(279, len));
    let tag_of = |e: &[u8; 12]| {
        if le {
            u16::from_le_bytes([e[0], e[1]])
        } else {
            u16::from_be_bytes([e[0], e[1]])
        }
    };
    entries.sort_by_key(tag_of);
    let mut out = d.to_vec();
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let new_ifd = out.len() as u32;
    let n = entries.len() as u16;
    out.extend_from_slice(&if le { n.to_le_bytes() } else { n.to_be_bytes() });
    for e in &entries {
        out.extend_from_slice(e);
    }
    out.extend_from_slice(&[0; 4]);
    out[4..8].copy_from_slice(&if le {
        new_ifd.to_le_bytes()
    } else {
        new_ifd.to_be_bytes()
    });
    Some(out)
}

/// Convertit en PNG les images TIFF du document (WordCraft n'en lit pas certaines, par exemple
/// en niveaux de gris). Le nom de la partie ne change pas : le format est reconnu au contenu.
/// `None` s'il n'y a rien à convertir.
pub fn convert_tiffs(docx: &[u8]) -> Option<Vec<u8>> {
    use std::io::{Read, Write};
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(docx)).ok()?;
    let is_tiff = |n: &str| {
        let n = n.to_ascii_lowercase();
        n.starts_with("word/media/") && (n.ends_with(".tif") || n.ends_with(".tiff"))
    };
    if !zip.file_names().any(|n| n.is_ok_and(|n| is_tiff(&n))) {
        return None;
    }
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::with_capacity(docx.len())));
    for i in 0..zip.len() {
        let name = zip.by_index_raw(i).ok()?.name().ok()?.to_string();
        if is_tiff(&name) {
            let mut raw = Vec::new();
            zip.by_index(i).ok()?.read_to_end(&mut raw).ok()?;
            let png = image::load_from_memory_with_format(&raw, image::ImageFormat::Tiff)
                .ok()
                .or_else(|| {
                    let fixed = repair_tiff(&raw)?;
                    image::load_from_memory_with_format(&fixed, image::ImageFormat::Tiff).ok()
                })
                .and_then(|img| {
                    let mut png = std::io::Cursor::new(Vec::new());
                    img.write_to(&mut png, image::ImageFormat::Png).ok()?;
                    Some(png.into_inner())
                });
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            out.start_file(name.as_str(), opts).ok()?;
            out.write_all(png.as_deref().unwrap_or(&raw)).ok()?;
        } else {
            out.raw_copy_file(zip.by_index_raw(i).ok()?).ok()?;
        }
    }
    Some(out.finish().ok()?.into_inner())
}

/// Dossiers où Office range les polices qu'il télécharge à la demande (Aptos, la police par
/// défaut des documents Word récents, en fait partie). Elles ne sont pas installées dans le
/// système : sans elles, le texte prend une autre police et les pages ne tombent plus pareil.
fn office_font_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Some(l) = std::env::var_os("LOCALAPPDATA") {
        let l = std::path::PathBuf::from(l);
        dirs.push(
            l.join("Microsoft")
                .join("FontCache")
                .join("4")
                .join("CloudFonts"),
        );
    }
    if let Some(h) = std::env::var_os("HOME") {
        let h = std::path::PathBuf::from(h);
        dirs.push(h.join("Library/Group Containers/UBF8T346G9.Office/FontCache/4/CloudFonts"));
    }
    dirs
}

/// Ajoute une fois pour toutes les polices d'Office à celles que voit la mise en page.
pub fn load_office_fonts() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let t = Instant::now();
        let mut files = Vec::new();
        let mut stack = office_font_dirs();
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| {
                    let x = x.to_string_lossy().to_ascii_lowercase();
                    x == "ttf" || x == "otf" || x == "ttc"
                }) && let Ok(b) = std::fs::read(&p)
                {
                    files.push(b);
                }
            }
        }
        if !files.is_empty() {
            let db = wordcraft_fonts::FontDb::global();
            let n: usize = files.into_iter().map(|b| db.add_font(b)).sum();
            if std::env::var_os("GITWORD_DEBUG").is_some() {
                eprintln!("polices d'Office : {n} style(s) ajouté(s)");
            }
        }
        log_ms("polices d'Office", t);
    });
}

fn is_media(n: &str) -> bool {
    n.starts_with("word/media/")
}

fn hash_bytes(b: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    b.hash(&mut h);
    h.finish()
}

/// Les images d'un document (`word/media/…`) avec l'empreinte de leur contenu.
pub fn media_hashes(docx: &[u8]) -> Vec<(String, u64)> {
    use std::io::Read;
    let Ok(mut zip) = zip::ZipArchive::new(std::io::Cursor::new(docx)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let Ok(mut f) = zip.by_index(i) else { continue };
        let Ok(name) = f.name().map(|n| n.to_string()) else {
            continue;
        };
        if !is_media(&name) {
            continue;
        }
        let mut raw = Vec::new();
        if f.read_to_end(&mut raw).is_ok() {
            out.push((name, hash_bytes(&raw)));
        }
    }
    out
}

/// Entoure d'un cadre de couleur les images nommées (images ajoutées, retirées ou
/// remplacées), pour qu'on les voie dans les pages comparées. Les formats qu'on ne sait pas
/// relire (EMF, WMF…) restent tels quels.
pub fn frame_media(
    docx: &[u8],
    names: &std::collections::HashSet<String>,
    rgb: [u8; 3],
) -> Option<Vec<u8>> {
    use std::io::{Read, Write};
    if names.is_empty() {
        return None;
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(docx)).ok()?;
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::with_capacity(docx.len())));
    for i in 0..zip.len() {
        let name = zip.by_index_raw(i).ok()?.name().ok()?.to_string();
        let framed = if names.contains(&name) {
            let mut raw = Vec::new();
            zip.by_index(i).ok()?.read_to_end(&mut raw).ok()?;
            frame_image(&raw, &name, rgb)
        } else {
            None
        };
        match framed {
            Some(bytes) => {
                let opts = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored);
                out.start_file(name.as_str(), opts).ok()?;
                out.write_all(&bytes).ok()?;
            }
            None => out.raw_copy_file(zip.by_index_raw(i).ok()?).ok()?,
        }
    }
    Some(out.finish().ok()?.into_inner())
}

/// Un cadre épais et un léger voile de couleur sur l'image ; même format en sortie
/// (PNG pour un TIFF, comme pour l'affichage).
fn frame_image(raw: &[u8], name: &str, rgb: [u8; 3]) -> Option<Vec<u8>> {
    let lower = name.to_ascii_lowercase();
    let format = if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        image::ImageFormat::Jpeg
    } else if lower.ends_with(".png") || lower.ends_with(".tif") || lower.ends_with(".tiff") {
        image::ImageFormat::Png
    } else {
        return None;
    };
    let img = image::load_from_memory(raw)
        .ok()
        .or_else(|| image::load_from_memory(&repair_tiff(raw)?).ok())?;
    let mut img = img.to_rgba8();
    let (w, h) = img.dimensions();
    let border = ((w.min(h) as f32) * 0.045).clamp(3.0, 60.0) as u32;
    for (x, y, p) in img.enumerate_pixels_mut() {
        let edge = x < border || y < border || x + border >= w || y + border >= h;
        let k = if edge { 1.0 } else { 0.12 };
        for c in 0..3 {
            p[c] = (p[c] as f32 * (1.0 - k) + rgb[c] as f32 * k) as u8;
        }
        if edge {
            p[3] = 255;
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    if format == image::ImageFormat::Jpeg {
        image::DynamicImage::ImageRgba8(img)
            .to_rgb8()
            .write_to(&mut out, format)
            .ok()?;
    } else {
        img.write_to(&mut out, format).ok()?;
    }
    Some(out.into_inner())
}

#[cfg(test)]
mod tests {
    #[test]
    fn partageable_entre_fils() {
        fn ok<T: Send + Sync>() {}
        ok::<super::Laid>();
    }
}
