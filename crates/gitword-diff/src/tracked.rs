//! Export « suivi des modifications » : la nouvelle version du document, où les changements
//! depuis l'ancienne sont des révisions Word (`w:ins` / `w:del`). Un relecteur peut alors les
//! accepter ou les refuser une par une dans Word.
//!
//! Chaque paragraphe ajouté est marqué inséré, chaque paragraphe retiré est remis (en texte
//! seul) et marqué supprimé. Un paragraphe modifié est réécrit mot à mot quand il est simple
//! (texte et mise en forme de caractères) ; sinon (champ, lien, image, signet…) l'ancien est
//! marqué supprimé et le nouveau inséré, pour ne rien abîmer.

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use similar::{Algorithm, DiffOp, DiffTag, capture_diff_slices};

use crate::{Para, paragraphs_indexed, split_words};

/// Le `word/document.xml` de la nouvelle version, avec les changements depuis l'ancienne en
/// révisions Word signées `author` à la date `date` (ISO 8601, ex. `2026-12-16T10:00:00Z`).
pub fn tracked_changes(
    old_xml: &[u8],
    new_xml: &[u8],
    author: &str,
    date: &str,
) -> Result<Vec<u8>, String> {
    let old = std::str::from_utf8(old_xml).map_err(|e| e.to_string())?;
    let new = std::str::from_utf8(new_xml).map_err(|e| e.to_string())?;
    let (pa, sa) = paragraphs_indexed(old_xml);
    let (pb, sb) = paragraphs_indexed(new_xml);
    let (ra, rb) = (para_ranges(old), para_ranges(new));
    if sa.iter().any(|&s| s >= ra.len()) || sb.iter().any(|&s| s >= rb.len()) {
        return Err("structure du document inattendue".into());
    }
    let Some(&last) = sb.last() else {
        return Err("la nouvelle version n'a pas de texte".into());
    };
    let mut rev = Rev {
        author: esc(author),
        date: esc(date),
        next: 900_000,
    };
    let old_frag = |i: usize| {
        let (s, e) = ra[sa[i]];
        &old[s..e]
    };
    let new_range = |i: usize| rb[sb[i]];
    // Où remettre un paragraphe retiré : juste avant le paragraphe `i` de la nouvelle
    // version, ou après le dernier.
    let before = |i: usize| {
        if i < sb.len() {
            rb[sb[i]].0
        } else {
            rb[last].1
        }
    };

    let key = |p: &Para| -> (String, bool) { (p.text.clone(), p.text.is_empty() && p.images > 0) };
    let (ka, kb): (Vec<_>, Vec<_>) = (pa.iter().map(key).collect(), pb.iter().map(key).collect());
    // (position, fin du passage remplacé, texte) ; une insertion ne remplace rien (fin = position).
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let deleted = |rev: &mut Rev, i: usize, edits: &mut Vec<(usize, usize, String)>, at: usize| {
        let d = deleted_para(&parse(old_frag(i)), rev);
        edits.push((at, at, d));
    };
    let inserted = |rev: &mut Rev, i: usize, edits: &mut Vec<(usize, usize, String)>| {
        let (s, e) = new_range(i);
        edits.push((s, e, mark_inserted(&new[s..e], rev)));
    };
    for op in capture_diff_slices(Algorithm::Patience, &ka, &kb) {
        match op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete {
                old_index,
                old_len,
                new_index,
            } => {
                for i in old_index..old_index + old_len {
                    deleted(&mut rev, i, &mut edits, before(new_index));
                }
            }
            DiffOp::Insert {
                new_index, new_len, ..
            } => {
                for i in new_index..new_index + new_len {
                    inserted(&mut rev, i, &mut edits);
                }
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                let pairs = old_len.min(new_len);
                for k in 0..pairs {
                    let (s, e) = new_range(new_index + k);
                    let (o, n) = (parse(old_frag(old_index + k)), parse(&new[s..e]));
                    if n.simple {
                        edits.push((s, e, changed_para(&o, &n, &mut rev)));
                    } else {
                        deleted(&mut rev, old_index + k, &mut edits, s);
                        inserted(&mut rev, new_index + k, &mut edits);
                    }
                }
                for i in old_index + pairs..old_index + old_len {
                    deleted(&mut rev, i, &mut edits, before(new_index + pairs));
                }
                for i in new_index + pairs..new_index + new_len {
                    inserted(&mut rev, i, &mut edits);
                }
            }
        }
    }
    edits.sort_by_key(|e| e.0); // tri stable : l'ordre des insertions au même endroit est gardé
    let mut out = String::with_capacity(new.len() + edits.len() * 200);
    let mut cursor = 0;
    for (pos, end, text) in edits {
        if pos < cursor {
            return Err("changements qui se chevauchent".into());
        }
        out.push_str(&new[cursor..pos]);
        out.push_str(&text);
        cursor = end;
    }
    out.push_str(&new[cursor..]);
    Ok(out.into_bytes())
}

/// Numérote et signe les révisions.
struct Rev {
    author: String,
    date: String,
    next: u32,
}

impl Rev {
    fn attrs(&mut self) -> String {
        self.next += 1;
        format!(
            r#" w:id="{}" w:author="{}" w:date="{}""#,
            self.next, self.author, self.date
        )
    }
    fn open(&mut self, tag: &str) -> String {
        format!("<{tag}{}>", self.attrs())
    }
    fn mark(&mut self, tag: &str) -> String {
        format!("<{tag}{}/>", self.attrs())
    }
}

/// Début et fin (en octets) de chaque paragraphe de premier niveau, dans le même ordre que
/// les rangs de [`paragraphs_indexed`].
fn para_ranges(xml: &str) -> Vec<(usize, usize)> {
    let mut r = Reader::from_str(xml);
    r.config_mut().trim_text(false);
    let mut out = Vec::new();
    let (mut depth, mut fallback, mut start) = (0usize, 0usize, 0usize);
    loop {
        let before = r.buffer_position() as usize;
        let ev = r.read_event();
        let after = r.buffer_position() as usize;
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
            continue;
        }
        match ev {
            Ok(Event::Start(e)) if e.name().as_ref() == "w:p" => {
                if depth == 0 {
                    start = before;
                }
                depth += 1;
            }
            Ok(Event::Empty(e)) if e.name().as_ref() == "w:p" && depth == 0 => {
                out.push((before, after));
            }
            Ok(Event::End(e)) if e.name().as_ref() == "w:p" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    out.push((start, after));
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// Un morceau de texte et sa mise en forme (`w:rPr` brut, éventuellement vide).
/// Dans `text`, `\t` est une tabulation et `\n` un retour à la ligne.
#[derive(Debug, Default)]
struct Run {
    rpr: String,
    text: String,
}

#[derive(Debug, Default)]
struct Parsed {
    /// La balise d'ouverture `<w:p …>`.
    start_tag: String,
    ppr: Option<String>,
    runs: Vec<Run>,
    /// Vrai si le paragraphe n'a que du texte simple : il peut être réécrit mot à mot.
    simple: bool,
}

fn name(e: &BytesStart) -> String {
    e.name().as_ref().to_string()
}

/// Lit un paragraphe : ses propriétés, ses morceaux de texte et s'il est simple.
fn parse(frag: &str) -> Parsed {
    let mut r = Reader::from_str(frag);
    r.config_mut().trim_text(false);
    let mut p = Parsed {
        simple: true,
        ..Default::default()
    };
    let mut stack: Vec<String> = Vec::new();
    let mut ppr_start = None;
    let mut run: Option<(Run, usize)> = None; // morceau en cours et sa profondeur
    let mut rpr_start = None;
    let mut in_t = false;
    loop {
        let before = r.buffer_position() as usize;
        let ev = r.read_event();
        let after = r.buffer_position() as usize;
        let p_depth = stack.iter().filter(|n| *n == "w:p").count();
        let deleted = stack
            .iter()
            .any(|n| n == "w:del" || n == "w:moveFrom" || n == "mc:Fallback");
        match ev {
            Ok(Event::Start(e)) => {
                let n = name(&e);
                let level = stack.len();
                if level == 0 {
                    p.start_tag = frag[before..after].to_string();
                } else if level == 1 {
                    match n.as_str() {
                        "w:pPr" => ppr_start = Some(before),
                        "w:r" => {}
                        _ => p.simple = false,
                    }
                }
                if let Some((_, d)) = &run
                    && level == *d + 1
                {
                    match n.as_str() {
                        "w:rPr" => rpr_start = Some(before),
                        "w:t" => in_t = true,
                        _ => p.simple = false,
                    }
                }
                if n == "w:r" && p_depth == 1 && !deleted && run.is_none() {
                    if level != 1 {
                        p.simple = false; // dans un lien, un champ…
                    }
                    run = Some((Run::default(), level));
                }
                stack.push(n);
            }
            Ok(Event::Empty(e)) => {
                let n = name(&e);
                let level = stack.len();
                if level == 0 {
                    // `<w:p/>` : rien à lire.
                    p.start_tag = frag[before..after].to_string();
                    break;
                }
                if level == 1 {
                    match n.as_str() {
                        "w:pPr" => p.ppr = Some(frag[before..after].to_string()),
                        "w:r" => {}
                        _ => p.simple = false,
                    }
                }
                if let Some((cur, d)) = &mut run
                    && level == *d + 1
                {
                    match n.as_str() {
                        "w:rPr" => cur.rpr = frag[before..after].to_string(),
                        "w:tab" => cur.text.push('\t'),
                        "w:cr" => cur.text.push('\n'),
                        "w:br" => {
                            let kind = e
                                .try_get_attribute("w:type")
                                .ok()
                                .flatten()
                                .map(|a| a.value.into_owned());
                            if kind.is_some_and(|k| k != "textWrapping") {
                                p.simple = false;
                            }
                            cur.text.push('\n');
                        }
                        "w:t" | "w:lastRenderedPageBreak" => {}
                        _ => p.simple = false,
                    }
                }
            }
            Ok(Event::End(e)) => {
                let n = e.name().as_ref().to_string();
                stack.pop();
                let level = stack.len();
                if level == 1
                    && n == "w:pPr"
                    && let Some(s) = ppr_start.take()
                {
                    p.ppr = Some(frag[s..after].to_string());
                }
                if let Some((cur, d)) = &mut run {
                    if level == *d + 1 && n == "w:rPr" {
                        if let Some(s) = rpr_start.take() {
                            cur.rpr = frag[s..after].to_string();
                        }
                    } else if n == "w:t" {
                        in_t = false;
                    } else if level == *d && n == "w:r" {
                        let (cur, _) = run.take().expect("morceau en cours");
                        p.runs.push(cur);
                    }
                }
                if level == 0 {
                    break;
                }
            }
            Ok(Event::Text(t)) if in_t => {
                if let Some((cur, _)) = &mut run {
                    cur.text.push_str(&t.into_inner());
                }
            }
            Ok(Event::GeneralRef(g)) if in_t => {
                if let Some((cur, _)) = &mut run {
                    if let Ok(Some(c)) = g.resolve_char_ref() {
                        cur.text.push(c);
                    } else {
                        cur.text.push_str(match g.into_inner().as_ref() {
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
            Ok(Event::Eof) | Err(_) => {
                p.simple = false;
                break;
            }
            _ => {}
        }
    }
    p
}

/// Ajoute une marque de révision (`<w:ins …/>` ou `<w:del …/>`) à la marque de paragraphe.
fn mark_ppr(ppr: Option<&str>, mark: &str) -> String {
    let rpr = format!("<w:rPr>{mark}</w:rPr>");
    let Some(ppr) = ppr else {
        return format!("<w:pPr>{rpr}</w:pPr>");
    };
    if ppr.ends_with("/>") && !ppr.contains("</w:pPr>") {
        let open = &ppr[..ppr.len() - 2];
        return format!("{open}>{rpr}</w:pPr>");
    }
    // Le w:rPr de la marque de paragraphe (celui d'un w:pPrChange n'en a jamais).
    if let Some(i) = find_tag(ppr, "w:rPr") {
        let end = i + ppr[i..].find('>').unwrap_or(0);
        return if ppr[..=end].ends_with("/>") {
            format!("{}{rpr}{}", &ppr[..i], &ppr[end + 1..])
        } else {
            format!("{}{mark}{}", &ppr[..=end], &ppr[end + 1..])
        };
    }
    let at = ["w:sectPr", "w:pPrChange"]
        .iter()
        .filter_map(|t| find_tag(ppr, t))
        .min()
        .or_else(|| ppr.rfind("</w:pPr>"))
        .unwrap_or(ppr.len());
    format!("{}{rpr}{}", &ppr[..at], &ppr[at..])
}

/// Position de `<tag` suivi d'un espace, `>` ou `/`.
fn find_tag(s: &str, tag: &str) -> Option<usize> {
    let pat = format!("<{tag}");
    let mut from = 0;
    while let Some(i) = s[from..].find(&pat) {
        let at = from + i;
        if matches!(s.as_bytes().get(at + pat.len()), Some(b' ' | b'>' | b'/')) {
            return Some(at);
        }
        from = at + pat.len();
    }
    None
}

/// Retire le saut de section d'un w:pPr : un paragraphe remis ne doit pas en créer.
fn without_sectpr(ppr: &str) -> String {
    let Some(i) = find_tag(ppr, "w:sectPr") else {
        return ppr.to_string();
    };
    let rest = &ppr[i..];
    let len = if let Some(e) = rest.find("</w:sectPr>") {
        e + "</w:sectPr>".len()
    } else {
        rest.find("/>").map_or(rest.len(), |e| e + 2)
    };
    format!("{}{}", &ppr[..i], &ppr[i + len..])
}

/// Le paragraphe de la nouvelle version, marqué entièrement inséré.
fn mark_inserted(frag: &str, rev: &mut Rev) -> String {
    let mut r = Reader::from_str(frag);
    r.config_mut().trim_text(false);
    let mut stack: Vec<String> = Vec::new();
    let mut ppr: Option<(usize, usize)> = None;
    let mut after_start = None;
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut run_start: Option<(usize, usize)> = None;
    const PARENTS: [&str; 5] = [
        "w:p",
        "w:hyperlink",
        "w:smartTag",
        "w:fldSimple",
        "w:sdtContent",
    ];
    loop {
        let before = r.buffer_position() as usize;
        let ev = r.read_event();
        let after = r.buffer_position() as usize;
        let p_depth = stack.iter().filter(|n| *n == "w:p").count();
        let tracked = stack.iter().any(|n| {
            matches!(
                n.as_str(),
                "w:ins" | "w:del" | "w:moveFrom" | "w:moveTo" | "mc:Fallback"
            )
        });
        let wrap = |n: &str, stack: &[String]| {
            n == "w:r"
                && p_depth == 1
                && !tracked
                && stack.last().is_some_and(|p| PARENTS.contains(&p.as_str()))
        };
        match ev {
            Ok(Event::Start(e)) => {
                let n = name(&e);
                if stack.is_empty() {
                    after_start = Some(after);
                } else if stack.len() == 1 && n == "w:pPr" {
                    ppr = Some((before, before));
                }
                if run_start.is_none() && wrap(&n, &stack) {
                    run_start = Some((before, stack.len()));
                }
                stack.push(n);
            }
            Ok(Event::Empty(e)) => {
                let n = name(&e);
                if stack.is_empty() {
                    return frag.to_string();
                }
                if stack.len() == 1 && n == "w:pPr" {
                    ppr = Some((before, after));
                }
                if run_start.is_none() && wrap(&n, &stack) {
                    runs.push((before, after));
                }
            }
            Ok(Event::End(e)) => {
                stack.pop();
                let n = e.name();
                if stack.len() == 1
                    && n.as_ref() == "w:pPr"
                    && let Some((s, _)) = ppr
                {
                    ppr = Some((s, after));
                }
                if let Some((s, d)) = run_start
                    && stack.len() == d
                    && n.as_ref() == "w:r"
                {
                    runs.push((s, after));
                    run_start = None;
                }
                if stack.is_empty() {
                    break;
                }
            }
            Ok(Event::Eof) | Err(_) => return frag.to_string(),
            _ => {}
        }
    }
    let mark = rev.mark("w:ins");
    let mut out = String::with_capacity(frag.len() + runs.len() * 90 + 120);
    let mut cursor;
    match ppr {
        Some((s, e)) => {
            out.push_str(&frag[..s]);
            out.push_str(&mark_ppr(Some(&frag[s..e]), &mark));
            cursor = e;
        }
        None => {
            let at = after_start.unwrap_or(0);
            out.push_str(&frag[..at]);
            out.push_str(&mark_ppr(None, &mark));
            cursor = at;
        }
    }
    for (s, e) in runs {
        if s < cursor {
            continue;
        }
        out.push_str(&frag[cursor..s]);
        out.push_str(&rev.open("w:ins"));
        out.push_str(&frag[s..e]);
        out.push_str("</w:ins>");
        cursor = e;
    }
    out.push_str(&frag[cursor..]);
    out
}

/// Écrit le texte d'un morceau : `w:t` (ou `w:delText`), tabulations et retours à la ligne.
fn run_body(text: &str, deleted: bool) -> String {
    let tag = if deleted { "w:delText" } else { "w:t" };
    let mut out = String::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if !word.is_empty() {
            out.push_str(&format!(
                r#"<{tag} xml:space="preserve">{}</{tag}>"#,
                esc(word)
            ));
            word.clear();
        }
    };
    for c in text.chars() {
        match c {
            '\t' => {
                flush(&mut word, &mut out);
                out.push_str("<w:tab/>");
            }
            '\n' => {
                flush(&mut word, &mut out);
                out.push_str("<w:br/>");
            }
            c => word.push(c),
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Un paragraphe de l'ancienne version, remis en texte seul et marqué supprimé.
fn deleted_para(p: &Parsed, rev: &mut Rev) -> String {
    let ppr = p.ppr.as_deref().map(without_sectpr);
    let mut out = String::from("<w:p>");
    let mark = rev.mark("w:del");
    out.push_str(&mark_ppr(ppr.as_deref(), &mark));
    for run in p.runs.iter().filter(|r| !r.text.is_empty()) {
        out.push_str(&rev.open("w:del"));
        out.push_str("<w:r>");
        out.push_str(&run.rpr);
        out.push_str(&run_body(&run.text, true));
        out.push_str("</w:r></w:del>");
    }
    out.push_str("</w:p>");
    out
}

/// Un paragraphe modifié, réécrit mot à mot : mots retirés en `w:del`, ajoutés en `w:ins`.
fn changed_para(old: &Parsed, new: &Parsed, rev: &mut Rev) -> String {
    // Chaque caractère avec le morceau (donc la mise en forme) d'où il vient.
    let chars = |p: &Parsed| -> (String, Vec<usize>) {
        let mut text = String::new();
        let mut owner = Vec::new();
        for (i, r) in p.runs.iter().enumerate() {
            text.push_str(&r.text);
            owner.extend(std::iter::repeat_n(i, r.text.len()));
        }
        (text, owner)
    };
    let ((ot, oo), (nt, no)) = (chars(old), chars(new));
    let (ow, nw) = (split_words(&ot), split_words(&nt));
    // Position (en octets) du début de chaque mot.
    let starts = |w: &[&str]| -> Vec<usize> {
        let mut v = Vec::with_capacity(w.len() + 1);
        let mut at = 0;
        for x in w {
            v.push(at);
            at += x.len();
        }
        v.push(at);
        v
    };
    let (os, ns) = (starts(&ow), starts(&nw));
    let mut out = new.start_tag.clone();
    if let Some(ppr) = &new.ppr {
        out.push_str(ppr);
    }
    // Écrit text[a..b] en morceaux de même mise en forme.
    let mut emit = |out: &mut String,
                    p: &Parsed,
                    text: &str,
                    owner: &[usize],
                    a: usize,
                    b: usize,
                    kind: DiffTag| {
        let mut s = a;
        while s < b {
            let o = owner[s];
            let mut e = s;
            while e < b && owner[e] == o {
                e += 1;
            }
            let piece = &text[s..e];
            let rpr = &p.runs[o].rpr;
            match kind {
                DiffTag::Equal => {
                    out.push_str(&format!("<w:r>{rpr}{}</w:r>", run_body(piece, false)));
                }
                DiffTag::Insert => {
                    let open = rev.open("w:ins");
                    out.push_str(&format!(
                        "{open}<w:r>{rpr}{}</w:r></w:ins>",
                        run_body(piece, false)
                    ));
                }
                _ => {
                    let open = rev.open("w:del");
                    out.push_str(&format!(
                        "{open}<w:r>{rpr}{}</w:r></w:del>",
                        run_body(piece, true)
                    ));
                }
            }
            s = e;
        }
    };
    for op in capture_diff_slices(Algorithm::Patience, &ow, &nw) {
        let (tag, or, nr) = op.as_tag_tuple();
        let (oa, ob) = (os[or.start], os[or.end]);
        let (na, nb) = (ns[nr.start], ns[nr.end]);
        match tag {
            DiffTag::Equal => emit(&mut out, new, &nt, &no, na, nb, DiffTag::Equal),
            DiffTag::Delete => emit(&mut out, old, &ot, &oo, oa, ob, DiffTag::Delete),
            DiffTag::Insert => emit(&mut out, new, &nt, &no, na, nb, DiffTag::Insert),
            DiffTag::Replace => {
                emit(&mut out, old, &ot, &oo, oa, ob, DiffTag::Delete);
                emit(&mut out, new, &nt, &no, na, nb, DiffTag::Insert);
            }
        }
    }
    out.push_str("</w:p>");
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paragraphs;

    fn doc(body: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="w"><w:body>{body}<w:sectPr/></w:body></w:document>"#
        )
    }

    fn p(text: &str) -> String {
        format!(
            r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#
        )
    }

    /// Le document tel qu'il serait si on refusait toutes les révisions.
    fn reject(xml: &str) -> String {
        let mut s = xml.to_string();
        while let Some(i) = s.find("<w:ins ") {
            let tail = &s[i..];
            let end = if tail[..tail.find('>').unwrap()].ends_with('/') {
                tail.find("/>").unwrap() + 2
            } else {
                tail.find("</w:ins>").unwrap() + "</w:ins>".len()
            };
            s.replace_range(i..i + end, "");
        }
        s.replace("w:delText", "w:t")
    }

    fn well_formed(xml: &str) {
        let mut r = Reader::from_str(xml);
        let mut depth = 0i32;
        loop {
            match r.read_event() {
                Ok(Event::Start(_)) => depth += 1,
                Ok(Event::End(_)) => depth -= 1,
                Ok(Event::Eof) => break,
                Err(e) => panic!("XML invalide : {e}"),
                _ => {}
            }
        }
        assert_eq!(depth, 0);
    }

    #[test]
    fn revisions_acceptees_ou_refusees() {
        let old = doc(&[
            p("Article 1"),
            p("Le délai est de 30 jours."),
            p("Paragraphe retiré"),
            p("Fin"),
        ]
        .concat());
        let new = doc(&[
            p("Article 1"),
            p("Le délai est de 45 jours ouvrés."),
            p("Fin"),
            p("Nouveau &amp; dernier"),
        ]
        .concat());
        let out = tracked_changes(
            old.as_bytes(),
            new.as_bytes(),
            "Git Word",
            "2026-12-16T00:00:00Z",
        )
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        well_formed(&out);
        // Tout accepter donne la nouvelle version, tout refuser l'ancienne.
        assert_eq!(paragraphs(out.as_bytes()), paragraphs(new.as_bytes()));
        assert_eq!(
            paragraphs(reject(&out).as_bytes()),
            paragraphs(old.as_bytes())
        );
        // Mot à mot, en gardant la mise en forme.
        assert!(out.contains(
            r#"<w:rPr><w:b/></w:rPr><w:delText xml:space="preserve">30 jours.</w:delText>"#
        ));
        assert!(out.contains(r#"<w:t xml:space="preserve">Le délai est de </w:t></w:r><w:del "#));
        assert!(out.contains("45 jours ouvrés."));
        assert!(out.contains("<w:pPr><w:rPr><w:del "));
        assert!(out.contains("<w:pPr><w:rPr><w:ins "));
    }

    #[test]
    fn paragraphe_complexe_remplace_en_entier() {
        let old = doc(&p("Voir le site"));
        let new = doc(
            r#"<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:hyperlink r:id="rId9"><w:r><w:t>Voir le site web</w:t></w:r></w:hyperlink></w:p>"#,
        );
        let out =
            tracked_changes(old.as_bytes(), new.as_bytes(), "A", "2026-01-01T00:00:00Z").unwrap();
        let out = String::from_utf8(out).unwrap();
        well_formed(&out);
        assert!(out.contains(r#"<w:hyperlink r:id="rId9"><w:ins "#));
        assert!(out.contains(r#"<w:jc w:val="center"/><w:rPr><w:ins "#));
        assert_eq!(paragraphs(out.as_bytes()), paragraphs(new.as_bytes()));
        assert_eq!(
            paragraphs(reject(&out).as_bytes()),
            paragraphs(old.as_bytes())
        );
    }

    #[test]
    fn marque_de_paragraphe() {
        assert_eq!(mark_ppr(None, "<M/>"), "<w:pPr><w:rPr><M/></w:rPr></w:pPr>");
        assert_eq!(
            mark_ppr(Some("<w:pPr/>"), "<M/>"),
            "<w:pPr><w:rPr><M/></w:rPr></w:pPr>"
        );
        assert_eq!(
            mark_ppr(Some("<w:pPr><w:rPr><w:b/></w:rPr></w:pPr>"), "<M/>"),
            "<w:pPr><w:rPr><M/><w:b/></w:rPr></w:pPr>"
        );
        assert_eq!(
            mark_ppr(Some("<w:pPr><w:jc/><w:sectPr/></w:pPr>"), "<M/>"),
            "<w:pPr><w:jc/><w:rPr><M/></w:rPr><w:sectPr/></w:pPr>"
        );
        assert_eq!(
            without_sectpr("<w:pPr><w:jc/><w:sectPr><w:pgSz/></w:sectPr></w:pPr>"),
            "<w:pPr><w:jc/></w:pPr>"
        );
    }
}
