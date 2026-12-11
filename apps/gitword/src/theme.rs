//! Couleurs de Git Word.

use eframe::egui::{Color32, Visuals};

pub const ORANGE: Color32 = Color32::from_rgb(0xea, 0x58, 0x0c);
pub const ORANGE_DARK: Color32 = Color32::from_rgb(0xc2, 0x41, 0x0c);
pub const ORANGE_LIGHT: Color32 = Color32::from_rgb(0xf9, 0x73, 0x16);
pub const CREAM: Color32 = Color32::from_rgb(0xff, 0xf4, 0xec);

/// Couleurs d'un « avant / après », lisibles en mode clair comme en mode sombre.
pub struct DiffColors {
    pub removed_bg: Color32,
    pub removed_fg: Color32,
    pub added_bg: Color32,
    pub added_fg: Color32,
    pub removed_soft: Color32,
    pub added_soft: Color32,
}

pub fn diff_colors(v: &Visuals) -> DiffColors {
    if v.dark_mode {
        DiffColors {
            removed_bg: Color32::from_rgb(0x6e, 0x1f, 0x1a),
            removed_fg: Color32::from_rgb(0xff, 0xc9, 0xc4),
            added_bg: Color32::from_rgb(0x17, 0x52, 0x2a),
            added_fg: Color32::from_rgb(0xc4, 0xf5, 0xd0),
            removed_soft: Color32::from_rgb(0x3a, 0x1d, 0x1b),
            added_soft: Color32::from_rgb(0x18, 0x33, 0x20),
        }
    } else {
        DiffColors {
            removed_bg: Color32::from_rgb(0xfd, 0xc9, 0xc4),
            removed_fg: Color32::from_rgb(0x8a, 0x15, 0x0c),
            added_bg: Color32::from_rgb(0xbf, 0xec, 0xc9),
            added_fg: Color32::from_rgb(0x0b, 0x4f, 0x1f),
            removed_soft: Color32::from_rgb(0xfd, 0xee, 0xed),
            added_soft: Color32::from_rgb(0xe9, 0xf8, 0xec),
        }
    }
}

/// Couleur et texte d'un badge d'état de document.
pub fn status_badge(st: gitword_store::Status) -> Option<(&'static str, Color32)> {
    use gitword_store::Status::*;
    match st {
        Unchanged => None,
        Modified => Some(("Modifié", Color32::from_rgb(0x3b, 0x82, 0xf6))),
        Added => Some(("Nouveau", Color32::from_rgb(0x16, 0xa3, 0x4a))),
        Deleted => Some(("Supprimé", Color32::from_rgb(0xdc, 0x26, 0x26))),
    }
}

/// Couleur du statut choisi pour un document.
pub fn doc_status_color(s: gitword_store::DocStatus) -> Color32 {
    use gitword_store::DocStatus::*;
    match s {
        Brouillon => Color32::from_gray(140),
        EnRelecture => Color32::from_rgb(0xd9, 0x77, 0x06),
        Valide => Color32::from_rgb(0x16, 0xa3, 0x4a),
        Envoye => Color32::from_rgb(0x25, 0x63, 0xeb),
    }
}
