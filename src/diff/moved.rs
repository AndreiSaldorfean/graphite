//! The other end of code moved across files, in a peek over the pane the
//! move left empty: the whole file it moved to (or came from), scrolled level
//! with the moved block, the words that changed on the way highlighted, and
//! a purple trail from the block to it.

use eframe::egui::{self, Align2, FontId, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use tree_diff::model::Seg;
use tree_diff::view::{FileView, Peer};

use super::analysis::Views;
use super::view::{Palette, seg_job};

/// Line pairs for the popup: (line of this file, line of the peer file).
/// Every line of the peer file shows once, in order (`peer_len` lines), and
/// the move's own lines sit next to the peer lines they correspond to.
pub fn align(p: &Peer, peer_len: usize) -> Vec<(Option<usize>, Option<usize>)> {
    let mut out = Vec::new();
    let mut next = 0; // the next peer line not shown yet
    for &[l, pl] in &p.rows {
        match pl {
            Some(pl) if pl >= next && pl < peer_len => {
                out.extend((next..pl).map(|x| (None, Some(x))));
                out.push((l, Some(pl)));
                next = pl + 1;
            }
            // a peer line out of order or out of range: the local line alone
            Some(_) => {
                if l.is_some() {
                    out.push((l, None));
                }
            }
            None => out.push((l, None)),
        }
    }
    out.extend((next..peer_len).map(|x| (None, Some(x))));
    out
}

#[derive(Clone, Copy, PartialEq)]
enum LineKind {
    /// code around the move
    Context,
    /// a moved line, the same at both ends
    Same,
    /// a moved line that changed on the way
    Changed,
    /// a line of the move that only this end has
    Extra,
}

/// Where the peek goes and what it connects to, in screen coordinates.
pub struct Anchor {
    /// the pane the peek covers (the side the move left empty)
    pub pane: Rect,
    /// the diff's body (the panes without the header)
    pub body: Rect,
    /// the moved block in the other pane (may reach past the body)
    pub block: Rect,
    pub font: FontId,
    pub rh: f32,
    pub cw: f32,
}

/// A peek at the other end of a cross-file move: just that file, over the
/// pane the move left empty, scrolled level with the moved block, and a
/// purple trail from the block to it.
pub struct MovedPeek {
    id: Id,
    title: String,
    /// the whole other file, with how each line relates to the move
    lines: Vec<(Vec<Seg>, LineKind)>,
    /// the move's lines in it
    start: usize,
    end: usize,
    /// the peek covers the right pane (code moved out of this file)
    pub on_right: bool,
    digits: usize,
    /// None until it's first placed (then: level with the block)
    scroll: Option<f32>,
    hscroll: f32,
}

impl MovedPeek {
    /// The peek for `view.peers[pi]` (`views`: the whole changeset, for the
    /// other file's full text).
    pub fn new(views: &Views, view: &FileView, pi: usize, local_path: &str) -> Option<Self> {
        let p = view.peers.get(pi)?;
        // the peer sits on the side the move left empty: "new" means the
        // code moved out of this file (into the new version of p.file)
        let moved_out = p.side == "new";
        let local_lines = if moved_out { &view.old_lines } else { &view.new_lines };
        let peer_file: Option<&FileView> = views.files.iter().find(|f| {
            if moved_out { f.new_path.as_deref() == Some(p.file.as_str()) } else { f.old_path.as_deref() == Some(p.file.as_str()) }
        });
        let peer_lines: Vec<Vec<Seg>> = match peer_file {
            Some(f) => (if moved_out { &f.new_lines } else { &f.old_lines }).clone(),
            // not in the changeset (shouldn't happen): just the moved lines
            None => {
                let mut v = vec![Vec::new(); p.start];
                v.extend(p.lines.iter().cloned());
                v
            }
        };
        // words that changed on the way: added if this end is newer
        let class = if moved_out { "ins" } else { "del" };
        let text = |segs: &[Seg]| segs.iter().map(|s| s.0.as_str()).collect::<String>().trim_end_matches(['\n', '\r']).to_string();
        let mut lines: Vec<(Vec<Seg>, LineKind)> = peer_lines.iter().map(|l| (plain(l), LineKind::Context)).collect();
        for (l, pl) in align(p, peer_lines.len()) {
            let Some(pl) = pl else { continue };
            let Some(line) = lines.get_mut(pl) else { continue };
            line.1 = match l.and_then(|l| local_lines.get(l)) {
                Some(ls) => {
                    let (a, b) = (text(ls), text(&line.0));
                    if squash(&a) == squash(&b) {
                        LineKind::Same
                    } else {
                        let (_, db) = word_diff(&a, &b);
                        line.0 = tag(&line.0, &db, class);
                        LineKind::Changed
                    }
                }
                None if pl >= p.start && pl < p.end => LineKind::Extra,
                None => LineKind::Context,
            };
        }
        let span = if p.end - p.start > 1 { format!("{}–{}", p.start + 1, p.end) } else { format!("{}", p.start + 1) };
        let sim = match (p.modified, p.similarity) {
            (true, Some(s)) => format!(" · modified, {:.0}% similar", s * 100.0),
            _ => String::new(),
        };
        let (verb, when) = if moved_out { ("moved to", "after") } else { ("moved from", "before") };
        Some(Self {
            id: Id::unique(("moved-peek", local_path, pi, p.change)),
            title: if p.file == local_path {
                format!("⇄ {verb} line{} {span} of this file ({when}){sim}", if p.end - p.start > 1 { "s" } else { "" })
            } else {
                format!("⇄ {verb} {}:{span} ({when}){sim}", p.file)
            },
            digits: lines.len().max(1).to_string().len(),
            lines,
            start: p.start,
            end: p.end.max(p.start + 1),
            on_right: moved_out,
            scroll: None,
            hscroll: 0.0,
        })
    }

    /// Draws the peek and its trail; false once it's closed (×, Esc, or a
    /// click outside it).
    pub fn show(&mut self, ctx: &egui::Context, a: &Anchor) -> bool {
        let pal = Palette::new(ctx.global_style().visuals.dark_mode);
        let (rh, head_h, inset) = (a.rh, 24.0, 6.0);
        let gutter = (self.digits as f32 + 1.0) * a.cw + 22.0;

        // over the empty pane: a short file fits whole, placed so the moved
        // code is level with the block; a long one is centred on the block
        let content = self.lines.len() as f32 * rh + rh * 0.5;
        let tall = (a.body.height() * 0.72).max(rh * 8.0 + head_h).min(a.body.height() - 4.0);
        let fits = content + head_h <= tall;
        let h = if fits { content + head_h } else { tall };
        let lowest = (a.body.bottom() - h - 2.0).max(a.body.top());
        let top = if fits { a.block.top() - head_h - self.start as f32 * rh } else { a.block.center().y - h / 2.0 };
        let top = top.clamp(a.body.top() + 2.0, lowest);
        let rect = Rect::from_min_size(Pos2::new(a.pane.left() + inset, top), Vec2::new(a.pane.width() - 2.0 * inset, h));
        let text_area = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + head_h), rect.max);
        // where the moved code would be level with the block (it may need
        // scrolling past the end of the file)
        let level = self.start as f32 * rh - (a.block.top().max(text_area.top()) - text_area.top());
        let max_scroll = if fits { 0.0 } else { (content - text_area.height() + rh).max(level).max(0.0) };
        // first placed: the moved code level with the block, as far as that
        // keeps it in view
        let (top_in_view, bottom_in_view) = (self.start as f32 * rh, (self.end as f32 * rh - text_area.height() + rh).max(0.0));
        let first = level.clamp(bottom_in_view.min(top_in_view), top_in_view);
        let scroll = *self.scroll.get_or_insert(first.clamp(0.0, max_scroll));
        let mut scroll = scroll.clamp(0.0, max_scroll);
        let mut open = true;

        let area = egui::Area::new(self.id).order(egui::Order::Foreground).fixed_pos(rect.min).show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(rect.size(), Sense::click_and_drag());
            if resp.hovered() {
                let d = ui.input(|i| i.smooth_scroll_delta);
                scroll = (scroll - d.y).clamp(0.0, max_scroll);
                self.hscroll = (self.hscroll - d.x).max(0.0);
            }
            if resp.dragged() {
                scroll = (scroll - resp.drag_delta().y).clamp(0.0, max_scroll);
            }
            let p = ui.painter_at(r.expand(12.0));
            // shadow, frame
            p.rect_filled(r.translate(Vec2::new(0.0, 4.0)).expand(2.0), 6.0, egui::Color32::from_black_alpha(70));
            p.rect_filled(r, 5.0, pal.bg);
            let head = Rect::from_min_max(r.min, Pos2::new(r.right(), r.top() + head_h));
            p.rect_filled(head, egui::CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 }, pal.peer_head);
            let close = Rect::from_center_size(Pos2::new(head.right() - 14.0, head.center().y), Vec2::splat(18.0));
            let over_close = ui.input(|i| i.pointer.hover_pos()).is_some_and(|q| close.contains(q));
            if over_close {
                p.rect_filled(close, 3.0, pal.button_hover);
            }
            p.text(close.center(), Align2::CENTER_CENTER, "×", FontId::proportional(16.0), pal.fg);
            if resp.clicked() && over_close {
                open = false;
            }
            p.with_clip_rect(Rect::from_min_max(head.min, Pos2::new(close.left() - 4.0, head.bottom())))
                .text(Pos2::new(head.left() + 10.0, head.center().y), Align2::LEFT_CENTER, &self.title, FontId::proportional(12.5), pal.fg);

            // the file
            let tp = p.with_clip_rect(text_area.shrink2(Vec2::new(1.0, 0.0)));
            let first = (scroll / rh).floor().max(0.0) as usize;
            let last = (((scroll + text_area.height()) / rh).ceil() as usize + 1).min(self.lines.len());
            for i in first..last {
                let (segs, kind) = &self.lines[i];
                let y = text_area.top() + i as f32 * rh - scroll;
                let row = Rect::from_min_size(Pos2::new(text_area.left(), y), Vec2::new(text_area.width(), rh));
                let (tint, sign) = match kind {
                    LineKind::Context => (None, ""),
                    LineKind::Same => (Some(pal.mov_line), "⇄"),
                    LineKind::Changed | LineKind::Extra if self.on_right => (Some(pal.ins_line), "+"),
                    LineKind::Changed | LineKind::Extra => (Some(pal.del_line), "−"),
                };
                if let Some(t) = tint {
                    tp.rect_filled(row, 0.0, t);
                }
                let right = row.left() + gutter - 18.0;
                let num = if *kind == LineKind::Context { pal.line_no.gamma_multiply(0.7) } else { pal.line_no };
                tp.text(Pos2::new(right, row.center().y), Align2::RIGHT_CENTER, (i + 1).to_string(), a.font.clone(), num);
                tp.text(Pos2::new(right + 10.0, row.center().y), Align2::CENTER_CENTER, sign, a.font.clone(), pal.line_no);
                let code = tp.with_clip_rect(Rect::from_min_max(Pos2::new(row.left() + gutter, text_area.top()), text_area.max));
                let galley = code.layout_job(seg_job(segs, &a.font, rh, &pal, false));
                let color = if *kind == LineKind::Context { pal.fg.gamma_multiply(0.75) } else { pal.fg };
                code.galley(Pos2::new(row.left() + gutter - self.hscroll, y), galley, color);
            }
            // the moved code, boxed
            let moved = self.moved_rect(text_area, scroll, rh);
            tp.rect_stroke(moved, 2.0, Stroke::new(2.0, pal.mov_border), StrokeKind::Inside);
            p.rect_stroke(r, 5.0, Stroke::new(1.5, pal.mov_border), StrokeKind::Outside);
        });

        // the trail from the block to the moved code in the peek
        let target = self.moved_rect(text_area, scroll, rh).intersect(text_area);
        let target = if target.height() > 2.0 {
            target
        } else {
            // scrolled away: a sliver at the edge it's past
            let y = if self.start as f32 * rh < scroll { text_area.top() } else { text_area.bottom() - 3.0 };
            Rect::from_min_size(Pos2::new(text_area.left(), y), Vec2::new(text_area.width(), 3.0))
        };
        let block = a.block.intersect(a.body);
        if block.height() > 0.0 {
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, self.id.with("trail"))).with_clip_rect(a.body);
            let (xa, xb) = if self.on_right { (block.right(), rect.left()) } else { (block.left(), rect.right()) };
            trail(&painter, [xa, block.top(), block.bottom()], [xb, target.top(), target.bottom()], pal.mov_border);
            painter.rect_stroke(block, 2.0, Stroke::new(2.0, pal.mov_border), StrokeKind::Inside);
        }

        self.scroll = Some(scroll);
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            open = false;
        }
        // a click anywhere else closes it
        let pressed_outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|q| !rect.contains(q)));
        if pressed_outside && !area.response.contains_pointer() {
            open = false;
        }
        open
    }

    fn moved_rect(&self, text_area: Rect, scroll: f32, rh: f32) -> Rect {
        let y0 = text_area.top() + self.start as f32 * rh - scroll;
        Rect::from_min_max(Pos2::new(text_area.left(), y0), Pos2::new(text_area.right(), y0 + (self.end - self.start) as f32 * rh))
    }
}

/// A band from `[x, top, bottom]` at one end to the other, with S-curved
/// edges (a cubic each), filled translucent and outlined.
fn trail(p: &egui::Painter, a: [f32; 3], b: [f32; 3], color: egui::Color32) {
    const N: usize = 24;
    let curve = |y0: f32, y1: f32| -> Vec<Pos2> {
        let (x0, x1) = (a[0], b[0]);
        let mx = (x0 + x1) / 2.0;
        (0..=N)
            .map(|i| {
                let t = i as f32 / N as f32;
                let u = 1.0 - t;
                // control points (mx, y0) and (mx, y1)
                let x = u * u * u * x0 + 3.0 * u * u * t * mx + 3.0 * u * t * t * mx + t * t * t * x1;
                let y = u * u * u * y0 + 3.0 * u * u * t * y0 + 3.0 * u * t * t * y1 + t * t * t * y1;
                Pos2::new(x, y)
            })
            .collect()
    };
    let (top, bottom) = (curve(a[1], b[1]), curve(a[2], b[2]));
    let mut mesh = egui::Mesh::default();
    let fill = color.gamma_multiply(0.45);
    for (t, b) in top.iter().zip(&bottom) {
        mesh.colored_vertex(*t, fill);
        mesh.colored_vertex(*b, fill);
    }
    for i in 0..N as u32 {
        let k = i * 2;
        mesh.add_triangle(k, k + 1, k + 2);
        mesh.add_triangle(k + 1, k + 3, k + 2);
    }
    p.add(egui::Shape::mesh(mesh));
    p.add(egui::Shape::line(top, Stroke::new(1.5, color)));
    p.add(egui::Shape::line(bottom, Stroke::new(1.5, color)));
}

/// The line's syntax highlighting without its diff classes.
fn plain(segs: &[Seg]) -> Vec<Seg> {
    segs.iter().map(|s| (s.0.clone(), "eq", s.2)).collect()
}

/// Text without whitespace (moved code is often re-indented).
fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Code tokens: identifier / number runs, whitespace runs, single other chars.
fn tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let class = |c: char| if c.is_alphanumeric() || c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 };
    let mut prev: Option<u8> = None;
    for (i, c) in s.char_indices() {
        let k = class(c);
        if prev.is_some_and(|p| p != k || k == 2) {
            out.push(&s[start..i]);
            start = i;
        }
        prev = Some(k);
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Char ranges `[from, to)` of a line.
type Spans = Vec<(usize, usize)>;

/// Char ranges of `a` and `b` that differ, token by token.
fn word_diff(a: &str, b: &str) -> (Spans, Spans) {
    use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};
    let (ta, tb) = (tokens(a), tokens(b));
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(20);
    let chars = |t: &[&str]| t.iter().map(|x| x.chars().count()).sum::<usize>();
    let (mut ra, mut rb) = (Vec::new(), Vec::new());
    for op in capture_diff_slices_deadline(Algorithm::Myers, &ta, &tb, Some(deadline)) {
        let (tag, oa, ob) = op.as_tag_tuple();
        if tag != DiffTag::Equal {
            let blank = |t: &[&str]| t.iter().all(|x| x.trim().is_empty());
            let (sa, sb) = (&ta[oa.clone()], &tb[ob.clone()]);
            if !blank(sa) {
                let from = chars(&ta[..oa.start]);
                ra.push((from, from + chars(sa)));
            }
            if !blank(sb) {
                let from = chars(&tb[..ob.start]);
                rb.push((from, from + chars(sb)));
            }
        }
    }
    (ra, rb)
}

/// Splits segments so the chars in `ranges` get `class` (the rest "eq").
fn tag(segs: &[Seg], ranges: &[(usize, usize)], class: &'static str) -> Vec<Seg> {
    let inside = |i: usize| ranges.iter().any(|&(a, b)| i >= a && i < b);
    let mut out: Vec<Seg> = Vec::new();
    let mut i = 0;
    for (text, _, syn) in segs {
        for ch in text.chars() {
            let c = if inside(i) { class } else { "eq" };
            match out.last_mut() {
                Some(last) if last.1 == c && last.2 == *syn => last.0.push(ch),
                _ => out.push((ch.to_string(), c, syn)),
            }
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_diff_marks_changed_words() {
        let (a, b) = word_diff("let z = y * 2;", "let z = y * 3;");
        assert_eq!((a, b), (vec![(12, 13)], vec![(12, 13)]));
        let segs: Vec<Seg> = vec![("let z = y * 2;".into(), "mov", "kw")];
        let t = tag(&segs, &[(12, 13)], "del");
        assert_eq!(t.iter().map(|s| (s.0.as_str(), s.1)).collect::<Vec<_>>(), [("let z = y * ", "eq"), ("2", "del"), (";", "eq")]);
    }
}
