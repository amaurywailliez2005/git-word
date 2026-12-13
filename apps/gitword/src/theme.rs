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

/// Police Inter (licence SIL OFL, voir assets/fonts/LICENSE-Inter.txt).
const INTER: &[u8] = include_bytes!("../../../assets/fonts/InterVariable.ttf");

/// Famille « forte » (demi-gras) pour les titres et boutons principaux.
pub fn strong_family() -> eframe::egui::FontFamily {
    eframe::egui::FontFamily::Name("fort".into())
}

/// Texte demi-gras.
pub fn strong(text: impl Into<String>, size: f32) -> eframe::egui::RichText {
    eframe::egui::RichText::new(text)
        .family(strong_family())
        .size(size)
}

/// Polices, tailles, espacements et couleurs de Git Word, en clair comme en sombre.
pub fn install(ctx: &eframe::egui::Context) {
    use eframe::egui::{
        CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow, Stroke,
        TextStyle, Theme, Vec2, epaint::text::FontTweak, epaint::text::VariationCoords,
    };
    use std::sync::Arc;

    let mut fonts = FontDefinitions::default();
    let weight = |w: f32| {
        FontData::from_static(INTER).tweak(FontTweak {
            coords: VariationCoords::new([("wght", w)]),
            ..Default::default()
        })
    };
    fonts
        .font_data
        .insert("inter".into(), Arc::new(weight(420.0)));
    fonts
        .font_data
        .insert("inter-fort".into(), Arc::new(weight(600.0)));
    // Les polices d'origine restent en secours (symboles, émojis).
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "inter".into());
    let mut fort = vec!["inter-fort".to_string()];
    fort.extend(fallback);
    fonts.families.insert(strong_family(), fort);
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|s| {
        // Bulles d'aide : seulement si la souris reste posée, pas à chaque passage.
        s.interaction.tooltip_delay = 0.9;
        s.interaction.show_tooltips_only_when_still = true;
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(11.5)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Heading, FontId::new(20.0, strong_family())),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        let sp = &mut s.spacing;
        sp.item_spacing = Vec2::new(8.0, 6.0);
        sp.button_padding = Vec2::new(12.0, 5.0);
        sp.interact_size.y = 28.0;
        sp.menu_margin = Margin::same(8);
        sp.window_margin = Margin::same(16);
        let v = &mut s.visuals;
        let r = CornerRadius::same(7);
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = r;
        }
        v.widgets.hovered.expansion = 0.0;
        v.widgets.active.expansion = 0.0;
        v.window_corner_radius = CornerRadius::same(12);
        v.menu_corner_radius = CornerRadius::same(10);
        v.hyperlink_color = ORANGE;
    });

    ctx.style_mut_of(Theme::Light, |s| {
        let v = &mut s.visuals;
        v.panel_fill = Color32::from_rgb(0xf6, 0xf5, 0xf3);
        v.window_fill = Color32::WHITE;
        v.extreme_bg_color = Color32::WHITE;
        v.faint_bg_color = Color32::from_rgb(0xef, 0xed, 0xea);
        v.text_edit_bg_color = Some(Color32::from_rgb(0xf4, 0xf2, 0xef));
        v.window_stroke = Stroke::new(1.0, Color32::from_rgb(0xe4, 0xe1, 0xdc));
        v.window_shadow = Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(28),
        };
        v.popup_shadow = Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_black_alpha(24),
        };
        v.selection.bg_fill = Color32::from_rgb(0xfd, 0xdc, 0xc6);
        v.selection.stroke = Stroke::new(1.0, ORANGE_DARK);
        let w = &mut v.widgets;
        w.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0xe4, 0xe1, 0xdc));
        w.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(0x29, 0x25, 0x24));
        w.inactive.weak_bg_fill = Color32::WHITE;
        w.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0xdd, 0xd9, 0xd3));
        w.inactive.bg_fill = Color32::from_rgb(0xe4, 0xe1, 0xdc);
        w.inactive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(0x29, 0x25, 0x24));
        w.hovered.weak_bg_fill = Color32::from_rgb(0xe2, 0xde, 0xd9);
        w.hovered.bg_fill = Color32::from_rgb(0xe2, 0xde, 0xd9);
        w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0xd0, 0xcb, 0xc4));
        w.active.weak_bg_fill = Color32::from_rgb(0xd6, 0xd1, 0xcb);
        w.active.bg_stroke = Stroke::NONE;
        w.open.weak_bg_fill = Color32::from_rgb(0xe2, 0xde, 0xd9);
    });
    ctx.style_mut_of(Theme::Dark, |s| {
        let v = &mut s.visuals;
        v.panel_fill = Color32::from_rgb(0x1c, 0x1b, 0x1a);
        v.window_fill = Color32::from_rgb(0x26, 0x25, 0x23);
        v.extreme_bg_color = Color32::from_rgb(0x14, 0x13, 0x12);
        v.faint_bg_color = Color32::from_rgb(0x24, 0x23, 0x21);
        v.text_edit_bg_color = Some(Color32::from_rgb(0x1a, 0x19, 0x18));
        v.window_stroke = Stroke::new(1.0, Color32::from_rgb(0x36, 0x34, 0x31));
        v.selection.bg_fill = Color32::from_rgb(0x7c, 0x2d, 0x12);
        v.selection.stroke = Stroke::new(1.0, ORANGE_LIGHT);
        let w = &mut v.widgets;
        w.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x36, 0x34, 0x31));
        w.inactive.weak_bg_fill = Color32::from_rgb(0x2e, 0x2c, 0x2a);
        w.inactive.bg_fill = Color32::from_rgb(0x3a, 0x37, 0x34);
        w.hovered.weak_bg_fill = Color32::from_rgb(0x3a, 0x37, 0x34);
        w.hovered.bg_fill = Color32::from_rgb(0x3a, 0x37, 0x34);
        w.hovered.bg_stroke = Stroke::NONE;
        w.active.weak_bg_fill = Color32::from_rgb(0x46, 0x42, 0x3e);
        w.active.bg_stroke = Stroke::NONE;
        w.open.weak_bg_fill = Color32::from_rgb(0x3a, 0x37, 0x34);
    });
}

/// Fond d'une carte (encadré arrondi) selon le thème.
pub fn card(v: &Visuals) -> eframe::egui::Frame {
    eframe::egui::Frame::new()
        .fill(v.window_fill)
        .stroke(v.widgets.noninteractive.bg_stroke)
        .corner_radius(10.0)
        .inner_margin(eframe::egui::Margin::same(12))
}
