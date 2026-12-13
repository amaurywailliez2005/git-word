//! Les vraies pages Word côte à côte : l'ancienne version à gauche, la nouvelle à droite.
//! Les paragraphes changés sont colorés dans les pages (rouge à gauche, vert à droite).
//! Seules les pages visibles sont rendues, en arrière-plan.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{self, Color32, RichText, Sense, Stroke, StrokeKind, TextureHandle, Vec2};
use std::sync::Arc;

use gitword_render::Laid;

use crate::jobs::{self, PageKey, PagesResult, PagesSide};

const GAP: f32 = 12.0;
/// Images nettes gardées en mémoire au plus.
const KEEP: usize = 60;
/// Aperçus flous gardés en mémoire au plus.
const KEEP_THUMBS: usize = 200;
/// Largeur des aperçus flous, affichés tout de suite en attendant l'image nette.
const THUMB: u32 = 240;
/// Rendus en cours au plus : le reste attend, l'interface reste fluide.
const MAX_INFLIGHT: usize = 4;
/// Marge (en points) préparée au-dessus et au-dessous de l'écran.
const MARGIN: f32 = 900.0;

pub struct PageView {
    pages: Option<PagesResult>,
    generation: u64,
    textures: HashMap<PageKey, TextureHandle>,
    pending: HashSet<PageKey>,
    tx: Sender<(PageKey, Option<egui::ColorImage>)>,
    rx: Receiver<(PageKey, Option<egui::ColorImage>)>,
    /// Changement affiché (navigation « précédent / suivant »).
    change: usize,
    /// Défilement demandé : [aller au changement `change`, aller à cette hauteur].
    scroll_to: [Option<f32>; 2],
    /// Images de la comparaison précédente du même document, affichées en attendant les
    /// nouvelles (quand Word enregistre) : la page ne repasse jamais par le blanc.
    previous: HashMap<(u8, usize), TextureHandle>,
    /// Nombre de changements vus à la dernière image (pour la navigation dans l'en-tête).
    count: usize,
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
            count: 0,
            previous: HashMap::new(),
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
        self.count = 0;
        self.previous.clear();
    }

    /// Navigation compacte « ◀ 2/5 ▶ » entre les changements, placée dans l'en-tête.
    pub fn nav(&mut self, ui: &mut egui::Ui) {
        let n = self.count;
        if n == 0 {
            return;
        }
        if ui
            .add_enabled(self.change + 1 < n, egui::Button::new("▶").frame(false))
            .clicked()
        {
            self.go_to_change(self.change + 1);
        }
        ui.label(RichText::new(format!("{} / {}", self.change + 1, n)).strong());
        if ui
            .add_enabled(self.change > 0, egui::Button::new("◀").frame(false))
            .clicked()
        {
            self.go_to_change(self.change - 1);
        }
    }

    pub fn set(&mut self, pages: PagesResult) {
        let same_doc = self.pages.as_ref().is_some_and(|p| p.rel == pages.rel);
        let keep_place = same_doc.then_some(self.change);
        // Même document : on garde les anciennes images nettes comme remplaçantes.
        let mut previous = std::mem::take(&mut self.previous);
        if same_doc {
            for (k, t) in self.textures.drain() {
                if k.width != THUMB {
                    previous.insert((k.side, k.page), t);
                }
            }
        } else {
            previous.clear();
        }
        self.clear();
        self.previous = previous;
        self.pages = Some(pages);
        match keep_place {
            // Le document vient d'être enregistré dans Word : on reste où on était.
            Some(change) => self.change = change,
            // On se place d'emblée sur le premier changement.
            None => self.go_to_change(0),
        }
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
            if let Some(image) = img {
                let tex = ctx.load_texture(
                    format!("page-{}-{}-{}", key.side, key.page, key.width),
                    image,
                    egui::TextureOptions::LINEAR,
                );
                // Une image nette remplace l'ancienne de la même page (autre largeur).
                if key.width != THUMB {
                    self.previous.remove(&(key.side, key.page));
                    self.textures.retain(|k, _| {
                        k.width == THUMB
                            || k.width == key.width
                            || (k.side, k.page, k.generation)
                                != (key.side, key.page, key.generation)
                    });
                }
                self.textures.insert(key, tex);
            }
        }
        let Some(pages) = self.pages.take() else {
            return;
        };
        // Géométrie : une rangée par paire de pages qui se correspondent, les deux côtés à la
        // même hauteur, un seul défilement pour les deux.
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
        let pairs: Vec<(Option<usize>, Option<usize>)> = if pages.rows.is_empty() {
            (0..hl.len().max(hr.len()))
                .map(|i| ((i < hl.len()).then_some(i), (i < hr.len()).then_some(i)))
                .collect()
        } else {
            pages.rows.clone()
        };
        let rows = pairs.len();
        let get = |h: &[f32], p: Option<usize>| p.and_then(|p| h.get(p).copied());
        let row_h: Vec<f32> = pairs
            .iter()
            .map(|&(l, r)| get(&hl, l).unwrap_or(0.0).max(get(&hr, r).unwrap_or(0.0)))
            .map(|h| if h > 0.0 { h } else { page_w * 1.414 })
            .collect();
        // Rangées où il y a un changement, d'un côté ou de l'autre.
        let row_side_changed = |i: usize, side: u8| -> bool {
            let (l, r) = pairs[i];
            if side == 0 {
                l.is_some_and(|p| pages.left.changed.contains(&p))
            } else {
                r.is_some_and(|p| pages.right.changed.contains(&p))
            }
        };
        let rows_changed: Vec<usize> = (0..rows)
            .filter(|&i| {
                row_side_changed(i, 0)
                    || row_side_changed(i, 1)
                    || pairs[i].0.is_none() != pairs[i].1.is_none()
            })
            .collect();
        let n = rows_changed.len();
        if self.change >= n.max(1) {
            self.change = n.saturating_sub(1);
        }
        let mut row_top = Vec::with_capacity(rows + 1);
        let mut y = 0.0;
        for h in &row_h {
            row_top.push(y);
            y += h + GAP;
        }
        let total = y;
        row_top.push(total);

        self.count = n;

        let ppp = ui.ctx().pixels_per_point();
        // Par paliers de 256 px : un petit changement de largeur ne refait pas toutes les images.
        let px = (((page_w * ppp) / 256.0).ceil() * 256.0).clamp(512.0, 1792.0) as u32;
        let mut area = egui::ScrollArea::vertical()
            .id_salt("pages-liees")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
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
                if top + row_h[i] < viewport.min.y - MARGIN || top > viewport.max.y + MARGIN {
                    continue;
                }
                let on_screen = top + row_h[i] >= viewport.min.y && top <= viewport.max.y;
                for side in 0..2u8 {
                    let (ps, hs, p) = if side == 0 {
                        (&pages.left, &hl, pairs[i].0)
                    } else {
                        (&pages.right, &hr, pairs[i].1)
                    };
                    let x = if side == 0 { 0.0 } else { col + GAP };
                    let origin = rect.min + Vec2::new(x + 8.0, top);
                    match (p.and_then(|p| hs.get(p).map(|h| (p, *h))), &ps.laid) {
                        (Some((p, h)), Some(laid)) => {
                            let r = egui::Rect::from_min_size(origin, Vec2::new(page_w, h));
                            self.page(&painter, r, side, p, ps, laid, px, on_screen, &mut acc);
                        }
                        (None, Some(_)) => {
                            // La page n'existe que de l'autre côté : un emplacement vide le dit.
                            let r = egui::Rect::from_min_size(
                                origin,
                                Vec2::new(page_w, row_h[i].min(260.0)),
                            );
                            let c = if side == 0 { GREEN } else { RED };
                            painter.rect(
                                r,
                                6.0,
                                c.gamma_multiply(0.06),
                                Stroke::new(1.5, c.gamma_multiply(0.6)),
                                StrokeKind::Inside,
                            );
                            painter.text(
                                r.center(),
                                egui::Align2::CENTER_CENTER,
                                if side == 0 {
                                    "Page ajoutée →"
                                } else {
                                    "← Page retirée"
                                },
                                egui::FontId::proportional(15.0),
                                c,
                            );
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
        for side in 0..2u8 {
            let c = if side == 0 { RED } else { GREEN };
            let half = ruler_rect.width() / 2.0;
            for p in 0..rows {
                let alone = if side == 0 {
                    pairs[p].0.is_some() && pairs[p].1.is_none()
                } else {
                    pairs[p].1.is_some() && pairs[p].0.is_none()
                };
                if !row_side_changed(p, side) && !alone {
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
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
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

        // Petit document : tous les aperçus sont préparés d'avance, on ne voit jamais de page blanche.
        let all = hl.len() + hr.len();
        if all <= KEEP_THUMBS {
            for (side, ps, n) in [(0u8, &pages.left, hl.len()), (1u8, &pages.right, hr.len())] {
                let Some(laid) = &ps.laid else { continue };
                for page in 0..n {
                    let key = PageKey {
                        side,
                        page,
                        width: THUMB,
                        generation: self.generation,
                    };
                    let w = laid.page_size(page).0.max(1.0);
                    acc.visible.insert(key);
                    if !self.textures.contains_key(&key) && !self.pending.contains(&key) {
                        acc.wanted.push((key, laid.clone(), THUMB as f32 / w, 4));
                    }
                    // Document court : les images nettes aussi, pour défiler sans attendre.
                    if all <= KEEP {
                        let sharp = PageKey { width: px, ..key };
                        acc.visible.insert(sharp);
                        if !self.textures.contains_key(&sharp) && !self.pending.contains(&sharp) {
                            acc.wanted.push((sharp, laid.clone(), px as f32 / w, 5));
                        }
                    }
                }
            }
        }

        // Mémoire : on jette les images loin de l'écran (les nettes d'abord, les aperçus plus tard).
        let sharp = self.textures.keys().filter(|k| k.width != THUMB).count();
        if sharp > KEEP {
            self.textures
                .retain(|k, _| k.width == THUMB || acc.visible.contains(k));
        }
        if self.textures.len() - sharp.min(self.textures.len()) > KEEP_THUMBS {
            self.textures
                .retain(|k, _| k.width != THUMB || acc.visible.contains(k));
        }
        // Les plus urgents d'abord : aperçus à l'écran, images nettes à l'écran, puis la marge.
        acc.wanted.sort_by_key(|(_, _, _, prio)| *prio);
        for (key, laid, scale, _) in acc.wanted {
            if self.pending.len() >= MAX_INFLIGHT {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
                break;
            }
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
        on_screen: bool,
        acc: &mut Frame,
    ) {
        let key = PageKey {
            side,
            page: i,
            width: px,
            generation: self.generation,
        };
        let thumb = PageKey {
            width: THUMB,
            ..key
        };
        acc.visible.insert(key);
        acc.visible.insert(thumb);
        let w = laid.page_size(i).0.max(1.0);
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
            // En attendant l'image nette : l'ancienne image nette (autre largeur), sinon
            // l'aperçu, sinon une page blanche. Jamais de retour en arrière visible.
            let older = self
                .textures
                .iter()
                .find(|(k, _)| {
                    k.width != THUMB && (k.side, k.page, k.generation) == (side, i, self.generation)
                })
                .map(|(_, t)| t);
            if let Some(tex) = older
                .or_else(|| self.previous.get(&(side, i)))
                .or_else(|| self.textures.get(&thumb))
            {
                painter.image(
                    tex.id(),
                    r,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            } else {
                painter.rect_filled(r, 2.0, Color32::WHITE);
                if !self.pending.contains(&thumb) {
                    let prio = if on_screen { 1 } else { 2 };
                    acc.wanted
                        .push((thumb, laid.clone(), THUMB as f32 / w, prio));
                }
            }
            if !self.pending.contains(&key) {
                // À l'écran, l'image nette passe avant l'aperçu : pas de flou qui clignote.
                let prio = if on_screen { 0 } else { 3 };
                acc.wanted.push((key, laid.clone(), px as f32 / w, prio));
            }
        }
        if ps.changed.contains(&i) {
            let c = if side == 0 { RED } else { GREEN };
            painter.rect_stroke(r, 2.0, Stroke::new(2.0, c), StrokeKind::Outside);
        }
    }
}

pub const RED: Color32 = Color32::from_rgb(0xdc, 0x26, 0x26);
pub const GREEN: Color32 = Color32::from_rgb(0x16, 0xa3, 0x4a);
/// Largeur de la règle des changements, à droite.
const RULER: f32 = 14.0;

/// Ce qu'une image de l'affichage a vu : pages visibles et pages à rendre.
#[derive(Default)]
struct Frame {
    visible: HashSet<PageKey>,
    /// Rendus à lancer : clé, mise en page, échelle, priorité (0 = le plus urgent).
    wanted: Vec<(PageKey, Arc<Laid>, f32, u8)>,
}
