//! Code movement: the files code moves out of (left) and into
//! (right), as cards listing the moved blocks, each named by its first
//! telling line and joined by a curve to where it went; below them the
//! picked move, side by side. Files no code moves in or out of aren't shown.
//!
//! The layout is a pure function of the map and the width
//! ([`layout`]); drawing walks it.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, epaint::CubicBezierShape};

use super::analysis::Views;
use super::map::{FileMap, Filters};
use super::view::Palette;

/// Move rows.
pub const ROW_H: f32 = 30.0;
/// Card headers (file name).
const HEAD_H: f32 = 28.0;
/// Between cards.
const GAP: f32 = 12.0;
/// Left and right of the two columns.
const PAD: f32 = 24.0;
/// The BEFORE / AFTER labels above the columns.
const LABEL_H: f32 = 24.0;
/// Rows a card shows before "+ N more".
const CAP: usize = 40;
/// The header line above the map ("Code movement  Code that moved…").
const TITLE_H: f32 = 40.0;
/// The map takes at most this share of the tab, unless resized.
const MAP_SHARE: f32 = 0.45;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Side {
    Old,
    New,
}

/// One file's card in a column.
#[derive(Clone, Debug)]
pub struct Card {
    pub side: Side,
    /// index into `FileMap::files`
    pub file: usize,
    pub path: String,
    pub rect: Rect,
    /// "new" (added file) / "deleted"
    pub badge: Option<&'static str>,
    pub rows: Vec<CardRow>,
    /// rows past the cap, and the "+ N more" row that shows them
    pub hidden: usize,
    pub more: Option<Rect>,
}

/// One row of a card: an end of a move.
#[derive(Clone, Debug)]
pub struct CardRow {
    /// index into the file's old_rows / new_rows
    pub index: usize,
    pub change: usize,
    pub rect: Rect,
}

/// A curve from a move's row before to its row after.
#[derive(Clone, Debug)]
pub struct Curve {
    pub change: usize,
    /// on the old card's right edge / the new card's left edge, at row centres
    pub from: Pos2,
    pub to: Pos2,
}

#[derive(Clone, Debug, Default)]
pub struct MapLayout {
    pub cards: Vec<Card>,
    pub curves: Vec<Curve>,
    pub height: f32,
    pub col_w: f32,
}

impl MapLayout {
    /// The row of `change` on `side`, if it's shown.
    #[cfg(test)]
    pub fn row(&self, side: Side, change: usize) -> Option<&CardRow> {
        self.cards.iter().filter(|c| c.side == side).flat_map(|c| &c.rows).find(|r| r.change == change)
    }
}

/// The column width for a map `width` wide.
fn column_width(width: f32) -> f32 {
    if width < 900.0 { (width * 0.3).max(200.0) } else { (width * 0.3).clamp(240.0, 340.0) }
}

/// A card by its column and file (index into `FileMap::files`).
pub type CardKey = (Side, usize);

impl Card {
    fn key(&self) -> CardKey {
        (self.side, self.file)
    }

    fn shift(&mut self, dy: f32) {
        let d = Vec2::new(0.0, dy);
        self.rect = self.rect.translate(d);
        for r in &mut self.rows {
            r.rect = r.rect.translate(d);
        }
        self.more = self.more.map(|m| m.translate(d));
    }
}

/// Where everything goes, in map coordinates (0, 0 at the top left).
/// `expanded`: cards (side, file) showing all their rows. `align`: two
/// cards, one per column, to put level: the higher one and the cards
/// under it move down. With `row`, a move both cards list, its two rows
/// are put level instead of the cards' tops.
pub fn layout(map: &FileMap, width: f32, expanded: &HashSet<(Side, usize)>, align: Option<[CardKey; 2]>, row: Option<usize>) -> MapLayout {
    let col_w = column_width(width);
    let mut out = MapLayout { col_w, ..Default::default() };
    for side in [Side::Old, Side::New] {
        let x = if side == Side::Old { PAD } else { (width - PAD - col_w).max(PAD + col_w + 40.0) };
        let mut y = LABEL_H;
        for (fi, f) in map.files.iter().enumerate() {
            let (path, rows) = match side {
                Side::Old => (&f.old_path, &f.old_rows),
                Side::New => (&f.new_path, &f.new_rows),
            };
            let Some(path) = path else { continue };
            // only the files moves leave (old side) or reach (new side)
            if rows.is_empty() {
                continue;
            }
            let shown: Vec<usize> = (0..rows.len()).collect();
            let cap = if expanded.contains(&(side, fi)) { usize::MAX } else { CAP };
            let hidden = shown.len().saturating_sub(cap);
            let top = y;
            let mut ry = top + HEAD_H;
            let mut card_rows = Vec::new();
            for &e in shown.iter().take(cap) {
                card_rows.push(CardRow { index: e, change: rows[e].change, rect: Rect::from_min_size(Pos2::new(x, ry), Vec2::new(col_w, ROW_H)) });
                ry += ROW_H;
            }
            let more = (hidden > 0).then(|| {
                let r = Rect::from_min_size(Pos2::new(x, ry), Vec2::new(col_w, ROW_H));
                ry += ROW_H;
                r
            });
            let badge = match (side, f.status) {
                (Side::New, "added") => Some("new"),
                (Side::Old, "deleted") => Some("deleted"),
                _ => None,
            };
            out.cards.push(Card { side, file: fi, path: path.clone(), rect: Rect::from_min_max(Pos2::new(x, top), Pos2::new(x + col_w, ry + 4.0)), badge, rows: card_rows, hidden, more });
            y = ry + 4.0 + GAP;
        }
        out.height = out.height.max(y);
    }
    if let Some([a, b]) = align
        && let (Some(ia), Some(ib)) = (out.cards.iter().position(|c| c.key() == a), out.cards.iter().position(|c| c.key() == b))
        && a.0 != b.0
    {
        let top = |i: usize| -> f32 {
            let card = &out.cards[i];
            row.and_then(|c| card.rows.iter().find(|r| r.change == c)).map_or(card.rect.top(), |r| r.rect.top())
        };
        let row_in_both = row.is_some_and(|c| [ia, ib].iter().all(|&i| out.cards[i].rows.iter().any(|r| r.change == c)));
        let d = if row_in_both { top(ia) - top(ib) } else { out.cards[ia].rect.top() - out.cards[ib].rect.top() };
        // the higher card, and those under it in its column, go down
        let (low, d) = if d > 0.0 { (ib, d) } else { (ia, -d) };
        let (side, top) = (out.cards[low].side, out.cards[low].rect.top());
        for c in out.cards.iter_mut().filter(|c| c.side == side && c.rect.top() >= top) {
            c.shift(d);
        }
        out.height = out.cards.iter().map(|c| c.rect.bottom() + GAP).fold(out.height, f32::max);
    }
    // curves: the same change on both sides
    let mut olds: HashMap<usize, Pos2> = HashMap::new();
    for card in out.cards.iter().filter(|c| c.side == Side::Old) {
        for r in &card.rows {
            olds.entry(r.change).or_insert(Pos2::new(card.rect.right(), r.rect.center().y));
        }
    }
    let mut seen = HashSet::new();
    for card in out.cards.iter().filter(|c| c.side == Side::New) {
        for r in &card.rows {
            let Some(&from) = olds.get(&r.change) else { continue };
            if !seen.insert(r.change) {
                continue;
            }
            out.curves.push(Curve { change: r.change, from, to: Pos2::new(card.rect.left(), r.rect.center().y) });
        }
    }
    out
}

/// Points along a map curve (control points halfway across).
fn bezier(from: Pos2, to: Pos2) -> [Pos2; 4] {
    let mx = (to.x - from.x) / 2.0;
    [from, Pos2::new(from.x + mx, from.y), Pos2::new(to.x - mx, to.y), to]
}

/// How far `p` is from the curve (sampled).
fn distance_to_curve(p: Pos2, from: Pos2, to: Pos2) -> f32 {
    let s = CubicBezierShape::from_points_stroke(bezier(from, to), false, Color32::TRANSPARENT, Stroke::NONE);
    (0..=24).map(|i| s.sample(i as f32 / 24.0).distance(p)).fold(f32::INFINITY, f32::min)
}

/// What the File map asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum MapRequest {
    /// open `path` in its diff at `line` (0-based) of `side` (0 old, 1 new)
    Open { path: String, side: usize, line: usize },
}

pub struct FileMapView {
    pub views: Arc<Views>,
    /// the selected move
    pub selected: Option<usize>,
    hovered: Option<usize>,
    /// cards showing all their rows
    expanded: HashSet<(Side, usize)>,
    /// (width, layout) of the last frame
    cached: Option<(f32, MapLayout)>,
    map_scroll: f32,
    requests: Vec<MapRequest>,
    /// the card header under the pointer (side, file): picks its first move
    hovered_file: Option<(Side, usize)>,
    /// the selected move, side by side
    move_view: Option<super::move_view::MoveView>,
    /// two cards compared: put level, the rest of the map faded (a card's
    /// header clicked, or right-click → Compare with)
    focus: Option<[CardKey; 2]>,
    /// the move whose two rows the focus puts level (else the cards' tops)
    focus_row: Option<usize>,
    /// the map's height on screen, last frame
    map_h: f32,
    /// the card whose header was clicked, and where: picks the card to
    /// compare it with
    chooser: Option<(CardKey, Pos2)>,
    /// the card right-clicked, and the move of the row under the pointer
    menu: Option<(CardKey, Option<usize>)>,
    /// the code's size (the editor font)
    pub font_size: f32,
    /// Vim keys: ]m / [m; else F8 / Shift+F8
    pub vim: bool,
    /// the first key of `]m` / `[m`
    pending: Option<char>,
    /// scroll the map to the selection next frame (picked by keys)
    reveal: bool,
    /// compare the selected move's two cards next frame (f)
    focus_selected: bool,
    /// put the move view's move in focus once it's built (f)
    focus_move: bool,
    /// "Colour each move": every move in its own colour, in the map and
    /// in the move view (the app keeps it in the settings)
    pub trace: bool,
    /// which moves to show (the app keeps them in the settings), and the
    /// map they give
    pub filters: Filters,
    applied: Filters,
    map: FileMap,
    /// each move's colour index (its place in `moves()`)
    colour_of: std::collections::HashMap<usize, usize>,
}

/// Colours for "Colour each move", told apart on both themes and from the
/// diff's red and green; the first is the moves' usual purple.
fn trace_colour(i: usize, dark: bool) -> Color32 {
    const DARK: [u32; 8] = [0xa78bfa, 0x60a5fa, 0xfbbf24, 0xf472b6, 0x22d3ee, 0xfb923c, 0xa3e635, 0xe879f9];
    const LIGHT: [u32; 8] = [0x7c3aed, 0x2563eb, 0xb45309, 0xdb2777, 0x0891b2, 0xea580c, 0x4d7c0f, 0xc026d3];
    let c = if dark { DARK[i % 8] } else { LIGHT[i % 8] };
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

impl FileMapView {
    pub fn new(views: Arc<Views>) -> Self {
        // first open: the first move
        let map = &views.map;
        let selected = map.moves().first().copied();
        let colour_of = map.moves().into_iter().enumerate().map(|(i, c)| (c, i)).collect();
        let map = views.map.clone();
        Self { trace: false, filters: Filters::default(), applied: Filters::default(), map, colour_of, views, selected, hovered: None, hovered_file: None, expanded: HashSet::new(), cached: None, map_scroll: 0.0, requests: Vec::new(), move_view: None, focus: None, focus_row: None, map_h: 0.0, chooser: None, menu: None, font_size: 13.0, vim: true, pending: None, reveal: false, focus_selected: false, focus_move: false }
    }

    pub fn take_requests(&mut self) -> Vec<MapRequest> {
        std::mem::take(&mut self.requests)
    }

    fn layout(&mut self, width: f32) -> MapLayout {
        match &self.cached {
            Some((w, l)) if *w == width => l.clone(),
            _ => {
                let l = layout(&self.map, width, &self.expanded, self.focus, self.focus_row);
                self.cached = Some((width, l.clone()));
                l
            }
        }
    }

    /// Picks a move from elsewhere (its marker in a diff) and brings it into
    /// view, whatever the filters.
    pub fn reveal_move(&mut self, change: usize) {
        if self.views.map.change(change).is_some_and(|c| !self.filters.keeps(c, self.views.map.is_edited(change))) {
            self.filters = Filters::default();
        }
        if self.filters != self.applied {
            self.refilter();
        }
        self.clear_focus();
        self.select(change);
        self.reveal = true;
        self.focus_move = true;
    }

    /// Selects a move: the move view shows it.
    pub fn select(&mut self, change: usize) {
        if self.map.change(change).is_some() {
            self.selected = Some(change);
        }
    }

    /// Selects the first move of a file's card (its header clicked): the
    /// first one leaving it (`Side::Old`) or reaching it.
    pub fn select_file(&mut self, side: Side, file: usize) {
        let Some(f) = self.map.files.get(file) else { return };
        let rows = if side == Side::Old { &f.old_rows } else { &f.new_rows };
        if let Some(r) = rows.first() {
            self.select(r.change);
        }
    }

    /// A move's colour: its own with "Colour each move", else the purple.
    fn move_colour(&self, change: usize, pal: &Palette) -> Color32 {
        match (self.trace, self.colour_of.get(&change)) {
            (true, Some(&i)) => trace_colour(i, pal.dark),
            _ => pal.mov_border,
        }
    }

    /// The selected move's place among the moves (1-based) and their count.
    pub fn nav(&self) -> (usize, usize) {
        let moves = self.map.moves();
        (self.selected.and_then(|s| moves.iter().position(|&m| m == s)).map_or(0, |i| i + 1), moves.len())
    }

    /// Selects the next move (or the previous one), wrapping around.
    pub fn next_move(&mut self, back: bool) {
        let moves = self.map.moves();
        if moves.is_empty() {
            return;
        }
        let at = self.selected.and_then(|s| moves.iter().position(|&m| m == s));
        let i = match (at, back) {
            (None, false) => 0,
            (None, true) => moves.len() - 1,
            (Some(i), false) => (i + 1) % moves.len(),
            (Some(i), true) => (i + moves.len() - 1) % moves.len(),
        };
        self.select(moves[i]);
        self.reveal = true;
    }

    /// What the status bar shows while the tab has focus.
    pub fn status(&self) -> super::view::Status {
        let (i, n) = self.nav();
        super::view::Status {
            mode: "",
            command: None,
            message: None,
            pending: self.pending.map(|c| c.to_string()).unwrap_or_default(),
            position: String::new(),
            change: match (i, n) {
                (_, 0) => "No moves".into(),
                (0, n) => format!("{n} move{}", if n == 1 { "" } else { "s" }),
                (i, n) => format!("{i} of {n}"),
            },
            hints: if self.vim { "]m [m · t colours · f focus · Enter open · o old" } else { "F8 next move · t colours · f focus · Enter open" },
            blame: None,
        }
    }

    fn keys(&mut self, ui: &Ui) {
        let events = ui.input(|i| i.events.clone());
        for e in events {
            match e {
                egui::Event::Text(t) => self.press(&t),
                egui::Event::Key { key, pressed: true, modifiers, .. } => match key {
                    egui::Key::F8 => self.next_move(modifiers.shift),
                    egui::Key::ArrowDown => self.scroll_code(1.0),
                    egui::Key::ArrowUp => self.scroll_code(-1.0),
                    egui::Key::PageDown => self.scroll_page(2.0),
                    egui::Key::PageUp => self.scroll_page(-2.0),
                    egui::Key::D if modifiers.ctrl => self.scroll_page(1.0),
                    egui::Key::U if modifiers.ctrl => self.scroll_page(-1.0),
                    egui::Key::Enter => {
                        if let Some(c) = self.selected {
                            self.open(c, Side::New);
                        }
                    }
                    egui::Key::Escape => {
                        self.pending = None;
                        if let Some(m) = &mut self.move_view {
                            m.defocus();
                        }
                        self.chooser = None;
                        self.clear_focus();
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    /// Typed keys (also: GRAPHITE_MAP_KEYS for screenshots).
    pub fn press(&mut self, keys: &str) {
        for ch in keys.chars() {
            match (self.pending.take(), ch) {
                (Some(']'), 'm') => self.next_move(false),
                (Some('['), 'm') => self.next_move(true),
                (_, ']' | '[') if self.vim => self.pending = Some(ch),
                (_, 't') => self.trace = !self.trace,
                (_, 'f') => {
                    self.focus_selected = true;
                    self.focus_move = true;
                }
                (_, 'j') if self.vim => self.scroll_code(1.0),
                (_, 'k') if self.vim => self.scroll_code(-1.0),
                (_, 'o') => {
                    if let Some(c) = self.selected {
                        self.open(c, Side::Old);
                    }
                }
                _ => {}
            }
        }
    }

    fn scroll_code(&mut self, lines: f32) {
        if let Some(m) = &mut self.move_view {
            m.scroll_lines(lines);
        }
    }

    fn scroll_page(&mut self, pages: f32) {
        if let Some(m) = &mut self.move_view {
            m.scroll_pages(pages);
        }
    }

    /// `focused`: the tab has keyboard focus (keys go to it).
    pub fn ui(&mut self, ui: &mut Ui, focused: bool) {
        if focused {
            self.keys(ui);
        }
        let rect = ui.available_rect_before_wrap();
        let id = ui.scope_id().with("file-map");
        let pal = Palette::new(ui.visuals().dark_mode);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, pal.bg);
        if self.views.map.changes.is_empty() {
            painter.text(rect.center(), Align2::CENTER_CENTER, "No code moved here", FontId::proportional(13.0), pal.line_no);
            return;
        }
        if self.filters != self.applied {
            self.refilter();
        }
        // "Colour each move" (with two moves or more)
        let mut title_right = rect.right() - PAD;
        if self.colour_of.len() >= 2 {
            let label = "Colour each move";
            let g = painter.layout_no_wrap(label.into(), FontId::proportional(12.0), pal.fg);
            let w = g.size().x + 34.0;
            let r = Rect::from_min_size(Pos2::new(title_right - w, rect.top() + TITLE_H / 2.0 - 11.0), Vec2::new(w, 22.0));
            let resp = ui.interact(r, id.with("trace"), Sense::click()).on_hover_text("Give every move its own colour, here and in the code below (t)");
            if resp.clicked() {
                self.trace = !self.trace;
            }
            let on = self.trace;
            painter.rect_filled(r, 11.0, if on { pal.mov_border.gamma_multiply(0.22) } else if resp.hovered() { pal.button_hover } else { Color32::TRANSPARENT });
            painter.rect_stroke(r, 11.0, Stroke::new(1.0, if on { pal.mov_border } else { pal.border }), StrokeKind::Inside);
            // a swatch of three colours, then the label
            for k in 0..3 {
                painter.circle_filled(Pos2::new(r.left() + 10.0 + k as f32 * 5.0, r.center().y), 2.6, if on { trace_colour(k, pal.dark) } else { pal.line_no });
            }
            painter.galley(Pos2::new(r.left() + 26.0, r.center().y - g.size().y / 2.0), g, if on { pal.fg } else { pal.line_no });
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            title_right = r.left() - 12.0;
        }
        title_right = self.filters_button(ui, &painter, &pal, id, Pos2::new(title_right, rect.top() + TITLE_H / 2.0));
        self.draw_title(&painter, rect, &pal, title_right);
        if self.map.moves().is_empty() {
            let n = self.views.map.changes.len();
            painter.text(rect.center(), Align2::CENTER_CENTER, format!("The filters leave out all {n} move{}", if n == 1 { "" } else { "s" }), FontId::proportional(13.0), pal.line_no);
            return;
        }

        // the map: its own height, at most a share of the tab (or what the
        // split was dragged to), scrolling inside
        let width = rect.width();
        let lay = self.layout(width);
        let share = ui.ctx().data(|d| d.get_temp::<f32>(Id::unique("file-map-split"))).unwrap_or(MAP_SHARE);
        let avail = rect.height() - TITLE_H;
        let map_h = (lay.height + 8.0).min(avail * share).max(ROW_H * 3.0).min(avail);
        self.map_h = map_h;
        let map_rect = Rect::from_min_size(Pos2::new(rect.left(), rect.top() + TITLE_H), Vec2::new(width, map_h));
        let map_resp = ui.interact(map_rect, id.with("map"), Sense::click());
        let max_scroll = (lay.height + 8.0 - map_h).max(0.0);
        if map_resp.hovered() {
            let d = ui.input(|i| i.smooth_scroll_delta.y);
            self.map_scroll = (self.map_scroll - d).clamp(0.0, max_scroll);
        }
        // a move picked by keys: bring both its rows into view if they fit,
        // else its old one
        if std::mem::take(&mut self.reveal)
            && let Some(c) = self.selected
        {
            let rows: Vec<Rect> = [Side::Old, Side::New].iter().filter_map(|&side| lay.cards.iter().filter(|k| k.side == side).flat_map(|k| &k.rows).find(|r| r.change == c).map(|r| r.rect)).collect();
            if let (Some(top), Some(bottom)) = (rows.iter().map(|r| r.top()).reduce(f32::min), rows.iter().map(|r| r.bottom()).reduce(f32::max)) {
                let (top, bottom) = if bottom - top > map_h - 8.0 { (rows[0].top(), rows[0].bottom()) } else { (top, bottom) };
                if top < self.map_scroll + LABEL_H {
                    self.map_scroll = top - LABEL_H;
                } else if bottom > self.map_scroll + map_h - 4.0 {
                    self.map_scroll = bottom - map_h + 4.0;
                }
            }
        }
        self.map_scroll = self.map_scroll.clamp(0.0, max_scroll);
        let origin = map_rect.min - Vec2::new(0.0, self.map_scroll);
        let at = |p: Pos2| p + origin.to_vec2();
        let ptr = ui.input(|i| i.pointer.hover_pos()).filter(|p| map_rect.contains(*p));

        // hover: a row, else a curve within 4 px
        self.hovered = ptr.and_then(|p| {
            let row = lay.cards.iter().flat_map(|c| &c.rows).find(|r| r.rect.translate(origin.to_vec2()).contains(p)).map(|r| r.change);
            row.or_else(|| lay.curves.iter().filter(|c| distance_to_curve(p, at(c.from), at(c.to)) <= 4.0).map(|c| c.change).next())
        });
        // a card's header: its first move
        self.hovered_file = match (ptr, self.hovered) {
            (Some(p), None) => lay.cards.iter().find(|c| Rect::from_min_size(c.rect.min, Vec2::new(c.rect.width(), HEAD_H)).translate(origin.to_vec2()).contains(p)).map(|c| (c.side, c.file)),
            _ => None,
        };
        // f: compare the cards the selected move leaves and reaches
        if std::mem::take(&mut self.focus_selected)
            && let Some(c) = self.selected
        {
            let card = |side: Side| lay.cards.iter().find(|k| k.side == side && k.rows.iter().any(|r| r.change == c)).map(|k| k.key());
            if let (Some(a), Some(b)) = (card(Side::Old), card(Side::New)) {
                self.focus_on([a, b], width, Some(c), None);
            }
        }
        let lay = self.layout(width);
        let mut chooser_opened = false;
        if map_resp.clicked() {
            let on_card = ptr.is_some_and(|p| lay.cards.iter().any(|c| c.rect.translate(origin.to_vec2()).contains(p)));
            if let Some(c) = self.hovered {
                // a row or a curve: its move, its two cards compared, its two
                // rows level; the row clicked (else the old one) stays put
                self.select(c);
                let rows = |side: Side| lay.cards.iter().filter(|k| k.side == side).find_map(|k| k.rows.iter().find(|r| r.change == c).map(|r| (k.key(), r.rect)));
                if let (Some((a, ar)), Some((b, br))) = (rows(Side::Old), rows(Side::New)) {
                    let clicked_new = ptr.is_some_and(|p| br.translate(origin.to_vec2()).contains(p));
                    let anchor = if clicked_new { (Side::New, br.top()) } else { (Side::Old, ar.top()) };
                    self.focus_on([a, b], width, Some(c), Some(anchor));
                }
            } else if let Some(key) = self.hovered_file {
                // a header: its first move, and the card to compare it with
                self.select_file(key.0, key.1);
                let partners: Vec<CardKey> = Self::partners(&lay, key).iter().map(|c| c.key()).collect();
                match partners[..] {
                    [] => {}
                    [other] => self.focus_on([key, other], width, None, None),
                    _ => {
                        self.chooser = ptr.map(|p| (key, p));
                        chooser_opened = true;
                    }
                }
            } else if !on_card {
                // an empty spot: every file again
                self.clear_focus();
            }
            // "+ N more": show the card's rows
            if let Some(p) = ptr
                && let Some(card) = lay.cards.iter().find(|c| c.more.is_some_and(|m| m.translate(origin.to_vec2()).contains(p)))
            {
                self.expanded.insert((card.side, card.file));
                self.cached = None;
            }
        }
        if map_resp.double_clicked()
            && let Some(c) = self.hovered
        {
            self.open(c, Side::New);
        }
        if self.hovered.is_some() || self.hovered_file.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        // right-click on a card: open its diff, or align it with a card on
        // the other side
        if map_resp.secondary_clicked() {
            self.menu = ptr.and_then(|p| lay.cards.iter().find(|c| c.rect.translate(origin.to_vec2()).contains(p))).map(|c| (c.key(), self.hovered));
        }
        if self.menu.is_some() {
            map_resp.context_menu(|ui| self.card_menu(ui, &lay, width));
        }

        let mp = painter.with_clip_rect(map_rect);
        self.draw_map(&mp, &lay, origin, &pal, width);
        self.chooser_ui(ui, &lay, width, chooser_opened);

        // the split, then the move view
        let split = Rect::from_min_size(Pos2::new(rect.left(), map_rect.bottom()), Vec2::new(width, 1.0));
        painter.rect_filled(split, 0.0, pal.border);
        let handle = ui.interact(split.expand2(Vec2::new(0.0, 3.0)), id.with("split"), Sense::drag());
        if handle.hovered() || handle.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        if handle.dragged()
            && let Some(p) = handle.interact_pointer_pos()
        {
            let share = ((p.y - rect.top() - TITLE_H) / avail).clamp(0.1, 0.9);
            ui.ctx().data_mut(|d| d.insert_temp(Id::unique("file-map-split"), share));
        }
        let below = Rect::from_min_max(Pos2::new(rect.left(), split.bottom()), rect.max);
        self.move_view_ui(ui, below, &pal);
    }

    /// Builds the shown map again after the filters changed: what's
    /// picked or compared stays when it's still shown.
    fn refilter(&mut self) {
        self.map = self.views.map.filtered(&self.filters);
        self.applied = self.filters.clone();
        self.cached = None;
        self.chooser = None;
        self.menu = None;
        let moves = self.map.moves();
        if self.selected.is_none_or(|c| !moves.contains(&c)) {
            self.selected = moves.first().copied();
        }
        // a card left without rows isn't shown: nothing to compare
        let has_rows = |k: CardKey| self.map.files.get(k.1).is_some_and(|f| !if k.0 == Side::Old { &f.old_rows } else { &f.new_rows }.is_empty());
        if self.focus.is_some_and(|f| !f.iter().all(|&k| has_rows(k))) {
            self.focus = None;
        }
        if self.focus.is_none() || self.focus_row.is_some_and(|c| !moves.contains(&c)) {
            self.focus_row = None;
        }
        // its frames and ribbons follow the filters
        self.move_view = None;
    }

    /// The Filters button left of `right_center` (its right edge, and the
    /// title's middle), and its menu. Returns where the title must stop.
    fn filters_button(&mut self, ui: &mut Ui, p: &egui::Painter, pal: &Palette, id: Id, right_center: Pos2) -> f32 {
        let on = self.filters.active();
        let label = if on > 0 { format!("Filters · {on}") } else { "Filters".to_string() };
        let g = p.layout_no_wrap(label, FontId::proportional(12.0), pal.fg);
        let w = g.size().x + 30.0;
        let r = Rect::from_min_size(Pos2::new(right_center.x - w, right_center.y - 11.0), Vec2::new(w, 22.0));
        let resp = ui.interact(r, id.with("filters"), Sense::click());
        let hidden = self.map.hidden.len();
        let resp = if hidden > 0 { resp.on_hover_text(format!("{hidden} of {} moves left out", self.views.map.changes.len())) } else { resp.on_hover_text("Choose which moves to show") };
        p.rect_filled(r, 11.0, if on > 0 { pal.mov_border.gamma_multiply(0.22) } else if resp.hovered() { pal.button_hover } else { Color32::TRANSPARENT });
        p.rect_stroke(r, 11.0, Stroke::new(1.0, if on > 0 { pal.mov_border } else { pal.border }), StrokeKind::Inside);
        // a funnel, then the label
        let (fx, fy) = (r.left() + 12.0, r.center().y);
        let color = if on > 0 { pal.fg } else { pal.line_no };
        p.add(egui::Shape::convex_polygon(vec![Pos2::new(fx - 5.0, fy - 4.0), Pos2::new(fx + 5.0, fy - 4.0), Pos2::new(fx + 1.0, fy + 1.0), Pos2::new(fx - 1.0, fy + 1.0)], color, Stroke::NONE));
        p.rect_filled(Rect::from_min_max(Pos2::new(fx - 1.0, fy + 1.0), Pos2::new(fx + 1.0, fy + 5.0)), 0.0, color);
        p.galley(Pos2::new(r.left() + 22.0, r.center().y - g.size().y / 2.0), g, color);
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_min_width(260.0);
            let f = &mut self.filters;
            ui.checkbox(&mut f.other_files_only, "Hide moves within a file").on_hover_text("Leave out code relocated inside its own file: only code that went to another file");
            ui.checkbox(&mut f.moves_only, "Hide refactorings").on_hover_text("Leave out renames, changed signatures and the like: only code that changed place");
            ui.checkbox(&mut f.edited_only, "Only moves edited on the way").on_hover_text("Only code that changed as it moved: where surprises hide");
            ui.horizontal(|ui| {
                let mut small = f.min_lines > 1;
                if ui.checkbox(&mut small, "Hide blocks under").on_hover_text("Leave out small moves: a lone brace, a declaration").changed() {
                    f.min_lines = if small { 3 } else { 0 };
                }
                let mut n = f.min_lines.max(2);
                if ui.add_enabled(small, egui::DragValue::new(&mut n).range(2..=200)).changed() {
                    f.min_lines = n;
                }
                ui.label("lines");
            });
            ui.horizontal(|ui| {
                ui.label("Files or names with");
                ui.add(egui::TextEdit::singleline(&mut f.text).hint_text("text").desired_width(120.0));
            });
            ui.separator();
            let total = self.views.map.changes.len();
            let shown = total - self.map.hidden.len();
            ui.label(egui::RichText::new(format!("Showing {shown} of {total}: {}", self.views.map.summary())).small().weak());
            let skipped = self.views.map.skipped;
            if skipped > 0 {
                ui.label(egui::RichText::new(format!("{skipped} file version{} could not be parsed: moves only", if skipped == 1 { "" } else { "s" })).small().weak()).on_hover_text("Too large, not valid text, or with syntax errors");
            }
            if ui.add_enabled(self.filters.active() > 0, egui::Button::new("Show All")).clicked() {
                self.filters = Filters::default();
            }
        });
        r.left() - 12.0
    }

    /// The cards on the other side that the moves of `key` reach (or come
    /// from).
    fn partners(lay: &MapLayout, key: CardKey) -> Vec<&Card> {
        let Some(card) = lay.cards.iter().find(|c| c.key() == key) else { return Vec::new() };
        let changes: HashSet<usize> = card.rows.iter().map(|r| r.change).collect();
        lay.cards.iter().filter(|c| c.side != key.0 && c.rows.iter().any(|r| changes.contains(&r.change))).collect()
    }

    /// The right-clicked card's menu.
    fn card_menu(&mut self, ui: &mut Ui, lay: &MapLayout, width: f32) {
        let Some((key, row)) = self.menu else { return };
        let Some(card) = lay.cards.iter().find(|c| c.key() == key) else { return };
        let name = card.path.rsplit('/').next().unwrap_or(&card.path).to_string();
        if ui.button(format!("Open Diff of {name}")).on_hover_text("This file's own diff").clicked() {
            // at the clicked row's move, else the card's first
            let side = if key.0 == Side::Old { 0 } else { 1 };
            let line = row.or(card.rows.first().map(|r| r.change)).and_then(|c| self.map.change(c)).map_or(0, |c| if side == 0 { c.old.start } else { c.new.start });
            self.requests.push(MapRequest::Open { path: card.path.clone(), side, line });
            ui.close();
        }
        let partners = Self::partners(lay, key);
        if !partners.is_empty() || self.focus.is_some() {
            ui.separator();
        }
        let mut picked = None;
        let tip = "Put the two cards level, side by side, and fade the rest";
        if partners.len() == 1 {
            if ui.button(format!("Compare with {}", partners[0].path)).on_hover_text(tip).clicked() {
                picked = Some(partners[0].key());
            }
        } else if !partners.is_empty() {
            ui.menu_button("Compare with", |ui| {
                for p in &partners {
                    if ui.button(&p.path).on_hover_text(tip).clicked() {
                        picked = Some(p.key());
                    }
                }
            });
        }
        if self.focus.is_some() && ui.button("Clear Focus").on_hover_text("Show every file again (or click an empty spot, or Esc)").clicked() {
            self.clear_focus();
            ui.close();
        }
        if let Some(other) = picked {
            self.focus_on([key, other], width, None, None);
            ui.close();
        }
    }

    /// Compares two cards: fades the rest and puts the two rows of `row`
    /// (else of the first move between them) level, and picks that move.
    /// `anchor`: the side whose row keeps its place on screen, and where
    /// its top was in the map before; else the rows go a third of the way
    /// down the map.
    fn focus_on(&mut self, pair: [CardKey; 2], width: f32, row: Option<usize>, anchor: Option<(Side, f32)>) {
        self.focus = Some(pair);
        self.chooser = None;
        self.cached = None;
        self.focus_row = None;
        let row = row.or_else(|| Self::shared(&self.layout(width), pair).into_iter().min());
        self.focus_row = row;
        self.cached = None;
        let l = self.layout(width);
        if let Some(c) = row {
            self.select(c);
        }
        let row_top = |side: Side| l.cards.iter().find(|k| pair.contains(&k.key()) && k.side == side).and_then(|k| row.and_then(|c| k.rows.iter().find(|r| r.change == c)).map(|r| r.rect.top()).or(Some(k.rect.top())));
        match anchor {
            Some((side, was)) => {
                if let Some(now) = row_top(side) {
                    self.map_scroll += now - was;
                }
            }
            None => {
                if let Some(now) = row_top(pair[0].0) {
                    self.map_scroll = now - (self.map_h / 3.0).max(LABEL_H);
                }
            }
        }
    }

    fn clear_focus(&mut self) {
        self.focus_row = None;
        if self.focus.take().is_some() {
            self.cached = None;
        }
    }

    /// The moves between two cards.
    fn shared(lay: &MapLayout, pair: [CardKey; 2]) -> HashSet<usize> {
        let changes = |k: CardKey| lay.cards.iter().find(|c| c.key() == k).map(|c| c.rows.iter().map(|r| r.change).collect::<HashSet<_>>()).unwrap_or_default();
        changes(pair[0]).intersection(&changes(pair[1])).copied().collect()
    }

    /// The card picker that a header click opens: the cards on the other
    /// side to compare with. A pick, a click elsewhere or Esc closes it.
    fn chooser_ui(&mut self, ui: &mut Ui, lay: &MapLayout, width: f32, just_opened: bool) {
        let Some((key, pos)) = self.chooser else { return };
        let Some(card) = lay.cards.iter().find(|c| c.key() == key) else {
            self.chooser = None;
            return;
        };
        let partners: Vec<(CardKey, String, usize)> = Self::partners(lay, key).iter().map(|c| (c.key(), c.path.clone(), Self::shared(lay, [key, c.key()]).len())).collect();
        let name = card.path.rsplit('/').next().unwrap_or(&card.path).to_string();
        let mut picked = None;
        let area = egui::Area::new(ui.scope_id().with("file-map-chooser")).order(egui::Order::Foreground).fixed_pos(pos + Vec2::new(4.0, 4.0)).constrain(true).show(ui.ctx(), |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.set_min_width(220.0);
                ui.label(egui::RichText::new(format!("Compare {name} with")).small().weak());
                for (k, path, n) in &partners {
                    let label = format!("{path}   {n} move{}", if *n == 1 { "" } else { "s" });
                    if ui.add(egui::Button::new(label).frame(false)).clicked() {
                        picked = Some(*k);
                    }
                }
            });
        });
        if let Some(other) = picked {
            self.focus_on([key, other], width, None, None);
        } else if !just_opened && ui.input(|i| i.pointer.any_click() || i.key_pressed(egui::Key::Escape)) && !area.response.contains_pointer() {
            self.chooser = None;
        }
    }

    /// Asks to open a move's code in its diff: its new place, or its
    /// old one (`Side::Old`).
    pub fn open(&mut self, change: usize, side: Side) {
        let Some(c) = self.map.change(change) else { return };
        let (s, side) = match side {
            Side::New => (&c.new, 1),
            Side::Old => (&c.old, 0),
        };
        self.requests.push(MapRequest::Open { path: s.file.clone(), side, line: s.start });
    }

    fn draw_title(&self, p: &egui::Painter, rect: Rect, pal: &Palette, right: f32) {
        let y = rect.top() + TITLE_H / 2.0;
        let title = p.text(Pos2::new(rect.left() + PAD, y), Align2::LEFT_CENTER, "Code movement", crate::ui::theme::bold(13.5), pal.fg);
        let what = match self.focus {
            Some(pair) => {
                let name = |k: CardKey| self.map.files.get(k.1).and_then(|f| if k.0 == Side::Old { f.old_path.clone() } else { f.new_path.clone() }).unwrap_or_default();
                format!("Comparing {} with {}. Click an empty spot (or Esc) to see every file.", name(pair[0]), name(pair[1]))
            }
            None => format!("{}. Before on the left, after on the right. Click one to compare it.", self.views.map.summary()),
        };
        let clip = Rect::from_min_max(rect.min, Pos2::new(right - 8.0, rect.top() + TITLE_H));
        let color = if self.focus.is_some() { pal.fg } else { pal.line_no };
        p.with_clip_rect(clip.intersect(p.clip_rect())).text(Pos2::new(title.right() + 10.0, y), Align2::LEFT_CENTER, what, FontId::proportional(12.0), color);
    }

    fn draw_map(&self, p: &egui::Painter, lay: &MapLayout, origin: Pos2, pal: &Palette, width: f32) {
        let at = |q: Pos2| q + origin.to_vec2();
        let off = origin.to_vec2();
        let map = &self.map;
        let label_font = FontId::proportional(11.5);
        let ids = (format!("BEFORE · {}", short_label(&self.views.old_label)), format!("AFTER · {}", short_label(&self.views.new_label)));
        let left_x = PAD;
        let right_x = lay.cards.iter().find(|c| c.side == Side::New).map_or(width - PAD - lay.col_w, |c| c.rect.left());
        p.text(at(Pos2::new(left_x, LABEL_H / 2.0)), Align2::LEFT_CENTER, ids.0, label_font.clone(), pal.line_no);
        p.text(at(Pos2::new(right_x, LABEL_H / 2.0)), Align2::LEFT_CENTER, ids.1, label_font, pal.line_no);

        // focused: the two cards and the moves between them stand out, the
        // rest is faded
        let shared = self.focus.map(|pair| Self::shared(lay, pair));
        let faded = |c: usize| shared.as_ref().is_some_and(|s| !s.contains(&c));
        // curves behind the cards, the selected and the hovered on top
        let hot = |c: usize| self.hovered == Some(c);
        let mut order: Vec<&Curve> = lay.curves.iter().collect();
        order.sort_by_key(|c| (!faded(c.change), self.selected == Some(c.change), hot(c.change)));
        for c in order {
            if faded(c.change) {
                let w = if hot(c.change) { 2.0 } else { 1.0 };
                p.add(CubicBezierShape::from_points_stroke(bezier(at(c.from), at(c.to)), false, Color32::TRANSPARENT, Stroke::new(w, pal.line_no.gamma_multiply(if hot(c.change) { 0.5 } else { 0.18 }))));
                continue;
            }
            let selected = self.selected == Some(c.change);
            // with colours: each move in its own, a bit thicker
            let own = self.move_colour(c.change, pal);
            let (mut w, mut color) = match (selected, self.trace) {
                (true, _) => (3.0, own),
                (false, true) => (2.0, own.gamma_multiply(0.85)),
                (false, false) => (1.6, own.gamma_multiply(0.6)),
            };
            if hot(c.change) {
                w += 1.0;
                color = own;
            }
            p.add(CubicBezierShape::from_points_stroke(bezier(at(c.from), at(c.to)), false, Color32::TRANSPARENT, Stroke::new(w, color)));
        }

        let theme = crate::ui::theme::Colors::new(pal.dark);
        let card_bg = theme.raised;
        let card_border = theme.input_border;
        let selected_fg = if pal.dark { Color32::from_rgb(0xd8, 0xcc, 0xff) } else { Color32::from_rgb(0x5b, 0x21, 0xb6) };
        let moved_fg = if pal.dark { Color32::from_rgb(0xc4, 0xb5, 0xfd) } else { Color32::from_rgb(0x6d, 0x28, 0xd9) };
        let edited_fg = if pal.dark { Color32::from_rgb(0x79, 0xb8, 0xff) } else { Color32::from_rgb(0x09, 0x69, 0xda) };
        let code = FontId::monospace(12.5);
        let small = FontId::proportional(11.5);
        let show_numbers = width >= 700.0;
        for card in &lay.cards {
            let focused = self.focus.is_some_and(|f| f.contains(&card.key()));
            let mut cp = p.clone();
            if self.focus.is_some() && !focused {
                cp.multiply_opacity(0.3);
            }
            let p = &cp;
            let r = card.rect.translate(off);
            p.rect_filled(r, CornerRadius::same(6), card_bg);
            // header: file icon, name, badge (picked or hovered: the file)
            let head = Rect::from_min_size(r.min, Vec2::new(r.width(), HEAD_H));
            if self.hovered_file == Some((card.side, card.file)) {
                p.rect_filled(head, CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, pal.button_hover);
            }
            let icon = crate::ui::file_icons::for_path(&card.path, pal.dark);
            let hy = r.top() + HEAD_H / 2.0;
            p.text(Pos2::new(r.left() + 16.0, hy), Align2::CENTER_CENTER, icon.glyph.to_string(), crate::ui::file_icons::font(16.0), icon.color.unwrap_or(pal.fg));
            // the badge at the right, so a long folder can't push it out
            let mut title_right = head.right() - 8.0;
            if let Some(b) = card.badge {
                let color = if b == "new" { pal.sign_ins } else { pal.sign_del };
                let g = p.layout_no_wrap(b.to_string(), FontId::proportional(10.5), color);
                let br = Rect::from_min_size(Pos2::new(head.right() - g.size().x - 18.0, hy - 8.0), Vec2::new(g.size().x + 10.0, 16.0));
                p.rect_filled(br, 8.0, color.gamma_multiply(0.18));
                p.galley(Pos2::new(br.left() + 5.0, br.center().y - g.size().y / 2.0), g, color);
                title_right = br.left() - 6.0;
            }
            // the file name bold, then its folder smaller and dimmer
            let tp = p.with_clip_rect(Rect::from_min_max(head.min, Pos2::new(title_right, head.bottom())).intersect(p.clip_rect()));
            crate::diff::view::file_title(&tp, Pos2::new(r.left() + 28.0, hy), &card.path, 13.0, pal.fg, pal.header_fg);
            p.line_segment([Pos2::new(r.left(), r.top() + HEAD_H), Pos2::new(r.right(), r.top() + HEAD_H)], Stroke::new(1.0, card_border));
            let file = &map.files[card.file];
            let rows = if card.side == Side::Old { &file.old_rows } else { &file.new_rows };
            for row in &card.rows {
                let rr = row.rect.translate(off);
                let ent = &rows[row.index];
                let selected = self.selected == Some(row.change);
                if selected {
                    p.rect_filled(rr.shrink2(Vec2::new(1.0, 0.0)), 0.0, pal.mov_border.gamma_multiply(0.18));
                } else if hot(row.change) {
                    p.rect_filled(rr.shrink2(Vec2::new(1.0, 0.0)), 0.0, pal.button_hover);
                }
                // with colours: the move's colour down the row's edge, both ends
                if self.trace {
                    p.rect_filled(Rect::from_min_size(rr.min + Vec2::new(1.0, 3.0), Vec2::new(3.0, rr.height() - 6.0)), 1.5, self.move_colour(row.change, pal));
                }
                let x = rr.left() + 12.0;
                let fg = if selected { selected_fg } else { moved_fg };
                // the block's lines at the right: "14–25"
                let span = if ent.lines > 1 { format!("{}–{}", ent.line, ent.line + ent.lines - 1) } else { ent.line.to_string() };
                let num_w = if show_numbers { p.layout_no_wrap(span.clone(), small.clone(), pal.line_no).size().x + 20.0 } else { 8.0 };
                let clip = p.with_clip_rect(Rect::from_min_max(rr.min, Pos2::new(rr.right() - num_w, rr.bottom())).intersect(p.clip_rect()));
                let n = clip.text(Pos2::new(x, rr.center().y), Align2::LEFT_CENTER, &ent.name, code.clone(), fg);
                if selected {
                    // a bolder look for the selected name: draw it twice
                    clip.text(Pos2::new(x + 0.4, rr.center().y), Align2::LEFT_CENTER, &ent.name, code.clone(), fg);
                }
                // at the new end, what else happened to it than its move
                let kind = map.change(row.change).and_then(|c| c.kind.pill());
                if card.side == Side::New
                    && let Some(word) = kind.or(map.is_edited(row.change).then_some("edited"))
                {
                    let (fg, fill) = if kind.is_some() { (moved_fg, pal.mov_border.gamma_multiply(0.25)) } else { (edited_fg, pal.rep_word.gamma_multiply(0.18 / (pal.rep_word.a() as f32 / 255.0).max(0.1))) };
                    let g = clip.layout_no_wrap(word.into(), FontId::proportional(10.5), fg);
                    // always in sight: a long name goes under it
                    let left = (n.right() + 8.0).min(rr.right() - num_w - g.size().x - 14.0);
                    let pill = Rect::from_min_size(Pos2::new(left, rr.center().y - 8.0), Vec2::new(g.size().x + 10.0, 16.0));
                    clip.rect_filled(pill.expand(3.0), 0.0, card_bg);
                    if selected || hot(row.change) {
                        clip.rect_filled(pill.expand(3.0), 0.0, if selected { pal.mov_border.gamma_multiply(0.18) } else { pal.button_hover });
                    }
                    clip.rect_filled(pill, 8.0, fill);
                    clip.galley(Pos2::new(pill.left() + 5.0, pill.center().y - g.size().y / 2.0), g, fg);
                }
                if show_numbers {
                    p.text(Pos2::new(rr.right() - 12.0, rr.center().y), Align2::RIGHT_CENTER, span, small.clone(), pal.line_no);
                }
            }
            if let Some(m) = card.more {
                let mr = m.translate(off);
                p.text(Pos2::new(mr.left() + 12.0, mr.center().y), Align2::LEFT_CENTER, format!("+ {} more", card.hidden), small.clone(), pal.line_no);
            }
            let border = if focused { Stroke::new(1.5, pal.mov_border) } else { Stroke::new(1.0, card_border) };
            p.rect_stroke(r, CornerRadius::same(6), border, StrokeKind::Inside);
        }
    }

    /// Below the map: the selected move side by side.
    fn move_view_ui(&mut self, ui: &mut Ui, rect: Rect, pal: &Palette) {
        if self.selected.is_none() {
            self.move_view = None;
        } else if self.move_view.as_ref().map(|m| m.change) != self.selected {
            let mut next = self.selected.and_then(|c| super::move_view::MoveView::in_map(&self.views, &self.map, c));
            // another move between the same files: keep the place
            if let (Some(n), Some(prev)) = (&mut next, &self.move_view) {
                n.follow(prev);
            }
            self.move_view = next;
        }
        let nav = self.nav();
        let (trace, colour_of, dark, plain) = (self.trace, self.colour_of.clone(), pal.dark, pal.mov_border);
        let colour = move |c: usize| match (trace, colour_of.get(&c)) {
            (true, Some(&i)) => trace_colour(i, dark),
            _ => plain,
        };
        if let Some(m) = &mut self.move_view {
            if std::mem::take(&mut self.focus_move) {
                m.focused = true;
            }
            if let Some(c) = m.ui(ui, rect, self.font_size, nav, &colour) {
                self.select(c);
                ui.ctx().request_repaint();
            }
            return;
        }
        let p = ui.painter_at(rect);
        p.text(rect.center(), Align2::CENTER_CENTER, "Click a move to see it", FontId::proportional(13.0), pal.line_no);
    }

}

/// A revision label with its hash cut to 7 characters ("1a2b3c4d5e^" ->
/// "1a2b3c4^"); branch names stay.
pub fn short_label(label: &str) -> String {
    let hex = label.chars().take_while(|c| c.is_ascii_hexdigit()).count();
    if hex >= 10 { format!("{}{}", &label[..7], &label[hex..]) } else { label.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::analysis::tests::views_of;
    use crate::diff::map::tests::{B, KEEP, map};
    use crate::diff::map::{MapFile, MapRow};

    const C: &str = "int c(void)\n{\n    return 3;\n}\n";

    type Files = Vec<(&'static str, String)>;

    /// b() moves from a.c to b.c and is edited on the way.
    fn crc() -> (Files, Files) {
        (vec![("a.c", format!("{KEEP}\n{B}")), ("b.c", C.to_string())], vec![("a.c", KEEP.to_string()), ("b.c", format!("{C}\n{}", B.replace("0x1021", "POLY")))])
    }

    fn refs<'a>(v: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
        v.iter().map(|(p, t)| (*p, t.as_str())).collect()
    }

    #[test]
    fn rows_dont_overlap_and_curves_sit_on_card_edges() {
        let (old, new) = crc();
        let map = map(&refs(&old), &refs(&new));
        let lay = layout(&map, 1200.0, &HashSet::new(), None, None);
        let rows: Vec<&CardRow> = lay.cards.iter().flat_map(|c| &c.rows).collect();
        for (i, a) in rows.iter().enumerate() {
            for b in &rows[i + 1..] {
                assert!(!a.rect.intersects(b.rect.shrink(0.5)), "rows overlap: {a:?} {b:?}");
            }
        }
        for card in &lay.cards {
            for other in &lay.cards {
                if card.side == other.side && card.file != other.file {
                    assert!(!card.rect.intersects(other.rect), "cards overlap");
                }
            }
        }
        let moved = map.moves()[0];
        assert_eq!(lay.curves.len(), 1, "one curve: the move");
        let curve = &lay.curves[0];
        let (o, n) = (lay.row(Side::Old, moved).unwrap(), lay.row(Side::New, moved).unwrap());
        assert_eq!(curve.from, Pos2::new(o.rect.right(), o.rect.center().y));
        assert_eq!(curve.to, Pos2::new(n.rect.left(), n.rect.center().y));
        // the move leaves a.c and reaches b.c: each on one side only
        let sides = |p: &str| lay.cards.iter().filter(|c| c.path == p).map(|c| c.side).collect::<Vec<_>>();
        assert_eq!((sides("a.c"), sides("b.c")), (vec![Side::Old], vec![Side::New]));
    }

    #[test]
    fn only_files_code_moves_out_of_or_into_have_cards() {
        let (old, new) = crc();
        let (mut old, mut new) = (refs(&old), refs(&new));
        old.push(("z.c", KEEP));
        new.push(("z.c", C));
        let lay = layout(&map(&old, &new), 1200.0, &HashSet::new(), None, None);
        assert!(lay.cards.iter().all(|c| c.path != "z.c"), "z.c changed, but nothing moved in or out");
        assert!(lay.cards.iter().all(|c| !c.rows.is_empty()));
    }

    #[test]
    fn long_cards_are_capped_and_can_expand() {
        let row = |i: usize| MapRow { change: i, name: format!("block {i}"), line: i * 10 + 1, lines: 5 };
        let rows: Vec<MapRow> = (0..55).map(row).collect();
        let map = FileMap { files: vec![MapFile { old_path: Some("a.c".into()), new_path: Some("a.c".into()), status: "modified", old_rows: rows.clone(), new_rows: rows }], ..Default::default() };
        let lay = layout(&map, 1200.0, &HashSet::new(), None, None);
        let old = lay.cards.iter().find(|c| c.side == Side::Old).unwrap();
        assert_eq!((old.rows.len(), old.hidden), (CAP, 15));
        assert!(old.more.is_some());
        let all = layout(&map, 1200.0, &[(Side::Old, old.file)].into(), None, None);
        let old = all.cards.iter().find(|c| c.side == Side::Old).unwrap();
        assert_eq!((old.rows.len(), old.hidden), (55, 0));
    }

    #[test]
    fn aligned_cards_sit_level_and_nothing_overlaps() {
        let row = |change: usize| MapRow { change, name: format!("block {change}"), line: change * 10 + 1, lines: 5 };
        let file = |path: &str, old: Vec<MapRow>, new: Vec<MapRow>| MapFile { old_path: Some(path.into()), new_path: Some(path.into()), status: "modified", old_rows: old, new_rows: new };
        // before: x.c (3 moves out), y.c (1); after: z.c (y.c's move), w.c
        let map = FileMap { files: vec![file("x.c", (0..3).map(row).collect(), vec![]), file("y.c", vec![row(3)], vec![]), file("z.c", vec![], vec![row(3)]), file("w.c", vec![], vec![row(0)])], ..Default::default() };
        let top = |l: &MapLayout, k: CardKey| l.cards.iter().find(|c| c.key() == k).unwrap().rect.top();
        let (y, z, w) = ((Side::Old, 1), (Side::New, 2), (Side::New, 3));
        let plain = layout(&map, 1200.0, &HashSet::new(), None, None);
        assert!(top(&plain, z) < top(&plain, y), "z.c starts higher");
        let lay = layout(&map, 1200.0, &HashSet::new(), Some([y, z]), None);
        assert_eq!(top(&lay, y), top(&lay, z), "level");
        assert_eq!(top(&lay, y), top(&plain, y), "the lower card stays");
        assert!(top(&lay, w) > top(&lay, z), "the cards under z.c went down with it");
        for card in &lay.cards {
            for other in lay.cards.iter().filter(|o| o.side == card.side && o.file != card.file) {
                assert!(!card.rect.intersects(other.rect), "cards overlap");
            }
            assert!(card.rect.bottom() <= lay.height);
        }
        // the other way round: the same
        let back = layout(&map, 1200.0, &HashSet::new(), Some([z, y]), None);
        assert_eq!(top(&back, y), top(&back, z));
        // y.c's partner is z.c only; x.c's is w.c
        let keys = |k| FileMapView::partners(&plain, k).iter().map(|c| c.key()).collect::<Vec<_>>();
        assert_eq!(keys(y), [z]);
        assert_eq!(keys((Side::Old, 0)), [w]);
    }

    #[test]
    fn a_focused_row_sits_level_with_its_other_end() {
        let row = |change: usize| MapRow { change, name: format!("block {change}"), line: change * 10 + 1, lines: 5 };
        let file = |path: &str, old: Vec<MapRow>, new: Vec<MapRow>| MapFile { old_path: Some(path.into()), new_path: Some(path.into()), status: "modified", old_rows: old, new_rows: new };
        // x.c's third row goes to z.c's first: level, the cards' tops aren't
        let map = FileMap { files: vec![file("x.c", (0..3).map(row).collect(), vec![]), file("z.c", vec![], vec![row(2), row(7)])], ..Default::default() };
        let (x, z) = ((Side::Old, 0), (Side::New, 1));
        let lay = layout(&map, 1200.0, &HashSet::new(), Some([x, z]), Some(2));
        let r = |side| lay.cards.iter().filter(|c| c.side == side).flat_map(|c| &c.rows).find(|r| r.change == 2).unwrap().rect.top();
        assert_eq!(r(Side::Old), r(Side::New), "the two ends of the move level");
        let top = |k: CardKey| lay.cards.iter().find(|c| c.key() == k).unwrap().rect.top();
        assert_eq!(top(x), LABEL_H, "the lower row's card stays");
        assert_eq!(top(z), LABEL_H + 2.0 * ROW_H, "the other went down");
        // a move only one card lists: their tops level, as without a row
        let lay = layout(&map, 1200.0, &HashSet::new(), Some([x, z]), Some(7));
        assert_eq!(lay.cards[0].rect.top(), lay.cards[1].rect.top());
    }

    #[test]
    fn focusing_two_cards_aligns_them_and_picks_a_move_between_them() {
        let (old, new) = crc();
        let v = Arc::new(views_of(&refs(&old), &refs(&new)));
        let mut m = FileMapView::new(v.clone());
        m.selected = None;
        let lay = m.layout(1200.0);
        let a = lay.cards.iter().find(|c| c.path == "a.c").unwrap().key();
        let b = lay.cards.iter().find(|c| c.path == "b.c").unwrap().key();
        assert_eq!(FileMapView::shared(&lay, [a, b]), [0].into());
        m.focus_on([a, b], 1200.0, None, None);
        assert_eq!((m.focus, m.selected), (Some([a, b]), Some(0)));
        let lay = m.layout(1200.0);
        let top = |k| lay.cards.iter().find(|c| c.key() == k).unwrap().rect.top();
        assert_eq!(top(a), top(b), "level");
        m.clear_focus();
        assert_eq!(m.focus, None);
    }

    #[test]
    fn filtering_out_the_picked_move_picks_a_shown_one() {
        let (old, new) = crc();
        let v = Arc::new(views_of(&refs(&old), &refs(&new)));
        let mut m = FileMapView::new(v);
        assert_eq!(m.selected, Some(0));
        m.filters.text = "nothing like it".into();
        m.refilter();
        assert_eq!((m.selected, m.layout(1200.0).cards.len()), (None, 0), "no move left: no cards");
        m.filters = Filters::default();
        m.refilter();
        assert_eq!(m.selected, Some(0));
        assert_eq!(m.layout(1200.0).cards.len(), 2);
    }

    #[test]
    fn it_opens_on_the_first_move_and_a_header_picks_a_move_of_its_file() {
        let (old, new) = crc();
        let v = Arc::new(views_of(&refs(&old), &refs(&new)));
        let mut m = FileMapView::new(v.clone());
        assert_eq!(m.selected, Some(0));
        m.selected = None;
        let b = v.map.files.iter().position(|f| f.new_path.as_deref() == Some("b.c")).unwrap();
        m.select_file(Side::New, b);
        assert_eq!(m.selected, Some(0), "b.c's header: the move into it");
        m.selected = None;
        m.select_file(Side::Old, b);
        assert_eq!(m.selected, None, "no move leaves b.c");
    }

    #[test]
    fn without_moves_nothing_is_picked() {
        let v = Arc::new(views_of(&[("a.c", B)], &[("a.c", &B.replace("0x1021", "POLY"))]));
        let m = FileMapView::new(v.clone());
        assert_eq!(m.selected, None);
        assert!(layout(&v.map, 1200.0, &HashSet::new(), None, None).cards.is_empty());
    }

    #[test]
    fn colour_each_move_tells_neighbours_apart() {
        let f = |n: &str| format!("int {n}(int a)\n{{\n    int {n}_x = a * 3;\n    return {n}_x + 1;\n}}\n\n");
        let old: String = ["one", "two", "three", "four"].iter().map(|n| f(n)).collect();
        let new: String = ["four", "three", "two", "one"].iter().map(|n| f(n)).collect();
        let v = Arc::new(views_of(&[("a.c", &old)], &[("a.c", &new)]));
        let mut m = FileMapView::new(v.clone());
        let moves = v.map.moves();
        assert!(moves.len() >= 2, "a reorder is moves: {moves:?}");
        let pal = Palette::new(true);
        assert!(moves.iter().all(|&c| m.move_colour(c, &pal) == pal.mov_border), "off: all purple");
        m.press("t");
        assert!(m.trace);
        let colours: Vec<Color32> = moves.iter().map(|&c| m.move_colour(c, &pal)).collect();
        assert!(colours.windows(2).all(|w| w[0] != w[1]), "neighbours differ: {colours:?}");
        assert_eq!(colours[0], pal.mov_border, "the first keeps the usual purple");
        m.press("t");
        assert!(!m.trace);
    }

    #[test]
    fn labels_keep_their_suffix() {
        assert_eq!(short_label("478248ba12^"), "478248b^");
        assert_eq!(short_label("478248ba12"), "478248b");
        assert_eq!(short_label("main"), "main");
    }

    #[test]
    fn curve_hit_test_finds_points_on_the_curve() {
        let (a, b) = (Pos2::new(0.0, 0.0), Pos2::new(200.0, 100.0));
        assert!(distance_to_curve(Pos2::new(100.0, 50.0), a, b) < 1.0);
        assert!(distance_to_curve(Pos2::new(100.0, 0.0), a, b) > 4.0);
    }
}
