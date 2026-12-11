//! Ce qui touche au système : rapport de plantage, ouvrir un fichier, montrer un dossier.

use std::path::{Path, PathBuf};
use std::process::Command;

pub fn crash_log_path() -> PathBuf {
    std::env::temp_dir().join("gitword-erreur.txt")
}

pub fn show_error(text: &str) {
    rfd::MessageDialog::new()
        .set_title("Git Word")
        .set_level(rfd::MessageLevel::Error)
        .set_description(text)
        .show();
}

/// Sous Windows, l'appli n'a pas de console : sans ceci, une erreur ferait disparaître
/// la fenêtre sans aucun message.
pub fn install_crash_report() {
    std::panic::set_hook(Box::new(|info| {
        let text = format!("Git Word s'est arrêté : {info}");
        let _ = std::fs::write(crash_log_path(), &text);
        show_error(&format!(
            "{text}\n\nUn rapport a été écrit dans {}",
            crash_log_path().display()
        ));
    }));
}

/// Ouvre un fichier avec l'application par défaut (Word pour un .docx).
pub fn open_with_default_app(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", ""]).arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    hide_console(&mut cmd);
    cmd.spawn().map(|_| ())
}

/// Montre le fichier dans l'Explorateur, le Finder ou le gestionnaire de fichiers.
pub fn reveal_in_folder(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("explorer");
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(path);
        c.arg(arg);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg("-R").arg(path);
        c
    };
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(path.parent().unwrap_or(path));
        c
    };
    hide_console(&mut cmd);
    cmd.spawn().map(|_| ())
}

#[cfg(target_os = "windows")]
pub fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
pub fn hide_console(_cmd: &mut Command) {}
