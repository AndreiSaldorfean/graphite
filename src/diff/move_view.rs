//! The move view under the Code movement map: the file the code left
//! (left) and the file it went to (right), whole, with the moved block of
//! each framed in the move's colour, level with each other and joined by a
//! ribbon. The block's lines are paired line by line: lines that are the
//! same at both ends are plain; lines that changed on the way are red and
//! green with the words that differ marked. The files' other lines are
//! dimmed around it.

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};
use super::model::Seg;

use super::analysis::Views;
use super::moved::{ALIKE, Word, WordRange, likeness, pair_lines, plain, refine, squash, tag_words, word_ops};
use super::view::{Palette, Words, hatch, seg_job_with};

/// How a row of the move view relates its two lines.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowKind {
    /// the same at both ends (whitespace aside)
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
    /// the block's first telling line ("int crc16_update(…)")
    pub name: String,
    pub edited: bool,
    /// "link.c:14–25 → util.c:12–23"
    pub route: String,
    /// "link.c:14–25 · 478248b^" / "util.c:12–23 · 478248b"
    pub old_label: String,
    pub new_label: String,
    pub rows: Vec<MoveRow>,
    pub counts: Counts,
    /// each side's whole file (plain), and where its block is in it
    files: [Vec<Vec<Seg>>; 2],
    blocks: [[usize; 2]; 2],
    /// not drawn yet: the block still to put near the top
    fresh: bool,
    scroll: f32,
    hscroll: f32,
    /// the last frame's half page and row height (for key scrolls)
    page: f32,
    rh: f32,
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

impl MoveView {
    /// The move view of `change` (a move with both ends), or None.
    pub fn new(views: &Views, change: usize) -> Option<Self> {
        let map = &views.map;
        let c = map.change(change)?;
        let (o, n) = (&c.old, &c.new);
        let old_lines = &views.files.iter().find(|f| f.old_path.as_deref() == Some(o.file.as_str()))?.old_lines;
        let new_lines = &views.files.iter().find(|f| f.new_path.as_deref() == Some(n.file.as_str()))?.new_lines;
        let ob = [o.start.min(old_lines.len()), o.end.min(old_lines.len())];
        let nb = [n.start.min(new_lines.len()), n.end.min(new_lines.len())];

        // pair the two blocks' lines like a diff would: same lines, then the
        // changed ones by how alike they are; unlike ones stand alone
        let (a, b): (Vec<String>, Vec<String>) = (old_lines[ob[0]..ob[1]].iter().map(|l| text(l)).collect(), new_lines[nb[0]..nb[1]].iter().map(|l| text(l)).collect());
        let pairs = refine(pair_lines(&a, &b), &|l| a[l].clone(), &|l| b[l].clone());
        let mut counts = Counts { moved: ob[1] - ob[0], ..Default::default() };
        let count = |r: &[WordRange], w: Word| r.iter().filter(|x| x.2 == w).count();
        let mut rows = Vec::new();
        for (x, y) in pairs {
            let row = match (x, y) {
                (Some(x), Some(y)) if squash(&a[x]) == squash(&b[y]) => {
                    MoveRow { old: Some((ob[0] + x, plain(&old_lines[ob[0] + x]))), new: Some((nb[0] + y, plain(&new_lines[nb[0] + y]))), kind: RowKind::Same }
                }
                (Some(x), Some(y)) if likeness(&a[x], &b[y]) >= ALIKE => {
                    let (ra, rb) = word_ops(&a[x], &b[y]);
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

        let short = super::file_map::short_label;
        Some(Self {
            change,
            name: n.name.clone(),
            edited: map.is_edited(change),
            route: format!("{}:{} → {}:{}", o.file, lines_label(ob), n.file, lines_label(nb)),
            old_label: format!("{}:{} · {}", o.file, lines_label(ob), short(&views.old_label)),
            new_label: format!("{}:{} · {}", n.file, lines_label(nb), short(&views.new_label)),
            rows,
            counts,
            files: [old_lines.iter().map(|l| plain(l)).collect(), new_lines.iter().map(|l| plain(l)).collect()],
            blocks: [ob, nb],
            fresh: true,
            scroll: 0.0,
            hscroll: 0.0,
            page: 0.0,
            rh: 18.0,
        })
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

    pub fn scroll_lines(&mut self, n: f32) {
        self.scroll += n * self.rh;
    }

    pub fn scroll_pages(&mut self, n: f32) {
        self.scroll += n * self.page;
    }

    /// Draws the view in `rect`; `nav`: this move's place among the moves
    /// (1-based) and their count; `frame`: the move's colour.
    pub fn ui(&mut self, ui: &mut Ui, rect: Rect, font_size: f32, nav: (usize, usize), frame: Color32) {
        let pal = Palette::new(ui.visuals().dark_mode);
        let p = ui.painter_at(rect);
        let font = FontId::monospace(font_size);
        let rh = (font_size * 1.45).round();
        let cw = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
        self.rh = rh;
        let (head_h, legend_h, pane_head, gap) = (42.0, 30.0, 26.0, 56.0);
        self.draw_header(&p, Rect::from_min_size(rect.min, Vec2::new(rect.width(), head_h)), &pal, nav, frame);

        let body = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + head_h), Pos2::new(rect.right(), rect.bottom() - legend_h));
        p.rect_filled(body, 0.0, pal.bg);
        let pane_w = ((body.width() - gap) / 2.0).max(60.0);
        let panes = [Rect::from_min_size(body.min, Vec2::new(pane_w, body.height())), Rect::from_min_size(Pos2::new(body.right() - pane_w, body.top()), Vec2::new(pane_w, body.height()))];
        let code_h = (body.height() - pane_head).max(rh);
        self.page = code_h / 2.0;

        // one scroll: the rows are already side by side
        let resp = ui.interact(body, ui.scope_id().with("move-view"), egui::Sense::hover());
        if resp.hovered() {
            let d = ui.input(|i| i.smooth_scroll_delta);
            self.scroll -= d.y;
            self.hscroll = (self.hscroll - d.x).max(0.0);
        }
        // row 0 is the block's first row; the files' lines before it are
        // above (negative rows), the lines after it below
        let content = self.rows.len() as f32 * rh;
        let above = self.blocks[0][0].max(self.blocks[1][0]) as f32 * rh;
        let below = (self.files[0].len() - self.blocks[0][1]).max(self.files[1].len() - self.blocks[1][1]) as f32 * rh;
        if self.fresh {
            // the block a fifth of the way down, its file above it
            self.scroll = -(code_h * 0.2).min(above);
            self.fresh = false;
        }
        self.scroll = self.scroll.clamp(-above - rh, (content + below - code_h * 0.5).max(-above - rh));
        let top = self.scroll;

        let digits = self.files.iter().map(Vec::len).max().map_or(1, |l| l.max(1).to_string().len());
        let gutter = (digits as f32 + 1.0) * cw + 24.0;
        let mut frames = [Rect::NOTHING; 2];
        for (side, r) in panes.into_iter().enumerate() {
            let hr = Rect::from_min_size(r.min, Vec2::new(r.width(), pane_head));
            p.rect_filled(hr, 0.0, pal.header);
            let label = if side == 0 { &self.old_label } else { &self.new_label };
            p.with_clip_rect(hr).text(Pos2::new(hr.left() + 10.0, hr.center().y), Align2::LEFT_CENTER, label, FontId::proportional(12.0), pal.header_fg);
            let code = Rect::from_min_max(Pos2::new(r.left(), hr.bottom()), r.max);
            let cp = p.with_clip_rect(code.intersect(p.clip_rect()));
            self.draw_context(&cp, code, side, top, &font, rh, gutter, &pal);
            self.draw_side(&cp, code, side, top, &font, rh, gutter, &pal);
            // the moved lines, framed
            frames[side] = Rect::from_min_max(Pos2::new(code.left() + 1.0, code.top() - top), Pos2::new(code.right() - 1.0, code.top() - top + content));
            cp.rect_stroke(frames[side], CornerRadius::same(3), Stroke::new(2.0, frame), StrokeKind::Inside);
        }
        let clip = Rect::from_min_max(Pos2::new(body.left(), body.top() + pane_head), body.max);
        self.draw_ribbon(&p.with_clip_rect(clip.intersect(p.clip_rect())), frames, frame);
        self.draw_legend(&p, Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - legend_h), rect.max), &pal);
    }

    /// The file's lines around the block, dimmed: row `i < 0` is the line
    /// `-i` above the block, row `i >= rows` the one `i - rows` below it.
    #[allow(clippy::too_many_arguments)]
    fn draw_context(&self, p: &egui::Painter, code: Rect, side: usize, top: f32, font: &FontId, rh: f32, gutter: f32, pal: &Palette) {
        let (lines, [start, end]) = (&self.files[side], self.blocks[side]);
        let text_clip = p.with_clip_rect(Rect::from_min_max(Pos2::new(code.left() + gutter, code.top()), code.max).intersect(p.clip_rect()));
        let first = (top / rh).floor() as isize;
        let last = ((top + code.height()) / rh).ceil() as isize;
        let n = self.rows.len() as isize;
        for i in first..=last {
            let line = if i < 0 {
                start as isize + i
            } else if i >= n {
                (end as isize + i - n).min(lines.len() as isize)
            } else {
                continue;
            };
            let Some(segs) = usize::try_from(line).ok().and_then(|l| lines.get(l)) else { continue };
            let y = code.top() + i as f32 * rh - top;
            let right = code.left() + gutter - 20.0;
            p.text(Pos2::new(right, y + rh / 2.0), Align2::RIGHT_CENTER, (line + 1).to_string(), font.clone(), pal.line_no.gamma_multiply(0.6));
            let galley = p.layout_job(seg_job_with(segs, font, rh, pal, false, Words::Move));
            text_clip.galley(Pos2::new(code.left() + gutter + 4.0 - self.hscroll, y + (rh - galley.size().y) / 2.0), galley, pal.fg);
            // dimmed: the block is what to read
            p.rect_filled(Rect::from_min_size(Pos2::new(code.left(), y), Vec2::new(code.width(), rh)), 0.0, pal.bg.gamma_multiply(0.45));
        }
    }

    /// The band joining the two framed blocks across the gap.
    fn draw_ribbon(&self, p: &egui::Painter, frames: [Rect; 2], colour: Color32) {
        let (a, b) = (frames[0], frames[1]);
        if !a.is_positive() || !b.is_positive() {
            return;
        }
        let (x0, x1) = (a.right(), b.left());
        let mid = (x0 + x1) / 2.0;
        // a band that pinches a little in the middle, like a ribbon
        let pinch = ((a.height().min(b.height())) * 0.12).min(10.0);
        let top = [Pos2::new(x0, a.top()), Pos2::new(mid, a.top() + pinch), Pos2::new(mid, b.top() + pinch), Pos2::new(x1, b.top())];
        let bottom = [Pos2::new(x0, a.bottom()), Pos2::new(mid, a.bottom() - pinch), Pos2::new(mid, b.bottom() - pinch), Pos2::new(x1, b.bottom())];
        let curve = |c: [Pos2; 4], n: usize| -> Vec<Pos2> {
            (0..=n)
                .map(|i| {
                    let t = i as f32 / n as f32;
                    let u = 1.0 - t;
                    (c[0].to_vec2() * (u * u * u) + c[1].to_vec2() * (3.0 * u * u * t) + c[2].to_vec2() * (3.0 * u * t * t) + c[3].to_vec2() * (t * t * t)).to_pos2()
                })
                .collect()
        };
        let (t, bt) = (curve(top, 16), curve(bottom, 16));
        // filled as quads (the outline isn't convex)
        for i in 0..t.len() - 1 {
            p.add(egui::Shape::convex_polygon(vec![t[i], t[i + 1], bt[i + 1], bt[i]], colour.gamma_multiply(0.28), Stroke::NONE));
        }
        p.add(egui::Shape::line(t.clone(), Stroke::new(1.5, colour)));
        p.add(egui::Shape::line(bt, Stroke::new(1.5, colour)));
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_side(&self, p: &egui::Painter, code: Rect, side: usize, top: f32, font: &FontId, rh: f32, gutter: f32, pal: &Palette) {
        let first = (top / rh).floor().max(0.0) as usize;
        let text_clip = p.with_clip_rect(Rect::from_min_max(Pos2::new(code.left() + gutter, code.top()), code.max).intersect(p.clip_rect()));
        for (i, row) in self.rows.iter().enumerate().skip(first) {
            let y = code.top() + i as f32 * rh - top;
            if y > code.bottom() {
                break;
            }
            let rr = Rect::from_min_size(Pos2::new(code.left(), y), Vec2::new(code.width(), rh));
            let Some((line, segs)) = (if side == 0 { &row.old } else { &row.new }) else {
                // the other end has a line here: filler
                hatch(p, rr, pal.filler);
                continue;
            };
            let (bg, sign, sign_color) = match (row.kind, side) {
                (RowKind::Same, _) => (Color32::TRANSPARENT, "", pal.line_no),
                (_, 0) => (pal.del_line, "−", pal.sign_del),
                _ => (pal.ins_line, "+", pal.sign_ins),
            };
            p.rect_filled(rr, 0.0, bg);
            let right = rr.left() + gutter - 20.0;
            p.text(Pos2::new(right, rr.center().y), Align2::RIGHT_CENTER, (line + 1).to_string(), font.clone(), pal.line_no);
            p.text(Pos2::new(right + 11.0, rr.center().y), Align2::CENTER_CENTER, sign, font.clone(), sign_color);
            let galley = p.layout_job(seg_job_with(segs, font, rh, pal, false, Words::Move));
            text_clip.galley(Pos2::new(code.left() + gutter + 4.0 - self.hscroll, y + (rh - galley.size().y) / 2.0), galley, pal.fg);
        }
    }

    fn draw_header(&self, p: &egui::Painter, r: Rect, pal: &Palette, nav: (usize, usize), frame: Color32) {
        p.rect_filled(r, 0.0, pal.header);
        p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, pal.border));
        let cy = r.center().y;
        let chip_fg = if pal.dark { Color32::from_rgb(0xd8, 0xcc, 0xff) } else { pal.mov_border };
        let mut x = r.left() + 16.0;
        let mut chips = vec!["⇄ Moved"];
        if self.edited {
            chips.push("+ edited");
        }
        for chip in chips {
            let g = p.layout_no_wrap(chip.to_string(), FontId::proportional(12.0), chip_fg);
            let cr = Rect::from_min_size(Pos2::new(x, cy - 11.0), Vec2::new(g.size().x + 14.0, 22.0));
            p.rect_filled(cr, 4.0, frame.gamma_multiply(0.2));
            p.rect_stroke(cr, 4.0, Stroke::new(1.0, frame.gamma_multiply(0.5)), StrokeKind::Inside);
            p.galley(Pos2::new(cr.left() + 7.0, cy - g.size().y / 2.0), g, chip_fg);
            x = cr.right() + 6.0;
        }
        // right: "Move 1 of 3 · ]m next", then what changed on the way
        let mut rx = r.right() - 16.0;
        let navt = if nav.1 > 1 { format!("Move {} of {} · ]m next", nav.0, nav.1) } else { format!("Move {} of {}", nav.0, nav.1) };
        let t = p.text(Pos2::new(rx, cy), Align2::RIGHT_CENTER, navt, FontId::proportional(12.0), pal.line_no);
        rx = t.left() - 20.0;
        // left: the block's name and route, cut short of the navigation
        let left = p.with_clip_rect(Rect::from_min_max(r.min, Pos2::new(rx, r.bottom())).intersect(p.clip_rect()));
        let name = left.text(Pos2::new(x + 6.0, cy), Align2::LEFT_CENTER, &self.name, FontId::monospace(13.0), pal.fg);
        let route = left.text(Pos2::new(name.right() + 12.0, cy), Align2::LEFT_CENTER, &self.route, FontId::proportional(12.0), pal.line_no);
        let c = self.counts;
        let parts = [(c.added, "added", pal.sign_ins), (c.removed, "removed", pal.sign_del), (c.replaced, "replaced", pal.rep_strand)];
        let parts: Vec<_> = parts.into_iter().filter(|(n, _, _)| *n > 0).collect();
        let summary = if parts.is_empty() { vec![(c.moved, "lines, unchanged", pal.line_no)] } else { parts };
        let last = summary.len() - 1;
        for (i, (n, word, color)) in summary.into_iter().enumerate() {
            if rx - route.right() < 90.0 {
                break;
            }
            let t = p.text(Pos2::new(rx, cy), Align2::RIGHT_CENTER, format!("{n} {word}"), FontId::proportional(12.0), color);
            rx = t.left();
            if i < last {
                let d = p.text(Pos2::new(rx - 4.0, cy), Align2::RIGHT_CENTER, "·", FontId::proportional(12.0), pal.line_no);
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
        if r.right() - x > 220.0 {
            p.text(Pos2::new(x, cy), Align2::LEFT_CENTER, "Plain lines: the same at both ends", font, pal.line_no);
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
