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
    /// Défilement demandé : [aller au changement `change`, aller à cette hauteur].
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
        self.scroll_to = [Some(f32::NAN), None];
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
        // Les changements, dans l'ordre des pages (rangées), des deux côtés à la fois.
        let mut rows_changed: Vec<usize> = pages
            .left
            .changed
            .iter()
            .chain(&pages.right.changed)
            .copied()
            .collect();
        rows_changed.sort_unstable();
        rows_changed.dedup();
        let n = rows_changed.len();
        if self.change >= n.max(1) {
            self.change = n.saturating_sub(1);
        }

        // Géométrie : une rangée par numéro de page, les deux côtés à la même hauteur,
        // un seul défilement pour les deux.
        let width = ui.available_width() - RULER - 4.0;
        let col = ((width - GAP) / 2.0).max(150.0);
        let page_w = col - 16.0;
        let heights = |ps: &PagesSide| -> Vec<f32> {
            ps.laid.as_ref().map_or_else(Vec::new, |l| {
                (0..l.page_count())
                    .map(|i| {
                        let (w, h) = l.page_size(i);
                        page_w * h / w.max(1.0)
                    })
                    .collect()
            })
        };
        let (hl, hr) = (heights(&pages.left), heights(&pages.right));
        let rows = hl.len().max(hr.len());
        let row_h: Vec<f32> = (0..rows)
            .map(|i| {
                hl.get(i)
                    .copied()
                    .unwrap_or(0.0)
                    .max(hr.get(i).copied().unwrap_or(0.0))
            })
            .collect();
        let mut row_top = Vec::with_capacity(rows + 1);
        let mut y = 0.0;
        for h in &row_h {
            row_top.push(y);
            y += h + GAP;
        }
        let total = y;
        row_top.push(total);

        // Barre de navigation.
        ui.horizontal(|ui| {
            if n > 0 {
                if ui
                    .add_enabled(self.change > 0, egui::Button::new("◀ Précédent"))
                    .clicked()
                {
                    self.go_to_change(self.change - 1);
                }
                ui.label(
                    RichText::new(format!("Changement {} sur {}", self.change + 1, n)).strong(),
                );
                if ui
                    .add_enabled(self.change + 1 < n, egui::Button::new("Suivant ▶"))
                    .clicked()
                {
                    self.go_to_change(self.change + 1);
                }
                ui.label(
                    RichText::new(format!(
                        "Pages : avant {} · après {}",
                        list(&pages.left.changed),
                        list(&pages.right.changed)
                    ))
                    .weak(),
                );
            } else {
                ui.label(RichText::new("Les deux versions défilent ensemble.").weak());
            }
        });
        ui.add_space(4.0);

        let ppp = ui.ctx().pixels_per_point();
        let px = (((page_w * ppp) / 64.0).ceil() * 64.0).clamp(256.0, 1600.0) as u32;
        let mut area = egui::ScrollArea::vertical()
            .id_salt("pages-liees")
            .auto_shrink(false);
        if self.scroll_to[0].is_some()
            && let Some(&row) = rows_changed.get(self.change)
        {
            area = area.vertical_scroll_offset((row_top[row] - 8.0).max(0.0));
        } else if let Some(y) = self.scroll_to[1].filter(|y| y.is_finite()) {
            area = area.vertical_scroll_offset(y.max(0.0));
        }
        self.scroll_to = [None, None];

        let mut acc = Frame::default();
        let full = ui.available_rect_before_wrap();
        let ruler_rect =
            egui::Rect::from_min_max(egui::pos2(full.max.x - RULER, full.min.y), full.max);
        let mut view = (0.0, 1.0);
        let mut scroll_ui = ui.new_child(egui::UiBuilder::new().max_rect(
            egui::Rect::from_min_max(full.min, egui::pos2(full.max.x - RULER - 4.0, full.max.y)),
        ));
        let out = area.show_viewport(&mut scroll_ui, |ui, viewport| {
            view = (viewport.min.y, viewport.max.y);
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(2.0 * col + GAP, total), Sense::hover());
            let painter = ui.painter_at(rect);
            for i in 0..rows {
                let top = row_top[i];
                if top + row_h[i] < viewport.min.y - 400.0 || top > viewport.max.y + 400.0 {
                    continue;
                }
                for side in 0..2u8 {
                    let (ps, hs) = if side == 0 {
                        (&pages.left, &hl)
                    } else {
                        (&pages.right, &hr)
                    };
                    let x = if side == 0 { 0.0 } else { col + GAP };
                    let origin = rect.min + Vec2::new(x + 8.0, top);
                    match (hs.get(i), &ps.laid) {
                        (Some(h), Some(laid)) => {
                            let r = egui::Rect::from_min_size(origin, Vec2::new(page_w, *h));
                            self.page(&painter, r, side, i, ps, laid, px, &mut acc);
                        }
                        _ if i == 0 => {
                            painter.text(
                                origin + Vec2::new(page_w / 2.0, 60.0),
                                egui::Align2::CENTER_CENTER,
                                "Le document n'existe pas dans cette version.",
                                egui::FontId::proportional(14.0),
                                Color32::GRAY,
                            );
                        }
                        _ => {}
                    }
                }
            }
        });
        ui.advance_cursor_after_rect(full);

        // Règle à droite : où sont les changements dans tout le document ; un clic y va.
        let painter = ui.painter_at(ruler_rect);
        let vis = ui.visuals().clone();
        painter.rect_filled(ruler_rect, 4.0, vis.faint_bg_color);
        let scale = ruler_rect.height() / total.max(1.0);
        let thumb = egui::Rect::from_min_max(
            egui::pos2(ruler_rect.min.x, ruler_rect.min.y + view.0 * scale),
            egui::pos2(
                ruler_rect.max.x,
                ruler_rect.min.y + view.1.min(total) * scale,
            ),
        );
        painter.rect_filled(thumb, 3.0, vis.widgets.inactive.bg_fill);
        for (side, ps) in [(0, &pages.left), (1, &pages.right)] {
            let c = if side == 0 { RED } else { GREEN };
            let half = ruler_rect.width() / 2.0;
            for &p in &ps.changed {
                if p >= rows {
                    continue;
                }
                let y0 = ruler_rect.min.y + row_top[p] * scale;
                let y1 = (ruler_rect.min.y + (row_top[p] + row_h[p]) * scale).max(y0 + 3.0);
                let x0 = ruler_rect.min.x + side as f32 * half;
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x0 + 1.0, y0),
                        egui::pos2(x0 + half - 1.0, y1),
                    ),
                    1.0,
                    c,
                );
            }
        }
        let resp = ui.interact(
            ruler_rect,
            ui.make_persistent_id("regle-pages"),
            Sense::click_and_drag(),
        );
        if let Some(pos) = resp.interact_pointer_pos()
            && (resp.clicked() || resp.dragged())
        {
            let y = (pos.y - ruler_rect.min.y) / scale - (view.1 - view.0) / 2.0;
            self.scroll_to = [None, Some(y)];
            ctx.request_repaint();
        }
        resp.on_hover_text("Rouge : retiré ou modifié (avant). Vert : ajouté ou modifié (après). Clique pour y aller.");
        let _ = out;

        // Le changement affiché suit le défilement.
        if n > 0 && self.scroll_to == [None, None] {
            let mid = (view.0 + view.1) / 2.0;
            if let Some(k) = rows_changed
                .iter()
                .position(|&r| row_top[r] <= mid && mid < row_top[r + 1])
            {
                self.change = k;
            }
        }

        // Mémoire : on jette les images loin de l'écran.
        if self.textures.len() > KEEP {
            self.textures.retain(|k, _| acc.visible.contains(k));
        }
        for (key, laid, scale) in acc.wanted {
            if self.pending.insert(key) {
                jobs::render_page(&ctx, laid, key.page, scale, self.tx.clone(), key);
            }
        }
        self.pages = Some(pages);
    }

    #[allow(clippy::too_many_arguments)]
    fn page(
        &self,
        painter: &egui::Painter,
        r: egui::Rect,
        side: u8,
        i: usize,
        ps: &PagesSide,
        laid: &Arc<Laid>,
        px: u32,
        acc: &mut Frame,
    ) {
        let key = PageKey {
            side,
            page: i,
            width: px,
            generation: self.generation,
        };
        acc.visible.insert(key);
        painter.rect_filled(
            r.translate(Vec2::new(0.0, 2.0)).expand(1.0),
            4.0,
            Color32::from_black_alpha(30),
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
                let w = laid.page_size(i).0.max(1.0);
                acc.wanted.push((key, laid.clone(), px as f32 / w));
            }
        }
        if ps.changed.contains(&i) {
            let c = if side == 0 { RED } else { GREEN };
            painter.rect_stroke(r, 2.0, Stroke::new(2.0, c), StrokeKind::Outside);
        }
        painter.text(
            r.right_bottom() + Vec2::new(-6.0, -6.0),
            egui::Align2::RIGHT_BOTTOM,
            format!("{}", i + 1),
            egui::FontId::proportional(11.0),
            Color32::from_gray(150),
        );
    }
}

const RED: Color32 = Color32::from_rgb(0xdc, 0x26, 0x26);
const GREEN: Color32 = Color32::from_rgb(0x16, 0xa3, 0x4a);
/// Largeur de la règle des changements, à droite.
const RULER: f32 = 14.0;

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
