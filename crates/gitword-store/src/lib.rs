//! Historique d'un dossier suivi, rangé dans le dossier caché `.gitword`.
//!
//! Chaque document Word (.docx) est un fichier zip : on range chacune de ses parties
//! (texte, styles, images…) une seule fois, sous le nom de son empreinte SHA-256. Une
//! sauvegarde où seul le texte change ne stocke donc que le texte, jamais les images
//! une deuxième fois.
//!
//! ```text
//! .gitword/
//!   objects/ab/cdef…      une partie, compressée (D) ou telle quelle (R)
//!   versions/000001.json  une sauvegarde : nom, commentaire, version, fichiers
//! ```

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use gitword_core::STORE_DIR;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Zip(String),
    Json(serde_json::Error),
    NotFound(String),
    /// Le document est ouvert dans Word : l'écrire maintenant ferait perdre des changements.
    OpenInWord(String),
    /// Le fichier choisi n'est pas un historique Git Word complet.
    BadArchive(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Zip(e) => write!(f, "fichier Word illisible : {e}"),
            Error::Json(e) => write!(f, "historique illisible : {e}"),
            Error::NotFound(what) => write!(f, "introuvable : {what}"),
            Error::OpenInWord(doc) => write!(
                f,
                "« {doc} » est ouvert dans Word. Ferme-le dans Word, puis recommence."
            ),
            Error::BadArchive(why) => write!(f, "historique Git Word invalide : {why}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Json(e)
    }
}
impl From<zip::result::ZipError> for Error {
    fn from(e: zip::result::ZipError) -> Self {
        Error::Zip(e.to_string())
    }
}

/// Une partie d'un document : `name` vide pour un fichier qui n'est pas un zip (.doc).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    pub hash: String,
    /// Vrai si la partie était compressée dans le .docx d'origine.
    pub deflated: bool,
}

/// Un document dans une sauvegarde.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub size: u64,
    /// Date de modification au moment de la sauvegarde (nanosecondes depuis 1970).
    pub mtime: i128,
    /// Empreinte du fichier entier.
    pub hash: String,
    pub parts: Vec<Part>,
}

/// Une sauvegarde (l'équivalent d'un commit).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Version {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub comment: String,
    /// Étiquette de version, par exemple « Version 2.0 ».
    #[serde(default)]
    pub tag: Option<String>,
    /// Secondes depuis 1970.
    pub created: i64,
    pub files: BTreeMap<String, FileEntry>,
}

/// État d'un document par rapport à la dernière sauvegarde.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Unchanged,
    Modified,
    Added,
    Deleted,
}

/// Où en est un document (choisi par l'utilisateur).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocStatus {
    Brouillon,
    EnRelecture,
    Valide,
    Envoye,
}

impl DocStatus {
    pub const ALL: [DocStatus; 4] = [
        DocStatus::Brouillon,
        DocStatus::EnRelecture,
        DocStatus::Valide,
        DocStatus::Envoye,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DocStatus::Brouillon => "Brouillon",
            DocStatus::EnRelecture => "En relecture",
            DocStatus::Valide => "Validé",
            DocStatus::Envoye => "Envoyé",
        }
    }
}

/// Ce qu'on retient des documents en plus de leurs versions : statut et renommages.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DocMeta {
    #[serde(default)]
    pub statuses: BTreeMap<String, DocStatus>,
    /// Nouveau nom → ancien nom, pour suivre l'historique d'un document renommé.
    #[serde(default)]
    pub renamed_from: BTreeMap<String, String>,
}

impl DocMeta {
    /// Le document `rel` dans la version `v`, en suivant ses anciens noms.
    pub fn entry_in<'a>(&self, rel: &str, v: &'a Version) -> Option<&'a FileEntry> {
        let mut name = rel;
        for _ in 0..32 {
            if let Some(e) = v.files.get(name) {
                return Some(e);
            }
            name = self.renamed_from.get(name)?;
        }
        None
    }

    /// Vrai si `rel` est l'ancien nom d'un document renommé depuis.
    pub fn is_old_name(&self, rel: &str) -> bool {
        self.renamed_from.values().any(|o| o == rel)
    }
}

/// L'historique d'un dossier.
pub struct Store {
    root: PathBuf,
    dir: PathBuf,
}

impl Store {
    /// L'historique du dossier, s'il existe déjà.
    pub fn open(root: &Path) -> Option<Store> {
        let dir = root.join(STORE_DIR);
        dir.join("versions").is_dir().then(|| Store {
            root: root.to_path_buf(),
            dir,
        })
    }

    /// Crée l'historique (vide) du dossier. Sous Windows, le dossier est masqué.
    pub fn init(root: &Path) -> Result<Store> {
        let dir = root.join(STORE_DIR);
        fs::create_dir_all(dir.join("objects"))?;
        fs::create_dir_all(dir.join("versions"))?;
        fs::write(
            dir.join("LISEZMOI.txt"),
            "Ce dossier contient l'historique Git Word de ce dossier. Ne le supprimez pas.\n",
        )?;
        hide(&dir);
        Ok(Store {
            root: root.to_path_buf(),
            dir,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Toutes les sauvegardes, de la plus récente à la plus ancienne.
    pub fn versions(&self) -> Result<Vec<Version>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(self.dir.join("versions"))? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "json") {
                out.push(serde_json::from_slice::<Version>(&fs::read(&path)?)?);
            }
        }
        out.sort_by_key(|v| std::cmp::Reverse(v.id));
        Ok(out)
    }

    pub fn latest(&self) -> Result<Option<Version>> {
        Ok(self.versions()?.into_iter().next())
    }

    fn write_version(&self, v: &Version) -> Result<()> {
        let path = self.dir.join("versions").join(format!("{:06}.json", v.id));
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
        fs::rename(tmp, path)?;
        Ok(())
    }

    /// État de chaque document du dossier par rapport à `base` (la dernière sauvegarde).
    ///
    /// On compare toujours le contenu (empreinte), jamais seulement la taille et la date :
    /// une copie ou une synchronisation peut garder la date d'un fichier modifié. Le
    /// résultat est retenu tant que le fichier ne bouge pas, pour ne pas le relire à chaque
    /// passage. Un Ctrl+S sans modification reste « inchangé ».
    pub fn status(
        &self,
        base: Option<&Version>,
        files: &[(String, u64, i128)],
    ) -> BTreeMap<String, Status> {
        let mut out = BTreeMap::new();
        let mut seen = HashSet::new();
        for (rel, size, mtime) in files {
            seen.insert(rel.as_str());
            let st = match base.and_then(|b| b.files.get(rel)) {
                None => Status::Added,
                Some(e) => {
                    if same_content_cached(&self.root.join(rel), *size, *mtime, e) {
                        Status::Unchanged
                    } else {
                        Status::Modified
                    }
                }
            };
            out.insert(rel.clone(), st);
        }
        if let Some(b) = base {
            for rel in b.files.keys() {
                if !seen.contains(rel.as_str()) {
                    out.insert(rel.clone(), Status::Deleted);
                }
            }
        }
        out
    }

    /// Sauvegarde l'état actuel des documents. `progress(fait, total)` est appelé au fil de l'eau.
    pub fn save(
        &self,
        name: &str,
        comment: &str,
        files: &[String],
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<Version> {
        let base = self.latest()?;
        let mut entries = BTreeMap::new();
        for (i, rel) in files.iter().enumerate() {
            progress(i, files.len());
            let path = self.root.join(rel);
            let meta = match fs::metadata(&path) {
                Ok(m) => m,
                Err(_) => continue, // supprimé entre-temps
            };
            let mtime = mtime_of(&meta);
            // Même contenu que dans la dernière sauvegarde (vérifié par empreinte, pas par
            // la date) : on la reprend telle quelle.
            if let Some(prev) = base.as_ref().and_then(|b| b.files.get(rel))
                && same_content(&path, prev)
            {
                entries.insert(
                    rel.clone(),
                    FileEntry {
                        size: meta.len(),
                        mtime,
                        ..prev.clone()
                    },
                );
                continue;
            }
            entries.insert(rel.clone(), self.ingest(&path, meta.len(), mtime)?);
        }
        progress(files.len(), files.len());
        let v = Version {
            id: base.as_ref().map_or(1, |b| b.id + 1),
            name: name.trim().to_string(),
            comment: comment.trim().to_string(),
            tag: None,
            created: now_secs(),
            files: entries,
        };
        self.write_version(&v)?;
        Ok(v)
    }

    /// Donne un nom de version (« Version 2.0 ») à une sauvegarde.
    pub fn set_tag(&self, id: u32, tag: &str) -> Result<Version> {
        let mut v = self
            .versions()?
            .into_iter()
            .find(|v| v.id == id)
            .ok_or_else(|| Error::NotFound(format!("sauvegarde {id}")))?;
        v.tag = Some(tag.trim().to_string()).filter(|t| !t.is_empty());
        self.write_version(&v)?;
        Ok(v)
    }

    fn ingest(&self, path: &Path, size: u64, mtime: i128) -> Result<FileEntry> {
        let bytes = fs::read(path)?;
        let hash = hex(&Sha256::digest(&bytes));
        let mut parts = Vec::new();
        match zip::ZipArchive::new(std::io::Cursor::new(&bytes)) {
            Ok(mut zip) => {
                for i in 0..zip.len() {
                    let mut f = zip.by_index(i)?;
                    if f.is_dir() {
                        continue;
                    }
                    let name = f.name()?.to_string();
                    let deflated = f.compression() != zip::CompressionMethod::Stored;
                    let mut data = Vec::with_capacity(f.size() as usize);
                    f.read_to_end(&mut data)?;
                    let hash = self.put(&data, compressible(&name))?;
                    parts.push(Part {
                        name,
                        hash,
                        deflated,
                    });
                }
            }
            // Pas un zip (ancien .doc) : on garde le fichier entier.
            Err(_) => parts.push(Part {
                name: String::new(),
                hash: self.put(&bytes, true)?,
                deflated: false,
            }),
        }
        Ok(FileEntry {
            size,
            mtime,
            hash,
            parts,
        })
    }

    fn object_path(&self, hash: &str) -> PathBuf {
        self.dir.join("objects").join(&hash[..2]).join(&hash[2..])
    }

    /// Range des données et renvoie leur empreinte. Rien n'est écrit si elles y sont déjà.
    fn put(&self, data: &[u8], compress: bool) -> Result<String> {
        let hash = hex(&Sha256::digest(data));
        let path = self.object_path(&hash);
        if path.exists() {
            return Ok(hash);
        }
        fs::create_dir_all(path.parent().expect("objets/xx"))?;
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        {
            let mut f = fs::File::create(&tmp)?;
            if compress {
                f.write_all(b"D")?;
                let mut enc = flate2::write::DeflateEncoder::new(f, flate2::Compression::fast());
                enc.write_all(data)?;
                enc.finish()?;
            } else {
                f.write_all(b"R")?;
                f.write_all(data)?;
            }
        }
        fs::rename(tmp, path)?;
        Ok(hash)
    }

    /// Relit des données rangées.
    pub fn get(&self, hash: &str) -> Result<Vec<u8>> {
        let raw = fs::read(self.object_path(hash))
            .map_err(|_| Error::NotFound(format!("objet {hash}")))?;
        match raw.split_first() {
            Some((b'D', rest)) => {
                let mut out = Vec::new();
                flate2::read::DeflateDecoder::new(rest).read_to_end(&mut out)?;
                Ok(out)
            }
            Some((b'R', rest)) => Ok(rest.to_vec()),
            _ => Err(Error::NotFound(format!("objet {hash} abîmé"))),
        }
    }

    /// Une partie d'un document dans une sauvegarde (par exemple `word/document.xml`).
    pub fn part(&self, entry: &FileEntry, name: &str) -> Result<Vec<u8>> {
        let p = entry
            .parts
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| Error::NotFound(name.to_string()))?;
        self.get(&p.hash)
    }

    /// Reconstruit le document tel qu'il était dans une sauvegarde.
    pub fn rebuild(&self, entry: &FileEntry) -> Result<Vec<u8>> {
        if let [p] = entry.parts.as_slice()
            && p.name.is_empty()
        {
            return self.get(&p.hash);
        }
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            for p in &entry.parts {
                let method = if p.deflated {
                    zip::CompressionMethod::Deflated
                } else {
                    zip::CompressionMethod::Stored
                };
                let opts = zip::write::SimpleFileOptions::default().compression_method(method);
                zip.start_file(p.name.as_str(), opts)?;
                zip.write_all(&self.get(&p.hash)?)?;
            }
            zip.finish()?;
        }
        Ok(out.into_inner())
    }

    /// Remet un document comme dans une sauvegarde. L'état actuel doit avoir été sauvegardé avant.
    ///
    /// Refusé si le document est ouvert dans Word : Word l'écraserait au prochain
    /// enregistrement, et la version remise serait perdue sans prévenir.
    pub fn restore(&self, entry: &FileEntry, rel: &str) -> Result<()> {
        let path = self.root.join(rel);
        if gitword_core::is_open_in_word(&path) {
            return Err(Error::OpenInWord(rel.to_string()));
        }
        let bytes = self.rebuild(entry)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("gitword-tmp");
        fs::write(&tmp, bytes)?;
        fs::rename(tmp, path)?;
        Ok(())
    }

    fn meta_path(&self) -> PathBuf {
        self.dir.join("documents.json")
    }

    /// Statuts et renommages des documents.
    pub fn meta(&self) -> DocMeta {
        fs::read(self.meta_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn set_meta(&self, meta: &DocMeta) -> Result<()> {
        let path = self.meta_path();
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(meta)?)?;
        fs::rename(tmp, path)?;
        Ok(())
    }

    /// Donne un statut à un document (`None` l'enlève).
    pub fn set_status(&self, rel: &str, status: Option<DocStatus>) -> Result<()> {
        let mut m = self.meta();
        match status {
            Some(s) => m.statuses.insert(rel.to_string(), s),
            None => m.statuses.remove(rel),
        };
        self.set_meta(&m)
    }

    /// Renomme un document dans le dossier en gardant le lien avec son historique.
    pub fn rename_document(&self, old: &str, new: &str) -> Result<()> {
        let (from, to) = (self.root.join(old), self.root.join(new));
        if to.exists() {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("« {new} » existe déjà"),
            )));
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&from, &to)?;
        let mut m = self.meta();
        if let Some(s) = m.statuses.remove(old) {
            m.statuses.insert(new.to_string(), s);
        }
        m.renamed_from.insert(new.to_string(), old.to_string());
        self.set_meta(&m)
    }

    /// Vrai si ce document a déjà au moins une version ici.
    pub fn has_history(&self, rel: &str) -> bool {
        let meta = self.meta();
        self.versions()
            .is_ok_and(|vs| vs.iter().any(|v| meta.entry_in(rel, v).is_some()))
    }

    /// Reprend l'historique du document `old_rel` d'un autre dossier (document déplacé) :
    /// chacune de ses versions est recopiée ici, sous le nom `new_rel`, avec son nom, son
    /// commentaire, son étiquette et sa date. Renvoie le nombre de versions reprises.
    pub fn import_history(&self, from: &Store, old_rel: &str, new_rel: &str) -> Result<usize> {
        let meta = from.meta();
        let mut theirs = from.versions()?;
        theirs.sort_by_key(|v| v.id);
        let mut next = self.versions()?.first().map_or(1, |v| v.id + 1);
        let mut n = 0;
        for v in theirs {
            let Some(entry) = meta.entry_in(old_rel, &v) else {
                continue;
            };
            for part in &entry.parts {
                let to = self.object_path(&part.hash);
                if !to.exists() {
                    fs::create_dir_all(to.parent().expect("objets/xx"))?;
                    let tmp = to.with_extension(format!("tmp{}", std::process::id()));
                    fs::copy(from.object_path(&part.hash), &tmp)?;
                    fs::rename(tmp, &to)?;
                }
            }
            self.write_version(&Version {
                id: next,
                name: v.name.clone(),
                comment: v.comment.clone(),
                tag: v.tag.clone(),
                created: v.created,
                files: BTreeMap::from([(new_rel.to_string(), entry.clone())]),
            })?;
            next += 1;
            n += 1;
        }
        if let Some(s) = meta.statuses.get(old_rel) {
            self.set_status(new_rel, Some(*s))?;
        }
        Ok(n)
    }

    /// Met un document à la corbeille : il quitte le dossier mais reste dans l'historique
    /// (et une copie est gardée dans `.gitword/corbeille`).
    pub fn trash_document(&self, rel: &str) -> Result<()> {
        let from = self.root.join(rel);
        let bin = self.dir.join("corbeille");
        fs::create_dir_all(&bin)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let to = bin.join(format!("{stamp}_{}", rel.replace(['/', '\\'], "_")));
        if fs::rename(&from, &to).is_err() {
            // Autre disque : copie puis suppression.
            fs::copy(&from, &to)?;
            fs::remove_file(&from)?;
        }
        Ok(())
    }

    /// Les empreintes des images d'un document (pour compter les images ajoutées ou retirées).
    pub fn media_hashes(entry: &FileEntry) -> HashSet<String> {
        entry
            .parts
            .iter()
            .filter(|p| p.name.starts_with("word/media/"))
            .map(|p| p.hash.clone())
            .collect()
    }
}

/// Met tout l'historique `.gitword` du dossier `root` dans un seul fichier .zip, à garder
/// ailleurs (clé USB, autre disque) au cas où le dossier caché serait perdu. Renvoie le
/// nombre de sauvegardes exportées.
pub fn export_archive(root: &Path, dest: &Path) -> Result<usize> {
    let store = Store::open(root).ok_or_else(|| Error::NotFound("historique".into()))?;
    let count = store.versions()?.len();
    let mut files = Vec::new();
    collect_files(&store.dir, &store.dir, &mut files)?;
    let tmp = dest.with_extension("gitword-tmp");
    {
        let mut zip = zip::ZipWriter::new(fs::File::create(&tmp)?);
        for (rel, path) in &files {
            // Les parties rangées sont déjà compressées : on les range telles quelles.
            let method = if rel.starts_with("objects/") {
                zip::CompressionMethod::Stored
            } else {
                zip::CompressionMethod::Deflated
            };
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(method)
                .large_file(true);
            zip.start_file(format!("{ARCHIVE_DIR}/{rel}"), opts)?;
            std::io::copy(&mut fs::File::open(path)?, &mut zip)?;
        }
        zip.finish()?;
    }
    fs::rename(&tmp, dest).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    Ok(count)
}

/// Dossier racine des fichiers dans une archive d'historique.
const ARCHIVE_DIR: &str = "gitword";

/// Les fichiers de `dir` (récursivement), avec leur chemin relatif à `base` en `/`.
/// Les fichiers temporaires d'une écriture en cours sont laissés de côté.
fn collect_files(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let path = e.path();
        if e.file_type()?.is_dir() {
            collect_files(base, &path, out)?;
            continue;
        }
        let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("");
        if ext == "tmp" || ext.starts_with("tmp") && ext[3..].chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let rel = path
            .strip_prefix(base)
            .map_err(|_| Error::NotFound(path.display().to_string()))?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        out.push((rel, path));
    }
    Ok(())
}

/// Remet dans le dossier `root` un historique exporté par [`export_archive`].
///
/// L'archive est d'abord entièrement vérifiée (chaque sauvegarde lisible, chaque partie
/// présente). Un historique déjà présent n'est jamais effacé : il est renommé
/// `.gitword-avant-import-…` et son nom est renvoyé avec le nombre de sauvegardes importées.
pub fn import_archive(root: &Path, src: &Path) -> Result<(usize, Option<PathBuf>)> {
    let mut zip = zip::ZipArchive::new(fs::File::open(src)?)
        .map_err(|_| Error::BadArchive("ce n'est pas un fichier .zip".into()))?;
    let staging = root.join(format!("{STORE_DIR}-import-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    let result = (|| -> Result<usize> {
        for i in 0..zip.len() {
            let mut f = zip.by_index(i)?;
            if f.is_dir() {
                continue;
            }
            // `enclosed_name` refuse les chemins qui sortiraient du dossier (« ../ »).
            let Some(rel) = f
                .enclosed_name()
                .and_then(|p| p.strip_prefix(ARCHIVE_DIR).ok().map(Path::to_path_buf))
            else {
                return Err(Error::BadArchive(format!(
                    "fichier inattendu « {} »",
                    f.name()?
                )));
            };
            let out = staging.join(rel);
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)?;
            }
            std::io::copy(&mut f, &mut fs::File::create(&out)?)?;
        }
        let store = Store {
            root: root.to_path_buf(),
            dir: staging.clone(),
        };
        if !staging.join("versions").is_dir() {
            return Err(Error::BadArchive("aucune sauvegarde".into()));
        }
        let versions = store
            .versions()
            .map_err(|e| Error::BadArchive(e.to_string()))?;
        if versions.is_empty() {
            return Err(Error::BadArchive("aucune sauvegarde".into()));
        }
        for v in &versions {
            for p in v.files.values().flat_map(|e| &e.parts) {
                if !store.object_path(&p.hash).is_file() {
                    return Err(Error::BadArchive(format!(
                        "il manque une partie de la sauvegarde « {} »",
                        v.name
                    )));
                }
            }
        }
        Ok(versions.len())
    })();
    let count = match result {
        Ok(n) => n,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
    };
    let dir = root.join(STORE_DIR);
    let mut kept = None;
    if dir.exists() {
        let mut aside = root.join(format!("{STORE_DIR}-avant-import-{}", now_secs()));
        let mut k = 2;
        while aside.exists() {
            aside = root.join(format!("{STORE_DIR}-avant-import-{}-{k}", now_secs()));
            k += 1;
        }
        if let Err(e) = fs::rename(&dir, &aside) {
            let _ = fs::remove_dir_all(&staging);
            return Err(e.into());
        }
        hide(&aside);
        kept = Some(aside);
    }
    if let Err(e) = fs::rename(&staging, &dir) {
        // On remet l'ancien historique à sa place.
        if let Some(a) = &kept {
            let _ = fs::rename(a, &dir);
        }
        let _ = fs::remove_dir_all(&staging);
        return Err(e.into());
    }
    hide(&dir);
    Ok((count, kept))
}

/// Une partie du document en cours (dans le dossier, pas dans l'historique).
/// Vrai si le fichier a le même contenu que `entry` : mêmes octets, ou (pour un .docx)
/// mêmes parties une fois décompressées. Word, ou un retour à une version, peut réécrire un
/// fichier identique avec une autre compression : ce n'est pas un changement.
pub fn same_content(path: &Path, entry: &FileEntry) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    if hex(&Sha256::digest(&bytes)) == entry.hash {
        return true;
    }
    let Ok(mut zip) = zip::ZipArchive::new(std::io::Cursor::new(&bytes)) else {
        return false;
    };
    let mut expected: BTreeMap<&str, &str> = entry
        .parts
        .iter()
        .map(|p| (p.name.as_str(), p.hash.as_str()))
        .collect();
    for i in 0..zip.len() {
        let Ok(mut f) = zip.by_index(i) else {
            return false;
        };
        if f.is_dir() {
            continue;
        }
        let Ok(name) = f.name().map(|n| n.to_string()) else {
            return false;
        };
        let mut data = Vec::with_capacity(f.size() as usize);
        if f.read_to_end(&mut data).is_err() {
            return false;
        }
        match expected.remove(name.as_str()) {
            Some(h) if h == hex(&Sha256::digest(&data)) => {}
            _ => return false,
        }
    }
    expected.is_empty()
}

/// [`same_content`], retenu tant que le fichier ne bouge pas (le dossier est revérifié
/// toutes les quelques secondes).
fn same_content_cached(path: &Path, size: u64, mtime: i128, entry: &FileEntry) -> bool {
    use std::sync::{Mutex, OnceLock};
    type Key = (PathBuf, u64, i128, String);
    static CACHE: OnceLock<Mutex<HashMap<Key, bool>>> = OnceLock::new();
    let key = (path.to_path_buf(), size, mtime, entry.hash.clone());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().ok().and_then(|c| c.get(&key).copied()) {
        return v;
    }
    let v = same_content(path, entry);
    if let Ok(mut c) = cache.lock() {
        if c.len() > 10_000 {
            c.clear();
        }
        c.insert(key, v);
    }
    v
}

/// Les parties d'un .docx (en mémoire) dont le nom passe `keep`, triées par nom.
pub fn docx_parts(docx: &[u8], keep: impl Fn(&str) -> bool) -> Vec<(String, Vec<u8>)> {
    let Ok(mut zip) = zip::ZipArchive::new(std::io::Cursor::new(docx)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let Ok(mut f) = zip.by_index(i) else { continue };
        let Ok(name) = f.name().map(|n| n.to_string()) else {
            continue;
        };
        if !keep(&name) {
            continue;
        }
        let mut data = Vec::new();
        if f.read_to_end(&mut data).is_ok() {
            out.push((name, data));
        }
    }
    out.sort_by_key(|(n, _)| gitword_core::natural_key(n));
    out
}

pub fn read_current_part(path: &Path, name: &str) -> Result<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(fs::File::open(path)?)?;
    let mut f = zip.by_name(name)?;
    let mut out = Vec::new();
    f.read_to_end(&mut out)?;
    Ok(out)
}

/// Les empreintes des images du document en cours.
pub fn current_media_hashes(path: &Path) -> Result<HashSet<String>> {
    let mut zip = zip::ZipArchive::new(fs::File::open(path)?)?;
    let mut out = HashSet::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        if f.name().is_ok_and(|n| n.starts_with("word/media/")) {
            let mut data = Vec::new();
            f.read_to_end(&mut data)?;
            out.insert(hex(&Sha256::digest(&data)));
        }
    }
    Ok(out)
}

pub fn hash_file(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

pub fn mtime_of(meta: &fs::Metadata) -> i128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as i128)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Les images et polices sont déjà compressées : les recompresser ne ferait que ralentir.
fn compressible(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ![
        ".png", ".jpg", ".jpeg", ".gif", ".wdp", ".odttf", ".ttf", ".zip",
    ]
    .iter()
    .any(|e| lower.ends_with(e))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(windows)]
fn hide(dir: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("attrib")
        .arg("+h")
        .arg(dir)
        .creation_flags(0x0800_0000)
        .status();
}

#[cfg(not(windows))]
fn hide(_dir: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn docx(text: &str, image: &[u8]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut out);
            let d = zip::write::SimpleFileOptions::default();
            z.start_file("word/document.xml", d).unwrap();
            z.write_all(format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>").as_bytes())
                .unwrap();
            z.start_file(
                "word/media/image1.png",
                d.compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            z.write_all(image).unwrap();
            z.finish().unwrap();
        }
        out.into_inner()
    }

    pub(super) fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gitword-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn listing(root: &Path) -> Vec<(String, u64, i128)> {
        let mut v = Vec::new();
        for e in fs::read_dir(root).unwrap().flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.ends_with(".docx") {
                let m = e.metadata().unwrap();
                v.push((n, m.len(), mtime_of(&m)));
            }
        }
        v
    }

    #[test]
    fn sauvegarde_detecte_et_restaure() {
        let root = tmpdir("cycle");
        let big = vec![7u8; 200_000];
        fs::write(root.join("A.docx"), docx("Bonjour", &big)).unwrap();
        let store = Store::init(&root).unwrap();
        let names = vec!["A.docx".to_string()];
        let v1 = store.save("Première", "", &names, &mut |_, _| {}).unwrap();
        assert_eq!(v1.id, 1);

        let st = store.status(Some(&v1), &listing(&root));
        assert_eq!(st["A.docx"], Status::Unchanged);

        // On change le texte, pas l'image.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(root.join("A.docx"), docx("Bonjour le monde", &big)).unwrap();
        fs::write(root.join("B.docx"), docx("Nouveau", b"x")).unwrap();
        let st = store.status(Some(&v1), &listing(&root));
        assert_eq!(st["A.docx"], Status::Modified);
        assert_eq!(st["B.docx"], Status::Added);

        let objects_before = count_objects(&root);
        let v2 = store
            .save(
                "Deuxième",
                "texte",
                &["A.docx".into(), "B.docx".into()],
                &mut |_, _| {},
            )
            .unwrap();
        // L'image de 200 Ko n'est pas stockée une deuxième fois.
        assert!(count_objects(&root) <= objects_before + 3);
        store.set_tag(v2.id, "Version 2.0").unwrap();
        assert_eq!(
            store.latest().unwrap().unwrap().tag.as_deref(),
            Some("Version 2.0")
        );

        // Retour à la version 1.
        store.restore(&v1.files["A.docx"], "A.docx").unwrap();
        let back = read_current_part(&root.join("A.docx"), "word/document.xml").unwrap();
        assert!(String::from_utf8(back).unwrap().contains(">Bonjour<"));
        assert!(hash_file(&root.join("A.docx")).is_ok());

        fs::remove_file(root.join("B.docx")).unwrap();
        let st = store.status(store.latest().unwrap().as_ref(), &listing(&root));
        assert_eq!(st["B.docx"], Status::Deleted);
        fs::remove_dir_all(&root).unwrap();
    }

    fn count_objects(root: &Path) -> usize {
        fs::read_dir(root.join(STORE_DIR).join("objects"))
            .unwrap()
            .flatten()
            .map(|d| fs::read_dir(d.path()).unwrap().count())
            .sum()
    }

    #[test]
    fn meme_date_et_taille_mais_contenu_change() {
        let root = tmpdir("memedate");
        fs::write(root.join("A.docx"), docx("AAAA", b"img")).unwrap();
        let store = Store::init(&root).unwrap();
        let v1 = store
            .save("1", "", &["A.docx".into()], &mut |_, _| {})
            .unwrap();
        // Même taille, et on remet la date d'origine, comme une copie ou une synchro.
        let before = fs::metadata(root.join("A.docx"))
            .unwrap()
            .modified()
            .unwrap();
        fs::write(root.join("A.docx"), docx("BBBB", b"img")).unwrap();
        fs::File::options()
            .write(true)
            .open(root.join("A.docx"))
            .unwrap()
            .set_modified(before)
            .unwrap();
        let l = listing(&root);
        assert_eq!(l[0].1, v1.files["A.docx"].size);
        assert_eq!(l[0].2, v1.files["A.docx"].mtime);
        assert_eq!(store.status(Some(&v1), &l)["A.docx"], Status::Modified);
        let v2 = store
            .save("2", "", &["A.docx".into()], &mut |_, _| {})
            .unwrap();
        assert_ne!(v2.files["A.docx"].hash, v1.files["A.docx"].hash);
        let back = store
            .part(&v2.files["A.docx"], "word/document.xml")
            .unwrap();
        assert!(String::from_utf8(back).unwrap().contains("BBBB"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn retour_refuse_si_ouvert_dans_word() {
        let root = tmpdir("ouvert");
        fs::write(root.join("Rapport.docx"), docx("un", b"img")).unwrap();
        let store = Store::init(&root).unwrap();
        let v1 = store
            .save("1", "", &["Rapport.docx".into()], &mut |_, _| {})
            .unwrap();
        fs::write(root.join("Rapport.docx"), docx("deux", b"img")).unwrap();
        fs::write(root.join("~$pport.docx"), b"verrou").unwrap();
        let err = store
            .restore(&v1.files["Rapport.docx"], "Rapport.docx")
            .unwrap_err();
        assert!(matches!(err, Error::OpenInWord(_)));
        let now = read_current_part(&root.join("Rapport.docx"), "word/document.xml").unwrap();
        assert!(String::from_utf8(now).unwrap().contains("deux"));
        fs::remove_file(root.join("~$pport.docx")).unwrap();
        store
            .restore(&v1.files["Rapport.docx"], "Rapport.docx")
            .unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn exporter_et_importer_l_historique() {
        let a = tmpdir("export-a");
        let b = tmpdir("export-b");
        fs::write(a.join("doc.docx"), docx("un", b"img")).unwrap();
        let store = Store::init(&a).unwrap();
        store
            .save("v1", "", &["doc.docx".into()], &mut |_, _| {})
            .unwrap();
        fs::write(a.join("doc.docx"), docx("deux", b"img")).unwrap();
        store
            .save("v2", "", &["doc.docx".into()], &mut |_, _| {})
            .unwrap();
        let archive = b.join("historique.zip");
        assert_eq!(export_archive(&a, &archive).unwrap(), 2);

        // Dans un dossier qui a déjà un autre historique : il est mis de côté, pas effacé.
        fs::write(b.join("autre.docx"), docx("autre", b"x")).unwrap();
        Store::init(&b)
            .unwrap()
            .save("autre", "", &["autre.docx".into()], &mut |_, _| {})
            .unwrap();
        let (n, kept) = import_archive(&b, &archive).unwrap();
        assert_eq!(n, 2);
        let kept = kept.unwrap();
        assert_eq!(Store::open(&b).unwrap().versions().unwrap().len(), 2);
        assert!(kept.join("versions").join("000001.json").is_file());
        let vs = Store::open(&b).unwrap().versions().unwrap();
        let back = Store::open(&b)
            .unwrap()
            .part(&vs[1].files["doc.docx"], "word/document.xml")
            .unwrap();
        assert!(String::from_utf8(back).unwrap().contains(">un<"));

        // Un zip qui n'est pas un historique est refusé sans rien toucher.
        let bad = b.join("pas-un-historique.zip");
        fs::write(&bad, docx("x", b"y")).unwrap();
        assert!(matches!(
            import_archive(&b, &bad),
            Err(Error::BadArchive(_))
        ));
        assert_eq!(Store::open(&b).unwrap().versions().unwrap().len(), 2);
        fs::remove_dir_all(&a).unwrap();
        fs::remove_dir_all(&b).unwrap();
    }

    #[test]
    fn ctrl_s_sans_changement_reste_inchange() {
        let root = tmpdir("ctrls");
        fs::write(root.join("A.docx"), docx("X", b"img")).unwrap();
        let store = Store::init(&root).unwrap();
        let v1 = store
            .save("1", "", &["A.docx".into()], &mut |_, _| {})
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let same = fs::read(root.join("A.docx")).unwrap();
        fs::write(root.join("A.docx"), same).unwrap();
        assert_eq!(
            store.status(Some(&v1), &listing(&root))["A.docx"],
            Status::Unchanged
        );
        fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod meta_tests {
    use super::tests::{docx, tmpdir};
    use super::*;

    #[test]
    fn meme_contenu_autre_compression() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("gw-same-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let make = |method| {
            let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let o = zip::write::SimpleFileOptions::default().compression_method(method);
            z.start_file("word/document.xml", o).unwrap();
            z.write_all(b"<w:document>bonjour bonjour bonjour</w:document>")
                .unwrap();
            z.finish().unwrap().into_inner()
        };
        fs::write(root.join("A.docx"), make(zip::CompressionMethod::Deflated)).unwrap();
        let store = Store::init(&root).unwrap();
        let v = store
            .save("v1", "", &["A.docx".into()], &mut |_, _| {})
            .unwrap();
        fs::write(root.join("A.docx"), make(zip::CompressionMethod::Stored)).unwrap();
        let e = &v.files["A.docx"];
        assert!(same_content(&root.join("A.docx"), e));
        let meta = fs::metadata(root.join("A.docx")).unwrap();
        let st = store.status(Some(&v), &[("A.docx".into(), meta.len(), mtime_of(&meta))]);
        assert_eq!(st["A.docx"], Status::Unchanged);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn historique_suit_le_document_deplace() {
        let a = tmpdir("deplace-a");
        let b = tmpdir("deplace-b");
        let src = Store::init(&a).unwrap();
        fs::write(a.join("doc.docx"), docx("un", b"img")).unwrap();
        src.save("v1", "", &["doc.docx".into()], &mut |_, _| {})
            .unwrap();
        fs::write(a.join("doc.docx"), docx("deux", b"img")).unwrap();
        src.save("v2", "", &["doc.docx".into()], &mut |_, _| {})
            .unwrap();
        // Le dossier d'arrivée a déjà son propre document.
        let dst = Store::init(&b).unwrap();
        fs::write(b.join("autre.docx"), docx("autre", b"x")).unwrap();
        dst.save("autre", "", &["autre.docx".into()], &mut |_, _| {})
            .unwrap();
        assert!(!dst.has_history("doc.docx"));
        assert_eq!(dst.import_history(&src, "doc.docx", "doc.docx").unwrap(), 2);
        assert!(dst.has_history("doc.docx"));
        let vs = dst.versions().unwrap();
        assert_eq!(vs.len(), 3);
        assert_eq!(vs[0].name, "v2");
        let e = vs[0].files.get("doc.docx").unwrap();
        assert!(dst.rebuild(e).is_ok());
    }

    #[test]
    fn renommer_et_corbeille() {
        let root = std::env::temp_dir().join(format!("gw-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("A.doc"), b"un").unwrap();
        let store = Store::init(&root).unwrap();
        let v = store
            .save("v1", "", &["A.doc".into()], &mut |_, _| {})
            .unwrap();
        store.set_status("A.doc", Some(DocStatus::Valide)).unwrap();
        store.rename_document("A.doc", "B.doc").unwrap();
        assert!(root.join("B.doc").exists() && !root.join("A.doc").exists());
        let m = store.meta();
        assert_eq!(m.statuses.get("B.doc"), Some(&DocStatus::Valide));
        assert!(m.entry_in("B.doc", &v).is_some());
        assert!(m.is_old_name("A.doc"));
        store.trash_document("B.doc").unwrap();
        assert!(!root.join("B.doc").exists());
        assert_eq!(
            fs::read_dir(root.join(STORE_DIR).join("corbeille"))
                .unwrap()
                .count(),
            1
        );
        let _ = fs::remove_dir_all(&root);
    }
}
