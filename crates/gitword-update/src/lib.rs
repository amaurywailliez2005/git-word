//! Installation et mises à jour automatiques, avec Velopack.
//!
//! Les versions sont publiées comme « releases » GitHub par le flux `release.yml`. L'app
//! installée regarde au démarrage (puis de temps en temps) s'il en existe une plus récente,
//! la télécharge en silence, et l'installe toute seule à la fermeture ; on peut aussi
//! redémarrer tout de suite. Lancée sans installation (par exemple depuis `cargo run`),
//! elle ne vérifie rien.

use velopack::sources::GithubSource;
use velopack::{UpdateCheck, UpdateInfo, UpdateManager, VelopackApp};

/// Où sont publiées les versions.
pub const RELEASES: &str = "https://github.com/amaurywailliez2005/git-word";

/// À appeler en tout premier dans `main` : Velopack s'en sert pendant l'installation,
/// la désinstallation et les mises à jour (il peut alors terminer le processus).
pub fn startup() {
    VelopackApp::build().run();
}

/// Une mise à jour disponible.
pub struct Update {
    pub version: String,
    pub notes: String,
    info: Box<UpdateInfo>,
}

pub enum Check {
    /// L'app n'a pas été installée par l'installateur : pas de mise à jour automatique.
    NotInstalled,
    UpToDate,
    Available(Update),
}

fn manager() -> Option<UpdateManager> {
    UpdateManager::new(GithubSource::new(RELEASES, None, false), None, None).ok()
}

/// La version installée (None hors installation).
pub fn current_version() -> Option<String> {
    manager().map(|m| m.get_current_version_as_string())
}

/// Regarde s'il existe une version plus récente (appel réseau : hors de la fenêtre).
pub fn check() -> Result<Check, String> {
    let Some(um) = manager() else {
        return Ok(Check::NotInstalled);
    };
    match um.check_for_updates().map_err(|e| e.to_string())? {
        UpdateCheck::UpdateAvailable(info) => Ok(Check::Available(Update {
            version: info.TargetFullRelease.Version.clone(),
            notes: info.TargetFullRelease.NotesMarkdown.clone(),
            info,
        })),
        _ => Ok(Check::UpToDate),
    }
}

/// Regarde s'il existe une version plus récente et, si oui, la télécharge (appel réseau :
/// hors de la fenêtre). `Available` veut alors dire « prête à installer ».
pub fn check_and_download() -> Result<Check, String> {
    let check = check()?;
    if let Check::Available(u) = &check {
        let um = manager().ok_or("Git Word n'est pas installé")?;
        um.download_updates(&u.info, None)
            .map_err(|e| e.to_string())?;
    }
    Ok(check)
}

/// À la fermeture : installe la mise à jour téléchargée dès que l'app est fermée, sans rien
/// demander et sans la relancer. La prochaine ouverture est donc à jour.
pub fn apply_on_exit(update: &Update) {
    if let Some(um) = manager() {
        let _ = um.wait_exit_then_apply_updates(&*update.info, true, false, Vec::<String>::new());
    }
}

/// Télécharge la mise à jour, l'installe et redémarre l'app.
pub fn install_and_restart(update: &Update) -> Result<(), String> {
    let um = manager().ok_or("Git Word n'est pas installé")?;
    um.download_updates(&update.info, None)
        .map_err(|e| e.to_string())?;
    um.apply_updates_and_restart(&*update.info)
        .map_err(|e| e.to_string())
}
