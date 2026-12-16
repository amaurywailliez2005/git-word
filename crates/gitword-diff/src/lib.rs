//! Comparaison de deux versions d'un document Word.
//!
//! On lit le texte de `word/document.xml` paragraphe par paragraphe (cellules de tableau
//! comprises), puis on aligne les paragraphes des deux versions et on compare mot à mot
//! ceux qui ont changé.

use quick_xml::Reader;
use quick_xml::events::Event;
use similar::{Algorithm, DiffOp, capture_diff_slices};

mod tracked;
pub use tracked::tracked_changes;

/// Un paragraphe du document, tel qu'on le compare.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Para {
    pub text: String,
    /// Vrai pour un paragraphe dans une cellule de tableau.
    pub in_table: bool,
    /// Nombre d'images ancrées dans ce paragraphe.
    pub images: usize,
}

impl Para {
    /// Texte affiché : le texte, ou une mention si le paragraphe ne contient qu'une image.
    pub fn display(&self) -> String {
        let mut s = self.text.clone();
        if self.images > 0 {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(&if self.images == 1 {
                "[image]".to_string()
            } else {
                format!("[{} images]", self.images)
            });
        }
        s
    }
}

/// Lit les paragraphes de `word/document.xml`. Les paragraphes vides sans image sont ignorés.
pub fn paragraphs(document_xml: &[u8]) -> Vec<Para> {
    paragraphs_indexed(document_xml).0
}

/// Comme [`paragraphs`], avec pour chacun son rang parmi tous les paragraphes de premier niveau
/// du XML (vides compris) : c'est ce rang que [`shade_paragraphs`] utilise.
pub fn paragraphs_indexed(document_xml: &[u8]) -> (Vec<Para>, Vec<usize>) {
    let mut ordinal = 0usize;
    let mut slots = Vec::new();
    let mut reader = Reader::from_reader(document_xml);
    reader.config_mut().trim_text(false);
    let mut out = Vec::new();
    let mut buf = Vec::new();
    let mut table_depth = 0usize;
    let mut para_depth = 0usize;
    let mut in_text = false;
    let mut cur = Para {
        text: String::new(),
        in_table: false,
        images: 0,
    };
    // Les zones de texte sont écrites deux fois (mc:Choice et mc:Fallback, pour les vieux
    // Word) : on ne lit pas la copie de secours, sinon leur texte compterait double.
    let mut fallback = 0usize;
    loop {
        let ev = reader.read_event_into(&mut buf);
        match &ev {
            Ok(Event::Start(e)) if e.name().as_ref() == "mc:Fallback" => fallback += 1,
            Ok(Event::End(e)) if e.name().as_ref() == "mc:Fallback" => {
                fallback = fallback.saturating_sub(1);
            }
            _ => {}
        }
        if fallback > 0 {
            if matches!(ev, Ok(Event::Eof) | Err(_)) {
                break;
            }
            buf.clear();
            continue;
        }
        match ev {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                "w:tbl" => table_depth += 1,
                "w:p" => {
                    if para_depth == 0 {
                        cur = Para {
                            text: String::new(),
                            in_table: table_depth > 0,
                            images: 0,
                        };
                    }
                    para_depth += 1;
                }
                "w:t" => in_text = true,
                "pic:pic" => cur.images += 1,
                _ => {}
            },
            Ok(Event::Empty(e)) => match e.name().as_ref() {
                "w:tab" if para_depth > 0 => cur.text.push('\t'),
                "w:br" | "w:cr" if para_depth > 0 => cur.text.push(' '),
                "w:p" if para_depth == 0 => ordinal += 1,
                "pic:pic" => cur.images += 1,
                _ => {}
            },
            Ok(Event::Text(t)) if in_text => cur.text.push_str(&t.into_inner()),
            Ok(Event::GeneralRef(r)) if in_text => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    cur.text.push(c);
                } else {
                    cur.text.push_str(match r.into_inner().as_ref() {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => "",
                    });
                }
            }
            Ok(Event::End(e)) => match e.name().as_ref() {
                "w:tbl" => table_depth = table_depth.saturating_sub(1),
                "w:t" => in_text = false,
                "w:p" => {
                    para_depth = para_depth.saturating_sub(1);
                    // Un paragraphe dans une zone de texte est imbriqué : on garde l'extérieur.
                    if para_depth == 0 {
                        let p = std::mem::replace(
                            &mut cur,
                            Para {
                                text: String::new(),
                                in_table: false,
                                images: 0,
                            },
                        );
                        ordinal += 1;
                        if !p.text.trim().is_empty() || p.images > 0 {
                            slots.push(ordinal - 1);
                            out.push(Para {
                                text: p.text.trim().to_string(),
                                ..p
                            });
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    (out, slots)
}

/// Les commentaires de `word/comments.xml`, un par ligne : « Auteur : texte ».
pub fn comments(comments_xml: &[u8]) -> Vec<Para> {
    let mut reader = Reader::from_reader(comments_xml);
    reader.config_mut().trim_text(false);
    let mut out = Vec::new();
    let mut buf = Vec::new();
    let mut cur: Option<(String, String)> = None;
    let mut in_text = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                "w:comment" => {
                    let author = e
                        .try_get_attribute("w:author")
                        .ok()
                        .flatten()
                        .and_then(|a| {
                            quick_xml::escape::unescape(&a.value)
                                .ok()
                                .map(|v| v.into_owned())
                        })
                        .unwrap_or_default();
                    cur = Some((author, String::new()));
                }
                "w:t" => in_text = true,
                _ => {}
            },
            Ok(Event::Empty(e)) => {
                if let (Some((_, t)), "w:tab" | "w:br") = (&mut cur, e.name().as_ref()) {
                    t.push(' ');
                }
            }
            Ok(Event::End(e)) => match e.name().as_ref() {
                "w:t" => in_text = false,
                "w:p" => {
                    if let Some((_, t)) = &mut cur
                        && !t.ends_with(' ')
                        && !t.is_empty()
                    {
                        t.push(' ');
                    }
                }
                "w:comment" => {
                    if let Some((author, text)) = cur.take() {
                        let text = text.trim();
                        if !text.is_empty() {
                            out.push(Para {
                                text: if author.is_empty() {
                                    text.to_string()
                                } else {
                                    format!("{author} : {text}")
                                },
                                in_table: false,
                                images: 0,
                            });
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Text(t)) if in_text => {
                if let Some((_, s)) = &mut cur {
                    s.push_str(&t.into_inner());
                }
            }
            Ok(Event::GeneralRef(r)) if in_text => {
                if let Some((_, s)) = &mut cur {
                    if let Ok(Some(c)) = r.resolve_char_ref() {
                        s.push(c);
                    } else {
                        s.push_str(match r.into_inner().as_ref() {
                            "amp" => "&",
                            "lt" => "<",
                            "gt" => ">",
                            "quot" => "\"",
                            "apos" => "'",
                            _ => "",
                        });
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

/// Les paragraphes qui diffèrent : (positions dans `old` retirées ou modifiées,
/// positions dans `new` ajoutées ou modifiées).
///
/// Seul le texte compte : une image flottante déplacée change de paragraphe d'ancrage dans le
/// XML sans que le texte bouge, ce n'est pas un paragraphe modifié. Un paragraphe fait d'une
/// image seule reste comparé comme « une image ».
pub fn changed_paragraphs(old: &[Para], new: &[Para]) -> (Vec<usize>, Vec<usize>) {
    let key = |p: &Para| -> (String, bool) { (p.text.clone(), p.text.is_empty() && p.images > 0) };
    let (old, new): (Vec<_>, Vec<_>) =
        (old.iter().map(key).collect(), new.iter().map(key).collect());
    let (mut o, mut n) = (Vec::new(), Vec::new());
    for op in capture_diff_slices(Algorithm::Patience, &old, &new) {
        match op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete {
                old_index, old_len, ..
            } => o.extend(old_index..old_index + old_len),
            DiffOp::Insert {
                new_index, new_len, ..
            } => n.extend(new_index..new_index + new_len),
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                o.extend(old_index..old_index + old_len);
                n.extend(new_index..new_index + new_len);
            }
        }
    }
    (o, n)
}

/// Colore le fond des paragraphes de premier niveau dont le rang est dans `ordinals`
/// (`fill` en hexadécimal, ex. `FFD4D4`). Le reste du XML est recopié tel quel.
pub fn shade_paragraphs(
    document_xml: &[u8],
    ordinals: &std::collections::BTreeSet<usize>,
    fill: &str,
) -> Vec<u8> {
    use quick_xml::Writer;
    use quick_xml::events::{BytesEnd, BytesStart};
    if ordinals.is_empty() {
        return document_xml.to_vec();
    }
    let shd = || {
        let mut e = BytesStart::new("w:shd");
        e.push_attribute(("w:val", "clear"));
        e.push_attribute(("w:color", "auto"));
        e.push_attribute(("w:fill", fill));
        Event::Empty(e)
    };
    let mut reader = Reader::from_reader(document_xml);
    reader.config_mut().trim_text(false);
    let mut w = Writer::new(Vec::with_capacity(document_xml.len() + ordinals.len() * 64));
    let mut buf = Vec::new();
    let mut depth = 0usize; // profondeur des w:p
    let mut ordinal = 0usize;
    let mut pending = false; // paragraphe marqué qui attend son w:pPr
    let mut in_ppr = false;
    let mut ppr_depth = 0usize; // profondeur XML dans le w:pPr marqué
    loop {
        let ev = match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(ev) => ev.into_owned(),
            Err(_) => return document_xml.to_vec(),
        };
        let mut out: Vec<Event> = Vec::new();
        match &ev {
            Event::Start(e) if e.name().as_ref() == "w:p" => {
                if depth == 0 {
                    pending = ordinals.contains(&ordinal);
                    ordinal += 1;
                }
                depth += 1;
                out.push(ev.clone());
            }
            Event::Empty(e) if e.name().as_ref() == "w:p" => {
                if depth == 0 {
                    ordinal += 1;
                }
                out.push(ev.clone());
            }
            Event::End(e) if e.name().as_ref() == "w:p" => {
                depth = depth.saturating_sub(1);
                if pending {
                    // Paragraphe sans enfant : on lui donne ses propriétés.
                    out.push(Event::Start(BytesStart::new("w:pPr")));
                    out.push(shd());
                    out.push(Event::End(BytesEnd::new("w:pPr")));
                    pending = false;
                }
                out.push(ev.clone());
            }
            Event::Start(e) if pending && e.name().as_ref() == "w:pPr" => {
                pending = false;
                in_ppr = true;
                ppr_depth = 0;
                out.push(ev.clone());
            }
            Event::Empty(e) if pending && e.name().as_ref() == "w:pPr" => {
                pending = false;
                out.push(Event::Start(e.clone()));
                out.push(shd());
                out.push(Event::End(BytesEnd::new("w:pPr")));
            }
            Event::Start(_) | Event::Empty(_) if pending => {
                pending = false;
                out.push(Event::Start(BytesStart::new("w:pPr")));
                out.push(shd());
                out.push(Event::End(BytesEnd::new("w:pPr")));
                out.push(ev.clone());
            }
            // Dans le w:pPr marqué : on remplace l'ombrage existant.
            Event::Empty(e) if in_ppr && ppr_depth == 0 && e.name().as_ref() == "w:shd" => {}
            Event::Start(_) if in_ppr => {
                ppr_depth += 1;
                out.push(ev.clone());
            }
            Event::End(e) if in_ppr && ppr_depth == 0 && e.name().as_ref() == "w:pPr" => {
                in_ppr = false;
                out.push(shd());
                out.push(ev.clone());
            }
            Event::End(_) if in_ppr => {
                ppr_depth = ppr_depth.saturating_sub(1);
                out.push(ev.clone());
            }
            _ => out.push(ev.clone()),
        }
        for e in out {
            if w.write_event(e).is_err() {
                return document_xml.to_vec();
            }
        }
        buf.clear();
    }
    w.into_inner()
}

/// Un morceau de texte d'une ligne modifiée ; `changed` = ajouté (à droite) ou retiré (à gauche).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub changed: bool,
}

/// Une ligne de la comparaison côte à côte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// Identique des deux côtés.
    Same(Para),
    /// N'existe que dans l'ancienne version.
    Removed(Para),
    /// N'existe que dans la nouvelle version.
    Added(Para),
    /// Modifié : ancien texte à gauche, nouveau à droite, mots changés marqués.
    Changed {
        old: Vec<Span>,
        new: Vec<Span>,
        in_table: bool,
    },
    /// Paragraphes identiques repliés.
    Skipped(usize),
    /// Titre d'une autre partie du document comparée à la suite (en-têtes, commentaires).
    Section(String),
}

/// Le résumé chiffré des changements.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub changed: usize,
    pub added: usize,
    pub removed: usize,
    pub table_cells: usize,
    pub images_added: usize,
    pub images_removed: usize,
}

impl Summary {
    pub fn is_empty(&self) -> bool {
        *self == Summary::default()
    }

    /// Phrase courte, par exemple « 2 paragraphes modifiés, 1 image ajoutée ».
    pub fn sentence(&self) -> String {
        fn n(count: usize, one: &str, many: &str) -> Option<String> {
            match count {
                0 => None,
                1 => Some(format!("1 {one}")),
                c => Some(format!("{c} {many}")),
            }
        }
        let parts: Vec<String> = [
            n(self.changed, "paragraphe modifié", "paragraphes modifiés"),
            n(self.added, "paragraphe ajouté", "paragraphes ajoutés"),
            n(self.removed, "paragraphe supprimé", "paragraphes supprimés"),
            n(
                self.table_cells,
                "cellule de tableau touchée",
                "cellules de tableau touchées",
            ),
            n(self.images_added, "image ajoutée", "images ajoutées"),
            n(self.images_removed, "image retirée", "images retirées"),
        ]
        .into_iter()
        .flatten()
        .collect();
        if parts.is_empty() {
            "Aucun changement dans le texte ni les images".into()
        } else {
            parts.join(", ")
        }
    }
}

/// Compare deux listes de paragraphes. `context` paragraphes identiques sont gardés autour
/// de chaque changement, le reste est replié.
pub fn compare(old: &[Para], new: &[Para], context: usize) -> (Vec<Row>, Summary) {
    let ops = capture_diff_slices(Algorithm::Patience, old, new);
    let mut rows = Vec::new();
    let mut sum = Summary::default();
    for op in ops {
        match op {
            DiffOp::Equal { old_index, len, .. } => {
                let same = &old[old_index..old_index + len];
                if len > 2 * context + 1 {
                    let first = rows.is_empty();
                    if !first {
                        rows.extend(same[..context].iter().cloned().map(Row::Same));
                    }
                    let keep_end = context;
                    let skipped = len - keep_end - if first { 0 } else { context };
                    rows.push(Row::Skipped(skipped));
                    rows.extend(same[len - keep_end..].iter().cloned().map(Row::Same));
                } else {
                    rows.extend(same.iter().cloned().map(Row::Same));
                }
            }
            DiffOp::Delete {
                old_index, old_len, ..
            } => {
                for p in &old[old_index..old_index + old_len] {
                    count_removed(&mut sum, p);
                    rows.push(Row::Removed(p.clone()));
                }
            }
            DiffOp::Insert {
                new_index, new_len, ..
            } => {
                for p in &new[new_index..new_index + new_len] {
                    count_added(&mut sum, p);
                    rows.push(Row::Added(p.clone()));
                }
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                let pairs = old_len.min(new_len);
                for i in 0..pairs {
                    let (o, n) = (&old[old_index + i], &new[new_index + i]);
                    sum.changed += 1;
                    if o.in_table || n.in_table {
                        sum.table_cells += 1;
                    }
                    sum.images_added += n.images.saturating_sub(o.images);
                    sum.images_removed += o.images.saturating_sub(n.images);
                    let (old_spans, new_spans) = word_diff(&o.display(), &n.display());
                    rows.push(Row::Changed {
                        old: old_spans,
                        new: new_spans,
                        in_table: o.in_table || n.in_table,
                    });
                }
                for p in &old[old_index + pairs..old_index + old_len] {
                    count_removed(&mut sum, p);
                    rows.push(Row::Removed(p.clone()));
                }
                for p in &new[new_index + pairs..new_index + new_len] {
                    count_added(&mut sum, p);
                    rows.push(Row::Added(p.clone()));
                }
            }
        }
    }
    // Un repli tout à la fin n'a pas besoin de contexte après lui.
    if let Some(Row::Skipped(_)) = rows.last() {
    } else if let Some(pos) = rows.iter().rposition(|r| !matches!(r, Row::Same(_))) {
        let tail = rows.len() - pos - 1;
        if tail > context {
            let extra = tail - context;
            rows.truncate(rows.len() - extra);
            rows.push(Row::Skipped(extra));
        }
    }
    (rows, sum)
}

fn count_added(sum: &mut Summary, p: &Para) {
    if p.text.is_empty() {
        sum.images_added += p.images;
    } else {
        sum.added += 1;
        sum.images_added += p.images;
        if p.in_table {
            sum.table_cells += 1;
        }
    }
}

fn count_removed(sum: &mut Summary, p: &Para) {
    if p.text.is_empty() {
        sum.images_removed += p.images;
    } else {
        sum.removed += 1;
        sum.images_removed += p.images;
        if p.in_table {
            sum.table_cells += 1;
        }
    }
}

/// Compare deux textes mot à mot.
pub fn word_diff(old: &str, new: &str) -> (Vec<Span>, Vec<Span>) {
    let old_words = split_words(old);
    let new_words = split_words(new);
    let ops = capture_diff_slices(Algorithm::Patience, &old_words, &new_words);
    let mut o = Vec::new();
    let mut n = Vec::new();
    for op in ops {
        let (tag, or, nr) = op.as_tag_tuple();
        let changed = !matches!(tag, similar::DiffTag::Equal);
        push(&mut o, old_words[or].concat(), changed);
        push(&mut n, new_words[nr].concat(), changed);
    }
    (o, n)
}

fn push(spans: &mut Vec<Span>, text: String, changed: bool) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.changed == changed
    {
        last.text.push_str(&text);
        return;
    }
    spans.push(Span { text, changed });
}

/// Découpe en mots, chaque mot gardant l'espace qui le suit.
fn split_words(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_space = false;
    for (i, c) in s.char_indices() {
        let space = c.is_whitespace();
        if in_space && !space {
            out.push(&s[start..i]);
            start = i;
        }
        in_space = space;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn ignore_la_copie_de_secours() {
        let xml = br#"<w:body><w:p><w:r><mc:AlternateContent><mc:Choice><w:p><w:r><w:t>Boite</w:t></w:r></w:p></mc:Choice><mc:Fallback><w:p><w:r><w:t>Boite</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent></w:r></w:p></w:body>"#;
        let paras = super::paragraphs(xml);
        assert_eq!(paras.len(), 1);
        assert_eq!(paras[0].text, "Boite");
    }

    #[test]
    fn ombrage_des_paragraphes() {
        let xml = br#"<w:body><w:p><w:r><w:t>Un</w:t></w:r></w:p><w:p/><w:p><w:pPr><w:shd w:fill="00FF00"/><w:jc w:val="center"/></w:pPr><w:r><w:t>Deux</w:t></w:r></w:p><w:p><w:r><w:t>Trois</w:t></w:r></w:p></w:body>"#;
        let (paras, slots) = super::paragraphs_indexed(xml);
        assert_eq!(paras.len(), 3);
        assert_eq!(slots, vec![0, 2, 3]);
        let set = [0usize, 2].into_iter().collect();
        let out = String::from_utf8(super::shade_paragraphs(xml, &set, "FFD4D4")).unwrap();
        assert_eq!(out.matches("FFD4D4").count(), 2);
        assert!(!out.contains("00FF00"));
        assert!(out.contains(
            r#"<w:p><w:pPr><w:shd w:val="clear" w:color="auto" w:fill="FFD4D4"/></w:pPr><w:r>"#
        ));
        assert!(out.contains(r#"<w:jc w:val="center"/><w:shd"#));
        assert!(out.contains("<w:p><w:r><w:t>Trois"));
        // Le texte relu est identique.
        assert_eq!(super::paragraphs(out.as_bytes()), paras);
    }

    #[test]
    fn lit_les_commentaires() {
        let xml = br#"<w:comments><w:comment w:id="0" w:author="Marie &amp; Co"><w:p><w:r><w:t>A revoir</w:t></w:r></w:p><w:p><w:r><w:t>vite</w:t></w:r></w:p></w:comment><w:comment w:id="1" w:author="Paul"><w:p/></w:comment></w:comments>"#;
        let c = super::comments(xml);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].text, "Marie & Co : A revoir vite");
    }

    #[test]
    fn paragraphes_changes() {
        let p = |t: &str| super::Para {
            text: t.into(),
            in_table: false,
            images: 0,
        };
        let old = vec![p("a"), p("b"), p("c")];
        let new = vec![p("a"), p("B"), p("c"), p("d")];
        assert_eq!(super::changed_paragraphs(&old, &new), (vec![1], vec![1, 3]));
    }

    use super::*;

    const DOC: &str = r#"<w:document><w:body>
        <w:p><w:r><w:t>Bonjour </w:t></w:r><w:r><w:t>le monde &amp; co</w:t></w:r></w:p>
        <w:p></w:p>
        <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Cellule</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
        <w:p><w:r><w:drawing><pic:pic/></w:drawing></w:r></w:p>
    </w:body></w:document>"#;

    #[test]
    fn lit_les_paragraphes() {
        let p = paragraphs(DOC.as_bytes());
        assert_eq!(p.len(), 3);
        assert_eq!(p[0].text, "Bonjour le monde & co");
        assert!(p[1].in_table);
        assert_eq!(p[2].images, 1);
    }

    fn para(t: &str) -> Para {
        Para {
            text: t.into(),
            in_table: false,
            images: 0,
        }
    }

    #[test]
    fn compare_les_versions() {
        let old = vec![
            para("Article 1"),
            para("Délai de 30 jours."),
            para("Résiliation"),
        ];
        let new = vec![
            para("Article 1"),
            para("Délai de 45 jours ouvrés."),
            para("Confidentialité"),
        ];
        let (rows, sum) = compare(&old, &new, 3);
        assert_eq!(sum.changed, 2);
        let Row::Changed { old: o, new: n, .. } = &rows[1] else {
            panic!("{rows:?}")
        };
        assert!(o.iter().any(|s| s.changed && s.text.contains("30")));
        assert!(n.iter().any(|s| s.changed && s.text.contains("45")));
        assert!(!sum.sentence().is_empty());
    }

    #[test]
    fn replie_les_parties_identiques() {
        let old: Vec<_> = (0..50).map(|i| para(&format!("P{i}"))).collect();
        let mut new = old.clone();
        new[25] = para("Nouveau");
        let (rows, _) = compare(&old, &new, 2);
        assert!(rows.iter().filter(|r| matches!(r, Row::Skipped(_))).count() == 2);
        assert!(rows.len() < 10);
    }

    #[test]
    fn identique() {
        let a = vec![para("A"), para("B")];
        let (_, sum) = compare(&a, &a, 3);
        assert!(sum.is_empty());
    }

    #[test]
    fn image_deplacee_pas_un_changement() {
        let p = |t: &str, i: usize| Para {
            text: t.into(),
            in_table: false,
            images: i,
        };
        // L'image flottante passe de l'ancrage du 1er paragraphe à celui du 2e.
        let old = [p("Un", 1), p("Deux", 0)];
        let new = [p("Un", 0), p("Deux", 1)];
        assert_eq!(changed_paragraphs(&old, &new), (vec![], vec![]));
    }
}
