//! Les vraies pages Word côte à côte : l'ancienne version à gauche, la nouvelle à droite.
//! Les paragraphes changés sont colorés dans les pages (rouge à gauche, vert à droite).
//! Seules les pages visibles sont rendues, en arrière-plan.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{self, Color32, RichText, Sense, Stroke, TextureHandle, Vec2};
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
    /// Affichage « continu » (tout à la suite) plutôt que par pages entières.
    pub continuous: bool,
    /// Nombre de changements vus à la dernière image (pour la navigation dans l'en-tête).
    count: usize,
    /// Largeur des images nettes en cours.
    px: Option<u32>,
    /// Navigation d'image en image : l'image affichée, et la hauteur de chaque image.
    image: usize,
    image_ys: Vec<f32>,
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
            continuous: true,
            previous: HashMap::new(),
            px: None,
            image: 0,
            image_ys: Vec::new(),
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
        self.image = 0;
        self.image_ys.clear();
    }

    /// Navigation « Images ◀ 2/7 ▶ » d'image en image, placée dans l'en-tête.
    pub fn image_nav(&mut self, ui: &mut egui::Ui) {
        let n = self.image_ys.len();
        if n == 0 {
            return;
        }
        let cur = self.image.min(n - 1);
        if ui
            .add_enabled(cur + 1 < n, egui::Button::new("▶").frame(false))
            .on_hover_text("Image suivante")
            .clicked()
        {
            self.go_to_image(cur + 1);
        }
        ui.label(RichText::new(format!("{} / {}", cur + 1, n)).strong());
        if ui
            .add_enabled(cur > 0, egui::Button::new("◀").frame(false))
            .on_hover_text("Image précédente")
            .clicked()
        {
            self.go_to_image(cur - 1);
        }
        ui.label(RichText::new("Images").weak());
    }

    fn go_to_image(&mut self, k: usize) {
        self.image = k;
        if let Some(&y) = self.image_ys.get(k) {
            self.scroll_to = [None, Some(y - 80.0)];
        }
    }

    /// Navigation compacte « ◀ 2/5 ▶ » entre les changements, placée dans l'en-tête.
    pub fn nav(&mut self, ui: &mut egui::Ui) {
        let n = self.count;
        if n == 0 {
            return;
        }
        if ui
            .add_enabled(self.change + 1 < n, egui::Button::new("▶").frame(false))
            .on_hover_text(format!(
                "Modification suivante ({})",
                crate::app::shortcut_text(ui.ctx(), &crate::app::NEXT_KEY)
            ))
            .clicked()
        {
            self.go_to_change(self.change + 1);
        }
        ui.label(RichText::new(format!("{} / {}", self.change + 1, n)).strong());
        if ui
            .add_enabled(self.change > 0, egui::Button::new("◀").frame(false))
            .on_hover_text(format!(
                "Modification précédente ({})",
                crate::app::shortcut_text(ui.ctx(), &crate::app::PREV_KEY)
            ))
            .clicked()
        {
            self.go_to_change(self.change - 1);
        }
        ui.label(RichText::new("Modifs").weak());
    }

    /// Changement suivant (raccourci clavier).
    pub fn next_change(&mut self) {
        if self.change + 1 < self.count {
            self.go_to_change(self.change + 1);
        }
    }

    /// Changement précédent (raccourci clavier).
    pub fn prev_change(&mut self) {
        if self.change > 0 && self.count > 0 {
            self.go_to_change(self.change - 1);
        }
    }

    pub fn has_images(&self) -> bool {
        !self.image_ys.is_empty()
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

    /// Après un changement d'affichage : revient au changement en cours.
    pub fn go_to_current(&mut self) {
        self.go_to_change(self.change);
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
        // Géométrie : les deux versions découpées en passages mis en face (voir
        // `jobs::align_blocks`). Un passage identique est toujours à la même hauteur des deux
        // côtés ; là où un côté a du contenu en plus, l'autre montre une zone grise.
        let width = ui.available_width() - RULER - 4.0;
        let col = ((width - GAP) / 2.0).max(150.0);
        let page_w = col - 16.0;
        let sizes = |ps: &PagesSide| -> Vec<(f32, f32)> {
            ps.laid.as_ref().map_or_else(Vec::new, |l| {
                (0..l.page_count()).map(|i| l.page_size(i)).collect()
            })
        };
        let size = [sizes(&pages.left), sizes(&pages.right)];
        // Points → écran, pour une page d'un côté.
        let k = |side: usize, page: usize| -> f32 {
            size[side].get(page).map_or(1.0, |s| page_w / s.0.max(1.0))
        };
        // « Continu » : tout à la suite ; « pages » : les pages entières en face.
        let source = if self.continuous {
            &pages.rows
        } else {
            &pages.page_rows
        };
        let page_gap = if self.continuous { 0.0 } else { PAGE_GAP };
        let rows = source.len();
        // Pour chaque rangée et chaque côté : les morceaux (morceau, décalage, hauteur) et la
        // hauteur occupée. Un changement de page laisse un petit espace, comme entre deux pages.
        let mut geo: Vec<[SideGeo; 2]> = Vec::with_capacity(rows);
        let mut row_h = Vec::with_capacity(rows);
        let mut prev: [Option<usize>; 2] = [None, None];
        for row in source {
            let mut sides: [SideGeo; 2] = Default::default();
            for (side, strips) in [&row.left, &row.right].into_iter().enumerate() {
                let mut y = 0.0;
                for st in strips {
                    let new_page = prev[side].is_some_and(|p| p != st.page);
                    if new_page {
                        y += page_gap;
                    }
                    prev[side] = Some(st.page);
                    let h = (st.y1 - st.y0) * k(side, st.page);
                    sides[side].0.push((*st, y, h, new_page));
                    y += h;
                }
                sides[side].1 = y;
            }
            row_h.push(sides[0].1.max(sides[1].1).max(1.0));
            geo.push(sides);
        }
        // Les changements : chaque suite de rangées changées compte pour un.
        let mut hunks: Vec<(usize, usize)> = Vec::new();
        for (i, row) in source.iter().enumerate() {
            if !row.changed {
                continue;
            }
            match hunks.last_mut() {
                Some((_, end)) if *end == i => *end = i + 1,
                _ => hunks.push((i, i + 1)),
            }
        }
        let n = hunks.len();
        if self.change >= n.max(1) {
            self.change = n.saturating_sub(1);
        }
        let mut row_top = Vec::with_capacity(rows + 1);
        let mut y = 0.0;
        for h in &row_h {
            row_top.push(y);
            y += h;
        }
        let total = y + 40.0;
        row_top.push(y);

        // Où est chaque image (à droite, plus celles qui n'existent qu'à gauche), pour aller
        // de l'une à l'autre.
        let mut ys: Vec<f32> = Vec::new();
        for (side, imgs) in pages.images.iter().enumerate() {
            for im in imgs {
                if side == 0 && im.kind != jobs::ImgKind::Alone && pages.right.laid.is_some() {
                    continue;
                }
                if let Some((r, off)) = jobs::locate(source, side, im.page, (im.y0 + im.y1) / 2.0) {
                    let half = (im.y1 - im.y0) / 2.0;
                    ys.push(row_top[r] + (off - half).max(0.0) * k(side, im.page));
                }
            }
        }
        ys.sort_by(f32::total_cmp);
        ys.dedup_by(|a, b| (*a - *b).abs() < 30.0);
        self.image_ys = ys;

        self.count = n;

        let ppp = ui.ctx().pixels_per_point();
        // Par paliers de 256 px : un petit changement de largeur ne refait pas toutes les images.
        // Avec un peu d'hystérésis : une largeur qui hésite au bord d'un palier (barre de
        // défilement, panneau qui bouge d'un pixel) ne fait pas refaire les images en boucle.
        let raw = page_w * ppp;
        let px = match self.px {
            Some(cur) if raw <= cur as f32 + 48.0 && raw > cur as f32 - 256.0 - 48.0 => cur,
            _ => ((raw / 256.0).ceil() * 256.0).clamp(512.0, 1792.0) as u32,
        };
        self.px = Some(px);
        let mut area = egui::ScrollArea::vertical()
            .id_salt("pages-liees")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .auto_shrink(false);
        if self.scroll_to[0].is_some()
            && let Some(&(row, _)) = hunks.get(self.change)
        {
            area = area.vertical_scroll_offset((row_top[row] - 80.0).max(0.0));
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
        let gap_fill = if ui.visuals().dark_mode {
            Color32::from_gray(0x2a)
        } else {
            Color32::from_rgb(0xd6, 0xd3, 0xce)
        };
        let gap_line = if ui.visuals().dark_mode {
            Color32::from_gray(0x55)
        } else {
            Color32::from_rgb(0xa8, 0xa3, 0x9b)
        };
        let out = area.show_viewport(&mut scroll_ui, |ui, viewport| {
            view = (viewport.min.y, viewport.max.y);
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(2.0 * col + GAP, total), Sense::hover());
            let painter = ui.painter_at(rect);
            for (side, ps) in [&pages.left, &pages.right].into_iter().enumerate() {
                if ps.laid.is_none() {
                    let x = if side == 0 { 0.0 } else { col + GAP };
                    painter.text(
                        rect.min + Vec2::new(x + 8.0 + page_w / 2.0, 60.0),
                        egui::Align2::CENTER_CENTER,
                        "Le document n'existe pas dans cette version.",
                        egui::FontId::proportional(14.0),
                        Color32::GRAY,
                    );
                }
            }
            for i in 0..rows {
                let top = row_top[i];
                if top + row_h[i] < viewport.min.y - MARGIN || top > viewport.max.y + MARGIN {
                    continue;
                }
                let on_screen = top + row_h[i] >= viewport.min.y && top <= viewport.max.y;
                for side in 0..2usize {
                    let ps = if side == 0 { &pages.left } else { &pages.right };
                    let Some(laid) = &ps.laid else { continue };
                    let x = if side == 0 { 0.0 } else { col + GAP };
                    let origin = rect.min + Vec2::new(x + 8.0, top);
                    let (strips, used) = &geo[i][side];
                    for (st, dy, h, new_page) in strips {
                        let r = egui::Rect::from_min_size(
                            origin + Vec2::new(0.0, *dy),
                            Vec2::new(page_w, *h),
                        );
                        let ph = size[side].get(st.page).map_or(1.0, |s| s.1.max(1.0));
                        let uv = egui::Rect::from_min_max(
                            egui::pos2(0.0, st.y0 / ph),
                            egui::pos2(1.0, st.y1 / ph),
                        );
                        match self.texture(side as u8, st.page, laid, px, on_screen, &mut acc) {
                            Some(tex) => {
                                painter.image(tex, r, uv, Color32::WHITE);
                            }
                            None => {
                                painter.rect_filled(r, 0.0, Color32::WHITE);
                            }
                        }
                        // Une image déplacée : un cadre bleu et une étiquette, des deux côtés.
                        let kk = k(side, st.page);
                        for im in pages.images[side].iter().filter(|im| {
                            im.kind == jobs::ImgKind::Moved
                                && im.page == st.page
                                && im.y1 > st.y0
                                && im.y0 < st.y1
                        }) {
                            let ir = egui::Rect::from_min_max(
                                r.min + Vec2::new(im.x0 * kk, (im.y0 - st.y0) * kk),
                                r.min + Vec2::new(im.x1 * kk, (im.y1 - st.y0) * kk),
                            )
                            .intersect(r);
                            painter.rect_stroke(
                                ir.expand(2.0),
                                3.0,
                                Stroke::new(2.5, MOVED),
                                egui::StrokeKind::Outside,
                            );
                            if im.y0 >= st.y0 {
                                let font = egui::FontId::proportional(11.5);
                                let g = painter.layout_no_wrap(
                                    "image déplacée".into(),
                                    font,
                                    Color32::WHITE,
                                );
                                let tag = egui::Rect::from_min_size(
                                    ir.min + Vec2::new(4.0, 4.0),
                                    g.size() + Vec2::new(10.0, 4.0),
                                );
                                painter.rect_filled(tag, 4.0, MOVED);
                                painter.galley(tag.min + Vec2::new(5.0, 2.0), g, Color32::WHITE);
                            }
                        }
                        // En continu, un saut de page n'est qu'un fin pointillé.
                        if *new_page && self.continuous {
                            let y = r.min.y;
                            let mut x = r.min.x + 24.0;
                            while x < r.max.x - 24.0 {
                                painter.hline(
                                    x..=(x + 3.0),
                                    y,
                                    Stroke::new(1.0, Color32::from_gray(0xc8)),
                                );
                                x += 7.0;
                            }
                        }
                    }
                    // Ce côté est plus court : le document y est « ouvert » (zone grise et
                    // bords en vaguelette), pour que la suite reste en face.
                    let missing = row_h[i] - used;
                    let r = egui::Rect::from_min_size(
                        origin + Vec2::new(0.0, *used),
                        Vec2::new(page_w, missing),
                    );
                    if missing > page_gap + 16.0 {
                        torn(&painter, r, gap_fill, gap_line);
                    } else if self.continuous && missing > 0.0 {
                        // Petit écart (saut de page à un autre endroit) : la page continue.
                        painter.rect_filled(r, 0.0, Color32::WHITE);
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
        let half = ruler_rect.width() / 2.0;
        for &(a, b) in &hunks {
            let y0 = ruler_rect.min.y + row_top[a] * scale;
            let y1 = (ruler_rect.min.y + row_top[b] * scale).max(y0 + 3.0);
            for side in 0..2usize {
                let has = geo[a..b].iter().any(|g| !g[side].0.is_empty());
                if !has {
                    continue;
                }
                let c = if side == 0 { RED } else { GREEN };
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

        // L'image affichée suit aussi le défilement.
        if !self.image_ys.is_empty() && self.scroll_to == [None, None] {
            let top = view.0 + 80.0;
            if let Some(k) = self.image_ys.iter().rposition(|&y| y <= top + 150.0) {
                self.image = k;
            } else {
                self.image = 0;
            }
        }
        // Le changement affiché suit le défilement.
        if n > 0 && self.scroll_to == [None, None] {
            let mid = (view.0 + view.1) / 2.0;
            if let Some(k) = hunks
                .iter()
                .position(|&(a, b)| row_top[a] - 200.0 <= mid && mid < row_top[b] + 200.0)
            {
                self.change = k;
            }
        }

        // Petit document : tous les aperçus sont préparés d'avance, on ne voit jamais de page blanche.
        let (hl, hr) = (size[0].clone(), size[1].clone());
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

    /// L'image d'une page à afficher tout de suite : la nette, sinon l'ancienne nette (autre
    /// largeur ou comparaison précédente), sinon l'aperçu. Demande au passage ce qui manque.
    fn texture(
        &self,
        side: u8,
        page: usize,
        laid: &Arc<Laid>,
        px: u32,
        on_screen: bool,
        acc: &mut Frame,
    ) -> Option<egui::TextureId> {
        let key = PageKey {
            side,
            page,
            width: px,
            generation: self.generation,
        };
        let thumb = PageKey {
            width: THUMB,
            ..key
        };
        acc.visible.insert(key);
        acc.visible.insert(thumb);
        if let Some(tex) = self.textures.get(&key) {
            return Some(tex.id());
        }
        let w = laid.page_size(page).0.max(1.0);
        if !self.pending.contains(&key) && !acc.wanted.iter().any(|(k, ..)| *k == key) {
            // À l'écran, l'image nette passe avant l'aperçu : pas de flou qui clignote.
            let prio = if on_screen { 0 } else { 3 };
            acc.wanted.push((key, laid.clone(), px as f32 / w, prio));
        }
        let older = self
            .textures
            .iter()
            .find(|(k, _)| {
                k.width != THUMB && (k.side, k.page, k.generation) == (side, page, self.generation)
            })
            .map(|(_, t)| t);
        if let Some(t) = older
            .or_else(|| self.previous.get(&(side, page)))
            .or_else(|| self.textures.get(&thumb))
        {
            return Some(t.id());
        }
        if !self.pending.contains(&thumb) && !acc.wanted.iter().any(|(k, ..)| *k == thumb) {
            let prio = if on_screen { 1 } else { 2 };
            acc.wanted
                .push((thumb, laid.clone(), THUMB as f32 / w, prio));
        }
        None
    }
}

pub const RED: Color32 = Color32::from_rgb(0xdc, 0x26, 0x26);
/// Les images déplacées.
pub const MOVED: Color32 = Color32::from_rgb(0x25, 0x63, 0xeb);
pub const GREEN: Color32 = Color32::from_rgb(0x16, 0xa3, 0x4a);
/// Largeur de la règle des changements, à droite.
const RULER: f32 = 14.0;
/// Un côté d'une rangée : ses morceaux (morceau, décalage, hauteur) et la hauteur occupée.
type SideGeo = (Vec<(jobs::Strip, f32, f32, bool)>, f32);

/// Espace entre deux pages d'un même côté.
const PAGE_GAP: f32 = 14.0;

/// Une zone où le document est « ouvert » : gris, bords haut et bas en vaguelette.
fn torn(painter: &egui::Painter, r: egui::Rect, fill: Color32, line: Color32) {
    painter.rect_filled(r.shrink2(Vec2::new(0.0, 3.0)), 0.0, fill);
    let wave = |y: f32, dir: f32| -> Vec<egui::Pos2> {
        let mut pts = Vec::new();
        let mut x = r.min.x;
        let mut up = true;
        while x <= r.max.x {
            pts.push(egui::pos2(x, y + if up { 0.0 } else { 4.0 * dir }));
            up = !up;
            x += 6.0;
        }
        pts.push(egui::pos2(r.max.x, y));
        pts
    };
    let stroke = Stroke::new(1.2, line);
    painter.add(egui::Shape::line(wave(r.min.y + 3.0, 1.0), stroke));
    painter.add(egui::Shape::line(wave(r.max.y - 3.0, -1.0), stroke));
}

/// Ce qu'une image de l'affichage a vu : pages visibles et pages à rendre.
#[derive(Default)]
struct Frame {
    visible: HashSet<PageKey>,
    /// Rendus à lancer : clé, mise en page, échelle, priorité (0 = le plus urgent).
    wanted: Vec<(PageKey, Arc<Laid>, f32, u8)>,
}
