//! Git Word : versionnage visuel de documents Word.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod diffview;
mod home;
mod jobs;
mod logo;
mod pageview;
mod system;
mod theme;

use std::path::PathBuf;

use eframe::egui;

fn main() {
    system::install_crash_report();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Git Word")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Git Word",
        options,
        Box::new(|_cc| {
            // `gitword <dossier>` ouvre directement ce dossier.
            let pending = std::env::args_os().nth(1).map(PathBuf::from);
            Ok(Box::new(app::App::new(pending)))
        }),
    );
    if let Err(e) = result {
        let _ = std::fs::write(
            system::crash_log_path(),
            format!("Erreur au démarrage : {e}\n"),
        );
        system::show_error(&format!(
            "Git Word n'a pas pu ouvrir sa fenêtre.\n\n{e}\n\nUn rapport a été écrit dans {}",
            system::crash_log_path().display()
        ));
    }
}
