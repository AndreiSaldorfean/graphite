//! The side-by-side diff widget.
//!
//! Both panes share one vertical offset, so they can't drift apart while
//! scrolling, and only the visible rows are laid out. Each pane is a
//! [`Buffer`] driven by the Vim engine; the working-tree side of an unstaged
//! diff is writable. Edits patch the row alignment right away (edited lines
//! show uncoloured), and the app re-runs git diff on the unsaved text a
//! moment later; [`DiffView::refresh`] then swaps in the real alignment.
//!
//! Changes are staged / discarded / unstaged with Vim's diff commands
//! (`dp`, `do`) or the buttons between the panes; the git side of that is
//! done by the app from the [`Request`]s this view emits.

mod blame_card;

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Event, EventFilter, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
    text::{LayoutJob, TextFormat},
};
use super::model::{FileView, Seg};

use super::analysis::Views;
use super::rows::{self, Kind, Row};
use crate::buffer::{Buffer, Change};
use crate::vim::{Action, Cursor, Key, Mode, Selection, Vim};

const OLD: usize = 0;
const NEW: usize = 1;
const TAB: usize = 4;
const GAP: f32 = 26.0;
const RULER: f32 = 14.0;
const SCROLLOFF: f32 = 3.0;
/// room at the left of the gutter for note markers (Branch Review)
const NOTE_W: f32 = 18.0;
/// and for refactoring markers, in a file that has any
const MARK_W: f32 = 20.0;

/// What the two sides are, which decides what can be edited or staged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    /// a commit or stash: history, read-only
    Commit,
    /// HEAD vs the index
    Staged,
    /// the index vs the working tree (the right side is editable)
    Unstaged,
}

/// Git work for the app to do on this view's file.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// put the working-tree lines of a change into the index, replacing
    /// index lines `o` (`old_count`: index length the diff was computed on)
    Stage { o: [usize; 2], lines: Vec<String>, old_count: usize },
    /// put HEAD's lines back into the index, replacing index lines `n`
    Unstage { n: [usize; 2], lines: Vec<String>, new_count: usize },
    /// write the working-tree buffer to disk
    Save,
    /// take a change out of the commit: its lines `n` become `lines`
    RemoveFromCommit { n: [usize; 2], lines: Vec<String> },
    /// put an inline note on a line (`task`: a task, else a comment)
    AddNote { side: usize, line: usize, task: bool },
    /// show / hide the notes on a line
    ToggleNotes { side: usize, line: usize },
    /// show this refactoring in Code movement (its marker was clicked)
    ShowInMap(usize),
    /// open the commit a line's blame leads to, at the line it was there;
    /// `from`: the side and line that was blamed
    OpenBlame { from: (usize, usize), commit: git2::Oid, path: String, line: usize },
    /// show whitespace and special characters, or stop (the ¶ button)
    ToggleSpecial,
}

/// A line with inline review notes, as the gutter marks it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteMark {
    pub side: usize,
    pub line: usize,
    /// an open task is on it (else only comments or resolved tasks)
    pub open_task: bool,
    pub resolved: bool,
}

/// Where the view drew itself last frame, for things laid over it.
#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    pub body: Rect,
    pub pane_x: [f32; 2],
    pub pane_w: f32,
    pub gutter: f32,
    pub rh: f32,
}

/// A run of changed rows as line ranges on both sides (0-based, half-open).
#[derive(Clone, Debug)]
struct Hunk {
    rows: Range<usize>,
    o: [usize; 2],
    n: [usize; 2],
}

pub struct DiffView {
    /// scroll this row to the middle on the next frame
    center_row: Option<usize>,
    /// scroll this row near the top on the next frame
    top_row: Option<usize>,
    /// who last changed each line of the analysed text, per side
    pub blame: [Option<crate::blame::FileBlame>; 2],
    /// what to blame per side, once worked out (reset with the analysis)
    pub blame_keys: Option<[Option<crate::blame::Key>; 2]>,
    pub show_blame: bool,
    /// the line whose blame the pointer is on: (side, buffer line)
    hovered_blame: Option<(usize, usize)>,
    /// where the cursor line's blame was drawn, per side (for its tooltip)
    blame_rect: [Option<(Rect, usize)>; 2],
    /// the pull requests of the commits in `blamed`
    pub blame_prs: std::collections::HashMap<git2::Oid, crate::forge::Link>,
    /// the line the menu was opened on, if it has a blame
    menu_blame: Option<(usize, usize)>,
    /// more about a line's blame, over it
    card: Option<blame_card::Card>,
    /// the commit on show, if it's one
    pub commit: Option<git2::Oid>,
    /// scroll to this row on the next frame, where the view was once before
    pub restore_rows: Option<f32>,
    views: Arc<Views>,
    idx: usize,
    path: String,
    pub kind: DiffKind,
    /// a commit in HEAD's history: its changes can be taken out of it
    pub removable: bool,
    rows: Vec<Row>,
    starts: Vec<usize>,
    hunks: Vec<Hunk>,
    marks: Vec<Mark>,
    buf: [Buffer; 2],
    /// buffer line -> line of the analysed view (None: edited since)
    seg_line: [Vec<Option<usize>>; 2],
    /// row index of each buffer line
    line_row: [Vec<usize>; 2],
    /// view line -> indices into `view.annotations`
    annos: [HashMap<usize, Vec<usize>>; 2],
    /// the rows match the buffers (no edits since the last analysis)
    analysed: bool,
    side: usize,
    cur: [Cursor; 2],
    vim: Vim,
    top: f32,
    hscroll: [f32; 2],
    follow_cursor: bool,
    queued: Vec<Key>,
    requests: Vec<Request>,
    message: Option<String>,
    pub edited_at: Option<Instant>,
    /// buffer version last sent for analysis
    pub requested_version: Option<u64>,
    hovered_button: Option<(usize, usize)>,
    /// the labelled actions over the active change, as last drawn:
    /// (rect, hunk index, action)
    toolbar: Vec<(Rect, usize, usize)>,
    hovered_tool: Option<usize>,
    /// the change under the pointer, else the one under the cursor
    active_hunk: Option<usize>,
    /// the change a right-click menu is open for
    menu_hunk: Option<Hunk>,
    /// editor font size (the font itself is egui's monospace family)
    pub font_size: f32,
    /// text for the system clipboard
    clipboard: Option<String>,
    dragging: bool,
    /// inline notes can be added (Branch Review)
    pub commentable: bool,
    /// what the two sides are called, where the revisions' own names mislead
    /// (a merge base that is also some branch's tip)
    pub labels: Option<[String; 2]>,
    /// lines with notes, marked in the gutter
    pub notes: Vec<NoteMark>,
    /// the line whose "+" (add a note) the pointer is on
    hovered_add: Option<(usize, usize)>,
    /// the line a right-click menu is open for
    menu_line: Option<(usize, usize)>,
    geometry: Option<Geometry>,
}

/// What the window's status bar shows for the diff view.
pub struct Status {
    /// NORMAL / INSERT / VISUAL... (empty without Vim)
    pub mode: &'static str,
    /// the Ex command being typed
    pub command: Option<String>,
    pub message: Option<String>,
    pub pending: String,
    /// "Ln 6, Col 1"
    pub position: String,
    /// "Change 1 of 3"
    pub change: String,
    pub hints: &'static str,
    /// who last changed the cursor line (blame on)
    pub blame: Option<String>,
}

struct Mark {
    from: usize,
    to: usize,
    side: Option<usize>,
    kind: Kind,
}

/// Geometry of one frame.
struct Metrics {
    font: FontId,
    cw: f32,
    rh: f32,
    body: Rect,
    pane_w: f32,
    gutter: f32,
}

impl Metrics {
    fn pane_x(&self, side: usize) -> f32 {
        self.body.left() + side as f32 * (self.pane_w + GAP)
    }
    fn text_x(&self, side: usize, hscroll: &[f32; 2]) -> f32 {
        self.pane_x(side) + self.gutter - hscroll[side]
    }
    fn page_rows(&self) -> usize {
        (self.body.height() / self.rh).floor().max(1.0) as usize
    }
    fn row_y(&self, row: usize, top: f32) -> f32 {
        self.body.top() + row as f32 * self.rh - top
    }
}

impl DiffView {
    /// `worktree`: the editable working-tree buffer (unstaged diffs only).
    pub fn new(views: Arc<Views>, idx: usize, kind: DiffKind, worktree: Option<Buffer>) -> Self {
        let view = &views.files[idx];
        let path = view.new_path.clone().or(view.old_path.clone()).unwrap_or_default();
        let old = Buffer::read_only(lines_of(&view.old_lines));
        let new = worktree.unwrap_or_else(|| Buffer::read_only(lines_of(&view.new_lines)));
        let mut v = Self {
            center_row: None,
            top_row: None,
            blame: [None, None],
            blame_keys: None,
            show_blame: false,
            hovered_blame: None,
            blame_rect: [None, None],
            blame_prs: Default::default(),
            menu_blame: None,
            card: None,
            commit: None,
            restore_rows: None,
            views: views.clone(),
            idx,
            path,
            kind,
            rows: Vec::new(),
            starts: Vec::new(),
            hunks: Vec::new(),
            marks: Vec::new(),
            buf: [old, new],
            seg_line: Default::default(),
            line_row: Default::default(),
            annos: Default::default(),
            analysed: false,
            side: NEW,
            cur: Default::default(),
            vim: Vim::default(),
            top: f32::NAN,
            hscroll: [0.0; 2],
            follow_cursor: false,
            queued: Vec::new(),
            requests: Vec::new(),
            message: None,
            edited_at: None,
            requested_version: None,
            hovered_button: None,
            toolbar: Vec::new(),
            hovered_tool: None,
            active_hunk: None,
            menu_hunk: None,
            removable: false,
            font_size: 13.0,
            clipboard: None,
            dragging: false,
            commentable: false,
            labels: None,
            notes: Vec::new(),
            hovered_add: None,
            menu_line: None,
            geometry: None,
        };
        v.adopt(views, idx, true);
        if v.buf[NEW].lines.is_empty() {
            v.side = OLD;
        }
        if let Some(&first) = v.starts.first() {
            v.cursor_to_row(first);
        }
        v
    }

    fn view(&self) -> &FileView {
        // the diff without moves (Code movement shows those)
        &self.views.files[self.idx]
    }

    /// New views from a fresh analysis. Returns false if the file is no
    /// longer in them (e.g. all of it was staged).
    pub fn refresh(&mut self, views: Arc<Views>) -> bool {
        match views.find(&self.path) {
            Some(idx) => {
                self.adopt(views, idx, false);
                true
            }
            None => false,
        }
    }

    /// Takes a view's alignment if it matches the buffers (an analysis of
    /// older text is ignored: another one is on its way).
    fn adopt(&mut self, views: Arc<Views>, idx: usize, first: bool) {
        // the view drawn (`view()`): rows and label indexes must come from it
        let view = &views.files[idx];
        let new_lines = lines_of(&view.new_lines);
        let matches = self.buf[NEW].readonly || new_lines == self.buf[NEW].lines;
        if !matches && !first {
            return;
        }
        self.buf[OLD] = Buffer::read_only(lines_of(&view.old_lines));
        if self.buf[NEW].readonly {
            self.buf[NEW] = Buffer::read_only(new_lines);
        }
        self.rows = rows::build(view);
        self.seg_line = [
            (0..self.buf[OLD].lines.len()).map(Some).collect(),
            (0..self.buf[NEW].lines.len()).map(|l| matches.then_some(l)).collect(),
        ];
        let mut annos: [HashMap<usize, Vec<usize>>; 2] = Default::default();
        for (i, a) in view.annotations.iter().enumerate() {
            annos[side_index(a.side)].entry(a.line).or_default().push(i);
        }
        self.annos = annos;
        if matches {
            // blame follows the analysed text
            self.blame_keys = None;
        }
        self.views = views;
        self.idx = idx;
        self.analysed = matches;
        self.buf[NEW].take_changes();
        self.reindex();
        for side in [OLD, NEW] {
            let c = &mut self.cur[side];
            c.line = c.line.min(self.buf[side].lines.len().saturating_sub(1));
        }
    }

    fn reindex(&mut self) {
        let mut line_row = [vec![0; self.buf[OLD].lines.len()], vec![0; self.buf[NEW].lines.len()]];
        for (i, r) in self.rows.iter().enumerate() {
            if let Some(l) = r.o.filter(|&l| l < line_row[OLD].len()) {
                line_row[OLD][l] = i;
            }
            if let Some(l) = r.n.filter(|&l| l < line_row[NEW].len()) {
                line_row[NEW][l] = i;
            }
        }
        self.line_row = line_row;
        self.starts = rows::change_starts(&self.rows);
        self.hunks = hunks(&self.rows);
        self.marks = marks(&self.rows);
    }

    /// Patches the rows for an edit of the new side, until git diff runs again:
    /// lines `start..start + removed` became `inserted` lines.
    fn apply_change(&mut self, ch: Change) {
        let Change { start, removed, inserted } = ch;
        let keep = removed.min(inserted);
        let extra = inserted - keep;
        let delta = inserted as isize - removed as isize;
        let len = self.rows.len();
        let row_of = |rows: &[Row], l: usize| rows.iter().position(|r| r.n == Some(l));
        // extra lines go after the last kept line, else before the line at `start`, else at the end
        let (at, after) = match (keep > 0).then(|| row_of(&self.rows, start + keep - 1)).flatten() {
            Some(r) => (r, true),
            None => (row_of(&self.rows, start).unwrap_or(len), false),
        };
        let block = self.rows.get(at.min(len.saturating_sub(1))).map_or(0, |r| r.block);
        let fresh = |j: usize| Row { o: None, n: Some(start + keep + j), k: Kind::Chg, block, change: None };
        let mut out = Vec::with_capacity(len + extra);
        for (i, mut r) in std::mem::take(&mut self.rows).into_iter().enumerate() {
            if i == at && !after {
                out.extend((0..extra).map(fresh));
            }
            match r.n {
                Some(l) if l >= start + removed => r.n = Some((l as isize + delta) as usize),
                Some(l) if l >= start + keep => {
                    r.n = None;
                    if r.o.is_none() {
                        continue; // nothing left on this row
                    }
                    if matches!(r.k, Kind::Eq | Kind::Ws) {
                        r.k = Kind::Chg;
                    }
                }
                Some(l) if l >= start && matches!(r.k, Kind::Eq | Kind::Ws) => r.k = Kind::Chg,
                _ => {}
            }
            out.push(r);
            if i == at && after {
                out.extend((0..extra).map(fresh));
            }
        }
        if at >= len {
            out.extend((0..extra).map(fresh));
        }
        self.rows = out;
        let seg = &mut self.seg_line[NEW];
        let end = (start + removed).min(seg.len());
        seg.splice(start.min(end)..end, std::iter::repeat_n(None, inserted));
        self.analysed = false;
    }

    // ------------------------------------------------------------ app interface

    /// Vim keys, or ordinary editing.
    pub fn set_vim(&mut self, on: bool) {
        if self.vim.plain == on {
            let side = self.side;
            self.vim.leave(&mut self.buf[side], &mut self.cur[side]);
            self.vim.set_plain(!on);
        }
    }

    /// Where the cursor is: (side, line), as `goto_line` takes it.
    pub fn cursor(&self) -> (usize, usize) {
        (self.side, self.cur[self.side].line)
    }

    /// The first row on screen, for `restore_rows`.
    pub fn scroll_rows(&self) -> Option<f32> {
        self.geometry.map(|g| self.top / g.rh)
    }

    pub fn status(&self) -> Status {
        let c = self.cur[self.side];
        let row = self.cursor_row();
        let at = self.starts.iter().filter(|&&s| s <= row).count();
        let hints = match (self.kind, self.vim.plain) {
            (DiffKind::Unstaged, false) => "dp stage · do discard · :w",
            (DiffKind::Staged, false) => "do unstage",
            (DiffKind::Commit, false) => "]c [c · Tab",
            (DiffKind::Commit, true) => "F7 next change",
            (_, true) => "F7 next change · Ctrl+S save",
        };
        Status {
            mode: self.vim.mode_name(),
            command: match &self.vim.mode {
                Mode::Command(s) => Some(format!(":{s}")),
                _ => None,
            },
            message: self.message.clone(),
            pending: self.vim.pending_text(),
            position: format!("{} Ln {}, Col {}", if self.side == OLD { "Left" } else { "Right" }, c.line + 1, c.col + 1),
            change: if self.starts.is_empty() { "No changes".into() } else { format!("Change {at} of {}", self.starts.len()) },
            hints,
            blame: self.show_blame.then(|| self.blame_of(self.side, c.line)).flatten().map(|o| crate::blame::inline(&o, now_secs())),
        }
    }

    pub fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    pub fn set_message(&mut self, m: impl Into<String>) {
        self.message = Some(m.into());
    }

    pub fn dirty(&self) -> bool {
        self.buf[NEW].dirty()
    }

    pub fn analysed(&self) -> bool {
        self.analysed
    }

    /// Puts the cursor on a buffer line of a side, centred on screen.
    pub fn goto_line(&mut self, side: usize, line: usize) {
        let has = |r: &Row| if side == OLD { r.o == Some(line) } else { r.n == Some(line) };
        let Some(row) = self.rows.iter().position(has) else { return };
        self.side = side;
        self.cursor_to_row(row);
        self.center_row = Some(row);
    }

    /// Puts the cursor on a line and scrolls it near the top, with the
    /// keyboard left where it is (it may be typing in a filter).
    pub fn show_line(&mut self, side: usize, line: usize) {
        self.goto_line(side, line);
        self.top_row = self.center_row.take();
    }

    /// Selects `n` lines from the cursor's (screenshots).
    pub fn select_lines(&mut self, n: usize) {
        let side = self.side;
        let c = self.cur[side];
        self.vim.start_selection((c.line, 0));
        let last = (c.line + n.max(1) - 1).min(self.buf[side].lines.len().saturating_sub(1));
        self.cur[side] = Cursor { line: last, col: 0, want: 0 };
        self.active_hunk = self.hunks.iter().position(|h| h.rows.contains(&self.cursor_row()));
    }

    pub fn version(&self) -> u64 {
        self.buf[NEW].version
    }

    pub fn text(&self) -> String {
        self.buf[NEW].text()
    }

    pub fn mark_saved(&mut self) {
        self.buf[NEW].mark_saved();
    }

    /// The working-tree buffer, if editable (to keep unsaved edits when the
    /// view closes).
    pub fn into_buffer(self) -> Option<Buffer> {
        let [_, new] = self.buf;
        (!new.readonly).then_some(new)
    }

    /// Queues keys in Vim notation (`]c`, `<C-d>`, `<Tab>`, `<Esc>`, `<CR>`).
    pub fn queue_keys(&mut self, keys: &str) {
        let mut rest = keys;
        while let Some(ch) = rest.chars().next() {
            if ch == '<'
                && let Some(end) = rest.find('>')
            {
                let name = &rest[1..end];
                let key = match name {
                    "Tab" => Some(Key::Tab),
                    "Esc" => Some(Key::Esc),
                    "CR" => Some(Key::Enter),
                    "BS" => Some(Key::Backspace),
                    _ => name.strip_prefix("C-").and_then(|c| c.chars().next()).map(Key::Ctrl),
                };
                if let Some(key) = key {
                    self.queued.push(key);
                    rest = &rest[end + 1..];
                    continue;
                }
            }
            self.queued.push(Key::Char(ch));
            rest = &rest[ch.len_utf8()..];
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        let rect = ui.available_rect_before_wrap();
        let id = ui.scope_id().with("diff-view");
        let resp = ui.interact(rect, id, Sense::click_and_drag());
        if resp.clicked() || resp.drag_started() {
            resp.request_focus();
        }
        // a dialog over the window (a modal layer) gets the keys, not us
        let blocked = ui.memory(|m| m.top_modal_layer().is_some_and(|l| l != ui.layer_id()));
        let focused = resp.has_focus() && !blocked;
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(id, EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true })
            });
        }

        let font = FontId::monospace(self.font_size);
        let cw = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
        let rh = (self.font_size * 1.45).round();
        let pal = Palette::new(ui.visuals().dark_mode);
        let (head_h, status_h) = (26.0, 0.0);
        let body = Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + head_h),
            Pos2::new(rect.right() - RULER, rect.bottom() - status_h),
        );
        let m = Metrics {
            pane_w: ((body.width() - GAP) / 2.0).max(50.0),
            gutter: (self.digits() as f32 + 1.0) * cw + 24.0 + if self.commentable { NOTE_W } else { 0.0 }
                + if self.has_marks() { MARK_W } else { 0.0 },
            font,
            cw,
            rh,
            body,
        };

        if self.top.is_nan() {
            self.top = self.starts.first().map_or(0.0, |&f| (f as f32 - SCROLLOFF) * rh);
        }
        if let Some(row) = self.center_row.take() {
            self.top = (row as f32 * rh - body.height() / 2.0).max(0.0);
            self.follow_cursor = false;
            resp.request_focus();
        }
        if let Some(row) = self.top_row.take() {
            self.top = (row as f32 - SCROLLOFF) * rh;
            self.follow_cursor = false;
        }
        if let Some(rows) = self.restore_rows.take() {
            self.top = rows * rh;
        }
        if !self.queued.is_empty() {
            resp.request_focus();
            for key in std::mem::take(&mut self.queued) {
                self.key(key, &m);
            }
        }
        self.input(ui, &resp, focused, &m);
        self.clamp_scroll(&m);
        self.geometry = Some(Geometry { body: m.body, pane_x: [m.pane_x(OLD), m.pane_x(NEW)], pane_w: m.pane_w, gutter: m.gutter, rh: m.rh });

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, pal.bg);
        self.draw_header(&painter, &m, rect, &pal);
        self.special_toggle(ui, &painter, &m, rect, &pal);
        self.blame_rect = self.draw_rows(&painter, &m, &pal, focused);
        for side in [OLD, NEW] {
            let Some((r, line)) = self.blame_rect[side] else { continue };
            let mut text = r;
            if let Some((id, pr)) = self.blame_of(side, line).and_then(|o| self.blame_pr(&o)) {
                text.min.x += crate::ui::widgets::pr_chip(ui, &painter.with_clip_rect(m.body), r.left_center(), pr, id);
            }
            // the rest of it: more on hover, its commit on a click
            let resp = ui.interact(text.intersect(m.body), id.with(("blame", side)), Sense::click());
            if resp.hovered() {
                self.hovered_blame = Some((side, line));
                if self.blame_target(side, line).is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    painter.with_clip_rect(m.body).hline(text.left() + 6.0..=text.right(), text.bottom(), Stroke::new(1.0, pal.blame));
                }
            }
            if resp.clicked() {
                self.open_blame(side, line);
            }
        }
        self.draw_notes(&painter, &m, &pal);
        self.draw_buttons(&painter, &m, &pal);
        self.draw_toolbar(ui, &painter, &m, &pal);
        self.draw_ruler(&painter, &m, rect, &pal);
        if let Some(text) = self.clipboard.take() {
            ui.ctx().copy_text(text);
        }
        if self.dragging {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        } else if resp.hovered()
            && let Some(p) = resp.hover_pos()
            && p.y > m.body.top()
            && p.x < m.body.right()
            && self.hovered_button.is_none()
            && self.hovered_tool.is_none()
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        if self.hovered_tool.is_some() || self.hovered_add.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        // right-click on a change: its actions
        if resp.secondary_clicked() {
            self.menu_hunk = resp.interact_pointer_pos().and_then(|p| self.hunk_at(p, &m)).map(|h| self.hunks[h].clone());
            self.menu_line = resp.interact_pointer_pos().filter(|_| self.commentable).and_then(|p| self.line_at(p, &m));
            let line = resp.interact_pointer_pos().filter(|_| self.show_blame).and_then(|p| self.line_at(p, &m));
            self.menu_blame = line.filter(|&(side, line)| self.blame_of(side, line).is_some_and(|o| !o.uncommitted()) || self.blame_target(side, line).is_some());
        }
        if self.menu_hunk.is_some() || self.menu_line.is_some() || self.menu_blame.is_some() {
            resp.context_menu(|ui| self.hunk_menu(ui));
        }
        // what the small gap buttons do; who changed the line
        let note_tip = self.hovered_add.map(|(side, line)| {
            if self.notes.iter().any(|n| n.side == side && n.line == line) { "Show / hide the notes on this line\nRight-click for a comment or a task" } else { "Add a comment on this line\nRight-click to add a task" }.to_string()
        });
        let tip = if note_tip.is_some() { note_tip } else { match self.hovered_button {
            Some((h, b)) => self.actions().get(b).map(|&(label, _)| self.action_label(label, self.hunks.get(h)).trim_end_matches('…').to_string()),
            None => None,
        } };
        let mark_tip = resp.hover_pos().and_then(|p| self.mark_at(p, &m)).map(|i| {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            let c = &self.views.map.changes[i];
            let what = match (&c.old_what, &c.what) {
                (Some(a), Some(b)) if a != b => format!("{a} → {b}"),
                (a, b) => b.as_ref().or(a.as_ref()).cloned().unwrap_or_default(),
            };
            format!("{}: {what}\nClick to compare before and after in Code movement", c.kind.title())
        });
        let tip = mark_tip.or(tip);
        self.blame_card(ui, &m, tip.is_none() && !blocked);
        if let Some(tip) = tip {
            resp.on_hover_text_at_pointer(tip);
        }
    }

    /// The rows the selection covers, when it touches the change `h` (then
    /// the change's actions act on the selected lines only).
    fn selected_rows(&self, h: &Hunk) -> Option<Range<usize>> {
        let sel = self.vim.selection(&self.buf[self.side], &self.cur[self.side])?;
        let (from, mut to) = (sel.from.0, sel.to.0);
        // a mouse selection ending at the start of a line doesn't take that
        // line (Vim's visual mode does: the cursor's character is in it)
        if self.vim.plain && !sel.linewise && to > from && sel.to.1 == 0 {
            to -= 1;
        }
        let line = |r: &Row| if self.side == OLD { r.o } else { r.n };
        let first = self.rows.iter().position(|r| line(r).is_some_and(|l| l >= from))?;
        let last = self.rows.iter().rposition(|r| line(r).is_some_and(|l| l <= to))?;
        let rows = first..last + 1;
        (first <= last && rows.start < h.rows.end && h.rows.start < rows.end).then_some(rows)
    }

    /// An action's label, for the selected lines when there's a selection in `h`.
    fn action_label(&self, label: &str, h: Option<&Hunk>) -> String {
        if h.and_then(|h| self.selected_rows(h)).is_none() {
            return label.to_string();
        }
        match label {
            "Remove from Commit…" => "Remove Selected Lines from Commit…".into(),
            _ => label.replace(" Change", " Selected Lines"),
        }
    }

    /// The actions on one change: (label, `apply_hunk`'s `to_new`).
    fn actions(&self) -> &'static [(&'static str, bool)] {
        match self.kind {
            DiffKind::Unstaged => &[("Stage Change", false), ("Discard Change", true)],
            DiffKind::Staged => &[("Unstage Change", true)],
            DiffKind::Commit if self.removable => &[("Remove from Commit…", true)],
            DiffKind::Commit => &[],
        }
    }

    /// The file's path on a side (None: the file isn't there).
    pub fn path_of(&self, side: usize) -> Option<String> {
        let v = self.view();
        if side == OLD { v.old_path.clone() } else { v.new_path.clone() }
    }

    /// The analysed text of a side (what its blame is computed on).
    pub fn analysed_text(&self, side: usize) -> String {
        let v = self.view();
        let mut text = lines_of(if side == OLD { &v.old_lines } else { &v.new_lines }).join("\n");
        text.push('\n');
        text
    }

    /// Who last changed a buffer line; lines edited since the analysis are
    /// the user's own, not committed yet.
    fn blame_of(&self, side: usize, line: usize) -> Option<Arc<crate::blame::Origin>> {
        self.blame_line(side, line).map(|l| l.origin)
    }

    fn blame_line(&self, side: usize, line: usize) -> Option<crate::blame::Line> {
        let b = self.blame[side].as_ref()?;
        match self.seg_line[side].get(line).copied().flatten() {
            Some(l) => b.get(l).cloned(),
            None if line < self.buf[side].lines.len() => Some(crate::blame::Line::mine()),
            None => None,
        }
    }

    /// Whose pull requests to put in `blame_prs`: the cursor's line, the one
    /// the pointer is on, and the menu's.
    pub fn blamed(&self) -> Vec<Arc<crate::blame::Origin>> {
        if !self.show_blame {
            return Vec::new();
        }
        let lines = [Some(self.cursor()), self.hovered_blame, self.card_line(), self.menu_blame];
        lines.into_iter().flatten().filter_map(|(s, l)| self.blame_of(s, l)).collect()
    }

    fn blame_pr(&self, o: &crate::blame::Origin) -> Option<(git2::Oid, &crate::forge::Link)> {
        let id = git2::Oid::from_str(&o.id).ok()?;
        Some((id, self.blame_prs.get(&id)?))
    }

    /// The line number in the gutter under `p`: (side, buffer line).
    fn gutter_line_at(&self, p: Pos2, m: &Metrics) -> Option<(usize, usize)> {
        if p.y < m.body.top() || p.y > m.body.bottom() {
            return None;
        }
        let side = if p.x < m.pane_x(NEW) - GAP / 2.0 { OLD } else { NEW };
        let x = p.x - m.pane_x(side);
        if !(0.0..m.gutter).contains(&x) {
            return None;
        }
        let row = ((p.y - m.body.top() + self.top) / m.rh).floor();
        let r = self.rows.get(row.max(0.0) as usize).filter(|_| row >= 0.0)?;
        Some((side, if side == OLD { r.o } else { r.n }?))
    }

    /// The change on the row under `p` (either pane).
    /// The line (side, buffer line) under `p`, anywhere in a pane.
    fn line_at(&self, p: Pos2, m: &Metrics) -> Option<(usize, usize)> {
        if p.y < m.body.top() || p.y > m.body.bottom() || p.x > m.body.right() {
            return None;
        }
        let side = if p.x < m.pane_x(NEW) - GAP / 2.0 { OLD } else { NEW };
        let row = ((p.y - m.body.top() + self.top) / m.rh).floor();
        let r = self.rows.get(row.max(0.0) as usize).filter(|_| row >= 0.0)?;
        Some((side, if side == OLD { r.o } else { r.n }?))
    }

    /// Whether refactorings are marked in this file.
    fn has_marks(&self) -> bool {
        self.analysed && self.views.marks[self.idx].iter().any(|m| !m.is_empty())
    }

    fn mark_x(&self, side: usize, m: &Metrics) -> f32 {
        m.pane_x(side) + if self.commentable { NOTE_W } else { 0.0 }
    }

    /// The refactoring whose marker is under `p`.
    fn mark_at(&self, p: Pos2, m: &Metrics) -> Option<usize> {
        if !self.has_marks() { return None; }
        let (side, line) = self.gutter_line_at(p, m)?;
        if !(0.0..MARK_W).contains(&(p.x - self.mark_x(side, m))) { return None; }
        self.views.marks[self.idx][side].get(&line).copied()
    }

    /// The note button at the left of the gutter under `p`.
    fn add_at(&self, p: Pos2, m: &Metrics) -> Option<(usize, usize)> {
        if !self.commentable {
            return None;
        }
        let (side, line) = self.line_at(p, m)?;
        let x = p.x - m.pane_x(side);
        (0.0..NOTE_W).contains(&x).then_some((side, line))
    }

    /// The screen rect of a line on one side (pane wide), if it's in view.
    pub fn line_rect(&self, side: usize, line: usize) -> Option<Rect> {
        let g = self.geometry?;
        let row = *self.line_row[side].get(line)?;
        let y = g.body.top() + row as f32 * g.rh - self.top;
        if y + g.rh < g.body.top() || y > g.body.bottom() {
            return None;
        }
        Some(Rect::from_min_size(Pos2::new(g.pane_x[side], y), Vec2::new(g.pane_w, g.rh)))
    }

    pub fn geometry(&self) -> Option<Geometry> {
        self.geometry
    }

    /// The text of a line on a side.
    pub fn line_text(&self, side: usize, line: usize) -> Option<&str> {
        self.buf[side].lines.get(line).map(String::as_str)
    }

    pub fn lines(&self, side: usize) -> &[String] {
        &self.buf[side].lines
    }

    fn hunk_at(&self, p: Pos2, m: &Metrics) -> Option<usize> {
        if p.y < m.body.top() || p.y > m.body.bottom() || p.x > m.body.right() {
            return None;
        }
        let row = ((p.y - m.body.top() + self.top) / m.rh).floor();
        if row < 0.0 {
            return None;
        }
        let row = row as usize;
        self.hunks.iter().position(|h| h.rows.contains(&row))
    }

    fn hunk_menu(&mut self, ui: &mut Ui) {
        if let Some((side, line)) = self.menu_blame
            && let Some(o) = self.blame_of(side, line)
        {
            ui.label(RichText::new(crate::blame::inline(&o, now_secs())).small().weak());
            if let Some((_, pr)) = self.blame_pr(&o)
                && ui.button(format!("Open Pull Request #{} on {}", pr.number, pr.site)).clicked()
            {
                pr.open(ui.ctx());
                ui.close();
            }
            if let Some(t) = self.blame_target(side, line)
                && ui.button(Self::open_label(&t)).clicked()
            {
                self.open_blame(side, line);
                ui.close();
            }
            if self.menu_hunk.is_some() || self.menu_line.is_some() {
                ui.separator();
            }
        }
        if let Some((side, line)) = self.menu_line {
            ui.label(RichText::new(format!("Line {} ({})", line + 1, if side == OLD { "before" } else { "after" })).small().weak());
            if ui.button("Add Comment…").clicked() {
                self.requests.push(Request::AddNote { side, line, task: false });
                ui.close();
            }
            if ui.button("Add Task…").clicked() {
                self.requests.push(Request::AddNote { side, line, task: true });
                ui.close();
            }
            if self.menu_hunk.is_some() {
                ui.separator();
            }
        }
        let Some(h) = self.menu_hunk.clone() else { return };
        let lines = |r: [usize; 2]| r[1] - r[0];
        let what = match (lines(h.o), lines(h.n)) {
            (0, n) => format!("{n} added line{}", if n == 1 { "" } else { "s" }),
            (o, 0) => format!("{o} deleted line{}", if o == 1 { "" } else { "s" }),
            (o, n) => format!("{o} → {n} lines"),
        };
        ui.label(RichText::new(format!("Change: {what}")).small().weak());
        if self.kind == DiffKind::Commit && !self.removable {
            ui.add_enabled(false, egui::Button::new("Remove from Commit…"))
                .on_disabled_hover_text("Only commits in the current branch's history (not stashes) can be changed");
        }
        for &(label, to_new) in self.actions() {
            if ui.button(self.action_label(label, Some(&h))).clicked() {
                self.apply_hunk(&h, to_new);
                ui.close();
            }
        }
        ui.separator();
        if ui.button("Copy Old Lines").clicked() {
            self.clipboard = Some(self.buf[OLD].lines.get(h.o[0]..h.o[1]).unwrap_or(&[]).join("\n"));
            ui.close();
        }
        if ui.button("Copy New Lines").clicked() {
            self.clipboard = Some(self.buf[NEW].lines.get(h.n[0]..h.n[1]).unwrap_or(&[]).join("\n"));
            ui.close();
        }
    }

    // ------------------------------------------------------------ input

    fn input(&mut self, ui: &Ui, resp: &egui::Response, focused: bool, m: &Metrics) {
        self.hovered_add = resp.hover_pos().and_then(|p| self.add_at(p, m));
        self.hovered_button = resp.hover_pos().and_then(|p| self.button_at(p, m));
        self.hovered_tool = resp.hover_pos().and_then(|p| self.toolbar.iter().position(|t| t.0.contains(p)));
        self.hovered_blame = if self.show_blame {
            resp.hover_pos().and_then(|p| {
                let on_inline = (0..2).find_map(|s| self.blame_rect[s].filter(|(r, _)| r.contains(p)).map(|(_, l)| (s, l)));
                on_inline.or_else(|| self.gutter_line_at(p, m))
            })
        } else {
            None
        };
        // keep the bar of the change it's on while the pointer is over it
        self.active_hunk = match self.hovered_tool {
            Some(t) => Some(self.toolbar[t].1),
            None => resp.hover_pos().and_then(|p| self.hunk_at(p, m)).or_else(|| {
                let row = self.cursor_row();
                self.hunks.iter().position(|h| h.rows.contains(&row))
            }),
        };
        if resp.hovered() {
            let d = ui.input(|i| i.smooth_scroll_delta);
            if d.y != 0.0 {
                self.top -= d.y;
                self.keep_cursor_on_screen(m);
            }
            if d.x != 0.0
                && let Some(p) = resp.hover_pos()
            {
                let side = if p.x < m.pane_x(NEW) { OLD } else { NEW };
                self.hscroll[side] = (self.hscroll[side] - d.x).max(0.0);
            }
        }

        let on_ruler = |p: Pos2| p.x >= m.body.right() && p.y >= m.body.top();
        if let Some(p) = resp.interact_pointer_pos()
            && resp.is_pointer_button_down_on()
            && on_ruler(p)
            && !self.dragging
        {
            let frac = ((p.y - m.body.top()) / m.body.height()).clamp(0.0, 1.0);
            self.top = frac * self.rows.len() as f32 * m.rh - m.body.height() / 2.0;
            self.keep_cursor_on_screen(m);
        } else if resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            self.click(p, m);
        } else if resp.drag_started()
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
            && !on_ruler(origin)
            && self.button_at(origin, m).is_none()
            && !self.toolbar.iter().any(|t| t.0.contains(origin))
            && self.click(origin, m)
        {
            let c = self.cur[self.side];
            self.vim.start_selection((c.line, c.col));
            self.dragging = true;
        }
        if self.dragging {
            if let Some(p) = resp.interact_pointer_pos() {
                self.drag_to(p, m);
            }
            if !resp.dragged() {
                self.dragging = false;
                self.vim.drop_empty_selection(&self.cur[self.side]);
            }
        }

        if !focused {
            return;
        }
        for input in key_inputs(ui) {
            match input {
                KeyInput::Key(key) => self.key(key, m),
                KeyInput::Paste(text) => self.edit(m, |vim, buf, cur| vim.paste(&text, buf, cur)),
                KeyInput::F7 { back } => self.goto_change(!back, 1, m),
            }
        }
    }
    fn key(&mut self, key: Key, m: &Metrics) {
        let page = m.page_rows();
        self.edit(m, |vim, buf, cur| vim.feed(key, buf, cur, page));
    }

    /// Runs a Vim command on the focused pane, then follows up on its edits
    /// and action.
    fn edit(&mut self, m: &Metrics, f: impl FnOnce(&mut Vim, &mut Buffer, &mut Cursor) -> Option<Action>) {
        let before = self.cursor_row();
        let side = self.side;
        let mut cur = self.cur[side];
        let action = f(&mut self.vim, &mut self.buf[side], &mut cur);
        self.cur[side] = cur;
        if let Some(text) = self.vim.take_yank() {
            self.clipboard = Some(text);
        }
        let changes = self.buf[side].take_changes();
        if !changes.is_empty() {
            self.message = None;
            self.edited_at = Some(Instant::now());
            for ch in changes {
                self.apply_change(ch);
            }
            self.reindex();
        }
        self.follow_cursor = true;
        match action {
            None => {}
            Some(Action::Scroll(n)) => {
                let after = self.cursor_row();
                if after != before {
                    self.top += (after as f32 - before as f32) * m.rh;
                } else {
                    self.top += n as f32 * m.rh;
                    self.keep_cursor_on_screen(m);
                    self.follow_cursor = false;
                }
            }
            Some(Action::NextChange(n)) => self.goto_change(true, n, m),
            Some(Action::PrevChange(n)) => self.goto_change(false, n, m),
            Some(Action::OtherPane) => self.other_pane(),
            Some(Action::CursorTop) => {
                self.top = (self.cursor_row() as f32 - SCROLLOFF) * m.rh;
                self.follow_cursor = false;
            }
            Some(Action::CursorCenter) => {
                self.top = (self.cursor_row() as f32 + 0.5) * m.rh - m.body.height() / 2.0;
                self.follow_cursor = false;
            }
            Some(Action::CursorBottom) => {
                self.top = (self.cursor_row() as f32 + 1.0 + SCROLLOFF) * m.rh - m.body.height();
                self.follow_cursor = false;
            }
            // Vim: `do` takes the other window's version into this one, `dp` puts this one there
            Some(Action::DiffObtain) => self.diff_command(self.side == NEW),
            Some(Action::DiffPut) => self.diff_command(self.side == OLD),
            Some(Action::Blame) => {
                let (side, line) = self.cursor();
                self.open_blame(side, line);
            }
            Some(Action::Ex(cmd)) => self.ex(&cmd),
            Some(Action::ReadOnly) => {
                self.message = Some(
                    match (self.kind, self.side) {
                        (DiffKind::Commit, _) => "read-only: this is history",
                        (_, OLD) => "read-only: edit the right side",
                        (DiffKind::Staged, _) => "read-only: change staged code by unstaging it (do)",
                        _ => "read-only: the file is not in the working tree",
                    }
                    .into(),
                );
            }
        }
        if self.follow_cursor {
            self.scroll_to_cursor(m);
        }
    }

    fn goto_change(&mut self, next: bool, n: usize, m: &Metrics) {
        let row = self.cursor_row();
        let target = if next {
            self.starts.iter().filter(|&&s| s > row).nth(n - 1).or(self.starts.last()).copied()
        } else {
            let before: Vec<usize> = self.starts.iter().copied().filter(|&s| s < row).collect();
            before.iter().rev().nth(n - 1).or(before.first()).copied()
        };
        if let Some(target) = target {
            self.jump_to_change(target, m);
        }
    }

    fn other_pane(&mut self) {
        let other = 1 - self.side;
        if self.buf[other].lines.is_empty() {
            return;
        }
        if !self.vim.plain || self.vim.selection(&self.buf[self.side], &self.cur[self.side]).is_some() {
            self.vim.leave(&mut self.buf[self.side], &mut self.cur[self.side]);
        }
        let c = self.cur[self.side];
        let dcol = self.buf[self.side].lines.get(c.line).map_or(0, |l| display_col(l, c.col));
        let row = self.cursor_row();
        self.side = other;
        self.cursor_to_row(row);
        let c = &mut self.cur[other];
        if let Some(line) = self.buf[other].lines.get(c.line) {
            c.col = char_at_display_col(line, dcol);
            c.want = c.col;
        }
    }

    fn ex(&mut self, cmd: &str) {
        match cmd {
            "" => {}
            "w" | "w!" | "up" | "update" | "wa" | "wq" | "x" => {
                if self.buf[NEW].readonly {
                    self.message = Some("nothing to write: this diff is read-only".into());
                } else {
                    self.requests.push(Request::Save);
                }
            }
            _ => self.message = Some(format!("not a command here: :{cmd}")),
        }
    }

    /// `do` / `dp` on the change under the cursor. `to_new`: the change's
    /// old-side lines replace its new-side lines (else the other way).
    fn diff_command(&mut self, to_new: bool) {
        let row = self.cursor_row();
        let Some(h) = self.hunks.iter().find(|h| h.rows.contains(&row)).cloned() else {
            self.message = Some("no change under the cursor".into());
            return;
        };
        self.apply_hunk(&h, to_new);
    }

    fn apply_hunk(&mut self, h: &Hunk, to_new: bool) {
        if !self.analysed {
            self.message = Some("the diff is updating; try again in a moment".into());
            return;
        }
        let clip = |b: &Buffer, r: [usize; 2]| b.lines[r[0].min(b.lines.len())..r[1].min(b.lines.len())].to_vec();
        // a selection in the change: only its lines
        let picked = self.selected_rows(h).and_then(|sel| pick(&self.rows, &self.hunks, &sel, &self.buf[OLD].lines, &self.buf[NEW].lines));
        let partial = picked.is_some();
        let (h, old, new) = match picked {
            Some((span, reverted, applied)) => (span, reverted, applied),
            None => (h.clone(), clip(&self.buf[OLD], h.o), clip(&self.buf[NEW], h.n)),
        };
        let h = &h;
        if partial {
            let side = self.side;
            self.vim.leave(&mut self.buf[side], &mut self.cur[side]);
        }
        match (self.kind, to_new) {
            (DiffKind::Unstaged, false) => {
                self.requests.push(Request::Stage { o: h.o, lines: new, old_count: self.buf[OLD].lines.len() });
                self.message = Some(if partial { "staged the selected lines" } else { "staged" }.into());
            }
            (DiffKind::Unstaged, true) => {
                if self.buf[NEW].readonly {
                    self.message = Some("the file is not in the working tree".into());
                    return;
                }
                // discard: an ordinary (undoable) edit, saved if the buffer was clean
                let was_dirty = self.buf[NEW].dirty();
                let b = &mut self.buf[NEW];
                b.begin((h.n[0], 0));
                b.replace(h.n[0], h.n[1], old);
                b.commit();
                for ch in self.buf[NEW].take_changes() {
                    self.apply_change(ch);
                }
                self.reindex();
                self.edited_at = Some(Instant::now());
                let line = h.n[0].min(self.buf[NEW].lines.len().saturating_sub(1));
                self.cur[NEW] = Cursor { line, col: 0, want: 0 };
                if !was_dirty {
                    self.requests.push(Request::Save);
                }
                self.message = Some("discarded (u undoes it)".into());
            }
            (DiffKind::Staged, true) => {
                self.requests.push(Request::Unstage { n: h.n, lines: old, new_count: self.buf[NEW].lines.len() });
                self.message = Some(if partial { "unstaged the selected lines" } else { "unstaged" }.into());
            }
            (DiffKind::Staged, false) => self.message = Some("HEAD can't be changed here".into()),
            (DiffKind::Commit, _) if self.removable => {
                self.requests.push(Request::RemoveFromCommit { n: h.n, lines: old });
            }
            (DiffKind::Commit, _) => self.message = Some("read-only: this is history".into()),
        }
    }

    /// Clicks a gap button, or puts the cursor where clicked. Returns
    /// whether the cursor was placed.
    fn click(&mut self, p: Pos2, m: &Metrics) -> bool {
        if let Some(i) = self.mark_at(p, m) {
            self.requests.push(Request::ShowInMap(i));
            return false;
        }
        if let Some((side, line)) = self.add_at(p, m) {
            let has = self.notes.iter().any(|n| n.side == side && n.line == line);
            self.requests.push(if has { Request::ToggleNotes { side, line } } else { Request::AddNote { side, line, task: false } });
            return false;
        }
        if let Some(&(_, h, a)) = self.toolbar.iter().find(|t| t.0.contains(p))
            && let (Some(hunk), Some(&(_, to_new))) = (self.hunks.get(h).cloned(), self.actions().get(a))
        {
            self.apply_hunk(&hunk, to_new);
            return false;
        }
        if let Some((h, b)) = self.button_at(p, m) {
            let hunk = self.hunks[h].clone();
            // unstaged: [stage, discard]; staged: [unstage]
            let to_new = !(self.kind == DiffKind::Unstaged && b == 0);
            self.apply_hunk(&hunk, to_new);
            return false;
        }
        if p.y < m.body.top() || p.y > m.body.bottom() {
            return false;
        }
        let side = if p.x < m.pane_x(NEW) - GAP / 2.0 { OLD } else { NEW };
        let Some((line, col)) = self.point(side, p, m) else { return false };
        let (old_side, mut c) = (self.side, self.cur[self.side]);
        // a click ends a selection; insert mode only ends when leaving the pane
        if self.vim.is_visual() || self.vim.plain || (side != old_side && self.vim.is_insert()) {
            self.vim.leave(&mut self.buf[old_side], &mut c);
            self.cur[old_side] = c;
        }
        self.side = side;
        self.cur[side] = Cursor { line, col, want: col };
        true
    }

    /// The text position under `p` in pane `side`.
    fn point(&self, side: usize, p: Pos2, m: &Metrics) -> Option<(usize, usize)> {
        let row = ((p.y - m.body.top() + self.top) / m.rh).floor().max(0.0) as usize;
        let r = self.rows.get(row.min(self.rows.len().saturating_sub(1)))?;
        let line = (if side == OLD { r.o } else { r.n })?;
        let text = self.buf[side].lines.get(line)?;
        let dcol = ((p.x - m.text_x(side, &self.hscroll)) / m.cw).round().max(0.0) as usize;
        let col = char_at_display_col(text, dcol);
        // plain editing can sit after the last character
        let col = if self.vim.plain && dcol >= display_col(text, text.chars().count()) { text.chars().count() } else { col };
        Some((line, col))
    }

    fn drag_to(&mut self, p: Pos2, m: &Metrics) {
        // nearest line of this pane above / below a filler row
        let side = self.side;
        let row = ((p.y - m.body.top() + self.top) / m.rh).floor().max(0.0) as usize;
        let row = row.min(self.rows.len().saturating_sub(1));
        let line_of = |r: &Row| if side == OLD { r.o } else { r.n };
        let line = self.rows[row..].iter().find_map(line_of).or_else(|| self.rows[..row].iter().rev().find_map(line_of));
        let Some(line) = line.filter(|&l| l < self.buf[side].lines.len()) else { return };
        let text = &self.buf[side].lines[line];
        let dcol = ((p.x - m.text_x(side, &self.hscroll)) / m.cw).round().max(0.0) as usize;
        let len = text.chars().count();
        let col = if self.vim.plain && dcol >= display_col(text, len) { len } else { char_at_display_col(text, dcol) };
        self.cur[side] = Cursor { line, col, want: col };
        // scroll when dragging past the edges
        if p.y < m.body.top() {
            self.top -= m.rh;
        } else if p.y > m.body.bottom() {
            self.top += m.rh;
        }
    }

    /// The buttons in the gap, per change: (stage, discard) or (unstage).
    fn buttons(&self) -> &'static [&'static str] {
        match self.kind {
            DiffKind::Unstaged => &["+", "↶"],
            DiffKind::Staged => &["−"],
            DiffKind::Commit if self.removable => &["−"],
            DiffKind::Commit => &[],
        }
    }

    fn button_rect(&self, m: &Metrics, h: &Hunk, b: usize) -> Rect {
        let y = m.row_y(h.rows.start, self.top) + b as f32 * m.rh;
        let x = m.pane_x(OLD) + m.pane_w + GAP / 2.0;
        Rect::from_center_size(Pos2::new(x, y + m.rh / 2.0), Vec2::new(GAP - 6.0, m.rh - 2.0))
    }

    fn button_at(&self, p: Pos2, m: &Metrics) -> Option<(usize, usize)> {
        let gap = m.pane_x(OLD) + m.pane_w..m.pane_x(NEW);
        if !gap.contains(&p.x) || p.y < m.body.top() || p.y > m.body.bottom() {
            return None;
        }
        for (i, h) in self.hunks.iter().enumerate() {
            for b in 0..self.buttons().len() {
                if self.button_rect(m, h, b).contains(p) {
                    return Some((i, b));
                }
            }
        }
        None
    }

    // ------------------------------------------------------------ cursor & scrolling

    fn cursor_row(&self) -> usize {
        let c = self.cur[self.side];
        self.line_row[self.side].get(c.line).copied().unwrap_or(0)
    }

    /// Puts the cursor on the first line of this pane at or after `row`
    /// (or the last one before it).
    fn cursor_to_row(&mut self, row: usize) {
        let side = self.side;
        let line_at = |r: &Row| if side == OLD { r.o } else { r.n };
        let row = row.min(self.rows.len());
        let line = self.rows[row..].iter().find_map(line_at).or_else(|| self.rows[..row].iter().rev().find_map(line_at));
        if let Some(line) = line.filter(|&l| l < self.buf[side].lines.len()) {
            let want = self.cur[side].want;
            let len = self.buf[side].lines[line].chars().count();
            let col = if want == usize::MAX { len.saturating_sub(1) } else { want.min(len.saturating_sub(1)) };
            self.cur[side] = Cursor { line, col, want };
        }
    }

    fn jump_to_change(&mut self, row: usize, m: &Metrics) {
        self.cursor_to_row(row);
        self.cur[self.side].col = 0;
        self.cur[self.side].want = 0;
        self.top = (row as f32 - SCROLLOFF) * m.rh;
        self.follow_cursor = false;
    }

    fn scroll_to_cursor(&mut self, m: &Metrics) {
        let y = self.cursor_row() as f32 * m.rh;
        let margin = SCROLLOFF * m.rh;
        if y < self.top + margin {
            self.top = y - margin;
        } else if y + m.rh > self.top + m.body.height() - margin {
            self.top = y + m.rh - m.body.height() + margin;
        }
        let c = self.cur[self.side];
        if let Some(line) = self.buf[self.side].lines.get(c.line) {
            let x = display_col(line, c.col) as f32 * m.cw;
            let w = m.pane_w - m.gutter - 2.0 * m.cw;
            let h = &mut self.hscroll[self.side];
            if x < *h {
                *h = (x - 4.0 * m.cw).max(0.0);
            } else if x > *h + w {
                *h = x - w + 4.0 * m.cw;
            }
        }
    }

    /// After a mouse scroll: move the cursor back on screen (like Vim does).
    fn keep_cursor_on_screen(&mut self, m: &Metrics) {
        self.clamp_scroll(m);
        if self.vim.is_insert() {
            return;
        }
        let first = ((self.top / m.rh) + SCROLLOFF).ceil().max(0.0) as usize;
        let last = (((self.top + m.body.height()) / m.rh) - SCROLLOFF - 1.0).floor().max(0.0) as usize;
        let row = self.cursor_row();
        if row < first {
            self.cursor_to_row(first);
        } else if row > last && last >= first {
            let side = self.side;
            let line = self.rows[..=last.min(self.rows.len().saturating_sub(1))].iter().rev().find_map(|r| if side == OLD { r.o } else { r.n });
            if let Some(line) = line.filter(|&l| l < self.buf[side].lines.len()) {
                let len = self.buf[side].lines[line].chars().count();
                let want = self.cur[side].want;
                self.cur[side] = Cursor { line, col: want.min(len.saturating_sub(1)), want };
            }
        }
    }

    fn clamp_scroll(&mut self, m: &Metrics) {
        let max = (self.rows.len() as f32 * m.rh - m.body.height() / 2.0).max(0.0);
        self.top = self.top.clamp(0.0, max);
    }

    fn digits(&self) -> usize {
        let n = self.buf[OLD].lines.len().max(self.buf[NEW].lines.len()).max(1);
        n.to_string().len()
    }

    // ------------------------------------------------------------ drawing

    /// The ¶ button at the right of the old side's header: whitespace and
    /// special characters on or off.
    fn special_toggle(&mut self, ui: &Ui, painter: &egui::Painter, m: &Metrics, rect: Rect, pal: &Palette) {
        let head_h = m.body.top() - rect.top();
        if head_h < 12.0 {
            return;
        }
        let size = (head_h - 4.0).min(20.0);
        let r = Rect::from_center_size(Pos2::new(m.pane_x(OLD) + m.pane_w - size / 2.0 - 6.0, rect.top() + head_h / 2.0), Vec2::splat(size));
        let resp = ui.interact(r, ui.scope_id().with("special-toggle"), Sense::click()).on_hover_text(if special() { "Hide whitespace and special characters" } else { "Show whitespace and special characters (·, →, ↵ and invisible ones)" });
        let on = special();
        if on || resp.hovered() {
            painter.rect_filled(r, 3.0, if on { pal.mov_border.gamma_multiply(0.3) } else { pal.button_hover });
        }
        painter.text(r.center(), Align2::CENTER_CENTER, "¶", FontId::monospace(size * 0.7), if on { pal.fg } else { pal.line_no });
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            self.requests.push(Request::ToggleSpecial);
        }
    }

    fn draw_header(&self, painter: &egui::Painter, m: &Metrics, rect: Rect, pal: &Palette) {
        let view = self.view();
        let head = Rect::from_min_max(rect.min, Pos2::new(rect.right(), m.body.top()));
        painter.rect_filled(head, 0.0, pal.header);
        let [old_label, new_label] = match &self.labels {
            Some([old, new]) => [old, new],
            None => [&self.views.old_label, &self.views.new_label],
        };
        // the page names the file; only a rename needs both titles here
        let renamed = view.old_path != view.new_path && view.old_path.is_some() && view.new_path.is_some();
        let mut new_rest = new_label.clone();
        if self.dirty() {
            new_rest.push_str("  ● unsaved");
        }
        let sides = [(&view.old_path, old_label.clone(), "(new file)"), (&view.new_path, new_rest, "(deleted)")];
        // which side of git this is: a coloured chip at the right
        let chip = match self.kind {
            DiffKind::Staged => Some(("STAGED  HEAD → index", pal.staged)),
            DiffKind::Unstaged => Some(("UNSTAGED  index → working tree", pal.unstaged)),
            DiffKind::Commit => None,
        };
        let mut chip_left = head.right();
        if let Some((label, color)) = chip {
            let g = painter.layout_no_wrap(label.to_string(), FontId::proportional(11.0), color);
            let r = Rect::from_min_size(Pos2::new(head.right() - g.size().x - 22.0, head.center().y - 8.5), Vec2::new(g.size().x + 12.0, 17.0));
            painter.rect_filled(r, 3.0, color.gamma_multiply(0.18));
            painter.rect_stroke(r, 3.0, Stroke::new(1.0, color.gamma_multiply(0.7)), StrokeKind::Inside);
            painter.galley(Pos2::new(r.left() + 6.0, r.center().y - g.size().y / 2.0), g, color);
            painter.rect_filled(Rect::from_min_size(Pos2::new(head.left(), head.bottom() - 2.0), Vec2::new(head.width(), 2.0)), 0.0, color.gamma_multiply(0.8));
            chip_left = r.left() - 8.0;
        }
        for (side, (path, rest, missing)) in sides.iter().enumerate() {
            let right = (m.pane_x(side) + m.pane_w).min(chip_left);
            let p = painter.with_clip_rect(Rect::from_min_max(Pos2::new(m.pane_x(side), head.top()), Pos2::new(right, head.bottom())));
            let pos = Pos2::new(m.pane_x(side) + 10.0, head.center().y);
            match path {
                Some(path) => {
                    let x = if renamed { file_title(&p, pos, path, 13.0, pal.fg, pal.header_fg) + 10.0 } else { pos.x };
                    p.text(Pos2::new(x, pos.y), Align2::LEFT_CENTER, rest, FontId::proportional(12.0), pal.header_fg);
                }
                None => {
                    p.text(pos, Align2::LEFT_CENTER, *missing, FontId::proportional(12.5), pal.header_fg);
                }
            }
        }
        painter.line_segment([Pos2::new(head.left(), head.bottom()), Pos2::new(head.right(), head.bottom())], Stroke::new(1.0, pal.border));
    }

    /// Draws both panes; returns where the cursor line's blame went.
    fn draw_rows(&self, painter: &egui::Painter, m: &Metrics, pal: &Palette, focused: bool) -> [Option<(Rect, usize)>; 2] {
        let mut blame_rects: [Option<(Rect, usize)>; 2] = [None, None];
        let view = self.view();
        let first = (self.top / m.rh).floor().max(0.0) as usize;
        let count = (m.body.height() / m.rh).ceil() as usize + 1;
        let end = (first + count).min(self.rows.len());

        for side in [OLD, NEW] {
            let x0 = m.pane_x(side);
            let pane = Rect::from_min_size(Pos2::new(x0, m.body.top()), Vec2::new(m.pane_w, m.body.height()));
            let pp = painter.with_clip_rect(pane);
            let text_clip = Rect::from_min_max(Pos2::new(x0 + m.gutter, pane.top()), pane.max);
            let tp = painter.with_clip_rect(text_clip);
            let tx = m.text_x(side, &self.hscroll);
            let view_lines = if side == OLD { &view.old_lines } else { &view.new_lines };
            let buf = &self.buf[side];
            let sel = if side == self.side { self.vim.selection(buf, &self.cur[side]) } else { None };
            let mut filler_from: Option<f32> = None;

            for i in first..end {
                let r = &self.rows[i];
                let y = m.row_y(i, self.top);
                let row_rect = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(m.pane_w, m.rh));
                let line = if side == OLD { r.o } else { r.n };
                let is_filler = line.is_none();

                match (is_filler, filler_from) {
                    (true, None) => filler_from = Some(y),
                    (false, Some(from)) => {
                        hatch(&pp, Rect::from_min_max(Pos2::new(x0, from), Pos2::new(x0 + m.pane_w, y)), pal.filler);
                        filler_from = None;
                    }
                    _ => {}
                }
                if is_filler {
                    continue;
                }

                let line = line.unwrap();
                let Some(text) = buf.lines.get(line) else { continue };
                let (tint, sign) = match (r.k, side) {
                    (Kind::Chg, OLD) => (Some(pal.del_line), "−"),
                    (Kind::Chg, _) => (Some(pal.ins_line), "+"),
                    (Kind::Fmt, _) => (Some(pal.fmt_line), "≈"),
                    (Kind::Ws, _) => (None, "·"),
                    _ => (None, ""),
                };
                if let Some(t) = tint {
                    pp.rect_filled(row_rect, 0.0, t);
                }
                let is_cursor_line = side == self.side && line == self.cur[side].line;
                if is_cursor_line && focused && sel.is_none() {
                    pp.rect_filled(row_rect, 0.0, pal.cursor_line);
                }
                if let Some(sel) = sel
                    && let Some((c0, c1)) = selected_cols(&sel, line, text)
                {
                    let x0 = tx + display_col(text, c0) as f32 * m.cw;
                    let len = text.chars().count();
                    let x1 = tx + display_col(text, c1.min(len)) as f32 * m.cw + if c1 > len { m.cw * 0.6 } else { 0.0 };
                    let color = if focused { pal.selection } else { pal.selection.gamma_multiply(0.6) };
                    tp.rect_filled(Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + m.rh)), 0.0, color);
                }
                gutter(&pp, m, row_rect, &(line + 1).to_string(), sign, if is_cursor_line { pal.fg } else { pal.line_no }, pal);

                if self.has_marks() && self.views.marks[self.idx][side].contains_key(&line) {
                    let center = Pos2::new(self.mark_x(side, m) + MARK_W / 2.0, row_rect.center().y);
                    let badge = Rect::from_center_size(center, Vec2::new(16., (m.rh - 2.).min(17.)));
                    pp.rect_filled(badge, 4., pal.mov_border.gamma_multiply(0.20));
                    pp.rect_stroke(badge, 4., Stroke::new(1., pal.mov_border), StrokeKind::Inside);
                    pp.text(center, Align2::CENTER_CENTER, "⇄", FontId::proportional(11.), pal.fg);
                }

                // the analysed highlighting while the line is as analysed, plain text once edited
                let analysed = self.seg_line[side].get(line).copied().flatten();
                let segs = analysed.and_then(|v| view_lines.get(v)).filter(|s| seg_text_eq(s, text));
                let galley = match segs {
                    Some(segs) => tp.layout_job(job(segs, m, pal, false)),
                    None => tp.layout_job(job(&[(text.clone(), "eq", "")], m, pal, false)),
                };
                let width = galley.size().x;
                tp.galley(Pos2::new(tx, y), galley, pal.fg);
                // a CRLF line ending, with special characters shown
                if special()
                    && segs.is_some()
                    && analysed.is_some_and(|v| view.cr[side].get(v) == Some(&true))
                {
                    tp.text(Pos2::new(tx + width, y + m.rh / 2.0), Align2::LEFT_CENTER, CR_MARK, m.font.clone(), pal.line_no.gamma_multiply(0.55));
                }

                let mut x = tx + width + 3.0 * m.cw;
                if let Some(v) = analysed
                    && let Some(ids) = self.annos[side].get(&v)
                {
                    for a in ids.iter().filter_map(|&a| view.annotations.get(a)) {
                        let g = tp.layout_no_wrap(a.text.clone(), FontId::proportional(12.0), pal.anno);
                        let w = g.size().x;
                        tp.galley(Pos2::new(x, y + (m.rh - g.size().y) / 2.0), g, pal.anno);
                        x += w + 2.0 * m.cw;
                    }
                }
                // the cursor line's blame, at its end (like GitLens / gitsigns)
                if self.show_blame
                    && is_cursor_line
                    && let Some(o) = self.blame_of(side, line)
                {
                    let room = text_clip.right() - m.cw - x;
                    // after the code, cut short to fit; none if the line fills the pane
                    if room >= 80.0 {
                        // the pull request goes first: `ui` puts it there
                        let chip = self.blame_pr(&o).map_or(0.0, |(_, pr)| crate::ui::widgets::pr_chip_width(&tp, pr) + 6.0);
                        let mut job = egui::text::LayoutJob::simple_singleline(crate::blame::inline(&o, now_secs()), FontId::proportional(12.0), pal.blame);
                        job.wrap = egui::text::TextWrapping { max_width: room - chip, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                        let g = tp.layout_job(job);
                        let r = Rect::from_min_size(Pos2::new(x, y + (m.rh - g.size().y) / 2.0), g.size() + Vec2::new(chip, 0.0));
                        tp.galley(r.min + Vec2::new(chip, 0.0), g, pal.blame);
                        blame_rects[side] = Some((r, line));
                    }
                }

                if is_cursor_line {
                    let c = self.cur[side];
                    let x = tx + display_col(text, c.col) as f32 * m.cw;
                    let insert = (self.vim.is_insert() || self.vim.plain) && focused;
                    let rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(if insert { 2.0 } else { m.cw }, m.rh));
                    if focused {
                        tp.rect_filled(rect, 0.0, pal.cursor);
                    } else {
                        tp.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0, pal.cursor), StrokeKind::Inside);
                    }
                }
            }
            if let Some(from) = filler_from {
                let bottom = m.row_y(end, self.top);
                hatch(&pp, Rect::from_min_max(Pos2::new(x0, from), Pos2::new(x0 + m.pane_w, bottom)), pal.filler);
            }
        }
        for x in [m.pane_x(OLD) + m.pane_w, m.pane_x(NEW)] {
            painter.line_segment([Pos2::new(x, m.body.top()), Pos2::new(x, m.body.bottom())], Stroke::new(1.0, pal.border));
        }
        blame_rects
    }

    /// Note markers and the add-a-note button, at the left of the gutter.
    fn draw_notes(&self, painter: &egui::Painter, m: &Metrics, pal: &Palette) {
        if !self.commentable {
            return;
        }
        for side in [OLD, NEW] {
            let pane = Rect::from_min_size(Pos2::new(m.pane_x(side), m.body.top()), Vec2::new(m.pane_w, m.body.height()));
            let p = painter.with_clip_rect(pane);
            let spot = |line: usize| {
                let row = *self.line_row[side].get(line)?;
                let y = m.row_y(row, self.top);
                (y + m.rh >= m.body.top() && y <= m.body.bottom()).then(|| Rect::from_min_size(Pos2::new(m.pane_x(side) + 2.0, y + 2.0), Vec2::new(NOTE_W - 4.0, m.rh - 4.0)))
            };
            for n in self.notes.iter().filter(|n| n.side == side) {
                let Some(r) = spot(n.line) else { continue };
                let color = if n.open_task { pal.note_task } else if n.resolved { pal.line_no } else { pal.note_comment };
                p.rect_filled(r, 3.0, color);
                let glyph = if n.open_task { "!" } else if n.resolved { "✓" } else { "…" };
                p.text(r.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(11.0), pal.bg);
            }
            if let Some((s, line)) = self.hovered_add
                && s == side
                && !self.notes.iter().any(|n| n.side == side && n.line == line)
                && let Some(r) = spot(line)
            {
                p.rect_filled(r, 3.0, pal.note_comment);
                p.text(r.center(), Align2::CENTER_CENTER, "+", FontId::proportional(14.0), pal.bg);
            }
        }
    }

    fn draw_buttons(&self, painter: &egui::Painter, m: &Metrics, pal: &Palette) {
        let labels = self.buttons();
        if labels.is_empty() {
            return;
        }
        let p = painter.with_clip_rect(Rect::from_min_max(Pos2::new(m.pane_x(OLD) + m.pane_w, m.body.top()), Pos2::new(m.pane_x(NEW), m.body.bottom())));
        for (i, h) in self.hunks.iter().enumerate() {
            let y = m.row_y(h.rows.start, self.top);
            if y + m.rh * labels.len() as f32 <= m.body.top() || y > m.body.bottom() {
                continue;
            }
            for (b, label) in labels.iter().enumerate() {
                let r = self.button_rect(m, h, b);
                let hovered = self.hovered_button == Some((i, b));
                if hovered {
                    p.rect_filled(r, 3.0, pal.button_hover);
                }
                let color = if !self.analysed { pal.line_no.gamma_multiply(0.5) } else if hovered { pal.fg } else { pal.line_no };
                p.text(r.center(), Align2::CENTER_CENTER, *label, FontId::proportional(15.0), color);
            }
        }
    }

    /// Labelled buttons for the active change, at the top right of the new
    /// pane (kept in view while the change is), like VS Code's inline actions.
    fn draw_toolbar(&mut self, ui: &Ui, painter: &egui::Painter, m: &Metrics, pal: &Palette) {
        self.toolbar.clear();
        let actions = self.actions();
        let Some((hi, h)) = self.active_hunk.and_then(|i| self.hunks.get(i).map(|h| (i, h.clone()))) else { return };
        if actions.is_empty() {
            return;
        }
        let (top, bottom) = (m.row_y(h.rows.start, self.top), m.row_y(h.rows.end, self.top));
        if bottom <= m.body.top() || top >= m.body.bottom() {
            return;
        }
        let font = FontId::proportional(12.0);
        let height = (m.rh - 2.0).max(18.0);
        // on the change's first row, or the top of the view if that's scrolled away
        let y = top.max(m.body.top() + 1.0).min(bottom - height).max(top);
        let mut x = m.pane_x(NEW) + m.pane_w - 8.0;
        let p = painter.with_clip_rect(m.body);
        for (a, &(label, _)) in actions.iter().enumerate().rev() {
            let label = self.action_label(label, Some(&h));
            let g = ui.fonts_mut(|f| f.layout_no_wrap(label.clone(), font.clone(), pal.fg));
            let r = Rect::from_min_size(Pos2::new(x - g.size().x - 16.0, y + 1.0), Vec2::new(g.size().x + 16.0, height));
            let hovered = ui.input(|i| i.pointer.hover_pos()).is_some_and(|q| r.contains(q));
            let danger = label.starts_with("Remove") || label.starts_with("Discard");
            let fill = match (hovered, danger) {
                (true, true) => pal.del_line.gamma_multiply(2.5),
                (true, false) => pal.button_hover.gamma_multiply(2.0),
                _ => pal.header,
            };
            p.rect_filled(r, 4.0, fill);
            p.rect_stroke(r, 4.0, Stroke::new(1.0, pal.border), StrokeKind::Inside);
            p.galley(Pos2::new(r.left() + 8.0, r.center().y - g.size().y / 2.0), g, if self.analysed { pal.fg } else { pal.line_no });
            self.toolbar.push((r, hi, a));
            x = r.left() - 6.0;
        }
    }

    fn draw_ruler(&self, painter: &egui::Painter, m: &Metrics, rect: Rect, pal: &Palette) {
        let ruler = Rect::from_min_max(Pos2::new(m.body.right(), m.body.top()), Pos2::new(rect.right(), m.body.bottom()));
        painter.line_segment([ruler.left_top(), ruler.left_bottom()], Stroke::new(1.0, pal.border));
        let n = self.rows.len().max(1) as f32;
        let scale = ruler.height() / n;
        let half = ruler.width() / 2.0;
        for mk in &self.marks {
            let (x, w, color) = match (mk.side, mk.kind) {
                (_, Kind::Fmt) => (0.0, ruler.width(), pal.line_no),
                (Some(OLD), _) => (0.0, half, pal.ruler_del),
                _ => (half, half, pal.ruler_ins),
            };
            let y0 = ruler.top() + mk.from as f32 * scale;
            let h = ((mk.to - mk.from) as f32 * scale).max(2.0);
            painter.rect_filled(Rect::from_min_size(Pos2::new(ruler.left() + x, y0), Vec2::new(w, h)), 0.0, color);
        }
        let total = n * m.rh;
        let vy = ruler.top() + self.top / total * ruler.height();
        let vh = (m.body.height() / total * ruler.height()).clamp(4.0, ruler.height());
        painter.rect_filled(Rect::from_min_size(Pos2::new(ruler.left(), vy), Vec2::new(ruler.width(), vh)), 0.0, pal.ruler_view);
    }
}


/// Keyboard input for an editor, as Vim keys.
pub(crate) enum KeyInput {
    Key(Key),
    Paste(String),
    /// F7 / Shift+F7: VS Code's next / previous change
    F7 { back: bool },
}

/// This frame's keyboard events as editor input.
pub(crate) fn key_inputs(ui: &Ui) -> Vec<KeyInput> {
    ui.input(|i| {
        let mut out = Vec::new();
        for e in &i.events {
            let key = match e.clone() {
                Event::Text(s) => {
                    out.extend(s.chars().map(|ch| KeyInput::Key(Key::Char(ch))));
                    continue;
                }
                Event::Copy => Key::Ctrl('c'),
                Event::Cut => Key::Ctrl('x'),
                Event::Paste(text) => {
                    out.push(KeyInput::Paste(text));
                    continue;
                }
                Event::Key { key, pressed: true, modifiers, .. } => match key {
                    egui::Key::F7 => {
                        out.push(KeyInput::F7 { back: modifiers.shift });
                        continue;
                    }
                    egui::Key::ArrowLeft if modifiers.shift => Key::ShiftLeft,
                    egui::Key::ArrowRight if modifiers.shift => Key::ShiftRight,
                    egui::Key::ArrowUp if modifiers.shift => Key::ShiftUp,
                    egui::Key::ArrowDown if modifiers.shift => Key::ShiftDown,
                    egui::Key::Home if modifiers.shift => Key::ShiftHome,
                    egui::Key::End if modifiers.shift => Key::ShiftEnd,
                    egui::Key::ArrowLeft if modifiers.ctrl => Key::WordLeft,
                    egui::Key::ArrowRight if modifiers.ctrl => Key::WordRight,
                    egui::Key::Escape => Key::Esc,
                    egui::Key::Enter => Key::Enter,
                    egui::Key::Backspace => Key::Backspace,
                    egui::Key::Delete => Key::Delete,
                    egui::Key::Tab => Key::Tab,
                    egui::Key::ArrowUp => Key::Up,
                    egui::Key::ArrowDown => Key::Down,
                    egui::Key::ArrowLeft => Key::Left,
                    egui::Key::ArrowRight => Key::Right,
                    egui::Key::PageUp => Key::PageUp,
                    egui::Key::PageDown => Key::PageDown,
                    egui::Key::Home => Key::Home,
                    egui::Key::End => Key::End,
                    // Ctrl-[ is Esc in Vim
                    egui::Key::OpenBracket if modifiers.ctrl => Key::Esc,
                    k if modifiers.ctrl => match k.name().chars().next() {
                        Some(c) if k.name().len() == 1 && modifiers.shift => Key::Ctrl(c.to_ascii_uppercase()),
                        Some(c) if k.name().len() == 1 => Key::Ctrl(c.to_ascii_lowercase()),
                        _ => continue,
                    },
                    _ => continue,
                },
                _ => continue,
            };
            out.push(KeyInput::Key(key));
        }
        out
    })
}

/// The selected columns of `line` (end exclusive; one past the length
/// means the newline is selected too).
pub(crate) fn selected_cols(sel: &Selection, line: usize, text: &str) -> Option<(usize, usize)> {
    if line < sel.from.0 || line > sel.to.0 {
        return None;
    }
    let len = text.chars().count();
    if sel.linewise {
        return Some((0, len + 1));
    }
    let c0 = if line == sel.from.0 { sel.from.1 } else { 0 };
    let c1 = if line == sel.to.0 { sel.to.1 } else { len + 1 };
    (c1 > c0).then_some((c0, c1))
}

fn gutter(p: &egui::Painter, m: &Metrics, row: Rect, num: &str, sign: &str, color: Color32, pal: &Palette) {
    let right = row.left() + m.gutter - 20.0;
    p.text(Pos2::new(right, row.center().y), Align2::RIGHT_CENTER, num, m.font.clone(), color);
    p.text(Pos2::new(right + 11.0, row.center().y), Align2::CENTER_CENTER, sign, m.font.clone(), pal.line_no);
}

fn side_index(side: &str) -> usize {
    if side == "old" { OLD } else { NEW }
}

fn lines_of(lines: &[Vec<Seg>]) -> Vec<String> {
    lines.iter().map(|segs| segs.iter().map(|s| s.0.as_str()).collect::<String>().trim_end_matches(['\n', '\r']).to_string()).collect()
}

fn seg_text_eq(segs: &[Seg], text: &str) -> bool {
    let mut rest = text;
    for s in segs {
        match rest.strip_prefix(s.0.trim_end_matches(['\n', '\r'])) {
            Some(r) => rest = r,
            None => return false,
        }
    }
    rest.is_empty()
}

pub(crate) fn display_col(line: &str, col: usize) -> usize {
    let mut d = 0;
    for ch in line.chars().take(col) {
        d += if ch == '\t' { TAB - d % TAB } else { 1 };
    }
    d
}

pub(crate) fn char_at_display_col(line: &str, target: usize) -> usize {
    let mut d = 0;
    for (i, ch) in line.chars().enumerate() {
        d += if ch == '\t' { TAB - d % TAB } else { 1 };
        if d > target {
            return i;
        }
    }
    line.chars().count().saturating_sub(1)
}

/// One line's highlight segments as a layout job (tabs expanded).
fn job(segs: &[Seg], m: &Metrics, pal: &Palette, italic: bool) -> LayoutJob {
    seg_job(segs, &m.font, m.rh, pal, italic)
}

pub(crate) fn seg_job(segs: &[Seg], font: &FontId, rh: f32, pal: &Palette, italic: bool) -> LayoutJob {
    seg_job_with(segs, font, rh, pal, italic, Words::Diff)
}

/// How a line's word classes are painted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Words {
    /// the diff view: del / ins backgrounds, as light as its lines'
    Diff,
    /// the File map's move view: stronger del / ins, to read on the red and
    /// green line backgrounds
    Move,
}

/// Which whitespace the code shows as faint marks (· a space, → a tab),
/// as VS Code's "Render Whitespace" does.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum Whitespace {
    #[default]
    Off,
    /// leading and trailing whitespace: indentation shows
    Boundary,
    All,
}

/// The background of a special character's mark.
const SPECIAL_BG: Color32 = Color32::from_rgba_premultiplied(0x73, 0x52, 0x25, 0x80);

/// The whitespace setting, for every code line laid out (set with the
/// settings).
static WHITESPACE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn set_whitespace(w: Whitespace) {
    WHITESPACE.store(w as u8, std::sync::atomic::Ordering::Relaxed);
}

/// A file's title at `pos` (its left, vertically centred): the file name
/// bold at `size`, then its folder smaller, thinner and dimmer
/// ("link.c  src/net"). Returns where the title ends.
pub(crate) fn file_title(p: &egui::Painter, pos: Pos2, path: &str, size: f32, name_color: Color32, folder_color: Color32) -> f32 {
    let (folder, name) = match path.rsplit_once('/') {
        Some((d, n)) => (d, n),
        None => ("", path),
    };
    let font = FontId::proportional(size);
    let r = p.text(pos, Align2::LEFT_CENTER, name, font.clone(), name_color);
    // no bold face: the name twice, a little apart
    let bold = (size / 24.0).clamp(0.4, 0.8);
    p.text(pos + Vec2::new(bold, 0.0), Align2::LEFT_CENTER, name, font, name_color);
    let mut right = r.right() + bold;
    if !folder.is_empty() {
        let f = p.text(Pos2::new(right + size * 0.45, pos.y + size * 0.06), Align2::LEFT_CENTER, folder, FontId::proportional((size * 0.82).max(10.0)), folder_color.gamma_multiply(0.7));
        right = f.right();
    }
    right
}

/// Special characters shown (every space and tab, line endings, and the
/// invisible ones), as Bitbucket's toggle does.
static SPECIAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_special(on: bool) {
    SPECIAL.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn special() -> bool {
    SPECIAL.load(std::sync::atomic::Ordering::Relaxed)
}

/// What a character hard to see looks like with special characters shown
/// (one column, like the character): a no-break space °, anything with no
/// glyph of its own (zero-width, direction marks, controls) ▯.
fn special_glyph(ch: char) -> Option<char> {
    match ch {
        '\u{a0}' | '\u{2007}' | '\u{202f}' => Some('°'),
        '\t' => None,
        c if c.is_control() => Some('▯'),
        '\u{ad}' | '\u{34f}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{feff}' => Some('▯'),
        _ => None,
    }
}

/// The line-ending mark after a line that ends in CRLF.
pub(crate) const CR_MARK: &str = "↵";

/// What whitespace and special characters a line shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Show {
    whitespace: Whitespace,
    special: bool,
}

fn whitespace() -> Whitespace {
    match WHITESPACE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => Whitespace::Boundary,
        2 => Whitespace::All,
        _ => Whitespace::Off,
    }
}

/// [`seg_job`], painting "del" / "ins" for `words`; "rep" (a word that
/// was another one before) is blue either way. Whitespace shows as the setting says
/// (marks take the place of the spaces, so columns don't move).
pub(crate) fn seg_job_with(segs: &[Seg], font: &FontId, rh: f32, pal: &Palette, italic: bool, words: Words) -> LayoutJob {
    seg_job_marked(segs, font, rh, pal, italic, words, Show { whitespace: whitespace(), special: special() })
}

/// [`seg_job_with`] with whitespace and special characters shown as `show`
/// says.
fn seg_job_marked(segs: &[Seg], font: &FontId, rh: f32, pal: &Palette, italic: bool, words: Words, show: Show) -> LayoutJob {
    let mode = if show.special { Whitespace::All } else { show.whitespace };
    let mut job = LayoutJob::default();
    // which characters (by index, line breaks left out) get a mark
    let chars: Vec<char> = segs.iter().flat_map(|s| s.0.chars()).filter(|c| *c != '\n' && *c != '\r').collect();
    let lead = chars.iter().take_while(|c| c.is_whitespace()).count();
    let trail = chars.iter().rposition(|c| !c.is_whitespace()).map_or(0, |i| i + 1);
    let marked = |i: usize| match mode {
        Whitespace::Off => false,
        Whitespace::All => true,
        Whitespace::Boundary => i < lead || i >= trail,
    };
    let mark_color = pal.line_no.gamma_multiply(0.55);
    let mut col = 0;
    let mut i = 0;
    for (text, diff, syn) in segs {
        let background = match (*diff, words) {
            ("del", Words::Move) => pal.del_word,
            ("ins", Words::Move) => pal.ins_word,
            ("del", _) => pal.del_text,
            ("ins", _) => pal.ins_text,
            ("rep", _) => pal.rep_word,
            ("mov", _) => pal.mov_text,
            _ => Color32::TRANSPARENT,
        };
        let format = TextFormat { font_id: font.clone(), color: pal.syntax(syn), background, italics: italic, line_height: Some(rh), ..Default::default() };
        let marks = TextFormat { color: mark_color, ..format.clone() };
        // an invisible character: its mark on a warning colour
        let warn = TextFormat { color: pal.fg, background: SPECIAL_BG, ..format.clone() };
        // runs of plain text and of marks, each with its colour
        let (mut s, mut in_marks) = (String::with_capacity(text.len()), false);
        let flush = |s: &mut String, marks_run: bool, job: &mut LayoutJob| {
            if !s.is_empty() {
                job.append(s, 0.0, if marks_run { marks.clone() } else { format.clone() });
                s.clear();
            }
        };
        for ch in text.chars() {
            if ch == '\n' || (ch == '\r' && !show.special) {
                continue;
            }
            if let Some(g) = special_glyph(ch).filter(|_| show.special) {
                flush(&mut s, in_marks, &mut job);
                job.append(&g.to_string(), 0.0, warn.clone());
                col += 1;
                i += 1;
                continue;
            }
            let mark = (ch == ' ' || ch == '\t') && marked(i);
            if mark != in_marks {
                flush(&mut s, in_marks, &mut job);
                in_marks = mark;
            }
            match ch {
                '\t' => {
                    let n = TAB - col % TAB;
                    s.push(if mark { '→' } else { ' ' });
                    s.extend(std::iter::repeat_n(' ', n - 1));
                    col += n;
                }
                ' ' if mark => {
                    s.push('·');
                    col += 1;
                }
                _ => {
                    s.push(ch);
                    col += 1;
                }
            }
            i += 1;
        }
        flush(&mut s, in_marks, &mut job);
    }
    job
}

/// VS Code's diagonal hatch for filler rows.
pub(crate) fn hatch(p: &egui::Painter, r: Rect, color: Color32) {
    if r.height() <= 0.0 {
        return;
    }
    let p = p.with_clip_rect(r.intersect(p.clip_rect()));
    let mut x = r.left() - r.height();
    while x < r.right() {
        p.line_segment([Pos2::new(x, r.bottom()), Pos2::new(x + r.height(), r.top())], Stroke::new(1.5, color));
        x += 8.0;
    }
}

fn marks(rows: &[Row]) -> Vec<Mark> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        let r = &rows[i];
        if !matches!(r.k, Kind::Chg | Kind::Fmt) {
            i += 1;
            continue;
        }
        let mut j = i;
        let (mut o, mut n) = (false, false);
        while j < rows.len() && rows[j].block == r.block && rows[j].k == r.k {
            o |= rows[j].o.is_some();
            n |= rows[j].n.is_some();
            j += 1;
        }
        if r.k != Kind::Chg {
            out.push(Mark { from: i, to: j, side: None, kind: r.k });
        } else {
            if o {
                out.push(Mark { from: i, to: j, side: Some(OLD), kind: r.k });
            }
            if n {
                out.push(Mark { from: i, to: j, side: Some(NEW), kind: r.k });
            }
        }
        i = j;
    }
    out
}

/// Runs of changed rows as contiguous line ranges on both sides. A run whose
/// lines aren't contiguous (code moved within the file) can't be applied as
/// one block and is left out.
/// Only some lines of the changes: the changes `sel` (rows) touches, as one
/// span, with what its lines become when just the selected rows are
/// reverted (new side: the commit / worktree / index without them) and when
/// just they are applied (old side: with only them). None when the rows
/// don't line up (then the whole change is used).
fn pick(rows: &[Row], hunks: &[Hunk], sel: &Range<usize>, old: &[String], new: &[String]) -> Option<(Hunk, Vec<String>, Vec<String>)> {
    let touched: Vec<&Hunk> = hunks.iter().filter(|h| h.rows.start < sel.end && sel.start < h.rows.end).collect();
    let (first, last) = (touched.first()?, touched.last()?);
    let span = Hunk { rows: first.rows.start..last.rows.end, o: [first.o[0], last.o[1]], n: [first.n[0], last.n[1]] };
    let (mut reverted, mut applied) = (Vec::new(), Vec::new());
    let (mut next_o, mut next_n) = (span.o[0], span.n[0]);
    for i in span.rows.clone() {
        let r = &rows[i];
        // the span's lines, in order, each once
        if r.o.is_some_and(|o| o != next_o) || r.n.is_some_and(|n| n != next_n) {
            return None;
        }
        let o = r.o.map(|l| old.get(l).cloned()).map(Option::unwrap_or_default);
        let n = r.n.map(|l| new.get(l).cloned()).map(Option::unwrap_or_default);
        next_o += r.o.is_some() as usize;
        next_n += r.n.is_some() as usize;
        let chosen = r.k.changed() && sel.contains(&i);
        reverted.extend(if chosen { o.clone() } else { n.clone() });
        applied.extend(if chosen { n } else { o });
    }
    if next_o != span.o[1] || next_n != span.n[1] {
        return None;
    }
    Some((span, reverted, applied))
}

fn hunks(rows: &[Row]) -> Vec<Hunk> {
    let mut out = Vec::new();
    let (mut next_o, mut next_n) = (0, 0);
    let mut cur: Option<(Hunk, bool)> = None;
    let close = |cur: &mut Option<(Hunk, bool)>, out: &mut Vec<Hunk>, end: usize| {
        if let Some((mut h, ok)) = cur.take()
            && ok
            && (h.o[1] > h.o[0] || h.n[1] > h.n[0])
        {
            h.rows.end = end;
            out.push(h);
        }
    };
    for (i, r) in rows.iter().enumerate() {
        if !r.k.changed() {
            close(&mut cur, &mut out, i);
        } else {
            let (h, ok) = cur.get_or_insert((Hunk { rows: i..i + 1, o: [next_o, next_o], n: [next_n, next_n] }, true));
            if let Some(o) = r.o {
                *ok &= o == h.o[1];
                h.o[1] = o + 1;
            }
            if let Some(n) = r.n {
                *ok &= n == h.n[1];
                h.n[1] = n + 1;
            }
        }
        if let Some(o) = r.o {
            next_o = o + 1;
        }
        if let Some(n) = r.n {
            next_n = n + 1;
        }
    }
    close(&mut cur, &mut out, rows.len());
    out
}

pub(crate) struct Palette {
    pub(crate) bg: Color32,
    pub(crate) fg: Color32,
    pub(crate) header: Color32,
    pub(crate) header_fg: Color32,
    pub(crate) border: Color32,
    pub(crate) line_no: Color32,
    pub(crate) anno: Color32,
    pub(crate) cursor: Color32,
    pub(crate) cursor_line: Color32,
    pub(crate) del_line: Color32,
    pub(crate) ins_line: Color32,
    pub(crate) del_text: Color32,
    pub(crate) ins_text: Color32,
    pub(crate) blame: Color32,
    pub(crate) mov_text: Color32,
    pub(crate) mov_border: Color32,
    pub(crate) fmt_line: Color32,
    pub(crate) filler: Color32,
    pub(crate) ruler_del: Color32,
    pub(crate) ruler_ins: Color32,
    pub(crate) ruler_view: Color32,
    pub(crate) button_hover: Color32,
    pub(crate) selection: Color32,
    pub(crate) staged: Color32,
    pub(crate) unstaged: Color32,
    /// inline review notes: open tasks, comments
    pub(crate) note_task: Color32,
    pub(crate) note_comment: Color32,
    // the File map: a word removed / added / replaced in a move, a
    // replacement's colour, a map curve of an entity that only shifted,
    // gutter signs per side
    pub(crate) del_word: Color32,
    pub(crate) ins_word: Color32,
    pub(crate) rep_word: Color32,
    pub(crate) rep_strand: Color32,
    pub(crate) sign_del: Color32,
    pub(crate) sign_ins: Color32,
    pub(crate) dark: bool,
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied_const(r, g, b, a)
}

impl Palette {
    pub(crate) fn new(dark: bool) -> Self {
        let c = crate::ui::theme::Colors::new(dark);
        if dark {
            Self {
                bg: c.panel,
                fg: c.fg,
                header: c.panel,
                header_fg: c.fg_dim,
                border: c.border,
                line_no: Color32::from_rgb(0x7d, 0x86, 0x99),
                anno: Color32::from_rgb(0x99, 0x99, 0x99),
                cursor: rgba(0xae, 0xaf, 0xad, 0xa0),
                cursor_line: rgba(0xff, 0xff, 0xff, 0x0a),
                del_line: rgba(248, 81, 96, 34),
                ins_line: rgba(63, 185, 120, 32),
                del_text: rgba(248, 81, 96, 74),
                ins_text: rgba(63, 185, 120, 66),
                // GitLens' trailing blame grey
                blame: Color32::from_rgb(0x6e, 0x76, 0x81),
                mov_text: rgba(167, 139, 250, 82),
                mov_border: Color32::from_rgb(0xa7, 0x8b, 0xfa),
                fmt_line: rgba(128, 128, 128, 30),
                filler: rgba(204, 204, 204, 28),
                ruler_del: rgba(200, 60, 60, 200),
                ruler_ins: rgba(88, 160, 60, 200),
                ruler_view: rgba(121, 121, 121, 80),
                button_hover: rgba(128, 128, 128, 64),
                selection: Color32::from_rgb(0x3a, 0x35, 0x70),
                staged: c.staged(),
                unstaged: c.unstaged(),
                note_task: Color32::from_rgb(0xe5, 0xa5, 0x4b),
                note_comment: Color32::from_rgb(0x4d, 0xaa, 0xfc),
                del_word: rgba(255, 40, 40, 107),
                ins_word: rgba(120, 190, 60, 107),
                rep_word: rgba(56, 139, 253, 128),
                rep_strand: Color32::from_rgb(0x38, 0x8b, 0xfd),
                sign_del: Color32::from_rgb(0xf1, 0x4c, 0x4c),
                sign_ins: Color32::from_rgb(0x81, 0xb8, 0x8b),
                dark,
            }
        } else {
            Self {
                bg: c.panel,
                fg: c.fg,
                header: c.panel,
                header_fg: c.fg_dim,
                border: c.border,
                line_no: Color32::from_rgb(0x6e, 0x76, 0x81),
                anno: Color32::from_rgb(0x80, 0x80, 0x80),
                cursor: rgba(0x00, 0x00, 0x00, 0x70),
                cursor_line: rgba(0, 0, 0, 0x08),
                del_line: rgba(224, 49, 66, 26),
                ins_line: rgba(34, 160, 90, 28),
                del_text: rgba(224, 49, 66, 60),
                ins_text: rgba(34, 160, 90, 66),
                blame: Color32::from_rgb(0x8f, 0x96, 0xa0),
                mov_text: rgba(124, 58, 237, 50),
                mov_border: Color32::from_rgb(0x7c, 0x3a, 0xed),
                fmt_line: rgba(128, 128, 128, 25),
                filler: rgba(0, 0, 0, 22),
                ruler_del: rgba(200, 60, 60, 200),
                ruler_ins: rgba(88, 140, 60, 200),
                ruler_view: rgba(100, 100, 100, 60),
                button_hover: rgba(0, 0, 0, 30),
                selection: Color32::from_rgb(0xcf, 0xc6, 0xff),
                staged: c.staged(),
                unstaged: c.unstaged(),
                note_task: Color32::from_rgb(0xb2, 0x6b, 0x00),
                note_comment: Color32::from_rgb(0x00, 0x5f, 0xb8),
                del_word: rgba(255, 0, 0, 80),
                ins_word: rgba(120, 190, 60, 120),
                rep_word: rgba(9, 105, 218, 70),
                rep_strand: Color32::from_rgb(0x09, 0x69, 0xda),
                sign_del: Color32::from_rgb(0xcf, 0x22, 0x2e),
                sign_ins: Color32::from_rgb(0x58, 0x7c, 0x0c),
                dark,
            }
        }
    }

    /// The syntax classes of `crate::syntax`, coloured like VS Code's Dark+ / Light+.
    pub(crate) fn syntax(&self, class: &str) -> Color32 {
        let hex = |v: u32| Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
        let c = if self.dark {
            match class {
                "kw" | "bi" => 0x569cd6,
                "ctl" => 0xc586c0,
                "fn" | "mac" => 0xdcdcaa,
                "ty" => 0x4ec9b0,
                "str" => 0xce9178,
                "esc" => 0xd7ba7d,
                "num" => 0xb5cea8,
                "com" => 0x7ca968,
                "var" | "par" | "prop" | "attr" => 0x9cdcfe,
                "const" => 0x4fc1ff,
                "lbl" => 0xc8c8c8,
                _ => return self.fg,
            }
        } else {
            match class {
                "kw" | "bi" => 0x0000ff,
                "ctl" => 0xaf00db,
                "fn" | "mac" => 0x795e26,
                "ty" => 0x267f99,
                "str" => 0xa31515,
                "esc" => 0xee0000,
                "num" => 0x098658,
                "com" => 0x008000,
                "var" | "par" | "prop" => 0x001080,
                "attr" => 0xe50000,
                "const" => 0x0070c1,
                _ => return self.fg,
            }
        };
        hex(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(o: Option<usize>, n: Option<usize>, k: Kind) -> Row {
        Row { o, n, k, block: 0, change: None }
    }

    #[test]
    fn refactoring_markers_lead_to_code_movement() {
        let v = Arc::new(crate::diff::analysis::tests::views_of(
            &[("a.rs", "fn original(x:i32)->i32 { x + 1 }\n")],
            &[("a.rs", "fn renamed(x:i32)->i32 { x + 1 }\n")],
        ));
        let mut d = DiffView::new(v.clone(), 0, DiffKind::Staged, None);
        d.commentable = true; // notes have an independent gutter in Review
        let ctx = egui::Context::default();
        let render = |d: &mut DiffView, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 720.))),
                events, ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| d.ui(ui));
            out.textures_delta.clear();
            out.shapes.into_iter().filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.pos)),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let buttons = render(&mut d, vec![]);
        let markers: Vec<_> = buttons.iter().filter(|(t, _)| t == "⇄").collect();
        assert_eq!(markers.len(), 2);
        let pos = markers[0].1 + Vec2::new(3., 5.);
        for pressed in [true, false] {
            render(&mut d, vec![Event::PointerMoved(pos), Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
            }]);
        }
        assert_eq!(d.take_requests(), vec![Request::ShowInMap(0)]);
        assert_eq!(d.rows, rows::build(&v.files[0]));
        assert_eq!(d.hunks.len(), 1);
        assert_eq!(d.hunks[0].o, [0,1]);
        assert_eq!(d.hunks[0].n, [0,1]);
    }

    /// Functions reordered in a file: the diff is a line diff (no move
    /// labels), every line of both sides on a row.
    #[test]
    fn reordered_code_is_a_plain_line_diff() {
        let f = |n: &str| format!("int {n}(int a)\n{{\n    int {n}_x = a * 3;\n    return {n}_x + 1;\n}}\n\n");
        let old: String = ["one", "two", "three", "four"].iter().map(|n| f(n)).collect();
        let new: String = ["four", "three", "two", "one"].iter().map(|n| f(n)).collect();
        let views = Arc::new(crate::diff::analysis::tests::views_of(&[("a.c", &old)], &[("a.c", &new)]));
        assert!(!views.map.moves().is_empty(), "Code movement has the moves");
        let d = DiffView::new(views, 0, DiffKind::Commit, None);
        assert!(d.view().annotations.is_empty() && d.annos.iter().all(|m| m.is_empty()));
        assert_eq!(d.rows.iter().filter_map(|r| r.o).count(), d.view().old_lines.len());
        assert_eq!(d.rows.iter().filter_map(|r| r.n).count(), d.view().new_lines.len());
    }

    #[test]
    fn whitespace_shows_as_marks_without_moving_columns() {
        let pal = Palette::new(true);
        let font = FontId::monospace(13.0);
        let text = |mode| seg_job_marked(&[("\tif (a  b) { \n".to_string(), "eq", "")], &font, 18.0, &pal, false, Words::Diff, Show { whitespace: mode, special: false }).text;
        assert_eq!(text(Whitespace::Off), "    if (a  b) { ");
        assert_eq!(text(Whitespace::Boundary), "→   if (a  b) {·", "indentation and the trailing space");
        assert_eq!(text(Whitespace::All), "→   if·(a··b)·{·");
        for mode in [Whitespace::Off, Whitespace::Boundary, Whitespace::All] {
            assert_eq!(text(mode).chars().count(), 16, "one column per column");
        }
        // special characters: every space, and the invisible ones marked
        let special = |line: &str| seg_job_marked(&[(line.to_string(), "eq", "")], &font, 18.0, &pal, false, Words::Diff, Show { whitespace: Whitespace::Off, special: true }).text;
        assert_eq!(special("a b"), "a·b");
        assert_eq!(special("x\u{200b}y\u{a0}z\u{202e}"), "x▯y°z▯", "zero-width, no-break space, direction override");
        assert_eq!(special("a\u{7}b"), "a▯b", "a control character");
        assert_eq!(seg_job_marked(&[("x\u{200b}y".to_string(), "eq", "")], &font, 18.0, &pal, false, Words::Diff, Show { whitespace: Whitespace::Off, special: false }).text, "x\u{200b}y", "off: as it is");
    }

    #[test]
    fn hunks_cover_contiguous_changes() {
        let rows = vec![
            row(Some(0), Some(0), Kind::Eq),
            row(Some(1), None, Kind::Chg),
            row(None, Some(1), Kind::Chg),
            row(None, Some(2), Kind::Chg),
            row(Some(2), Some(3), Kind::Eq),
            row(None, Some(4), Kind::Chg),
        ];
        let h = hunks(&rows);
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].o, h[0].n, h[0].rows.clone()), ([1, 2], [1, 3], 1..4));
        assert_eq!((h[1].o, h[1].n), ([3, 3], [4, 5]));
    }

    #[test]
    fn picks_only_the_selected_lines() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        // old: a b c d      new: a B c X Y d
        let old = s(&["a", "b", "c", "d"]);
        let new = s(&["a", "B", "c", "X", "Y", "d"]);
        let rows = vec![
            row(Some(0), Some(0), Kind::Eq),
            row(Some(1), Some(1), Kind::Chg), // b -> B
            row(Some(2), Some(2), Kind::Eq),
            row(None, Some(3), Kind::Chg), // + X
            row(None, Some(4), Kind::Chg), // + Y
            row(Some(3), Some(5), Kind::Eq),
        ];
        let h = hunks(&rows);
        // just Y: the new side without Y; the old side with only Y
        let (span, reverted, applied) = pick(&rows, &h, &(4..5), &old, &new).unwrap();
        assert_eq!((span.o, span.n), ([3, 3], [3, 5]));
        assert_eq!((reverted, applied), (s(&["X"]), s(&["Y"])));
        // B and X across two changes (and the unchanged c between them)
        let (span, reverted, applied) = pick(&rows, &h, &(1..4), &old, &new).unwrap();
        assert_eq!((span.o, span.n), ([1, 3], [1, 5]));
        assert_eq!(reverted, s(&["b", "c", "Y"]));
        assert_eq!(applied, s(&["B", "c", "X"]));
        // outside any change
        assert!(pick(&rows, &h, &(0..1), &old, &new).is_none());
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}
