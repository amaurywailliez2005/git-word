//! Comparaison de deux versions d'un document Word.
//!
//! On lit le texte de `word/document.xml` paragraphe par paragraphe (cellules de tableau
//! comprises), puis on aligne les paragraphes des deux versions et on compare mot à mot
//! ceux qui ont changé.

use quick_xml::Reader;
use quick_xml::events::Event;
use similar::{Algorithm, DiffOp, capture_diff_slices};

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
    loop {
        match reader.read_event_into(&mut buf) {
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
                        if !p.text.trim().is_empty() || p.images > 0 {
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
    out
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
}
