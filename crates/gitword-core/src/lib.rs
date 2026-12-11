//! Cœur de Git Word : dossiers suivis et documents Word qu'ils contiennent.

use std::path::Path;

/// Nom du dossier caché qui contient l'historique d'un dossier suivi.
pub const STORE_DIR: &str = ".gitword";

/// Un document Word trouvé dans un dossier suivi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordFile {
    /// Chemin relatif au dossier suivi, avec `/` comme séparateur.
    pub relative: String,
    pub size: u64,
    /// Vrai si Word a ce document ouvert (fichier `~$…` présent à côté).
    pub open_in_word: bool,
}

/// Résultat d'un parcours de dossier.
#[derive(Debug, Default, Clone)]
pub struct Scan {
    pub files: Vec<WordFile>,
    /// Sous-dossiers ou fichiers illisibles, ignorés sans arrêter le parcours.
    pub skipped: usize,
}

/// Vrai pour un fichier Word que Git Word doit suivre (.docx ou .doc),
/// faux pour les fichiers temporaires de Word (`~$…`).
pub fn is_word_file(name: &str) -> bool {
    if name.starts_with("~$") {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".docx") || lower.ends_with(".doc")
}

/// Vrai si `lock_tail` (le nom d'un fichier `~$…` sans son préfixe) est le verrou de `doc_name`.
///
/// Word nomme le verrou `~$` + le nom du document, dont il retire au plus les deux
/// premiers caractères selon la longueur du nom.
pub fn is_lock_of(lock_tail: &str, doc_name: &str) -> bool {
    !lock_tail.is_empty()
        && doc_name.ends_with(lock_tail)
        && doc_name.chars().count() - lock_tail.chars().count() <= 2
}

/// Vrai si le document est actuellement ouvert dans Word.
pub fn is_open_in_word(doc: &Path) -> bool {
    let (Some(dir), Some(name)) = (doc.parent(), doc.file_name().and_then(|n| n.to_str())) else {
        return false;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        e.file_name()
            .to_str()
            .and_then(|n| n.strip_prefix("~$"))
            .is_some_and(|tail| is_lock_of(tail, name))
    })
}

/// Fichier repère : l'historique ne suit que les documents posés directement dans le
/// dossier, sans ses sous-dossiers. C'est le cas quand on ouvre un seul document.
pub const FLAT_MARKER: &str = "sans-sous-dossiers";

/// Vrai si le dossier ne suit pas ses sous-dossiers.
pub fn is_flat(root: &Path) -> bool {
    root.join(STORE_DIR).join(FLAT_MARKER).is_file()
}

/// Limite le suivi du dossier à ses propres documents, sans les sous-dossiers.
pub fn make_flat(root: &Path) -> std::io::Result<()> {
    let dir = root.join(STORE_DIR);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join(FLAT_MARKER),
        "Git Word ne suit que les documents de ce dossier, pas ceux des sous-dossiers.\n",
    )
}

/// Supprime les fichiers verrou `~$…` d'un document. Sous Windows, Word garde ce
/// fichier verrouillé tant que le document est ouvert : la suppression échoue
/// alors, et on renvoie une erreur. Un verrou resté après un plantage de Word
/// part sans problème.
pub fn remove_word_lock(doc: &Path) -> std::io::Result<usize> {
    let (Some(dir), Some(name)) = (doc.parent(), doc.file_name().and_then(|n| n.to_str())) else {
        return Ok(0);
    };
    let mut removed = 0;
    for e in std::fs::read_dir(dir)?.flatten() {
        let is_lock = e
            .file_name()
            .to_str()
            .and_then(|n| n.strip_prefix("~$"))
            .is_some_and(|tail| is_lock_of(tail, name));
        if is_lock {
            std::fs::remove_file(e.path())?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Clé de tri « naturel » : `Doc_2` avant `Doc_10`, sans tenir compte de la casse.
pub fn natural_key(s: &str) -> Vec<(u8, u64, String)> {
    let mut key = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() {
            let mut n: u64 = 0;
            while let Some(&d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                n = n.saturating_mul(10).saturating_add(d as u64 - '0' as u64);
                chars.next();
            }
            key.push((0, n, String::new()));
        } else {
            let mut t = String::new();
            while let Some(&d) = chars.peek().filter(|d| !d.is_ascii_digit()) {
                t.extend(d.to_lowercase());
                chars.next();
            }
            key.push((1, 0, t));
        }
    }
    key
}

/// Liste les documents Word d'un dossier, sous-dossiers compris, sans lire leur contenu.
///
/// Ignore `.gitword`, les dossiers cachés et les liens. Un élément illisible
/// (droits, fichier en cours de synchronisation…) est compté dans `skipped` au lieu
/// d'arrêter le parcours. `progress` reçoit le nombre de documents trouvés au fil de l'eau.
pub fn scan_word_files(root: &Path, progress: &mut dyn FnMut(usize)) -> std::io::Result<Scan> {
    // Le dossier lui-même doit être lisible ; le reste est best-effort.
    std::fs::read_dir(root)?;
    let flat = is_flat(root);
    let mut scan = Scan::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            scan.skipped += 1;
            continue;
        };
        // Noms présents dans ce dossier, pour repérer les verrous `~$` sans accès disque en plus.
        let mut locks = Vec::new();
        let mut docs = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else {
                scan.skipped += 1;
                continue;
            };
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Ok(ty) = entry.file_type() else {
                scan.skipped += 1;
                continue;
            };
            if ty.is_dir() {
                if !flat && !name.starts_with('.') {
                    stack.push(entry.path());
                }
            } else if ty.is_file() {
                if let Some(tail) = name.strip_prefix("~$") {
                    locks.push(tail.to_string());
                } else if is_word_file(name) {
                    let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    docs.push((entry.path(), name.to_string(), size));
                }
            }
        }
        for (path, name, size) in docs {
            let open_in_word = locks.iter().any(|t| is_lock_of(t, &name));
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            scan.files.push(WordFile {
                relative,
                size,
                open_in_word,
            });
        }
        progress(scan.files.len());
    }
    scan.files.sort_by_key(|f| natural_key(&f.relative));
    Ok(scan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtre_les_fichiers_word() {
        assert!(is_word_file("Rapport.docx"));
        assert!(is_word_file("ANCIEN.DOC"));
        assert!(!is_word_file("~$pport.docx"));
        assert!(!is_word_file("notes.txt"));
    }

    #[test]
    fn tri_naturel() {
        let mut v = vec!["Doc_10.docx", "doc_2.docx", "Doc_1.docx"];
        v.sort_by_key(|s| natural_key(s));
        assert_eq!(v, ["Doc_1.docx", "doc_2.docx", "Doc_10.docx"]);
    }

    #[test]
    fn verrou_word() {
        assert!(is_lock_of("pport.docx", "Rapport.docx"));
        assert!(is_lock_of("A.docx", "A.docx"));
        assert!(is_lock_of("apport.docx", "Rapport.docx"));
        assert!(!is_lock_of("docx", "Rapport.docx"));
        assert!(!is_lock_of("pport.docx", "Autre.docx"));
    }

    #[test]
    fn scan_ignore_gitword_et_temporaires() {
        let dir = std::env::temp_dir().join(format!("gitword-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Annexes")).unwrap();
        std::fs::create_dir_all(dir.join(STORE_DIR)).unwrap();
        for f in [
            "A.docx",
            "Annexes/B.doc",
            "~$A.docx",
            ".gitword/C.docx",
            "x.txt",
        ] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let scan = scan_word_files(&dir, &mut |_| {}).unwrap();
        let names: Vec<_> = scan.files.iter().map(|f| f.relative.clone()).collect();
        assert_eq!(names, ["A.docx", "Annexes/B.doc"]);
        // `~$A.docx` existe : A.docx est vu comme ouvert dans Word.
        assert!(scan.files[0].open_in_word);
        assert!(!scan.files[1].open_in_word);

        // Un seul document suivi : les sous-dossiers sont ignorés.
        make_flat(&dir).unwrap();
        let scan = scan_word_files(&dir, &mut |_| {}).unwrap();
        let names: Vec<_> = scan.files.iter().map(|f| f.relative.clone()).collect();
        assert_eq!(names, ["A.docx"]);

        // Le verrou laissé par Word se retire.
        assert_eq!(remove_word_lock(&dir.join("A.docx")).unwrap(), 1);
        assert!(!is_open_in_word(&dir.join("A.docx")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
