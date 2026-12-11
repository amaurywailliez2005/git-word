//! Met les pages d'un document Word en images, avec les briques de WordCraft
//! (lecture du docx, mise en page, rendu).

use std::time::Instant;

/// Une page rendue : pixels RGBA (non prémultipliés), ligne par ligne.
pub struct PageImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Un document mis en page, prêt à rendre ses pages une à une.
pub struct Laid {
    doc: wordcraft_doc::Document,
    layout: wordcraft_layout::DocLayout,
}

impl Laid {
    /// Lit un .docx (en mémoire) et le met en page.
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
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
        (0..self.page_count())
            .filter(|&i| {
                self.render(i, 0.25).is_some_and(|p| {
                    // Un paragraphe coloré fait une longue bande de cette couleur : une image
                    // qui contient la même teinte par endroits ne compte pas.
                    let need = (p.width as usize * 3 / 10).max(8);
                    p.rgba.chunks_exact(p.width as usize * 4).any(|row| {
                        let mut run = 0;
                        row.as_chunks::<4>().0.iter().any(|px| {
                            let same = px[..3].iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 3);
                            run = if same { run + 1 } else { 0 };
                            run >= need
                        })
                    })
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

#[cfg(test)]
mod tests {
    #[test]
    fn partageable_entre_fils() {
        fn ok<T: Send + Sync>() {}
        ok::<super::Laid>();
    }
}
