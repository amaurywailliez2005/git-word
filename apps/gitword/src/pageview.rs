//! Les vraies pages Word côte à côte : l'ancienne version à gauche, la nouvelle à droite.
//! Les paragraphes changés sont colorés dans les pages (rouge à gauche, vert à droite).
//! Seules les pages visibles sont rendues, en arrière-plan.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{self, Color32, RichText, Sense, Stroke, StrokeKind, TextureHandle, Vec2};
use std::sync::Arc;

use gitword_render::{Laid, PageImage};

use crate::jobs::{self, PageKey, PagesResult, PagesSide};

const GAP: f32 = 12.0;
/// Images de pages gardées en mémoire au plus.
const KEEP: usize = 48;

pub struct PageView {
    pages: Option<PagesResult>,
    generation: u64,
    textures: HashMap<PageKey, TextureHandle>,
    pending: HashSet<PageKey>,
    tx: Sender<(PageKey, Option<PageImage>)>,
    rx: Receiver<(PageKey, Option<PageImage>)>,
    /// Changement affiché (navigation « précédent / suivant »).
    change: usize,
    /// Défilement demandé pour la prochaine image (gauche, droite).
    scroll_to: [Option<f32>; 2],
}

impl Default for PageView {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            pages: None,
            generation: 0,
            textures: HashMap::new(),
            pending: HashSet::new(),
            tx,
            rx,
            change: 0,
            scroll_to: [None, None],
        }
    }
}

impl PageView {
    /// Oublie la comparaison affichée (une nouvelle arrive).
    pub fn clear(&mut self) {
        self.pages = None;
        self.generation += 1;
        self.textures.clear();
        self.pending.clear();
        self.change = 0;
        self.scroll_to = [None, None];
    }

    pub fn set(&mut self, pages: PagesResult) {
        self.clear();
        self.pages = Some(pages);
        // On se place d'emblée sur le premier changement.
        self.go_to_change(0);
    }

    /// La version de droite, mise en page avec ses changements surlignés (pour le PDF de relecture).
    pub fn review_laid(&self, rel: &str) -> Option<Arc<Laid>> {
        self.pages
            .as_ref()
            .filter(|p| p.rel == rel)
            .and_then(|p| p.right.laid.clone())
    }

    pub fn is_for(&self, rel: &str) -> bool {
        self.pages.as_ref().is_some_and(|p| p.rel == rel)
    }

    fn go_to_change(&mut self, k: usize) {
        self.change = k;
        // L'offset réel dépend de la largeur : on le calcule à l'affichage.
        self.scroll_to = [Some(f32::NAN), Some(f32::NAN)];
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        while let Ok((key, img)) = self.rx.try_recv() {
            self.pending.remove(&key);
            if key.generation != self.generation {
                continue;
            }
            if let Some(img) = img {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [img.width as usize, img.height as usize],
                    &img.rgba,
                );
                let tex = ctx.load_texture(
                    format!("page-{}-{}", key.side, key.page),
                    image,
                    egui::TextureOptions::LINEAR,
                );
                self.textures.insert(key, tex);
            }
        }
        let Some(pages) = self.pages.take() else {
            return;
        };
        let n = pages.left.changed.len().max(pages.right.changed.len());
        let (lc, rc) = (pages.left.changed.clone(), pages.right.changed.clone());

        ui.horizontal(|ui| {
            if n == 0 {
                ui.label(
                    RichText::new(
                        "Aucun paragraphe coloré : pas de changement visible dans le texte.",
                    )
                    .weak(),
                );
            } else {
                if ui
                    .add_enabled(self.change > 0, egui::Button::new("◀ Précédent"))
                    .clicked()
                {
                    self.go_to_change(self.change - 1);
                }
                ui.label(format!("Changement {} sur {}", self.change + 1, n));
                if ui
                    .add_enabled(self.change + 1 < n, egui::Button::new("Suivant ▶"))
                    .clicked()
                {
                    self.go_to_change(self.change + 1);
                }
                ui.label(
                    RichText::new(format!(
                        "Pages concernées : avant {} · après {}",
                        list(&lc),
                        list(&rc)
                    ))
                    .weak(),
                );
            }
        });
        ui.add_space(4.0);

        let width = ui.available_width();
        let col = ((width - GAP) / 2.0).max(150.0);
        let height = ui.available_height();
        let mut acc = Frame::default();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for side in 0..2u8 {
                let ps = if side == 0 { &pages.left } else { &pages.right };
                let target = if ps.changed.is_empty() {
                    None
                } else {
                    Some(ps.changed[self.change.min(ps.changed.len() - 1)])
                };
                ui.allocate_ui_with_layout(
                    Vec2::new(col, height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        self.column(ui, side, ps, col, target, &mut acc);
                    },
                );
            }
        });

        // Mémoire : on jette les images loin de l'écran.
        if self.textures.len() > KEEP {
            self.textures.retain(|k, _| acc.visible.contains(k));
        }
        for (key, laid, scale) in acc.wanted {
            if self.pending.insert(key) {
                jobs::render_page(&ctx, laid, key.page, scale, self.tx.clone(), key);
            }
        }
        // Le défilement demandé a été appliqué.
        self.scroll_to = [None, None];
        self.pages = Some(pages);
    }

    fn column(
        &self,
        ui: &mut egui::Ui,
        side: u8,
        ps: &PagesSide,
        col: f32,
        target: Option<usize>,
        acc: &mut Frame,
    ) {
        let Some(laid) = &ps.laid else {
            ui.add_space(40.0);
            ui.label(RichText::new("Le document n'existe pas dans cette version.").weak());
            return;
        };
        let page_w = col - 16.0;
        let sizes: Vec<(f32, f32)> = (0..laid.page_count()).map(|i| laid.page_size(i)).collect();
        let heights: Vec<f32> = sizes.iter().map(|(w, h)| page_w * h / w.max(1.0)).collect();
        let ppp = ui.ctx().pixels_per_point();
        // Largeur de rendu arrondie : un petit redimensionnement ne refait pas tout.
        let px = (((page_w * ppp) / 64.0).ceil() * 64.0).clamp(256.0, 2400.0) as u32;

        let mut area = egui::ScrollArea::vertical()
            .id_salt(("pages", side))
            .auto_shrink(false);
        if let (Some(_), Some(t)) = (self.scroll_to[side as usize], target) {
            let y: f32 = heights[..t.min(heights.len())]
                .iter()
                .map(|h| h + GAP)
                .sum();
            area = area.vertical_scroll_offset((y - 8.0).max(0.0));
        }
        area.show_viewport(ui, |ui, viewport| {
            let total: f32 = heights.iter().map(|h| h + GAP).sum();
            let (rect, _) = ui.allocate_exact_size(Vec2::new(col, total), Sense::hover());
            let painter = ui.painter_at(rect);
            let mut y = 0.0;
            for (i, h) in heights.iter().enumerate() {
                let top = y;
                y += h + GAP;
                if top + h < viewport.min.y - 400.0 || top > viewport.max.y + 400.0 {
                    continue;
                }
                let r = egui::Rect::from_min_size(
                    rect.min + Vec2::new(8.0, top),
                    Vec2::new(page_w, *h),
                );
                let key = PageKey {
                    side,
                    page: i,
                    width: px,
                    generation: self.generation,
                };
                acc.visible.insert(key);
                painter.rect_filled(
                    r.translate(Vec2::new(2.0, 3.0)),
                    2.0,
                    Color32::from_black_alpha(40),
                );
                if let Some(tex) = self.textures.get(&key) {
                    painter.image(
                        tex.id(),
                        r,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                } else {
                    painter.rect_filled(r, 2.0, Color32::WHITE);
                    painter.text(
                        r.center(),
                        egui::Align2::CENTER_CENTER,
                        format!("page {}…", i + 1),
                        egui::FontId::proportional(13.0),
                        Color32::GRAY,
                    );
                    if !self.pending.contains(&key) {
                        acc.wanted
                            .push((key, laid.clone(), px as f32 / sizes[i].0.max(1.0)));
                    }
                }
                if ps.changed.contains(&i) {
                    let c = if side == 0 {
                        Color32::from_rgb(0xdc, 0x26, 0x26)
                    } else {
                        Color32::from_rgb(0x16, 0xa3, 0x4a)
                    };
                    painter.rect_stroke(r, 2.0, Stroke::new(2.0, c), StrokeKind::Outside);
                    painter.rect_filled(
                        egui::Rect::from_min_size(r.min - Vec2::new(7.0, 0.0), Vec2::new(4.0, *h)),
                        1.0,
                        c,
                    );
                }
                painter.text(
                    r.right_bottom() + Vec2::new(-6.0, -6.0),
                    egui::Align2::RIGHT_BOTTOM,
                    format!("{}", i + 1),
                    egui::FontId::proportional(11.0),
                    Color32::from_gray(150),
                );
            }
        });
    }
}

/// Ce qu'une image de l'affichage a vu : pages visibles et pages à rendre.
#[derive(Default)]
struct Frame {
    visible: HashSet<PageKey>,
    wanted: Vec<(PageKey, Arc<Laid>, f32)>,
}

fn list(pages: &[usize]) -> String {
    if pages.is_empty() {
        return "—".into();
    }
    let mut s: Vec<String> = pages.iter().take(8).map(|p| (p + 1).to_string()).collect();
    if pages.len() > 8 {
        s.push("…".into());
    }
    s.join(", ")
}
