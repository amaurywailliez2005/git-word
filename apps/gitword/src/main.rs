//! Git Word : versionnage visuel de documents Word.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod diffview;
mod home;
mod icons;
mod jobs;
mod logo;
mod pageview;
mod system;
mod theme;

use std::path::PathBuf;

use eframe::egui;

/// L'icône de la fenêtre : la montagne orange.
fn window_icon() -> egui::IconData {
    let img = image::load_from_memory_with_format(
        include_bytes!("../../../assets/icon.png"),
        image::ImageFormat::Png,
    )
    .map(|i| {
        i.resize(128, 128, image::imageops::FilterType::Triangle)
            .to_rgba8()
    });
    match img {
        Ok(i) => egui::IconData {
            width: i.width(),
            height: i.height(),
            rgba: i.into_raw(),
        },
        Err(_) => egui::IconData::default(),
    }
}

fn main() {
    // Installation, désinstallation et mises à jour (peut terminer le processus).
    gitword_update::startup();
    system::install_crash_report();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Git Word")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 560.0])
            .with_icon(window_icon()),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Git Word",
        options,
        Box::new(|cc| {
            theme::install(&cc.egui_ctx);
            // `gitword <dossier>` ouvre directement ce dossier.
            let pending = std::env::args_os()
                .skip(1)
                .find(|a| !a.to_string_lossy().starts_with("--"))
                .map(PathBuf::from);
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
