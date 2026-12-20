//! The Code movement tab: a file's diff, side by side like the Diff tab,
//! with the code that moved outlined in purple and joined across the gap
//! between the panes by ribbons. Where the removed code was split in two
//! (or more) hunks and came back as one, the ribbon is one band at that
//! hunk that splits towards the removed ones. Click a ribbon and the old
//! pane slides so the code sits side by side with where it went; click it
//! again (or Esc) and the panes are level again.
//!
//! What the ribbons cover is a pure function of the moves and the file's
//! diff ([`ends`]); drawing maps it onto the rows the diff drew.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{self, Align2, Color32, FontId, Mesh, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, epaint::CubicBezierShape};
use super::model::FileView;

use super::analysis::Views;
use super::map::{FileMap, MapChange};
use super::view::{DiffKind, DiffView, Palette};

/// The bar above the diff (title, the picked move).
const BAR_H: f32 = 36.0;
/// Room between the panes, for the ribbons.
pub const RIBBON_GAP: f32 = 96.0;
const PAD: f32 = 16.0;
const OLD: usize = 0;
const NEW: usize = 1;
/// How long the old pane takes to slide into place (seconds).
const SLIDE: f32 = 0.25;

/// What the tab asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum MapRequest {
    /// open `path` in the Diff tab at `line` (0-based) of `side` (0 old, 1 new)
    Open { path: String, side: usize, line: usize },
}

/// One end of a move in a file's diff: the hunk it's outlined with, and
/// the part of it its ribbon covers (0-based lines of that side, end
/// exclusive). Moves that end in one hunk share it: their branches split
/// the hunk between them, so together they meet it as one band.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    pub change: usize,
    /// 0 old, 1 new
    pub side: usize,
    pub hunk: [usize; 2],
    pub branch: [usize; 2],
}

/// A move's end before grouping: (move, its lines, the hunk around them).
type Loose = (usize, [usize; 2], [usize; 2]);

/// The ends of the moves in the diff `view` of one file.
pub fn ends(map: &FileMap, view: &FileView) -> Vec<End> {
    let mut out = Vec::new();
    for side in [OLD, NEW] {
        let Some(path) = (if side == OLD { &view.old_path } else { &view.new_path }) else { continue };
        let runs = super::highlight::changed_runs(view, side);
        // each end with the hunks it overlaps
        let mut here: Vec<Loose> = map
            .changes
            .iter()
            .filter_map(|c| {
                let s = if side == OLD { &c.old } else { &c.new };
                (s.file == *path && s.end > s.start).then_some((c.id, [s.start, s.end]))
            })
            .map(|(id, r)| {
                let hunk = runs.iter().filter(|h| h[0] < r[1] && r[0] < h[1]).fold(r, |a, h| [a[0].min(h[0]), a[1].max(h[1])]);
                (id, r, hunk)
            })
            .collect();
        here.sort_by_key(|e| (e.2[0], e.1[0]));
        // ends whose hunks overlap are one group, one hunk
        let mut groups: Vec<Vec<Loose>> = Vec::new();
        for e in here {
            match groups.last_mut() {
                Some(g) if g.iter().any(|x| x.2[1] > e.2[0]) => g.push(e),
                _ => groups.push(vec![e]),
            }
        }
        for mut g in groups {
            let hunk = g.iter().fold(g[0].2, |a, x| [a[0].min(x.2[0]), a[1].max(x.2[1])]);
            g.sort_by_key(|x| x.1[0]);
            // the hunk cut between neighbours, halfway across the lines
            // between them
            let mut from = hunk[0];
            for i in 0..g.len() {
                let to = match g.get(i + 1) {
                    Some(next) => (g[i].1[1] + next.1[0]).div_ceil(2).clamp(from + 1, hunk[1]),
                    None => hunk[1],
                };
                out.push(End { change: g[i].0, side, hunk, branch: [from, to.max(from + 1)] });
                from = to;
            }
        }
    }
    out
}

/// Points along a ribbon's edge from `a` (old pane) to `b` (new pane),
/// flat at both ends.
fn edge(a: Pos2, b: Pos2) -> [Pos2; 4] {
    let mx = (b.x - a.x) / 2.0;
    [a, Pos2::new(a.x + mx, a.y), Pos2::new(b.x - mx, b.y), b]
}

/// A cubic Bézier at `t`.
fn at(p: &[Pos2; 4], t: f32) -> Pos2 {
    let u = 1.0 - t;
    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    Pos2::new(p.iter().zip(w).map(|(q, w)| q.x * w).sum(), p.iter().zip(w).map(|(q, w)| q.y * w).sum())
}

/// A ribbon: its top and bottom edges, old end to new end.
#[derive(Clone, Copy, Debug)]
struct Ribbon {
    change: usize,
    top: [Pos2; 4],
    bottom: [Pos2; 4],
}

impl Ribbon {
    /// `old`, `new`: (x, top, bottom) of each end.
    fn new(change: usize, old: (f32, f32, f32), new: (f32, f32, f32)) -> Self {
        Self { change, top: edge(Pos2::new(old.0, old.1), Pos2::new(new.0, new.1)), bottom: edge(Pos2::new(old.0, old.2), Pos2::new(new.0, new.2)) }
    }

    /// The pointer is on the band.
    fn contains(&self, p: Pos2) -> bool {
        if p.x < self.top[0].x || p.x > self.top[3].x {
            return false;
        }
        // the edges' points nearest to p's x
        let near = |e: &[Pos2; 4]| (0..=32).map(|i| at(e, i as f32 / 32.0)).min_by(|a, b| (a.x - p.x).abs().total_cmp(&(b.x - p.x).abs())).unwrap();
        let (t, b) = (near(&self.top), near(&self.bottom));
        p.y >= t.y.min(b.y) - 2.0 && p.y <= t.y.max(b.y) + 2.0
    }

    fn paint(&self, p: &egui::Painter, fill: Color32, line: Stroke) {
        const N: u32 = 32;
        let mut mesh = Mesh::default();
        for i in 0..=N {
            let t = i as f32 / N as f32;
            mesh.colored_vertex(at(&self.top, t), fill);
            mesh.colored_vertex(at(&self.bottom, t), fill);
            if i > 0 {
                let k = 2 * i;
                mesh.add_triangle(k - 2, k - 1, k);
                mesh.add_triangle(k - 1, k, k + 1);
            }
        }
        p.add(Shape::mesh(mesh));
        for e in [self.top, self.bottom] {
            p.add(CubicBezierShape::from_points_stroke(e, false, Color32::TRANSPARENT, line));
        }
    }
}

pub struct FileMapView {
    pub views: Arc<Views>,
    /// the picked move
    pub selected: Option<usize>,
    /// the old pane slid to set the picked move side by side
    pub aligned: bool,
    hovered: Option<usize>,
    /// the shown file's diff (index into `views.files`), and its moves' ends
    diff: Option<(usize, DiffView, Vec<End>)>,
    /// bring the picked move into view next frame
    reveal: bool,
    requests: Vec<MapRequest>,
    /// the code's size (the editor font)
    pub font_size: f32,
    /// Vim keys: ]m / [m; else F8 / Shift+F8
    pub vim: bool,
    /// the first key of `]m` / `[m`
    pending: Option<char>,
    /// "Colour each move": every move in its own colour (the app keeps it
    /// in the settings)
    pub trace: bool,
    /// each move's colour index (its place in `moves()`)
    colour_of: HashMap<usize, usize>,
}

/// Colours for "Colour each move", told apart on both themes and from the
/// diff's red and green; the first is the moves' usual purple.
fn trace_colour(i: usize, dark: bool) -> Color32 {
    const DARK: [u32; 8] = [0xa78bfa, 0x60a5fa, 0xfbbf24, 0xf472b6, 0x22d3ee, 0xfb923c, 0xa3e635, 0xe879f9];
    const LIGHT: [u32; 8] = [0x7c3aed, 0x2563eb, 0xb45309, 0xdb2777, 0x0891b2, 0xea580c, 0x4d7c0f, 0xc026d3];
    let c = if dark { DARK[i % 8] } else { LIGHT[i % 8] };
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// "5–22" (1-based) or "5".
fn lines_label(start: usize, end: usize) -> String {
    if end > start + 1 { format!("{}–{}", start + 1, end) } else { format!("{}", start + 1) }
}

/// "link.c:5–22 → 34–51", or "a.c:5–22 → b.c:6–11" across files.
fn route(c: &MapChange) -> String {
    let (o, n) = (&c.old, &c.new);
    if o.file == n.file {
        format!("{}:{} → {}", o.file, lines_label(o.start, o.end), lines_label(n.start, n.end))
    } else {
        format!("{}:{} → {}:{}", o.file, lines_label(o.start, o.end), n.file, lines_label(n.start, n.end))
    }
}

impl FileMapView {
    pub fn new(views: Arc<Views>) -> Self {
        let colour_of = views.map.moves().into_iter().enumerate().map(|(i, c)| (c, i)).collect();
        let mut v = Self { views, selected: None, aligned: false, hovered: None, diff: None, reveal: false, requests: Vec::new(), font_size: 13.0, vim: true, pending: None, trace: false, colour_of };
        if let Some(&first) = v.views.map.moves().first() {
            v.select(first, false);
        }
        v
    }

    pub fn take_requests(&mut self) -> Vec<MapRequest> {
        std::mem::take(&mut self.requests)
    }

    /// The shown file (index into `views.files`).
    pub fn file(&self) -> Option<usize> {
        self.diff.as_ref().map(|d| d.0)
    }

    /// The shown file has this path (old or new side).
    fn shows(&self, path: &str) -> bool {
        self.file().is_some_and(|i| {
            let v = &self.views.files[i];
            v.new_path.as_deref() == Some(path) || v.old_path.as_deref() == Some(path)
        })
    }

    /// Shows a file's diff (index into `views.files`).
    fn show(&mut self, idx: usize) {
        if self.file() == Some(idx) {
            return;
        }
        let Some(view) = self.views.files.get(idx) else { return };
        let ends = ends(&self.views.map, view);
        let d = DiffView::new(self.views.clone(), idx, DiffKind::Commit, None);
        self.diff = Some((idx, d, ends));
    }

    /// Picks a move and shows it: in the file it went to (else the one it
    /// left), side by side if `align`.
    pub fn select(&mut self, change: usize, align: bool) {
        let Some(c) = self.views.map.change(change) else { return };
        let (new_file, old_file) = (c.new.file.clone(), c.old.file.clone());
        if !self.shows(&new_file)
            && let Some(idx) = self.views.find(&new_file).or_else(|| self.views.find(&old_file))
        {
            self.show(idx);
        }
        self.selected = Some(change);
        self.aligned = align;
        self.reveal = true;
    }

    /// Clicked a ribbon: pick it side by side, or put a picked one back.
    fn toggle(&mut self, change: usize) {
        if self.selected == Some(change) && self.aligned {
            self.aligned = false;
        } else {
            self.select(change, true);
        }
    }

    /// Clicked the half ribbon of a move to or from another file, picked
    /// already: show that other file.
    fn go_across(&mut self, change: usize) {
        let Some(c) = self.views.map.change(change) else { return };
        let other = if self.shows(&c.new.file) { c.old.file.clone() } else { c.new.file.clone() };
        if let Some(idx) = self.views.find(&other) {
            self.show(idx);
            self.reveal = true;
        }
    }

    /// A move's colour: its own with "Colour each move", else the purple.
    fn move_colour(&self, change: usize, pal: &Palette) -> Color32 {
        match (self.trace, self.colour_of.get(&change)) {
            (true, Some(&i)) => trace_colour(i, pal.dark),
            _ => pal.mov_border,
        }
    }

    /// The picked move's place among the moves (1-based) and their count.
    pub fn nav(&self) -> (usize, usize) {
        let moves = self.views.map.moves();
        (self.selected.and_then(|s| moves.iter().position(|&m| m == s)).map_or(0, |i| i + 1), moves.len())
    }

    /// Picks the next move (or the previous one), wrapping around, side by
    /// side.
    pub fn next_move(&mut self, back: bool) {
        let moves = self.views.map.moves();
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
        self.select(moves[i], true);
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
                (i, n) => format!("Move {i} of {n}"),
            },
            hints: if self.vim { "]m [m · click a ribbon: side by side · Esc level · t colours · Enter open" } else { "F8 next move · click a ribbon: side by side · Esc level · Enter open" },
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
                    egui::Key::Escape => {
                        self.pending = None;
                        self.aligned = false;
                    }
                    egui::Key::Enter => {
                        if let Some(c) = self.selected {
                            self.open(c);
                        }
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
                _ => {}
            }
        }
    }

    /// Asks to open a move's new place in the Diff tab.
    pub fn open(&mut self, change: usize) {
        let Some(c) = self.views.map.change(change) else { return };
        self.requests.push(MapRequest::Open { path: c.new.file.clone(), side: NEW, line: c.new.start });
    }

    /// `focused`: the tab has keyboard focus (keys go to it).
    pub fn ui(&mut self, ui: &mut Ui, focused: bool) {
        if focused {
            self.keys(ui);
        }
        let rect = ui.available_rect_before_wrap();
        let id = ui.scope_id().with("code-movement");
        let pal = Palette::new(ui.visuals().dark_mode);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, pal.bg);
        if self.views.map.changes.is_empty() {
            painter.text(rect.center(), Align2::CENTER_CENTER, "No code moved in this commit", FontId::proportional(13.0), pal.line_no);
            return;
        }
        let bar = Rect::from_min_size(rect.min, Vec2::new(rect.width(), BAR_H));
        self.draw_bar(ui, &painter, bar, &pal, id);

        let body = Rect::from_min_max(Pos2::new(rect.left(), bar.bottom()), rect.max);
        let (trace, font_size, vim, selected, aligned) = (self.trace, self.font_size, self.vim, self.selected, self.aligned);
        let colours: HashMap<usize, Color32> = self.views.map.changes.iter().map(|c| (c.id, self.move_colour(c.id, &pal))).collect();
        let picked = selected.and_then(|c| self.views.map.change(c).cloned());
        let reveal = std::mem::take(&mut self.reveal);
        let views = self.views.clone();
        let Some((_, d, ends)) = &mut self.diff else { return };
        let has = |c: usize, side: usize| ends.iter().any(|e| e.change == c && e.side == side);
        d.gap = RIBBON_GAP;
        d.font_size = font_size;
        d.set_vim(vim);
        // the old pane slides to the picked move (when side by side, both
        // ends here)
        let target = match (&picked, aligned, d.geometry()) {
            (Some(c), true, Some(g)) if has(c.id, OLD) && has(c.id, NEW) => match (d.row_of(OLD, c.old.start), d.row_of(NEW, c.new.start)) {
                (Some(ro), Some(rn)) => (ro as f32 - rn as f32) * g.rh,
                _ => 0.0,
            },
            _ => 0.0,
        };
        d.old_shift = ui.ctx().animate_value_with_time(id.with("slide"), target, SLIDE);
        // a move picked: both its ends in view if they fit (side by side,
        // the old end is level with the new one: the new end will do)
        if reveal && let Some(c) = &picked {
            let rows = |side: usize, s: &super::map::Span| if has(c.id, side) { d.row_of(side, s.start).zip(d.row_of(side, s.end.saturating_sub(1))) } else { None };
            let (o, n) = (rows(OLD, &c.old).filter(|_| !aligned), rows(NEW, &c.new));
            if let Some((first, last)) = [o, n].into_iter().flatten().reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))) {
                d.reveal_rows(first, last, n.or(o).map_or(first, |r| r.0));
            }
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(body).id_salt("code-movement-diff"), |ui| {
            ui.set_clip_rect(body.intersect(ui.clip_rect()));
            d.ui(ui);
        });
        let _ = d.take_requests(); // read-only

        // the outlines and ribbons over it
        let Some(g) = d.geometry() else { return };
        let d = &*d;
        let span = |side: usize, r: [usize; 2]| -> Option<(f32, f32)> { Some((d.line_y(side, r[0])?, d.line_y(side, r[1] - 1)? + g.rh)) };
        let end_span = |c: usize, side: usize| ends.iter().find(|e| e.change == c && e.side == side).and_then(|e| span(side, e.branch));
        let (x_old, x_new) = (g.pane_x[OLD] + g.pane_w, g.pane_x[NEW]);
        let mid = (x_old + x_new) / 2.0;
        let mut ribbons: Vec<Ribbon> = Vec::new();
        for c in &views.map.changes {
            let half = |(t, b): (f32, f32)| ((t + b) / 2.0 - 6.0, (t + b) / 2.0 + 6.0);
            match (end_span(c.id, OLD), end_span(c.id, NEW)) {
                (Some(o), Some(n)) => ribbons.push(Ribbon::new(c.id, (x_old, o.0, o.1), (x_new, n.0, n.1))),
                // to or from another file: half a ribbon, to the middle
                (Some(o), None) => ribbons.push(Ribbon::new(c.id, (x_old, o.0, o.1), (mid, half(o).0, half(o).1))),
                (None, Some(n)) => ribbons.push(Ribbon::new(c.id, (mid, half(n).0, half(n).1), (x_new, n.0, n.1))),
                (None, None) => {}
            }
        }
        // hover and click, over the gap
        let gap = Rect::from_min_max(Pos2::new(x_old, g.body.top()), Pos2::new(x_new, g.body.bottom()));
        let resp = ui.interact(gap, id.with("ribbons"), Sense::click());
        let hovered = resp.hover_pos().and_then(|p| ribbons.iter().rev().find(|r| r.contains(p)).map(|r| r.change));
        let p = ui.painter_at(g.body);
        let hot = |c: usize| selected == Some(c) || hovered == Some(c);
        // the hunks, outlined; the picked move's brighter
        let mut outlined: Vec<(usize, [usize; 2], bool, Color32)> = Vec::new();
        for e in ends.iter() {
            match outlined.iter_mut().find(|o| o.0 == e.side && o.1 == e.hunk) {
                Some(o) => o.2 |= hot(e.change),
                None => outlined.push((e.side, e.hunk, hot(e.change), colours[&e.change])),
            }
        }
        for (side, hunk, lit, colour) in outlined {
            if let Some((top, bottom)) = span(side, hunk) {
                let r = Rect::from_min_max(Pos2::new(g.pane_x[side] + 1.0, top), Pos2::new(g.pane_x[side] + g.pane_w - 1.0, bottom));
                p.rect_stroke(r, 3.0, Stroke::new(if lit { 2.0 } else { 1.4 }, if lit { colour } else { colour.gamma_multiply(0.75) }), StrokeKind::Inside);
            }
        }
        // the ribbons, the picked and hovered ones on top
        let mut order: Vec<&Ribbon> = ribbons.iter().collect();
        order.sort_by_key(|r| (selected == Some(r.change), hovered == Some(r.change)));
        for r in order {
            let colour = colours[&r.change];
            let (fill, line) = match (selected == Some(r.change), hovered == Some(r.change)) {
                (true, _) => (colour.gamma_multiply(0.45), Stroke::new(1.6, colour)),
                (false, true) => (colour.gamma_multiply(0.35), Stroke::new(1.4, colour)),
                (false, false) => (colour.gamma_multiply(if trace { 0.28 } else { 0.2 }), Stroke::new(1.0, colour.gamma_multiply(0.7))),
            };
            r.paint(&p, fill, line);
        }
        // the other file of a move across files, named in the middle
        for c in &views.map.changes {
            let (o, n) = (has(c.id, OLD), has(c.id, NEW));
            if o == n {
                continue;
            }
            let (other, here) = if o { (&c.new.file, OLD) } else { (&c.old.file, NEW) };
            let Some(y) = end_span(c.id, here).map(|(t, b)| (t + b) / 2.0) else { continue };
            let name = other.rsplit('/').next().unwrap_or(other);
            let text = if o { format!("→ {name}") } else { format!("{name} →") };
            let colour = colours[&c.id];
            let galley = p.layout_no_wrap(text, FontId::proportional(10.5), colour);
            let chip = Rect::from_center_size(Pos2::new(mid, y), galley.size() + Vec2::new(8.0, 4.0)).intersect(gap.shrink2(Vec2::new(2.0, 0.0)));
            p.rect_filled(chip, 4.0, pal.bg);
            p.rect_stroke(chip, 4.0, Stroke::new(1.0, colour), StrokeKind::Inside);
            p.with_clip_rect(chip).galley(Pos2::new(chip.left() + 4.0, chip.center().y - galley.size().y / 2.0), galley, colour);
        }
        self.hovered = hovered;
        if let Some(c) = hovered
            && let Some(ch) = views.map.change(c)
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            let what = ch.what.as_deref().unwrap_or(&ch.new.name);
            let edited = if views.map.is_edited(c) { " · edited on the way" } else { "" };
            let click = match (ch.old.file != ch.new.file, self.selected == Some(c)) {
                (true, true) => "Click: open the other file",
                _ if self.selected == Some(c) && self.aligned => "Click: level the panes again",
                _ => "Click: side by side",
            };
            resp.clone().on_hover_text_at_pointer(format!("{what}\n{}{edited}\n{click}", route(ch)));
        }
        if resp.clicked()
            && let Some(c) = hovered
        {
            let across = views.map.change(c).is_some_and(|ch| ch.old.file != ch.new.file);
            if across && self.selected == Some(c) { self.go_across(c) } else { self.toggle(c) }
        }
    }

    /// The bar: the title, the picked move (what, where), its place among
    /// the moves, and "Colour each move".
    fn draw_bar(&mut self, ui: &Ui, p: &egui::Painter, bar: Rect, pal: &Palette, id: egui::Id) {
        p.rect_filled(bar, 0.0, pal.header);
        p.line_segment([bar.left_bottom(), bar.right_bottom()], Stroke::new(1.0, pal.border));
        let cy = bar.center().y;
        let title = p.text(Pos2::new(bar.left() + PAD, cy), Align2::LEFT_CENTER, "Code movement", FontId::proportional(14.0), pal.fg);
        // right: "Move 1 of 2", then "Colour each move" (two moves or more)
        let mut right = bar.right() - PAD;
        let (i, n) = self.nav();
        let nav = if n > 1 { format!("Move {i} of {n} · ]m next") } else { format!("Move {i} of {n}") };
        let t = p.text(Pos2::new(right, cy), Align2::RIGHT_CENTER, nav, FontId::proportional(12.0), pal.line_no);
        right = t.left() - 14.0;
        if n >= 2 {
            let label = "Colour each move";
            let g = p.layout_no_wrap(label.into(), FontId::proportional(12.0), pal.fg);
            let w = g.size().x + 34.0;
            let r = Rect::from_min_size(Pos2::new(right - w, cy - 11.0), Vec2::new(w, 22.0));
            let resp = ui.interact(r, id.with("trace"), Sense::click()).on_hover_text("Give every move its own colour (t)");
            if resp.clicked() {
                self.trace = !self.trace;
            }
            let on = self.trace;
            p.rect_filled(r, 11.0, if on { pal.mov_border.gamma_multiply(0.22) } else if resp.hovered() { pal.button_hover } else { Color32::TRANSPARENT });
            p.rect_stroke(r, 11.0, Stroke::new(1.0, if on { pal.mov_border } else { pal.border }), StrokeKind::Inside);
            for k in 0..3 {
                p.circle_filled(Pos2::new(r.left() + 10.0 + k as f32 * 5.0, r.center().y), 2.6, if on { trace_colour(k, pal.dark) } else { pal.line_no });
            }
            p.galley(Pos2::new(r.left() + 26.0, r.center().y - g.size().y / 2.0), g, if on { pal.fg } else { pal.line_no });
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            right = r.left() - 14.0;
        }
        // middle: the picked move, cut short of the right side
        let Some(c) = self.selected.and_then(|c| self.views.map.change(c)) else { return };
        let clip = p.with_clip_rect(Rect::from_min_max(Pos2::new(title.right(), bar.top()), Pos2::new(right, bar.bottom())).intersect(p.clip_rect()));
        let colour = self.move_colour(c.id, pal);
        let mut x = title.right() + 16.0;
        let chips: Vec<&str> = [Some("⇄ Moved"), self.views.map.is_edited(c.id).then_some("edited"), self.aligned.then_some("side by side")].into_iter().flatten().collect();
        for chip in chips {
            let g = clip.layout_no_wrap(chip.to_string(), FontId::proportional(11.5), colour);
            let cr = Rect::from_min_size(Pos2::new(x, cy - 10.0), Vec2::new(g.size().x + 12.0, 20.0));
            clip.rect_filled(cr, 4.0, colour.gamma_multiply(0.18));
            clip.rect_stroke(cr, 4.0, Stroke::new(1.0, colour.gamma_multiply(0.5)), StrokeKind::Inside);
            clip.galley(Pos2::new(cr.left() + 6.0, cy - g.size().y / 2.0), g, colour);
            x = cr.right() + 6.0;
        }
        let what = c.what.clone().unwrap_or_else(|| c.new.name.clone());
        let w = clip.text(Pos2::new(x + 4.0, cy), Align2::LEFT_CENTER, what, FontId::monospace(12.5), pal.fg);
        clip.text(Pos2::new(w.right() + 12.0, cy), Align2::LEFT_CENTER, route(c), FontId::proportional(12.0), pal.line_no);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::analysis::tests::views_of;

    /// The functions of the suite's case 13 (tree-diff-test-suite,
    /// c/13-functions-sorted), reordered: git's diff (histogram) keeps
    /// link_send, link_stats and link_reset, and link_init and link_recv
    /// go up to the top. The removed code is two hunks, the added one hunk.
    fn sorted() -> Views {
        let head = "#include <stdint.h>\n#include <string.h>\n#include \"proto.h\"";
        let send = "int link_send(struct link *l, const uint8_t *buf, size_t len)\n{\n    if (l->state != LINK_IDLE) {\n        return -EBUSY;\n    }\n    l->state = LINK_SENDING;\n    int written = uart_write(l->port, buf, len);\n    l->state = LINK_IDLE;\n    return written == (int)len ? 0 : -EIO;\n}";
        let stats = "void link_stats(const struct link *l, struct link_stats *out)\n{\n    out->errors = l->errors;\n    out->sent = l->sent_frames;\n    out->received = l->received_frames;\n    out->state = l->state;\n}";
        let init = "void link_init(struct link *l, const struct link_config *cfg)\n{\n    memset(l, 0, sizeof(*l));\n    l->baud = cfg->baud;\n    l->timeout_ms = cfg->timeout_ms;\n    l->retries = cfg->retries ? cfg->retries : 3;\n    l->state = LINK_IDLE;\n}";
        let reset = "void link_reset(struct link *l)\n{\n    uart_flush(l->port);\n    l->state = LINK_IDLE;\n    l->errors = 0;\n}";
        let recv = "int link_recv(struct link *l, uint8_t *buf, size_t cap)\n{\n    size_t got = 0;\n    uint32_t start = clock_ms();\n    while (got < cap && clock_ms() - start < l->timeout_ms) {\n        int c = uart_getc(l->port);\n        if (c >= 0) {\n            buf[got++] = (uint8_t)c;\n        }\n    }\n    return (int)got;\n}";
        let old = [head, send, stats, init, reset, recv].join("\n\n") + "\n";
        let new = [head, init, recv, send, stats, reset].join("\n\n") + "\n";
        views_of(&[("link.c", &old)], &[("link.c", &new)])
    }

    #[test]
    fn two_removed_hunks_meet_the_added_one_as_one_band() {
        let v = sorted();
        assert_eq!(v.map.changes.len(), 2, "{:?}", v.map.changes);
        let e = ends(&v.map, &v.files[0]);
        let (old, new): (Vec<&End>, Vec<&End>) = e.iter().partition(|e| e.side == OLD);
        // left: one outlined hunk per removed block
        assert_eq!(old.len(), 2);
        assert_ne!(old[0].hunk, old[1].hunk);
        // right: both in one hunk, which their branches split without gap
        assert_eq!(new.len(), 2);
        assert_eq!(new[0].hunk, new[1].hunk);
        let mut b: Vec<[usize; 2]> = new.iter().map(|e| e.branch).collect();
        b.sort();
        assert_eq!((b[0][0], b[0][1], b[1][1]), (new[0].hunk[0], b[1][0], new[0].hunk[1]), "{b:?}");
        // each branch holds its own move's lines
        for e in &new {
            let c = v.map.change(e.change).unwrap();
            assert!(e.branch[0] <= c.new.start && c.new.end <= e.branch[1], "{e:?} {c:?}");
        }
        // tree-sitter named them from the blocks alone
        let mut what: Vec<String> = v.map.changes.iter().filter_map(|c| c.what.clone()).collect();
        what.sort();
        assert_eq!(what, ["link_init", "link_recv"]);
    }

    #[test]
    fn a_ribbon_click_sets_the_move_side_by_side_and_back() {
        let v = Arc::new(sorted());
        let mut m = FileMapView::new(v.clone());
        assert_eq!((m.selected, m.aligned, m.file()), (Some(0), false, Some(0)));
        m.toggle(1);
        assert_eq!((m.selected, m.aligned), (Some(1), true));
        m.toggle(1);
        assert_eq!((m.selected, m.aligned), (Some(1), false), "the same ribbon again: level");
        m.next_move(false);
        assert_eq!((m.selected, m.aligned), (Some(0), true), "]m: the next one, side by side");
    }

    #[test]
    fn a_move_to_another_file_opens_where_it_went() {
        let b = "int b(int x)\n{\n    int y = x * 2;\n    y += 0x1021;\n    return y + 1;\n}\n";
        let keep = "int keep(int v)\n{\n    return v - 1;\n}\n";
        let (a_old, z_new) = (format!("{keep}\n{b}"), format!("int z;\n\n{b}"));
        let v = Arc::new(views_of(&[("a.c", &a_old), ("z.c", "int z;\n")], &[("a.c", keep), ("z.c", &z_new)]));
        let mut m = FileMapView::new(v.clone());
        assert_eq!(v.files[m.file().unwrap()].new_path.as_deref(), Some("z.c"));
        let e = ends(&v.map, &v.files[m.file().unwrap()]);
        assert_eq!(e.iter().map(|e| e.side).collect::<Vec<_>>(), [NEW], "only its new end is here");
        m.go_across(0);
        assert_eq!(v.files[m.file().unwrap()].new_path.as_deref(), Some("a.c"));
    }

    #[test]
    fn a_ribbon_is_hit_inside_its_band_only() {
        let r = Ribbon::new(0, (0.0, 0.0, 20.0), (100.0, 100.0, 120.0));
        assert!(r.contains(Pos2::new(50.0, 60.0)));
        assert!(!r.contains(Pos2::new(50.0, 10.0)));
        assert!(!r.contains(Pos2::new(150.0, 110.0)));
    }
}
