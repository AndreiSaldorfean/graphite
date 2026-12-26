//! The merge editor, laid out like VS Code's: Incoming and Current on
//! top (read-only, their changes against the base highlighted), the Result
//! below (the working-tree file, editable, Vim keys and all).
//!
//! The result is the file git wrote, conflict markers included, so it works
//! whatever the merge did and with half-resolved files. Each conflict can be
//! resolved with a click (current, incoming, both, base), by editing, or
//! from the top panes; diff3 against the base matches those panes'
//! conflicts to the ones in the result.

use std::ops::Range;

use eframe::egui::{self, Align2, Color32, EventFilter, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use crate::diff::model::Seg;

use super::{Chunk, ChunkKind, Region, Take, diff3, regions, resolve};
use crate::buffer::{Buffer, Lines};
use crate::diff::view::{KeyInput, Palette, char_at_display_col, display_col, key_inputs, seg_job, selected_cols};
use crate::vim::{Action, Cursor, Key, Vim};

const INC: usize = 0;
const CUR: usize = 1;
const RES: usize = 2;
const SCROLLOFF: f32 = 3.0;

/// What the editor asks the app to do.
pub enum MergeRequest {
    /// write the result to the working tree
    Save,
    /// save, then mark the file resolved (stage it)
    Resolve,
    /// git's conflicted merge again
    Reset,
    /// take one side's whole file
    TakeFile { current: bool },
}

pub struct MergeEditor {
    refactorings: super::refactorings::Between,
    pub path: String,
    /// incoming, current
    sides: [Vec<String>; 2],
    side_segs: [Vec<Vec<Seg>>; 2],
    /// the side deleted the file
    missing: [bool; 2],
    labels: [String; 2],
    chunks: Vec<Chunk>,
    buf: Buffer,
    cur: Cursor,
    vim: Vim,
    regions: Vec<Region>,
    /// the diff3 chunks each region covers (first, last): git joins
    /// conflicts that are close together into one
    region_chunk: Vec<Option<(usize, usize)>>,
    regions_at: u64,
    result_segs: Vec<Vec<Seg>>,
    segs_at: u64,
    /// scroll offsets: incoming, current, result
    top: [f32; 3],
    active: Option<usize>,
    follow: bool,
    pub font_size: f32,
    message: Option<String>,
    requests: Vec<MergeRequest>,
    dragging: bool,
    queued: Vec<Key>,
}

/// A side's lines, plain except the changed ranges (`changed`), which
/// tree-sitter colours, each parsed on its own (never the whole file).
fn highlight(path: &str, lines: &[String], changed: impl Iterator<Item = Range<usize>>) -> Vec<Vec<Seg>> {
    let mut out: Vec<Vec<Seg>> = lines.iter().map(|l| if l.is_empty() { Vec::new() } else { vec![(l.clone(), "eq", "")] }).collect();
    for r in changed {
        let r = r.start.min(lines.len())..r.end.min(lines.len());
        if r.is_empty() {
            continue;
        }
        let colours = crate::diff::highlight::lines(path, &lines[r.clone()].join("\n"));
        for (line, c) in out[r].iter_mut().zip(colours) {
            if !c.is_empty() {
                *line = c;
            }
        }
    }
    out
}

impl MergeEditor {
    /// `versions`: base, current, incoming from the index; `worktree`: the
    /// file as git left it; `names`: (current, incoming).
    pub fn new(path: &str, versions: [Option<String>; 3], worktree: &str, names: (String, String)) -> Self {
        let lines = |t: &Option<String>| t.as_deref().map(|t| Lines::split(t).lines).unwrap_or_default();
        let (base, current, incoming) = (lines(&versions[0]), lines(&versions[1]), lines(&versions[2]));
        let chunks = diff3(&base, &current, &incoming);
        let changed = |side: fn(&Chunk) -> Range<usize>| chunks.iter().filter(|c| c.kind != ChunkKind::Stable).map(side).collect::<Vec<_>>();
        let side_segs = [highlight(path, &incoming, changed(|c| c.incoming.clone()).into_iter()), highlight(path, &current, changed(|c| c.current.clone()).into_iter())];
        let buf = Buffer::new(Lines::split(worktree), false);
        let mut me = Self {
            refactorings: super::refactorings::Between::new(path, versions[2].clone(), versions[1].clone()),
            path: path.to_string(),
            missing: [versions[2].is_none(), versions[1].is_none()],
            sides: [incoming, current],
            side_segs,
            labels: [names.1, names.0],
            chunks,
            buf,
            cur: Cursor::default(),
            vim: Vim::default(),
            regions: Vec::new(),
            region_chunk: Vec::new(),
            regions_at: u64::MAX,
            result_segs: Vec::new(),
            segs_at: u64::MAX,
            top: [0.0; 3],
            active: None,
            follow: false,
            font_size: 13.0,
            message: None,
            requests: Vec::new(),
            dragging: false,
            queued: Vec::new(),
        };
        me.reindex();
        // start at the first conflict
        if let Some(r) = me.regions.first() {
            me.cur.line = r.lines.start;
        }
        me
    }

    pub fn set_vim(&mut self, on: bool) {
        self.vim.set_plain(!on);
    }

    pub fn dirty(&self) -> bool {
        self.buf.dirty()
    }

    pub fn text(&self) -> String {
        self.buf.text()
    }

    pub fn mark_saved(&mut self) {
        self.buf.mark_saved();
    }

    pub fn conflicts(&self) -> usize {
        self.regions.len()
    }

    pub fn take_requests(&mut self) -> Vec<MergeRequest> {
        std::mem::take(&mut self.requests)
    }

    pub fn set_message(&mut self, m: impl Into<String>) {
        self.message = Some(m.into());
    }

    /// Keys to run as if typed (screenshots).
    pub fn queue_keys(&mut self, keys: &str) {
        self.queued.extend(keys.chars().map(Key::Char));
    }

    /// Regions and their chunks again, after the result changed.
    fn reindex(&mut self) {
        if self.regions_at == self.buf.version {
            return;
        }
        self.regions_at = self.buf.version;
        self.regions = regions(&self.buf.lines);
        let [inc, cur] = &self.sides;
        let lines = &self.buf.lines;
        let chunks = &self.chunks;
        let mut used = vec![false; chunks.len()];
        let is_conflict = |i: usize| chunks[i].kind == ChunkKind::Conflict;
        // by content: a run of chunks from one conflict to another whose text
        // is exactly the region's two sides
        let mut out: Vec<Option<(usize, usize)>> = self
            .regions
            .iter()
            .map(|r| {
                let (want_c, want_i) = (&lines[r.current.clone()], &lines[r.incoming.clone()]);
                for i in (0..chunks.len()).filter(|&i| is_conflict(i) && !used[i]) {
                    for j in (i..chunks.len()).filter(|&j| is_conflict(j)) {
                        let (c, n) = (chunks[i].current.start..chunks[j].current.end, chunks[i].incoming.start..chunks[j].incoming.end);
                        if c.len() > want_c.len() + 1 && n.len() > want_i.len() + 1 {
                            break;
                        }
                        if cur[c] == *want_c && inc[n] == *want_i {
                            used[i..=j].iter_mut().for_each(|u| *u = true);
                            return Some((i, j));
                        }
                    }
                }
                None
            })
            .collect();
        // then in order (git may have split or trimmed a conflict differently)
        let mut rest = (0..chunks.len()).filter(|&i| is_conflict(i) && !used[i]);
        for slot in out.iter_mut().filter(|s| s.is_none()) {
            *slot = rest.next().map(|i| (i, i));
        }
        self.region_chunk = out;
    }

    fn apply(&mut self, region: usize, take: Take) {
        let Some(r) = self.regions.get(region).cloned() else { return };
        let new = resolve(&self.buf.lines, &r, take);
        self.buf.begin((self.cur.line, self.cur.col));
        self.buf.replace(r.lines.start, r.lines.end, new);
        self.buf.commit();
        self.buf.take_changes();
        self.cur = Cursor { line: r.lines.start.min(self.buf.lines.len().saturating_sub(1)), col: 0, want: 0 };
        self.reindex();
        self.message = Some(if self.regions.is_empty() { "All conflicts resolved: Mark as Resolved when the result looks right".into() } else { format!("{} conflicts left", self.regions.len()) });
    }

    fn apply_all(&mut self, take: Take) {
        self.buf.begin((self.cur.line, self.cur.col));
        for r in self.regions.clone().iter().rev() {
            let new = resolve(&self.buf.lines, r, take);
            self.buf.replace(r.lines.start, r.lines.end, new);
        }
        self.buf.commit();
        self.buf.take_changes();
        self.cur.line = self.cur.line.min(self.buf.lines.len().saturating_sub(1));
        self.reindex();
        self.message = Some("All conflicts resolved: check the result, then Mark as Resolved".into());
    }

    fn goto_conflict(&mut self, next: bool) {
        let line = self.cur.line;
        let target = if next {
            self.regions.iter().find(|r| r.lines.start > line).or(self.regions.first())
        } else {
            self.regions.iter().rev().find(|r| r.lines.start < line).or(self.regions.last())
        };
        match target {
            Some(r) => {
                self.cur = Cursor { line: r.lines.start, col: 0, want: 0 };
                self.follow = true;
            }
            None => self.message = Some("No conflicts left".into()),
        }
    }

    // ------------------------------------------------------------ ui

    pub fn ui(&mut self, ui: &mut Ui) {
        let rect = ui.available_rect_before_wrap();
        let pal = Palette::new(ui.visuals().dark_mode);
        let colors = SideColors::new(pal.dark);
        let font = FontId::monospace(self.font_size);
        let cw = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
        let rh = (self.font_size * 1.45).round();

        // layout: toolbar, then the two inputs, then the result
        let bar_h = 44.0;
        let cap_h = 26.0;
        let toolbar = Rect::from_min_size(rect.min, Vec2::new(rect.width(), bar_h));
        let rest = Rect::from_min_max(Pos2::new(rect.left(), toolbar.bottom()), rect.max);
        let split_y = rest.top() + (rest.height() * 0.42).round();
        let half = (rest.width() / 2.0).floor();
        let panes = [
            Rect::from_min_max(Pos2::new(rest.left(), rest.top()), Pos2::new(rest.left() + half - 1.0, split_y)),
            Rect::from_min_max(Pos2::new(rest.left() + half, rest.top()), Pos2::new(rest.right(), split_y)),
            Rect::from_min_max(Pos2::new(rest.left(), split_y + 1.0), rest.max),
        ];
        let bodies = panes.map(|p| Rect::from_min_max(Pos2::new(p.left(), p.top() + cap_h), p.max));
        let max_lines = [self.sides[INC].len(), self.sides[CUR].len(), self.buf.lines.len()];
        let digits = max_lines.iter().max().copied().unwrap_or(1).max(1).to_string().len();
        let gutter = (digits as f32 + 1.0) * cw + 16.0;

        self.toolbar(ui, toolbar, &pal);

        let id = ui.scope_id().with(("merge-editor", &self.path));
        let resp = ui.interact(rest, id, Sense::click_and_drag());
        if resp.clicked() || resp.drag_started() {
            resp.request_focus();
        }
        let blocked = ui.memory(|m| m.top_modal_layer().is_some_and(|l| l != ui.layer_id()));
        let focused = resp.has_focus() && !blocked;
        if focused {
            ui.memory_mut(|m| m.set_focus_lock_filter(id, EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
        }

        // chips (accept buttons) are laid out before input, so clicks hit them
        let chips = self.chips(ui, &bodies, gutter, cw, rh, &font);
        let hovered_chip = resp.hover_pos().and_then(|p| chips.iter().position(|c| c.rect.contains(p)));

        // mouse
        if resp.hovered() {
            let d = ui.input(|i| i.smooth_scroll_delta.y);
            if d != 0.0
                && let Some(p) = resp.hover_pos()
            {
                if p.y < split_y {
                    self.top[INC] -= d;
                    self.top[CUR] -= d;
                } else {
                    self.top[RES] -= d;
                }
            }
        }
        if resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            if let Some(i) = hovered_chip {
                let c = &chips[i];
                self.apply(c.region, c.take);
            } else if bodies[RES].contains(p) {
                self.click(p, bodies[RES], gutter, cw, rh);
            }
        } else if resp.drag_started()
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
            && bodies[RES].contains(origin)
            && hovered_chip.is_none()
        {
            self.click(origin, bodies[RES], gutter, cw, rh);
            self.vim.start_selection((self.cur.line, self.cur.col));
            self.dragging = true;
        }
        if self.dragging {
            if let Some(p) = resp.interact_pointer_pos() {
                self.click(p, bodies[RES], gutter, cw, rh);
                self.follow = true;
            }
            if !resp.dragged() {
                self.dragging = false;
                self.vim.drop_empty_selection(&self.cur);
            }
        }

        // keys go to the result
        let page = (bodies[RES].height() / rh) as usize;
        for key in std::mem::take(&mut self.queued) {
            self.key(key, page, rh, bodies[RES]);
        }
        if focused {
            for input in key_inputs(ui) {
                match input {
                    KeyInput::Key(key) => self.key(key, page, rh, bodies[RES]),
                    KeyInput::Paste(text) => {
                        let action = self.vim.paste(&text, &mut self.buf, &mut self.cur);
                        self.after_edit(action, rh, bodies[RES]);
                    }
                    KeyInput::F7 { back } => self.goto_conflict(!back),
                }
            }
        }
        if let Some(text) = self.vim.take_yank() {
            ui.ctx().copy_text(text);
        }
        self.reindex();
        if self.segs_at != self.buf.version && !ui.input(|i| i.pointer.any_down()) && !self.vim.is_insert() {
            // the conflicts still in the result
            let open: Vec<Range<usize>> = self.regions.iter().map(|r| r.lines.clone()).collect();
            self.result_segs = highlight(&self.path, &self.buf.lines, open.into_iter());
            self.segs_at = self.buf.version;
        }

        // follow the cursor; line the inputs up with the active conflict
        if self.follow {
            self.follow = false;
            let y = self.cur.line as f32 * rh;
            let h = bodies[RES].height();
            if y < self.top[RES] + SCROLLOFF * rh {
                self.top[RES] = y - SCROLLOFF * rh;
            } else if y + rh > self.top[RES] + h - SCROLLOFF * rh {
                self.top[RES] = y + rh - h + SCROLLOFF * rh;
            }
        }
        let active = self.regions.iter().position(|r| r.lines.contains(&self.cur.line));
        if active != self.active {
            self.active = active;
            if let Some((ci, _)) = active.and_then(|a| self.region_chunk.get(a).copied().flatten()) {
                let r = &self.regions[active.unwrap_or(0)];
                let frac = ((r.lines.start as f32 * rh - self.top[RES]) / bodies[RES].height()).clamp(0.0, 0.6);
                for side in [INC, CUR] {
                    let start = if side == INC { self.chunks[ci].incoming.start } else { self.chunks[ci].current.start };
                    self.top[side] = start as f32 * rh - frac * bodies[side].height();
                }
            }
        }
        if let Some(lines) = self.refactorings.picked.take() {
            for side in [INC, CUR] {
                self.top[side] = lines[side] as f32 * rh - bodies[side].height() * 0.3;
            }
        }
        for s in 0..3 {
            let max = (max_lines[s] as f32 * rh - bodies[s].height() + SCROLLOFF * rh).max(0.0);
            self.top[s] = self.top[s].clamp(0.0, max);
        }

        // draw
        let painter = ui.painter_at(rect);
        painter.rect_filled(rest, 0.0, pal.bg);
        for side in [INC, CUR] {
            self.draw_side(&painter, panes[side], bodies[side], side, gutter, &font, rh, &pal, &colors);
        }
        self.draw_result(&painter, panes[RES], bodies[RES], gutter, cw, &font, rh, &pal, &colors, focused);
        for (i, c) in chips.iter().enumerate() {
            let hot = hovered_chip == Some(i);
            let p = painter.with_clip_rect(bodies[c.pane]);
            // solid, so the code under it doesn't show through
            p.rect_filled(c.rect, 5.0, pal.bg);
            p.rect_filled(c.rect, 5.0, if hot { c.color.gamma_multiply(0.45) } else { c.color.gamma_multiply(0.22) });
            p.text(c.rect.center(), Align2::CENTER_CENTER, c.label, FontId::proportional(11.5), if pal.dark { Color32::WHITE } else { Color32::BLACK });
        }
        if hovered_chip.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        } else if resp.hover_pos().is_some_and(|p| bodies[RES].contains(p)) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        painter.line_segment([Pos2::new(rest.left(), split_y), Pos2::new(rest.right(), split_y)], Stroke::new(1.0, pal.border));
        painter.line_segment([Pos2::new(panes[CUR].left() - 0.5, rest.top()), Pos2::new(panes[CUR].left() - 0.5, split_y)], Stroke::new(1.0, pal.border));
    }

    fn toolbar(&mut self, ui: &mut Ui, r: Rect, pal: &Palette) {
        ui.painter().rect_filled(r, 0.0, pal.header);
        ui.painter().line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, pal.border));
        let n = self.regions.len();
        let c = crate::ui::theme::Colors::new(pal.dark);
        let mut b = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(12.0, 4.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let (text, color) = match n {
            0 => ("No conflicts left".to_string(), c.added),
            1 => ("1 conflict left".to_string(), c.deleted),
            n => (format!("{n} conflicts left"), c.deleted),
        };
        b.label(egui::RichText::new(text).color(color).strong());
        if n > 0 {
            if b.small_button("▲").on_hover_text("Previous conflict ([c, Shift+F7)").clicked() {
                self.goto_conflict(false);
            }
            if b.small_button("▼").on_hover_text("Next conflict (]c, F7)").clicked() {
                self.goto_conflict(true);
            }
        }
        if let Some(m) = &self.message {
            b.label(egui::RichText::new(m).color(pal.header_fg.gamma_multiply(0.8)));
        }
        b.with_layout(egui::Layout::right_to_left(egui::Align::Center), |b| {
            let resolve = egui::Button::new(egui::RichText::new("Mark as Resolved").color(Color32::WHITE)).fill(c.focus);
            if b.add(resolve).on_hover_text("Save the result and stage it").clicked() {
                self.requests.push(MergeRequest::Resolve);
            }
            b.menu_button("More ▾", |b| {
                if b.button("Accept All Current").clicked() {
                    self.apply_all(Take::Current);
                }
                if b.button("Accept All Incoming").clicked() {
                    self.apply_all(Take::Incoming);
                }
                if b.button("Accept All Both (current first)").clicked() {
                    self.apply_all(Take::Both);
                }
                if b.button("Accept All Both (incoming first)").clicked() {
                    self.apply_all(Take::BothIncomingFirst);
                }
                b.separator();
                let cur = if self.missing[CUR] { "Use Current Version (delete the file)" } else { "Use Current Version of the File" };
                if b.button(cur).clicked() {
                    self.requests.push(MergeRequest::TakeFile { current: true });
                }
                let inc = if self.missing[INC] { "Use Incoming Version (delete the file)" } else { "Use Incoming Version of the File" };
                if b.button(inc).clicked() {
                    self.requests.push(MergeRequest::TakeFile { current: false });
                }
                b.separator();
                if b.button("Reset to Git's Merge…").clicked() {
                    self.requests.push(MergeRequest::Reset);
                }
            });
            self.refactorings.menu(b);
            if self.dirty() && b.button("Save").on_hover_text(":w / Ctrl+S").clicked() {
                self.requests.push(MergeRequest::Save);
            }
        });
    }

    fn key(&mut self, key: Key, page: usize, rh: f32, body: Rect) {
        if key == Key::Ctrl('s') {
            self.requests.push(MergeRequest::Save);
            return;
        }
        let action = self.vim.feed(key, &mut self.buf, &mut self.cur, page);
        self.after_edit(action, rh, body);
    }

    fn after_edit(&mut self, action: Option<Action>, rh: f32, body: Rect) {
        if !self.buf.take_changes().is_empty() {
            self.message = None;
            self.reindex();
        }
        self.follow = true;
        match action {
            Some(Action::NextChange(_)) => self.goto_conflict(true),
            Some(Action::PrevChange(_)) => self.goto_conflict(false),
            Some(Action::Scroll(n)) => self.top[RES] += n as f32 * rh,
            Some(Action::CursorTop) => {
                self.top[RES] = (self.cur.line as f32 - SCROLLOFF) * rh;
                self.follow = false;
            }
            Some(Action::CursorCenter) => {
                self.top[RES] = (self.cur.line as f32 + 0.5) * rh - body.height() / 2.0;
                self.follow = false;
            }
            Some(Action::CursorBottom) => {
                self.top[RES] = (self.cur.line as f32 + 1.0 + SCROLLOFF) * rh - body.height();
                self.follow = false;
            }
            Some(Action::Ex(cmd)) => match cmd.trim() {
                "w" | "write" => self.requests.push(MergeRequest::Save),
                "wq" | "x" => self.requests.push(MergeRequest::Resolve),
                c => self.message = Some(format!("not a command here: {c}")),
            },
            Some(Action::DiffObtain | Action::DiffPut) => self.message = Some("use the Accept buttons, or edit the result".into()),
            Some(Action::OtherPane | Action::ReadOnly) | None => {}
        }
    }

    fn click(&mut self, p: Pos2, body: Rect, gutter: f32, cw: f32, rh: f32) {
        if self.buf.lines.is_empty() {
            return;
        }
        let line = (((p.y - body.top() + self.top[RES]) / rh).max(0.0) as usize).min(self.buf.lines.len() - 1);
        let x = ((p.x - body.left() - gutter - 6.0) / cw).max(0.0) as usize;
        let text = &self.buf.lines[line];
        let col = if text.is_empty() { 0 } else { char_at_display_col(text, x) };
        self.cur = Cursor { line, col, want: col };
    }

    /// The accept buttons: on each conflict's marker line in the result, and
    /// at the top of each conflict in the inputs.
    fn chips(&self, ui: &Ui, bodies: &[Rect; 3], gutter: f32, cw: f32, rh: f32, font: &FontId) -> Vec<Chip> {
        let _ = font;
        let colors = SideColors::new(ui.visuals().dark_mode);
        let mut out = Vec::new();
        let chip_font = FontId::proportional(11.5);
        let width = |label: &str| ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), chip_font.clone(), Color32::WHITE).size().x) + 14.0;
        for (ri, r) in self.regions.iter().enumerate() {
            let y = bodies[RES].top() + r.lines.start as f32 * rh - self.top[RES];
            if y + rh < bodies[RES].top() || y > bodies[RES].bottom() {
                continue;
            }
            let marker_len = display_col(&self.buf.lines[r.lines.start], usize::MAX);
            let mut x = bodies[RES].left() + gutter + 6.0 + (marker_len as f32 + 2.0) * cw;
            let mut takes = vec![("Accept Current", Take::Current, colors.current), ("Accept Incoming", Take::Incoming, colors.incoming), ("Accept Both", Take::Both, colors.both)];
            if r.base.is_some() {
                takes.push(("Base", Take::Base, colors.base));
            }
            for (label, take, color) in takes {
                let w = width(label);
                out.push(Chip { pane: RES, rect: Rect::from_min_size(Pos2::new(x, y + 2.0), Vec2::new(w, rh - 4.0)), region: ri, take, label, color });
                x += w + 6.0;
            }
        }
        for (ri, span) in self.region_chunk.iter().enumerate() {
            let Some((ci, _)) = *span else { continue };
            let ch = &self.chunks[ci];
            for (side, start, label, take, color) in [(INC, ch.incoming.start, "Accept Incoming", Take::Incoming, colors.incoming), (CUR, ch.current.start, "Accept Current", Take::Current, colors.current)] {
                let y = bodies[side].top() + start as f32 * rh - self.top[side];
                if y + rh < bodies[side].top() || y > bodies[side].bottom() {
                    continue;
                }
                let w = width(label);
                let x = bodies[side].right() - w - 10.0;
                out.push(Chip { pane: side, rect: Rect::from_min_size(Pos2::new(x, y + 2.0), Vec2::new(w, rh - 4.0)), region: ri, take, label, color });
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_side(&self, painter: &egui::Painter, pane: Rect, body: Rect, side: usize, gutter: f32, font: &FontId, rh: f32, pal: &Palette, colors: &SideColors) {
        let accent = if side == INC { colors.incoming } else { colors.current };
        let cap = Rect::from_min_max(pane.min, Pos2::new(pane.right(), body.top()));
        painter.rect_filled(cap, 0.0, pal.header);
        painter.rect_filled(Rect::from_min_size(Pos2::new(cap.left(), cap.bottom() - 2.0), Vec2::new(cap.width(), 2.0)), 0.0, accent.gamma_multiply(0.8));
        let what = if side == INC { "Incoming" } else { "Current" };
        let gone = if self.missing[side] { "  (deleted the file)" } else { "" };
        let p = painter.with_clip_rect(cap);
        let t = p.text(Pos2::new(cap.left() + 10.0, cap.center().y), Align2::LEFT_CENTER, what, FontId::proportional(12.5), accent);
        p.text(Pos2::new(t.right() + 8.0, cap.center().y), Align2::LEFT_CENTER, format!("{}{gone}", self.labels[side]), FontId::proportional(12.5), pal.header_fg);

        let p = painter.with_clip_rect(body);
        let lines = &self.sides[side];
        let first = (self.top[side] / rh).floor().max(0.0) as usize;
        let last = (((self.top[side] + body.height()) / rh).ceil() as usize).min(lines.len());
        let active_span = self.active.and_then(|a| self.region_chunk.get(a).copied().flatten());
        let range_of = |c: &Chunk| if side == INC { c.incoming.clone() } else { c.current.clone() };
        let row_y = |i: usize| body.top() + i as f32 * rh - self.top[side];
        // changes against the base
        for (ci, c) in self.chunks.iter().enumerate() {
            let mine = match c.kind {
                ChunkKind::Stable => continue,
                ChunkKind::Current => side == CUR,
                ChunkKind::Incoming => side == INC,
                ChunkKind::Same | ChunkKind::Conflict => true,
            };
            if !mine {
                continue;
            }
            let r = range_of(c);
            let conflict = c.kind == ChunkKind::Conflict;
            let fill = if conflict { accent.gamma_multiply(if pal.dark { 0.22 } else { 0.18 }) } else { accent.gamma_multiply(if pal.dark { 0.12 } else { 0.10 }) };
            let (y0, y1) = (row_y(r.start), row_y(r.end));
            if r.is_empty() {
                p.line_segment([Pos2::new(body.left(), y0), Pos2::new(body.right(), y0)], Stroke::new(2.0, accent.gamma_multiply(0.7)));
            } else {
                p.rect_filled(Rect::from_min_max(Pos2::new(body.left(), y0), Pos2::new(body.right(), y1)), 0.0, fill);
            }
            if conflict {
                p.rect_filled(Rect::from_min_max(Pos2::new(body.left(), y0), Pos2::new(body.left() + 3.0, y1.max(y0 + 2.0))), 0.0, accent);
            }
            let _ = ci;
        }
        // the active conflict (all of git's region) outlined
        if let Some((a, b)) = active_span {
            let (y0, y1) = (row_y(range_of(&self.chunks[a]).start), row_y(range_of(&self.chunks[b]).end));
            p.rect_stroke(Rect::from_min_max(Pos2::new(body.left() + 1.0, y0), Pos2::new(body.right() - 1.0, y1.max(y0 + 2.0))), 0.0, Stroke::new(1.0, accent), StrokeKind::Inside);
        }
        for i in first..last {
            let y = row_y(i);
            p.text(Pos2::new(body.left() + gutter - 10.0, y + rh / 2.0), Align2::RIGHT_CENTER, (i + 1).to_string(), font.clone(), pal.line_no);
            let job = seg_job(&self.side_segs[side][i], font, rh, pal, false);
            let g = painter.layout_job(job);
            p.galley(Pos2::new(body.left() + gutter + 6.0, y + (rh - g.size().y) / 2.0), g, pal.fg);
        }
        if lines.is_empty() {
            p.text(body.center(), Align2::CENTER_CENTER, if self.missing[side] { "deleted on this side" } else { "(empty)" }, FontId::proportional(13.0), pal.line_no);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_result(&self, painter: &egui::Painter, pane: Rect, body: Rect, gutter: f32, cw: f32, font: &FontId, rh: f32, pal: &Palette, colors: &SideColors, focused: bool) {
        let cap = Rect::from_min_max(pane.min, Pos2::new(pane.right(), body.top()));
        painter.rect_filled(cap, 0.0, pal.header);
        let p = painter.with_clip_rect(cap);
        let t = p.text(Pos2::new(cap.left() + 10.0, cap.center().y), Align2::LEFT_CENTER, "Result", FontId::proportional(12.5), pal.header_fg);
        let mut info = self.path.clone();
        if self.dirty() {
            info.push_str("  ● unsaved");
        }
        p.text(Pos2::new(t.right() + 8.0, cap.center().y), Align2::LEFT_CENTER, info, FontId::proportional(12.5), pal.header_fg.gamma_multiply(0.75));
        let mode = self.vim.mode_name();
        if !mode.is_empty() {
            p.text(Pos2::new(cap.right() - 10.0, cap.center().y), Align2::RIGHT_CENTER, mode, FontId::proportional(11.5), pal.header_fg.gamma_multiply(0.75));
        }
        painter.line_segment([cap.left_bottom(), cap.right_bottom()], Stroke::new(1.0, pal.border));

        let p = painter.with_clip_rect(body);
        let lines = &self.buf.lines;
        let row_y = |i: usize| body.top() + i as f32 * rh - self.top[RES];
        let first = (self.top[RES] / rh).floor().max(0.0) as usize;
        let last = (((self.top[RES] + body.height()) / rh).ceil() as usize).min(lines.len());
        // conflicts: markers dim, current green, incoming blue, base grey
        let mut is_marker = vec![false; lines.len()];
        for (ri, r) in self.regions.iter().enumerate() {
            let band = |range: &std::ops::Range<usize>, color: Color32| {
                if !range.is_empty() {
                    p.rect_filled(Rect::from_min_max(Pos2::new(body.left(), row_y(range.start)), Pos2::new(body.right(), row_y(range.end))), 0.0, color);
                }
            };
            band(&r.current, colors.current.gamma_multiply(0.16));
            band(&r.incoming, colors.incoming.gamma_multiply(0.16));
            if let Some(b) = &r.base {
                band(b, colors.base.gamma_multiply(0.14));
            }
            let mut marks = vec![r.lines.start, r.current.end, r.incoming.start - 1, r.lines.end - 1];
            if let Some(b) = &r.base {
                marks.push(b.start - 1);
            }
            for m in marks {
                if m < is_marker.len() {
                    is_marker[m] = true;
                    p.rect_filled(Rect::from_min_size(Pos2::new(body.left(), row_y(m)), Vec2::new(body.width(), rh)), 0.0, pal.border.gamma_multiply(0.5));
                }
            }
            let (y0, y1) = (row_y(r.lines.start), row_y(r.lines.end));
            p.rect_filled(Rect::from_min_max(Pos2::new(body.left(), y0), Pos2::new(body.left() + 3.0, y1)), 0.0, colors.conflict);
            if self.active == Some(ri) {
                p.rect_stroke(Rect::from_min_max(Pos2::new(body.left() + 1.0, y0), Pos2::new(body.right() - 1.0, y1)), 0.0, Stroke::new(1.0, colors.conflict), StrokeKind::Inside);
            }
        }
        if focused || self.vim.is_insert() {
            let y = row_y(self.cur.line);
            p.rect_filled(Rect::from_min_size(Pos2::new(body.left(), y), Vec2::new(body.width(), rh)), 0.0, pal.cursor_line);
        }
        let sel = self.vim.selection(&self.buf, &self.cur);
        let text_x = body.left() + gutter + 6.0;
        let fresh = self.segs_at == self.buf.version;
        for i in first..last {
            let y = row_y(i);
            let line = &lines[i];
            p.text(Pos2::new(body.left() + gutter - 10.0, y + rh / 2.0), Align2::RIGHT_CENTER, (i + 1).to_string(), font.clone(), if i == self.cur.line { pal.fg } else { pal.line_no });
            if let Some(sel) = &sel
                && let Some((c0, c1)) = selected_cols(sel, i, line)
            {
                let x0 = text_x + display_col(line, c0) as f32 * cw;
                let x1 = text_x + (display_col(line, c1.min(line.chars().count())) as f32 + if c1 > line.chars().count() { 0.5 } else { 0.0 }) * cw;
                p.rect_filled(Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1.max(x0 + cw * 0.5), y + rh)), 0.0, pal.selection);
            }
            let segs: Vec<Seg> = if is_marker[i] {
                vec![(line.clone(), "eq", "comment")]
            } else if fresh && let Some(s) = self.result_segs.get(i) {
                s.clone()
            } else {
                vec![(line.clone(), "eq", "")]
            };
            let g = painter.layout_job(seg_job(&segs, font, rh, pal, is_marker[i]));
            p.galley(Pos2::new(text_x, y + (rh - g.size().y) / 2.0), g, pal.fg);
        }
        // the cursor
        if focused && !lines.is_empty() {
            let line = &lines[self.cur.line.min(lines.len() - 1)];
            let x = text_x + display_col(line, self.cur.col) as f32 * cw;
            let y = row_y(self.cur.line);
            if self.vim.is_insert() {
                p.rect_filled(Rect::from_min_size(Pos2::new(x, y + 1.0), Vec2::new(2.0, rh - 2.0)), 0.0, pal.cursor);
            } else {
                p.rect_filled(Rect::from_min_size(Pos2::new(x, y + 1.0), Vec2::new(cw, rh - 2.0)), 0.0, pal.cursor.gamma_multiply(0.6));
            }
        }
        // where the conflicts are, along the right edge
        let total = lines.len().max(1) as f32;
        for r in &self.regions {
            let y = body.top() + r.lines.start as f32 / total * body.height();
            let h = ((r.lines.len() as f32 / total) * body.height()).max(3.0);
            painter.rect_filled(Rect::from_min_size(Pos2::new(body.right() - 6.0, y), Vec2::new(5.0, h)), 1.0, colors.conflict);
        }
    }
}

struct Chip {
    pane: usize,
    rect: Rect,
    region: usize,
    take: Take,
    label: &'static str,
    color: Color32,
}

/// VS Code's merge editor colours.
struct SideColors {
    current: Color32,
    incoming: Color32,
    both: Color32,
    base: Color32,
    conflict: Color32,
}

impl SideColors {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                current: Color32::from_rgb(0x40, 0xc8, 0xae),
                incoming: Color32::from_rgb(0x40, 0xa6, 0xff),
                both: Color32::from_rgb(0xb1, 0x80, 0xd7),
                base: Color32::from_rgb(0x9d, 0x9d, 0x9d),
                conflict: Color32::from_rgb(0xf1, 0x4c, 0x4c),
            }
        } else {
            Self {
                current: Color32::from_rgb(0x1a, 0x8a, 0x6f),
                incoming: Color32::from_rgb(0x00, 0x6a, 0xc8),
                both: Color32::from_rgb(0x87, 0x4b, 0xb8),
                base: Color32::from_rgb(0x6e, 0x6e, 0x6e),
                conflict: Color32::from_rgb(0xc7, 0x2e, 0x2e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> MergeEditor {
        let base = "fn a() {}\nlet x = 1;\nmid\nlet y = 1;\nend\n";
        let cur = "fn a() {}\nlet x = 2;\nmid\nlet y = 2;\nend\n";
        let inc = "fn a() {}\nlet x = 3;\nmid\nlet y = 3;\nend\n";
        // git joined the two nearby conflicts into one region
        let wt = "fn a() {}\n<<<<<<< HEAD\nlet x = 2;\nmid\nlet y = 2;\n=======\nlet x = 3;\nmid\nlet y = 3;\n>>>>>>> feature\nend\n";
        MergeEditor::new("a.rs", [Some(base.into()), Some(cur.into()), Some(inc.into())], wt, ("main".into(), "feature".into()))
    }

    #[test]
    fn regions_map_to_chunk_spans() {
        let e = editor();
        assert_eq!(e.conflicts(), 1);
        let (a, b) = e.region_chunk[0].unwrap();
        assert!(a < b, "one region, two diff3 conflicts");
        assert_eq!((e.chunks[a].kind, e.chunks[b].kind), (ChunkKind::Conflict, ChunkKind::Conflict));
    }

    #[test]
    fn accepting_resolves_and_undo_brings_it_back() {
        let mut e = editor();
        e.apply(0, Take::Incoming);
        assert_eq!(e.conflicts(), 0);
        assert_eq!(e.text(), "fn a() {}\nlet x = 3;\nmid\nlet y = 3;\nend\n");
        assert!(e.dirty());
        // undo (Vim u) restores the conflict
        e.vim.feed(Key::Char('u'), &mut e.buf, &mut e.cur, 10);
        e.buf.take_changes();
        e.reindex();
        assert_eq!(e.conflicts(), 1);
        e.apply_all(Take::Both);
        assert_eq!(e.text(), "fn a() {}\nlet x = 2;\nmid\nlet y = 2;\nlet x = 3;\nmid\nlet y = 3;\nend\n");
    }
}
