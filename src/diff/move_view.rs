//! The move view under the Code movement map: the file the code left
//! (left) and the file it went to (right), whole. Every block that moved
//! between the two is framed in its move's colour on both sides and joined
//! by its own ribbon across the gap. Code moved inside one file: the two
//! sides stay aligned as its diff pairs them, with a hatched gap opposite
//! what only one side has, and the ribbon shows where each block went;
//! clicking a block or ribbon focuses that move (its ends glide level, the
//! rest fades) until a click elsewhere or Esc.
//! Across files: the picked move's two ends sit level (the left file
//! slides to it). Inside a block, lines that are the same at
//! both ends are plain; lines that changed on the way are red and green
//! with the words that differ marked. Click a block or a ribbon to pick it.

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};
use super::model::Seg;

use super::analysis::Views;
use super::map::Kind;
use super::moved::{ALIKE, Word, WordRange, likeness, pair_lines, plain, refine, tag_words, word_ops_exact};
use super::view::{Palette, Words, hatch, seg_job_with};

/// How a row of the move view relates its two lines.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowKind {
    /// the same at both ends, including whitespace
    Same,
    /// changed on the way: the words that differ are marked
    Changed,
    /// only the old end has it (removed on the way)
    Removed,
    /// only the new end has it (added on the way)
    Added,
}

/// One row: the old line and the new line beside it (line number in its
/// file and highlighted text), either may be missing.
pub struct MoveRow {
    pub old: Option<(usize, Vec<Seg>)>,
    pub new: Option<(usize, Vec<Seg>)>,
    pub kind: RowKind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// lines moved (the old block)
    pub moved: usize,
    /// words replaced, removed and added on the way (a line only one end
    /// has counts as one removal or addition)
    pub replaced: usize,
    pub removed: usize,
    pub added: usize,
}

pub struct MoveView {
    pub change: usize,
    /// the block's first telling line ("int crc16_update(…)") as the code
    /// has it, highlighted (the header shows it)
    name_segs: Vec<Seg>,
    pub edited: bool,
    kind: Kind,
    /// "link.c:14–25 → util.c:12–23" (the header draws it with icons)
    #[cfg_attr(not(test), allow(dead_code))]
    pub route: String,
    /// "link.c:14–25 · 478248b^" / "util.c:12–23 · 478248b"
    pub old_label: String,
    pub new_label: String,
    /// the picked move's lines, paired (the files show them marked)
    #[cfg_attr(not(test), allow(dead_code))]
    pub rows: Vec<MoveRow>,
    pub counts: Counts,
    /// the two files (old path, new path)
    pub paths: [String; 2],
    /// each side's whole file, the moved lines marked, and how each line
    /// changed on the way (None: as it was, or not moved)
    files: [Vec<Vec<Seg>>; 2],
    kinds: [Vec<Option<RowKind>>; 2],
    /// every move between the two files: (id, old lines, new lines)
    pub moves: Vec<(usize, [usize; 2], [usize; 2])>,
    /// the picked move's lines (old, new)
    blocks: [[usize; 2]; 2],
    /// a move inside one file: both sides laid out as the diff aligns
    /// them (gaps opposite what only one side has), and kept so; else each
    /// file on its own, the old one slid so the picked move is level
    aligned: bool,
    /// each side's rows: the line on it, None for a gap
    cols: [Vec<Option<usize>>; 2],
    /// each side's line -> its row (one past the end too)
    row_of: [Vec<usize>; 2],
    /// each side's lines that end in CRLF
    cr: [Vec<bool>; 2],
    /// not drawn yet: the picked block still to put near the top
    fresh: bool,
    /// the picked move in focus (its block or ribbon clicked): its two
    /// ends slid level, everything else faded; a click elsewhere ends it
    pub focused: bool,
    /// a move was clicked: the view that shows it starts in focus
    focus_next: bool,
    /// where the files were before focus began (kept while clicks move
    /// the focus from move to move): out of focus, they go back there
    rest: Option<Rest>,
    /// out of focus, the old file's shift to keep (the one from before the
    /// focus, rather than the picked move's)
    hold: Option<f32>,
    /// gliding back: the scroll to reach
    back: Option<f32>,
    /// the old file's shift as last drawn
    shift: f32,
    /// how far the new file is scrolled (px); the old one is shifted so the
    /// picked move is level
    scroll: f32,
    /// the last frame's code height, and the ribbons and frames as drawn
    /// (for clicks)
    code_h: f32,
    hits: Vec<Hit>,
    hscroll: f32,
    /// the last frame's half page and row height (for key scrolls)
    page: f32,
    rh: f32,
}

/// Where the two files were: the new file's scroll and the old one's shift.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rest {
    scroll: f32,
    shift: f32,
}

fn text(segs: &[Seg]) -> String {
    segs.iter().map(|s| s.0.as_str()).collect::<String>().trim_end_matches(['\n', '\r']).to_string()
}

/// "14–25" (1-based), or "14" for one line.
fn lines_label(b: [usize; 2]) -> String {
    if b[1] - b[0] > 1 { format!("{}–{}", b[0] + 1, b[1]) } else { format!("{}", b[0] + 1) }
}

/// The whole text of a line as one range (without its leading and trailing
/// whitespace).
fn whole_line(s: &str, w: Word) -> Vec<WordRange> {
    let lead = s.chars().take_while(|c| c.is_whitespace()).count();
    let len = s.trim_end().chars().count();
    if len > lead { vec![(lead, len, w)] } else { Vec::new() }
}

/// A move as drawn: its id, its ribbon's top and bottom edges, its two
/// frames.
type Hit = (usize, Vec<Pos2>, Vec<Pos2>, [Rect; 2]);

/// A ribbon from a block on the left to one on the right: its top and
/// bottom edges, from the left frame's right side to the right frame's left.
fn ribbon(f: [Rect; 2]) -> (Vec<Pos2>, Vec<Pos2>) {
    let (a, b) = (f[0], f[1]);
    let (x0, x1) = (a.right(), b.left());
    let mid = (x0 + x1) / 2.0;
    let curve = |y0: f32, y1: f32| -> Vec<Pos2> {
        let c = [Pos2::new(x0, y0), Pos2::new(mid, y0), Pos2::new(mid, y1), Pos2::new(x1, y1)];
        (0..=20)
            .map(|i| {
                let t = i as f32 / 20.0;
                let u = 1.0 - t;
                (c[0].to_vec2() * (u * u * u) + c[1].to_vec2() * (3.0 * u * u * t) + c[2].to_vec2() * (3.0 * u * t * t) + c[3].to_vec2() * (t * t * t)).to_pos2()
            })
            .collect()
    };
    (curve(a.top(), b.top()), curve(a.bottom(), b.bottom()))
}

/// Whether `p` is inside the band between the edges `t` and `b`.
fn in_band(t: &[Pos2], b: &[Pos2], p: Pos2) -> bool {
    t.windows(2).zip(b.windows(2)).any(|(t, b)| {
        if p.x < t[0].x || p.x > t[1].x {
            return false;
        }
        let k = if t[1].x > t[0].x { (p.x - t[0].x) / (t[1].x - t[0].x) } else { 0.0 };
        let (yt, yb) = (t[0].y + (t[1].y - t[0].y) * k, b[0].y + (b[1].y - b[0].y) * k);
        p.y >= yt.min(yb) && p.y <= yt.max(yb)
    })
}

impl MoveView {
    /// The move view of `change` (a move with both ends), or None.
    #[cfg(test)]
    pub fn new(views: &Views, change: usize) -> Option<Self> {
        Self::in_map(views, &views.map, change)
    }

    /// The move view of `change` in `map` (the views' map, filtered): the
    /// moves it leaves out get no frame or ribbon.
    pub fn in_map(views: &Views, map: &super::map::FileMap, change: usize) -> Option<Self> {
        let c = map.change(change)?;
        let (o, n) = (&c.old, &c.new);
        let old_view = views.files.iter().find(|f| f.old_path.as_deref() == Some(o.file.as_str()))?;
        let new_view = views.files.iter().find(|f| f.new_path.as_deref() == Some(n.file.as_str()))?;
        let (old_lines, new_lines) = (&old_view.old_lines, &new_view.new_lines);
        let cr = [old_view.cr[0].clone(), new_view.cr[1].clone()];
        let ob = [o.start.min(old_lines.len()), o.end.min(old_lines.len())];
        let nb = [n.start.min(new_lines.len()), n.end.min(new_lines.len())];

        let (rows, counts) = Self::pair(old_view, new_view, ob, nb);

        // every move between these two files, marked on both
        let mut files: [Vec<Vec<Seg>>; 2] = [old_lines.iter().map(|l| plain(l)).collect(), new_lines.iter().map(|l| plain(l)).collect()];
        let mut kinds: [Vec<Option<RowKind>>; 2] = [vec![None; old_lines.len()], vec![None; new_lines.len()]];
        let mut moves = Vec::new();
        for m in &map.changes {
            if m.old.file != o.file || m.new.file != n.file || (map.hidden.contains(&m.id) && m.id != change) {
                continue;
            }
            let mb = [m.old.start.min(old_lines.len()), m.old.end.min(old_lines.len())];
            let nb2 = [m.new.start.min(new_lines.len()), m.new.end.min(new_lines.len())];
            let (rs, _) = Self::pair(old_view, new_view, mb, nb2);
            for r in rs {
                let kind = (r.kind != RowKind::Same).then_some(r.kind);
                if let Some((l, segs)) = r.old {
                    files[0][l] = segs;
                    kinds[0][l] = kind;
                }
                if let Some((l, segs)) = r.new {
                    files[1][l] = segs;
                    kinds[1][l] = kind;
                }
            }
            moves.push((m.id, mb, nb2));
        }

        // a move inside one file: the two sides side by side as its diff
        // pairs them
        let diff = (o.file == n.file).then(|| views.files.iter().find(|f| f.old_path.as_deref() == Some(o.file.as_str()) && f.new_path.as_deref() == Some(n.file.as_str()))).flatten();
        let (aligned, cols) = match diff {
            Some(f) => (true, Self::align(&f.blocks, old_lines.len(), new_lines.len())),
            None => (false, [(0..old_lines.len()).map(Some).collect(), (0..new_lines.len()).map(Some).collect()]),
        };
        let row_of = [0, 1].map(|side| {
            let len = if side == 0 { old_lines.len() } else { new_lines.len() };
            let mut r = vec![cols[side].len(); len + 1];
            for (row, l) in cols[side].iter().enumerate() {
                if let Some(l) = *l {
                    r[l] = row;
                }
            }
            r
        });
        let short = super::file_map::short_label;
        let name_segs = Self::name_line(new_lines, nb, &n.name).or_else(|| Self::name_line(old_lines, ob, &o.name)).unwrap_or_else(|| vec![(n.name.clone(), "eq", "")]);
        Some(Self {
            change,
            name_segs,
            edited: map.is_edited(change),
            kind: c.kind,
            route: format!("{}:{} → {}:{}", o.file, lines_label(ob), n.file, lines_label(nb)),
            old_label: format!("{}:{} · {}", o.file, lines_label(ob), short(&views.old_label)),
            new_label: format!("{}:{} · {}", n.file, lines_label(nb), short(&views.new_label)),
            rows,
            counts,
            paths: [o.file.clone(), n.file.clone()],
            files,
            kinds,
            moves,
            blocks: [ob, nb],
            aligned,
            cols,
            row_of,
            cr,
            fresh: true,
            focused: false,
            focus_next: false,
            rest: None,
            hold: None,
            back: None,
            shift: 0.0,
            scroll: 0.0,
            code_h: 0.0,
            hits: Vec::new(),
            hscroll: 0.0,
            page: 0.0,
            rh: 18.0,
        })
    }

    /// The rows of a file's two sides as its diff aligns them: equal lines
    /// side by side, a changed run line by line, what only one side has
    /// opposite a gap. Lines the blocks miss come after, alone.
    fn align(blocks: &[super::model::Block], old_len: usize, new_len: usize) -> [Vec<Option<usize>>; 2] {
        let (mut old, mut new) = (Vec::new(), Vec::new());
        let (mut seen_o, mut seen_n) = (0, 0);
        for b in blocks {
            let o = b.o.map_or(0..0, |r| r[0].min(old_len)..r[1].min(old_len));
            let n = b.n.map_or(0..0, |r| r[0].min(new_len)..r[1].min(new_len));
            seen_o = seen_o.max(o.end);
            seen_n = seen_n.max(n.end);
            let rows = o.len().max(n.len());
            for i in 0..rows {
                old.push((i < o.len()).then(|| o.start + i));
                new.push((i < n.len()).then(|| n.start + i));
            }
        }
        for l in seen_o..old_len {
            old.push(Some(l));
            new.push(None);
        }
        for l in seen_n..new_len {
            old.push(None);
            new.push(Some(l));
        }
        [old, new]
    }

    /// Where line `l` of `side` starts, in px from the top of the rows.
    fn y_of(&self, side: usize, l: usize, rh: f32) -> f32 {
        self.row_of[side].get(l).copied().unwrap_or(self.cols[side].len()) as f32 * rh
    }

    /// A block's top and bottom, in px from the top of the rows.
    fn span_of(&self, side: usize, b: [usize; 2], rh: f32) -> (f32, f32) {
        let top = self.y_of(side, b[0], rh);
        let bottom = if b[1] > b[0] { self.y_of(side, b[1] - 1, rh) + rh } else { top };
        (top, bottom)
    }

    /// The line of block `b` that `name` was made from, highlighted, its
    /// indentation cut.
    fn name_line(lines: &[Vec<Seg>], b: [usize; 2], name: &str) -> Option<Vec<Seg>> {
        let want = name.trim_end_matches('…');
        let line = lines[b[0]..b[1]].iter().find(|l| {
            let t = text(l);
            let t = t.trim();
            !want.is_empty() && if want.len() < name.len() { t.starts_with(want) } else { t == want }
        })?;
        let mut segs = plain(line);
        while let Some(first) = segs.first_mut() {
            let trimmed = first.0.trim_start();
            if trimmed.is_empty() {
                segs.remove(0);
            } else {
                first.0 = trimmed.to_string();
                break;
            }
        }
        Some(segs)
    }

    /// The lines of a move's two blocks paired like a diff would pair them,
    /// and what changed on the way.
    fn pair(old: &super::model::FileView, new: &super::model::FileView, ob: [usize; 2], nb: [usize; 2]) -> (Vec<MoveRow>, Counts) {
        let (old_lines, new_lines) = (&old.old_lines, &new.new_lines);
        let same_ending = |x: usize, y: usize| {
            old.cr[0][x] == new.cr[1][y]
                && (old.no_lf[0] && x+1 == old_lines.len()) == (new.no_lf[1] && y+1 == new_lines.len())
        };
        // pair the two blocks' lines like a diff would: same lines, then the
        // changed ones by how alike they are; unlike ones stand alone
        let (a, b): (Vec<String>, Vec<String>) = (old_lines[ob[0]..ob[1]].iter().map(|l| text(l)).collect(), new_lines[nb[0]..nb[1]].iter().map(|l| text(l)).collect());
        let pairs = refine(pair_lines(&a, &b), &|l| a[l].clone(), &|l| b[l].clone());
        let mut counts = Counts { moved: ob[1] - ob[0], ..Default::default() };
        let count = |r: &[WordRange], w: Word| r.iter().filter(|x| x.2 == w).count();
        let mut rows = Vec::new();
        for (x, y) in pairs {
            let row = match (x, y) {
                (Some(x), Some(y)) if a[x] == b[y] && same_ending(ob[0]+x, nb[0]+y) => {
                    MoveRow { old: Some((ob[0] + x, plain(&old_lines[ob[0] + x]))), new: Some((nb[0] + y, plain(&new_lines[nb[0] + y]))), kind: RowKind::Same }
                }
                (Some(x), Some(y)) if likeness(&a[x], &b[y]) >= ALIKE => {
                    let (ra, rb) = word_ops_exact(&a[x], &b[y]);
                    counts.replaced += count(&ra, Word::Rep);
                    counts.removed += count(&ra, Word::Del);
                    counts.added += count(&rb, Word::Ins);
                    MoveRow { old: Some((ob[0] + x, tag_words(&plain(&old_lines[ob[0] + x]), &ra))), new: Some((nb[0] + y, tag_words(&plain(&new_lines[nb[0] + y]), &rb))), kind: RowKind::Changed }
                }
                // not alike: a line removed and one added
                (Some(x), Some(y)) => {
                    rows.push(Self::alone_old(&a, old_lines, ob, x, &mut counts));
                    Self::alone_new(&b, new_lines, nb, y, &mut counts)
                }
                (Some(x), None) => Self::alone_old(&a, old_lines, ob, x, &mut counts),
                (None, Some(y)) => Self::alone_new(&b, new_lines, nb, y, &mut counts),
                (None, None) => continue,
            };
            rows.push(row);
        }

        (rows, counts)
    }

    /// Takes over the scroll of the view this one replaces, when it shows
    /// the same two files and the new end of this move was in view: picking
    /// another move then only slides the left file.
    pub fn follow(&mut self, prev: &MoveView) {
        if prev.paths != self.paths || prev.code_h <= 0.0 {
            return;
        }
        self.focused = prev.focus_next;
        // focus going from move to move: the place to go back to stays
        if self.focused {
            self.rest = prev.rest.or(Some(Rest { scroll: prev.scroll, shift: prev.shift }));
        }
        let (y0, y1) = self.span_of(1, self.blocks[1], prev.rh);
        let (y0, y1) = (y0 - prev.scroll, y1 - prev.scroll);
        if y0 >= 0.0 && y1.min(y0 + prev.code_h * 0.5) <= prev.code_h {
            self.scroll = prev.scroll;
            self.fresh = false;
        }
        self.hscroll = prev.hscroll;
    }

    /// An old line only the old end has (blank lines aren't counted).
    fn alone_old(a: &[String], lines: &[Vec<Seg>], b: [usize; 2], x: usize, counts: &mut Counts) -> MoveRow {
        let r = whole_line(&a[x], Word::Del);
        counts.removed += usize::from(!r.is_empty());
        let kind = if r.is_empty() { RowKind::Same } else { RowKind::Removed };
        MoveRow { old: Some((b[0] + x, tag_words(&plain(&lines[b[0] + x]), &r))), new: None, kind }
    }

    /// A new line only the new end has (blank lines aren't counted).
    fn alone_new(t: &[String], lines: &[Vec<Seg>], b: [usize; 2], y: usize, counts: &mut Counts) -> MoveRow {
        let r = whole_line(&t[y], Word::Ins);
        counts.added += usize::from(!r.is_empty());
        let kind = if r.is_empty() { RowKind::Same } else { RowKind::Added };
        MoveRow { old: None, new: Some((b[0] + y, tag_words(&plain(&lines[b[0] + y]), &r))), kind }
    }

    /// Ends the focus: the files glide back to where they were before it.
    pub fn defocus(&mut self) {
        self.focused = false;
        self.focus_next = false;
        if let Some(r) = self.rest.take() {
            self.hold = Some(r.shift);
            self.back = Some(r.scroll);
        }
    }

    /// Starts the focus on the picked move, remembering where the files are.
    fn focus(&mut self) {
        self.focused = true;
        self.rest.get_or_insert(Rest { scroll: self.scroll, shift: self.shift });
        self.back = None;
    }

    pub fn scroll_lines(&mut self, n: f32) {
        self.scroll += n * self.rh;
    }

    pub fn scroll_pages(&mut self, n: f32) {
        self.scroll += n * self.page;
    }

    /// Draws the view in `rect`; `nav`: this move's place among the moves
    /// (1-based) and their count; `colour`: a move's colour. Returns the
    /// move clicked, if one was.
    pub fn ui(&mut self, ui: &mut Ui, rect: Rect, font_size: f32, nav: (usize, usize), colour: &dyn Fn(usize) -> Color32) -> Option<usize> {
        let frame = colour(self.change);
        let pal = Palette::new(ui.visuals().dark_mode);
        let p = ui.painter_at(rect);
        let font = FontId::monospace(font_size);
        let rh = (font_size * 1.45).round();
        let cw = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
        self.rh = rh;
        let (head_h, legend_h, pane_head, gap) = (48.0, 30.0, 40.0, 72.0);
        self.draw_header(&p, Rect::from_min_size(rect.min, Vec2::new(rect.width(), head_h)), &pal, nav, frame, font_size);

        let body = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + head_h), Pos2::new(rect.right(), rect.bottom() - legend_h));
        p.rect_filled(body, 0.0, pal.bg);
        let pane_w = ((body.width() - gap) / 2.0).max(60.0);
        let panes = [Rect::from_min_size(body.min, Vec2::new(pane_w, body.height())), Rect::from_min_size(Pos2::new(body.right() - pane_w, body.top()), Vec2::new(pane_w, body.height()))];
        let code_h = (body.height() - pane_head).max(rh);
        self.page = code_h / 2.0;

        // one scroll: the rows are already side by side. (The click layer
        // over the code is on top, so this one is never "hovered": ask
        // whether the pointer is inside instead.)
        let resp = ui.interact(body, ui.scope_id().with("move-view"), egui::Sense::hover());
        if resp.contains_pointer() {
            let d = ui.input(|i| i.smooth_scroll_delta);
            if d != Vec2::ZERO {
                // scrolling while it glides back: stop there
                self.back = None;
            }
            self.scroll -= d.y;
            self.hscroll = (self.hscroll - d.x).max(0.0);
        }
        // aligned: the two sides scroll as one; else the old file is shifted
        // so the picked move is level
        // (in focus, the aligned sides too, gliding there and back)
        let level = self.y_of(0, self.blocks[0][0], rh) - self.y_of(1, self.blocks[1][0], rh);
        // out of focus: where it was before the focus, else at rest
        let target = if self.focused { level } else { self.hold.unwrap_or(if self.aligned { 0.0 } else { level }) };
        let shift = ui.ctx().animate_value_with_time(ui.scope_id().with("move-view-shift"), target, if self.fresh { 0.0 } else { 0.2 });
        self.shift = shift;
        // the scroll glides back with the shift; else it follows the wheel
        let scroll_id = ui.scope_id().with("move-view-scroll");
        match self.back {
            Some(to) => {
                self.scroll = ui.ctx().animate_value_with_time(scroll_id, to, 0.2);
                if (self.scroll - to).abs() < 0.5 {
                    self.scroll = to;
                    self.back = None;
                }
                ui.ctx().request_repaint();
            }
            None => {
                ui.ctx().animate_value_with_time(scroll_id, self.scroll, 0.0);
            }
        }
        self.code_h = code_h;
        if self.fresh {
            // the picked block a fifth of the way down
            self.scroll = self.y_of(1, self.blocks[1][0], rh) - code_h * 0.2;
            self.fresh = false;
        }
        let lo = (-shift).min(0.0) - rh;
        let hi = (self.cols[1].len() as f32 * rh).max(self.cols[0].len() as f32 * rh - shift) - code_h * 0.5;
        self.scroll = self.scroll.clamp(lo, hi.max(lo));
        let tops = [self.scroll + shift, self.scroll];

        let digits = self.files.iter().map(Vec::len).max().map_or(1, |l| l.max(1).to_string().len());
        let gutter = (digits as f32 + 1.0) * cw + 24.0;
        let mut codes = [Rect::NOTHING; 2];
        for (side, r) in panes.into_iter().enumerate() {
            let hr = Rect::from_min_size(r.min, Vec2::new(r.width(), pane_head));
            p.rect_filled(hr, 0.0, pal.header);
            let label = if side == 0 { &self.old_label } else { &self.new_label };
            // the file, large and bold, to tell the two apart at a glance;
            // then its lines and revision, quieter
            let hp = p.with_clip_rect(hr.intersect(p.clip_rect()));
            let cy = hr.center().y;
            let path = &self.paths[side];
            let icon = crate::ui::file_icons::for_path(path, pal.dark);
            hp.text(Pos2::new(hr.left() + 21.0, cy), Align2::CENTER_CENTER, icon.glyph.to_string(), crate::ui::file_icons::font(21.0), icon.color.unwrap_or(pal.fg));
            let x = super::view::file_title(&hp, Pos2::new(hr.left() + 38.0, cy), path, 18.0, pal.fg, pal.header_fg);
            let rest = label.strip_prefix(path.as_str()).unwrap_or(label);
            let rest = rest.strip_prefix(':').unwrap_or(rest);
            hp.text(Pos2::new(x + 14.0, cy), Align2::LEFT_CENTER, rest, FontId::proportional(14.0), pal.header_fg);
            let code = Rect::from_min_max(Pos2::new(r.left(), hr.bottom()), r.max);
            codes[side] = code;
            let cp = p.with_clip_rect(code.intersect(p.clip_rect()));
            let keep = self.focused.then_some(self.blocks[side]);
            self.draw_file(&cp, code, side, tops[side], &font, rh, gutter, &pal, keep);
        }

        // each move: its two blocks framed, joined by its ribbon
        let clip = Rect::from_min_max(Pos2::new(body.left(), body.top() + pane_head), body.max);
        let bp = p.with_clip_rect(clip.intersect(p.clip_rect()));
        self.hits.clear();
        let mut order: Vec<usize> = (0..self.moves.len()).collect();
        // the picked one last, on top
        order.sort_by_key(|&i| self.moves[i].0 == self.change);
        for i in order {
            let (id, ob, nb) = self.moves[i];
            let picked = id == self.change;
            let c = colour(id);
            let frame = |side: usize, b: [usize; 2]| {
                let code = codes[side];
                let (t, bt) = self.span_of(side, b, rh);
                Rect::from_min_max(Pos2::new(code.left() + 1.0, code.top() + t - tops[side]), Pos2::new(code.right() - 1.0, code.top() + bt - tops[side]))
            };
            let f = [frame(0, ob), frame(1, nb)];
            let (t, b) = ribbon(f);
            // in focus, the other moves fade
            let c = if self.focused && !picked { c.gamma_multiply(0.3) } else { c };
            let fill = c.gamma_multiply(if picked { 0.35 } else { 0.16 });
            for k in 0..t.len() - 1 {
                bp.add(egui::Shape::convex_polygon(vec![t[k], t[k + 1], b[k + 1], b[k]], fill, Stroke::NONE));
            }
            let edge = Stroke::new(if picked { 1.5 } else { 1.0 }, if picked { c } else { c.gamma_multiply(0.7) });
            bp.add(egui::Shape::line(t.clone(), edge));
            bp.add(egui::Shape::line(b.clone(), edge));
            for (side, r) in f.into_iter().enumerate() {
                p.with_clip_rect(codes[side].intersect(p.clip_rect())).rect_stroke(r, CornerRadius::same(3), Stroke::new(if picked { 2.0 } else { 1.0 }, if picked { c } else { c.gamma_multiply(0.7) }), StrokeKind::Inside);
            }
            self.hits.push((id, t, b, f));
        }

        // a click on a block or a ribbon picks its move
        let click = ui.interact(clip, ui.scope_id().with("move-view-click"), egui::Sense::click());
        let mut picked = None;
        if click.clicked()
            && let Some(pos) = click.interact_pointer_pos()
        {
            // a move: it, in focus; anywhere else: out of focus
            picked = self.hit(pos);
            match picked {
                Some(id) if id == self.change => self.focus(),
                // another move: its view starts in focus (it takes over
                // the place to go back to)
                Some(_) => {
                    self.rest.get_or_insert(Rest { scroll: self.scroll, shift: self.shift });
                    self.focus_next = true;
                }
                None => self.defocus(),
            }
            ui.ctx().request_repaint();
        }
        if click.hovered() && ui.input(|i| i.pointer.hover_pos()).and_then(|p| self.hit(p)).is_some_and(|id| id != self.change || !self.focused) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        self.draw_legend(&p, Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - legend_h), rect.max), &pal);
        picked
    }

    /// The move whose ribbon or block is under `p` (the picked one first).
    fn hit(&self, p: Pos2) -> Option<usize> {
        self.hits.iter().rev().find(|(_, t, b, f)| f.iter().any(|r| r.contains(p)) || in_band(t, b, p)).map(|h| h.0)
    }

    /// A side's whole file: the moved lines on their background (red and
    /// green where they changed on the way), the rest plain.
    #[allow(clippy::too_many_arguments)]
    /// `keep`: in focus, the lines that stay bright (the rest fade).
    fn draw_file(&self, p: &egui::Painter, code: Rect, side: usize, top: f32, font: &FontId, rh: f32, gutter: f32, pal: &Palette, keep: Option<[usize; 2]>) {
        let lines = &self.files[side];
        let bright_clip = p.with_clip_rect(Rect::from_min_max(Pos2::new(code.left() + gutter, code.top()), code.max).intersect(p.clip_rect()));
        let (mut faded, mut faded_clip) = (p.clone(), bright_clip.clone());
        faded.multiply_opacity(0.3);
        faded_clip.multiply_opacity(0.3);
        let bright = p;
        let first = (top / rh).floor().max(0.0) as usize;
        // gaps (what only the other side has): hatched, a run at a time
        let mut gap_from: Option<f32> = None;
        for (row, line) in self.cols[side].iter().enumerate().skip(first) {
            let y = code.top() + row as f32 * rh - top;
            if y > code.bottom() {
                break;
            }
            let Some(l) = *line else {
                gap_from.get_or_insert(y);
                continue;
            };
            if let Some(from) = gap_from.take() {
                hatch(if keep.is_some() { &faded } else { p }, Rect::from_min_max(Pos2::new(code.left(), from), Pos2::new(code.right(), y)), pal.filler);
            }
            let Some(segs) = lines.get(l) else { continue };
            let dim = keep.is_some_and(|k| l < k[0] || l >= k[1]);
            let (p, text_clip) = if dim { (&faded, &faded_clip) } else { (bright, &bright_clip) };
            let rr = Rect::from_min_size(Pos2::new(code.left(), y), Vec2::new(code.width(), rh));
            // a line only one end has: red or green; a line edited on the
            // way shows only its marked words (no − / + signs either)
            let bg = match self.kinds[side][l] {
                Some(RowKind::Removed) => pal.del_line,
                Some(RowKind::Added) => pal.ins_line,
                _ => Color32::TRANSPARENT,
            };
            p.rect_filled(rr, 0.0, bg);
            let right = rr.left() + gutter - 20.0;
            p.text(Pos2::new(right, rr.center().y), Align2::RIGHT_CENTER, (l + 1).to_string(), font.clone(), pal.line_no);
            let galley = p.layout_job(seg_job_with(segs, font, rh, pal, false, Words::Move));
            if super::view::special() && self.cr[side].get(l) == Some(&true) {
                let x = code.left() + gutter + 4.0 - self.hscroll + galley.size().x;
                text_clip.text(Pos2::new(x, y + rh / 2.0), Align2::LEFT_CENTER, super::view::CR_MARK, font.clone(), pal.line_no.gamma_multiply(0.55));
            }
            text_clip.galley(Pos2::new(code.left() + gutter + 4.0 - self.hscroll, y + (rh - galley.size().y) / 2.0), galley, pal.fg);
        }
        if let Some(from) = gap_from {
            let end = (code.top() + self.cols[side].len() as f32 * rh - top).min(code.bottom());
            hatch(if keep.is_some() { &faded } else { p }, Rect::from_min_max(Pos2::new(code.left(), from), Pos2::new(code.right(), end)), pal.filler);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_header(&self, p: &egui::Painter, r: Rect, pal: &Palette, nav: (usize, usize), frame: Color32, font_size: f32) {
        p.rect_filled(r, 0.0, pal.header);
        p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, pal.border));
        let cy = r.center().y;
        let chip_fg = if pal.dark { Color32::from_rgb(0xd8, 0xcc, 0xff) } else { pal.mov_border };
        let mut x = r.left() + 16.0;
        let mut chips = vec![format!("⇄ {}", self.kind.title())];
        // (the others say so by their name)
        if self.edited && self.kind == Kind::Move {
            chips.push("+ edited".into());
        }
        for chip in chips {
            let g = p.layout_no_wrap(chip, FontId::proportional(13.5), chip_fg);
            let cr = Rect::from_min_size(Pos2::new(x, cy - 13.0), Vec2::new(g.size().x + 16.0, 26.0));
            p.rect_filled(cr, 4.0, frame.gamma_multiply(0.2));
            p.rect_stroke(cr, 4.0, Stroke::new(1.0, frame.gamma_multiply(0.5)), StrokeKind::Inside);
            p.galley(Pos2::new(cr.left() + 8.0, cy - g.size().y / 2.0), g, chip_fg);
            x = cr.right() + 6.0;
        }
        // right: "Move 1 of 3 · ]m next", then what changed on the way
        let mut rx = r.right() - 16.0;
        let navt = if nav.1 > 1 { format!("{} of {} · ]m next", nav.0, nav.1) } else { format!("{} of {}", nav.0, nav.1) };
        let small = FontId::proportional(13.0);
        let t = p.text(Pos2::new(rx, cy), Align2::RIGHT_CENTER, navt, small.clone(), pal.line_no);
        rx = t.left() - 20.0;
        // left: the block's line, highlighted like the code, then its route
        // with each file's icon; cut short of the navigation
        let left = p.with_clip_rect(Rect::from_min_max(r.min, Pos2::new(rx, r.bottom())).intersect(p.clip_rect()));
        let code = FontId::monospace(font_size.max(13.0) + 2.0);
        let g = p.layout_job(seg_job_with(&self.name_segs, &code, code.size * 1.3, pal, false, Words::Move));
        let name = Rect::from_min_size(Pos2::new(x + 6.0, cy - g.size().y / 2.0), g.size());
        left.galley(name.min, g, pal.fg);
        let mut route_x = name.right() + 16.0;
        for (i, (path, lines)) in [(&self.paths[0], self.blocks[0]), (&self.paths[1], self.blocks[1])].into_iter().enumerate() {
            if i == 1 {
                route_x = left.text(Pos2::new(route_x + 6.0, cy), Align2::LEFT_CENTER, "→", small.clone(), pal.line_no).right() + 6.0;
            }
            let icon = crate::ui::file_icons::for_path(path, pal.dark);
            let ir = left.text(Pos2::new(route_x + 8.0, cy), Align2::CENTER_CENTER, icon.glyph.to_string(), crate::ui::file_icons::font(16.0), icon.color.unwrap_or(pal.fg));
            route_x = left.text(Pos2::new(ir.right() + 5.0, cy), Align2::LEFT_CENTER, format!("{path}:{}", lines_label(lines)), small.clone(), pal.line_no).right();
        }
        let route = Rect::from_min_max(Pos2::new(name.right(), cy), Pos2::new(route_x, cy));
        let c = self.counts;
        let parts = [(c.added, "added", pal.sign_ins), (c.removed, "removed", pal.sign_del), (c.replaced, "replaced", pal.rep_strand)];
        let parts: Vec<_> = parts.into_iter().filter(|(n, _, _)| *n > 0).collect();
        let summary = if parts.is_empty() { vec![(c.moved, if self.edited { "lines, check endings or encoding" } else { "lines, unchanged" }, pal.line_no)] } else { parts };
        let last = summary.len() - 1;
        for (i, (n, word, color)) in summary.into_iter().enumerate() {
            if rx - route.right() < 90.0 {
                break;
            }
            let t = p.text(Pos2::new(rx, cy), Align2::RIGHT_CENTER, format!("{n} {word}"), small.clone(), color);
            rx = t.left();
            if i < last {
                let d = p.text(Pos2::new(rx - 4.0, cy), Align2::RIGHT_CENTER, "·", small.clone(), pal.line_no);
                rx = d.left() - 4.0;
            }
        }
    }

    fn draw_legend(&self, p: &egui::Painter, r: Rect, pal: &Palette) {
        p.rect_filled(r, 0.0, pal.header);
        p.line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, pal.border));
        let font = FontId::proportional(11.5);
        let mut x = r.left() + 16.0;
        let cy = r.center().y;
        for (fill, label) in [(pal.del_line, "Removed on the way"), (pal.ins_line, "Added on the way"), (pal.rep_word, "Replaced word")] {
            let sw = Rect::from_min_size(Pos2::new(x, cy - 6.0), Vec2::splat(12.0));
            p.rect_filled(sw, 2.0, fill);
            let t = p.text(Pos2::new(sw.right() + 6.0, cy), Align2::LEFT_CENTER, label, font.clone(), pal.fg);
            x = t.right() + 18.0;
        }
        if r.right() - x > 330.0 {
            p.text(Pos2::new(x, cy), Align2::LEFT_CENTER, "Plain lines: the same at both ends but for the marked words", font, pal.line_no);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::analysis::tests::views_of;
    use crate::diff::map::tests::{B, KEEP};

    fn kinds(m: &MoveView) -> Vec<RowKind> {
        m.rows.iter().map(|r| r.kind).collect()
    }

    #[test]
    fn literal_spaces_indentation_and_endings_are_visible() {
        let a = B.replace("scaled += 0x1021;", "send_message(\"a b\");");
        for b in [a.replace("a b", "ab"), a.replace("    send", "  send"), a.replace(";\n", ";\r\n"), a.trim_end().to_owned()] {
            let v = views_of(&[("a.c", &a)], &[("a.c", &b)]);
            let (rows, _) = MoveView::pair(&v.files[0], &v.files[0], [0,6], [0,6]);
            assert!(rows.iter().any(|r| r.kind != RowKind::Same), "{b:?}");
        }
    }

    #[test]
    fn an_edited_cross_file_move_shows_only_its_block() {
        let c = "int c(void)\n{\n    return 3;\n}\n";
        let v = views_of(&[("a.c", &*format!("{KEEP}\n{B}")), ("b.c", c)], &[("a.c", KEEP), ("b.c", &*format!("{c}\n{}", B.replace("0x1021", "POLY")))]);
        let m = MoveView::new(&v, v.map.moves()[0]).expect("a move view");
        use RowKind::*;
        assert_eq!(kinds(&m), [Same, Same, Same, Changed, Same, Same], "the block's 6 lines, side by side");
        assert_eq!((m.counts.moved, m.counts.replaced, m.counts.removed, m.counts.added), (6, 1, 0, 0));
        assert!(m.edited);
        assert_eq!(m.route, "a.c:6–11 → b.c:6–11");
        assert_eq!(m.old_label, "a.c:6–11 · 1234567^");
        // unchanged lines carry no diff marks; the replaced word does
        assert!(m.rows[0].new.as_ref().unwrap().1.iter().all(|s| s.1 == "eq"));
        let line = &m.rows[3].new.as_ref().unwrap().1;
        assert!(line.iter().any(|s| s.1 == "rep" && s.0 == "POLY"), "{line:?}");
        assert_eq!(m.rows[0].old.as_ref().unwrap().0, 5, "old file's line numbers");
        // the header's line: the block's first one, highlighted like the code
        assert_eq!(text(&m.name_segs), "int b(int value)");
        assert!(m.name_segs.iter().any(|s| !s.2.is_empty()), "{:?}", m.name_segs);
    }

    #[test]
    fn a_line_added_on_the_way_has_filler_opposite() {
        let f = "int f(int a)\n{\n    return a;\n}\n";
        let v = views_of(&[("a.c", &*format!("{B}\n{KEEP}\n{f}"))], &[("a.c", &*format!("{KEEP}\n{f}\n{}", B.replace("    return scaled", "    log(scaled);\n    return scaled")))]);
        let m = MoveView::new(&v, v.map.moves()[0]).expect("a move view");
        assert_eq!(m.counts.added, 1, "log(scaled) only the new end has");
        let added: Vec<&MoveRow> = m.rows.iter().filter(|r| r.kind == RowKind::Added).collect();
        assert_eq!(added.len(), 1);
        assert!(added[0].old.is_none() && text(&added[0].new.as_ref().unwrap().1).contains("log(scaled)"));
        assert!(m.rows.iter().filter(|r| r.kind != RowKind::Added).all(|r| r.kind == RowKind::Same));
    }

    #[test]
    fn every_move_between_the_two_files_gets_its_ribbon() {
        let c = "int c(int value)\n{\n    int doubled = value + value;\n    return doubled * checksum(value);\n}\n";
        let v = views_of(&[("a.c", &*format!("{B}\n{KEEP}\n{c}"))], &[("a.c", &*format!("{c}\n{KEEP}\n{}", B.replace("    return scaled", "    log(scaled);\n    return scaled")))]);
        let ids = v.map.moves();
        assert!(ids.len() >= 2, "{:?}", v.map.changes);
        let m = MoveView::new(&v, ids[0]).expect("a move view");
        assert_eq!(m.moves.len(), ids.len(), "both moves, framed and joined");
        assert_eq!(m.paths, ["a.c".to_string(), "a.c".to_string()]);
        // the whole files, with the line added on the way marked
        assert_eq!(m.files[1].len(), v.files[0].new_lines.len());
        let added = (0..m.files[1].len()).filter(|&l| m.kinds[1][l] == Some(RowKind::Added)).collect::<Vec<_>>();
        assert_eq!(added.len(), 1);
        assert!(text(&m.files[1][added[0]]).contains("log(scaled)"));
        // picking the other one keeps the view on the same files
        let mut other = MoveView::new(&v, ids[1]).unwrap();
        other.follow(&m);
        assert_eq!(other.paths, m.paths);
    }

    #[test]
    fn a_move_inside_a_file_keeps_the_two_sides_aligned() {
        let f = |n: &str| format!("int {n}(int value)\n{{\n    int {n}_scaled = value * 2;\n    return {n}_scaled + checksum(value);\n}}\n\n");
        let (old, new) = ([f("init"), f("send"), f("recv"), f("reset")].concat(), [f("init"), f("recv"), f("send"), f("reset")].concat());
        let v = views_of(&[("link.c", &old)], &[("link.c", &new)]);
        let m = MoveView::new(&v, v.map.moves()[0]).expect("a move view");
        assert!(m.aligned);
        assert_eq!(m.cols[0].len(), m.cols[1].len(), "one row each, side by side");
        // a row with a line on both sides has the same line on both
        for (o, n) in m.cols[0].iter().zip(&m.cols[1]) {
            if let (Some(o), Some(n)) = (o, n) {
                assert_eq!(text(&m.files[0][*o]), text(&m.files[1][*n]));
            }
        }
        // the moved block faces a gap; init and reset stay level
        let (t0, _) = m.span_of(0, m.blocks[0], 1.0);
        let (t1, _) = m.span_of(1, m.blocks[1], 1.0);
        assert_ne!(t0, t1, "the two ends of the move aren't slid level");
        let gap_opposite = |side: usize, b: [usize; 2]| (b[0]..b[1]).all(|l| m.cols[1 - side][m.row_of[side][l]].is_none());
        assert!(gap_opposite(0, m.blocks[0]) || gap_opposite(1, m.blocks[1]), "the block that's only on one side has a gap opposite");
        assert_eq!(m.row_of[0][0], m.row_of[1][0], "init level");
        assert_eq!(m.row_of[0][old.lines().count() - 1], m.row_of[1][new.lines().count() - 1], "reset level");
        // a move clicked in this view: the view of it starts in focus
        let mut m = m;
        m.code_h = 400.0;
        m.focus_next = true;
        let mut next = MoveView::new(&v, v.map.moves()[0]).unwrap();
        assert!(!next.focused);
        next.follow(&m);
        assert!(next.focused);
        // across files: each file on its own, as before
        let c = "int c(void)\n{\n    return 3;\n}\n";
        let v = views_of(&[("a.c", &*format!("{KEEP}\n{B}")), ("b.c", c)], &[("a.c", KEEP), ("b.c", &*format!("{c}\n{B}"))]);
        let m = MoveView::new(&v, v.map.moves()[0]).unwrap();
        assert!(!m.aligned);
        assert!(m.cols.iter().all(|c| c.iter().all(Option::is_some)));
    }

    #[test]
    fn out_of_focus_the_files_go_back_where_they_were() {
        let f = |n: &str| format!("int {n}(int value)\n{{\n    int {n}_scaled = value * 2;\n    return {n}_scaled + checksum(value);\n}}\n\n");
        let (old, new) = ([f("init"), f("send"), f("recv"), f("reset")].concat(), [f("init"), f("recv"), f("send"), f("reset")].concat());
        let v = views_of(&[("link.c", &old)], &[("link.c", &new)]);
        let ids = v.map.moves();
        let mut m = MoveView::new(&v, ids[0]).unwrap();
        (m.code_h, m.scroll, m.shift, m.rh) = (400.0, 100.0, 30.0, 18.0);
        // its own block clicked: in focus, the place remembered
        m.focus();
        m.scroll = 250.0;
        m.defocus();
        assert!(!m.focused);
        assert_eq!((m.back, m.hold), (Some(100.0), Some(30.0)), "back to the scroll and shift before the focus");
        // focus going on to another move: still back to before the first
        m.back = None;
        m.scroll = 100.0;
        m.focus();
        m.focus_next = true;
        let other = ids.iter().copied().find(|&i| i != ids[0]).unwrap_or(ids[0]);
        let mut next = MoveView::new(&v, other).unwrap();
        next.follow(&m);
        assert!(next.focused);
        next.scroll = 180.0;
        next.defocus();
        assert_eq!((next.back, next.hold), (Some(100.0), Some(30.0)));
        // out of focus already: nothing to go back to
        let mut idle = MoveView::new(&v, ids[0]).unwrap();
        idle.defocus();
        assert_eq!((idle.back, idle.hold), (None, None));
    }

    #[test]
    fn refining_pairs_the_alike_lines() {
        let old = ["{", "    while (got < cap && clock_ms() - start < l->timeout_ms) {", "}"];
        let new = ["{", "    uint32_t limit = l->timeout_ms + LINK_SLACK_MS;", "    while (got < cap && clock_ms() - start < limit) {", "}"];
        let rows = vec![(Some(0), Some(0)), (Some(1), Some(1)), (None, Some(2)), (Some(2), Some(3))];
        let r = refine(rows, &|l| old[l].to_string(), &|l| new[l].to_string());
        assert_eq!(r, vec![(Some(0), Some(0)), (None, Some(1)), (Some(1), Some(2)), (Some(2), Some(3))]);
        assert!(likeness("y += 0x1021;", "y += POLY;") >= ALIKE);
    }

    #[test]
    fn pairing_by_text_handles_replaced_runs() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let p = pair_lines(&s(&["a", "b", "c", "d"]), &s(&["a", "  b", "x", "y", "d"]));
        assert_eq!(p, vec![(Some(0), Some(0)), (Some(1), Some(1)), (Some(2), Some(2)), (None, Some(3)), (Some(3), Some(4))]);
    }
}
