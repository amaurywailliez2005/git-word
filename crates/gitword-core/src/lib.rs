//! Cœur de Git Word : dossiers suivis et documents Word qu'ils contiennent.

use std::path::{Path, PathBuf};

/// Nom du dossier caché qui contient l'historique d'un dossier suivi.
pub const STORE_DIR: &str = ".gitword";

/// Un document Word trouvé dans un dossier suivi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordFile {
    /// Chemin relatif au dossier suivi, avec `/` comme séparateur.
    pub relative: String,
    pub size: u64,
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

/// Le fichier verrou que Word crée à côté d'un document ouvert.
pub fn word_lock_path(doc: &Path) -> Option<PathBuf> {
    let name = doc.file_name()?.to_str()?;
    // Word remplace les deux premiers caractères du nom par `~$`.
    let tail: String = name.chars().skip(2).collect();
    Some(doc.with_file_name(format!("~${tail}")))
}

/// Vrai si le document est actuellement ouvert dans Word.
pub fn is_open_in_word(doc: &Path) -> bool {
    word_lock_path(doc).is_some_and(|p| p.exists())
}

/// Liste les documents Word d'un dossier, sous-dossiers compris,
/// en ignorant `.gitword` et les dossiers cachés.
pub fn scan_word_files(root: &Path) -> std::io::Result<Vec<WordFile>> {
    let mut out = Vec::new();
    walk(root, root, &mut out)?;
    out.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(out)
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<WordFile>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let ty = entry.file_type()?;
        if ty.is_dir() {
            if !name.starts_with('.') {
                walk(root, &entry.path(), out)?;
            }
        } else if ty.is_file() && is_word_file(name) {
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.push(WordFile {
                relative,
                size: entry.metadata()?.len(),
            });
        }
    }
    Ok(())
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
    fn verrou_word() {
        let p = word_lock_path(Path::new("/d/Rapport.docx")).unwrap();
        assert_eq!(p, Path::new("/d/~$pport.docx"));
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
        let names: Vec<_> = scan_word_files(&dir)
            .unwrap()
            .into_iter()
            .map(|f| f.relative)
            .collect();
        assert_eq!(names, ["A.docx", "Annexes/B.doc"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
