//! The card over a line's blame: who changed it, when and why, with the way
//! to that commit and its pull request. It opens a moment after the pointer
//! rests on a line number or on the blame at a line's end, right beside it,
//! and stays while the pointer is on either.

use eframe::egui::{self, Align, Layout, Pos2, Rect, RichText, Ui, Vec2};

use super::{DiffKind, DiffView, Metrics, NEW, OLD, Request, now_secs};
use crate::ui::theme::{Colors, bold};
use crate::ui::widgets;

/// How long the pointer rests before the card opens, in seconds.
const DELAY: f64 = 0.35;
const WIDTH: f32 = 400.0;

pub(super) struct Card {
    side: usize,
    line: usize,
    /// what the pointer is on
    anchor: Rect,
    /// where the card was drawn
    area: Option<Rect>,
    since: f64,
    /// the view's scroll position then: scrolling puts the card away
    top: f32,
}

/// Where a line comes from, for opening it there.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Target {
    commit: git2::Oid,
    path: String,
    line: usize,
    /// the line changed in what's on show already: this is the one before
    before: bool,
}

impl DiffView {
    pub(super) fn card_line(&self) -> Option<(usize, usize)> {
        self.card.as_ref().map(|c| (c.side, c.line))
    }

    /// The commit a line's blame leads to: the one that changed it, or, if
    /// that's the one on show (or the line isn't committed yet), the one that
    /// changed the line it replaced. None: there was no line before.
    pub(super) fn blame_target(&self, side: usize, line: usize) -> Option<Target> {
        let l = self.blame_line(side, line)?;
        let here = l.origin.uncommitted() || (side == NEW && self.commit.is_some_and(|c| c.to_string() == l.origin.id));
        let (l, before) = if here && side == NEW { (self.blame_line(OLD, self.line_before(line)?)?, true) } else { (l, false) };
        if l.origin.uncommitted() {
            return None;
        }
        Some(Target { commit: git2::Oid::from_str(&l.origin.id).ok()?, path: l.path.to_string(), line: l.line, before })
    }

    /// The old line a new one stands in for: beside it, or else the closest
    /// of the lines its change replaced.
    fn line_before(&self, line: usize) -> Option<usize> {
        let row = self.rows.iter().find(|r| r.n == Some(line))?;
        row.o.or_else(|| {
            let h = self.hunks.iter().find(|h| (h.n[0]..h.n[1]).contains(&line))?;
            (h.o[0] < h.o[1]).then(|| (h.o[0] + line - h.n[0]).min(h.o[1] - 1))
        })
    }

    /// Asks to open the commit behind a line, at that line.
    pub(super) fn open_blame(&mut self, side: usize, line: usize) {
        if !self.show_blame {
            self.message = Some("turn on Inline Blame in Settings first".into());
        } else if let Some(t) = self.blame_target(side, line) {
            self.requests.push(Request::OpenBlame { from: (side, line), commit: t.commit, path: t.path, line: t.line });
        } else if self.blame[side].is_some() {
            self.message = Some("this line is new here: no commit had it before".into());
        }
    }

    /// The label of the button or menu item that does so.
    pub(super) fn open_label(t: &Target) -> String {
        let id = &t.commit.to_string()[..8];
        if t.before { format!("Open Previous Change ({id})") } else { format!("Open Commit {id}") }
    }

    /// Opens, keeps or puts away the card. `free`: nothing else wants to
    /// say something about where the pointer is.
    pub(super) fn blame_card(&mut self, ui: &Ui, m: &Metrics, free: bool) {
        let ctx = ui.ctx().clone();
        let (now, pointer, pressed) = ctx.input(|i| (i.time, i.pointer.hover_pos(), i.pointer.any_pressed()));
        let on = |r: Rect| pointer.is_some_and(|p| r.contains(p));
        let on_card = self.card.as_ref().and_then(|c| c.area).is_some_and(|a| on(a.expand(3.0)));
        if !on_card {
            let hovered = self.hovered_blame.filter(|&(side, line)| free && !self.dragging && self.blame_line(side, line).is_some());
            let was_open = self.card.as_ref().is_some_and(|c| c.area.is_some());
            match hovered {
                Some(at) if self.card_line() == Some(at) && !pressed => {}
                Some((side, line)) => {
                    let anchor = self.blame_rect[side].filter(|&(r, l)| l == line && on(r)).map(|(r, _)| r).or_else(|| {
                        let y = m.row_y(*self.line_row[side].get(line)?, self.top);
                        Some(Rect::from_min_size(Pos2::new(m.pane_x(side), y), Vec2::new(m.gutter, m.rh)))
                    });
                    // from line to line without waiting again
                    let since = if was_open && !pressed { now - DELAY } else { now };
                    self.card = anchor.map(|anchor| Card { side, line, anchor, area: None, since, top: self.top });
                }
                None => self.card = None,
            }
        }
        if self.card.as_ref().is_some_and(|c| c.top != self.top) || egui::Popup::is_any_open(&ctx) {
            self.card = None;
        }
        let Some(card) = &self.card else { return };
        if now < card.since + DELAY {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(card.since + DELAY - now));
            return;
        }
        let (side, line, anchor) = (card.side, card.line, card.anchor);
        // right of a line number, under a blame at a line's end
        let at = if anchor.left() <= m.pane_x(side) { anchor.right_top() } else { anchor.left_bottom() };
        let mut done = false;
        let area = egui::Area::new(ui.scope_id().with("blame-card")).order(egui::Order::Foreground).fixed_pos(at).constrain_to(ctx.content_rect()).show(&ctx, |ui| {
            egui::Frame::popup(ui.style()).inner_margin(12).show(ui, |ui| {
                ui.set_width(WIDTH);
                done = self.card_contents(ui, side, line);
            });
        });
        if done {
            self.card = None;
        } else if let Some(card) = &mut self.card {
            card.area = Some(area.response.rect);
        }
    }

    /// Returns whether something was picked.
    fn card_contents(&mut self, ui: &mut Ui, side: usize, line: usize) -> bool {
        let c = Colors::of(ui);
        let Some(o) = self.blame_of(side, line) else { return true };
        let target = self.blame_target(side, line);
        let mut done = false;
        if o.uncommitted() {
            ui.label(RichText::new("Not committed yet").font(bold(13.0)).color(c.fg));
        } else {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), egui::Sense::hover());
            let p = ui.painter_at(rect);
            widgets::avatar(&p, Pos2::new(rect.left() + 16.0, rect.center().y), 16.0, &o.author, &o.email);
            let x = rect.left() + 42.0;
            p.text(Pos2::new(x, rect.center().y - 8.0), egui::Align2::LEFT_CENTER, &o.author, bold(13.0), c.fg);
            let (age, date) = (widgets::format_time(o.time, now_secs()), widgets::format_date(o.time));
            // older ones' age is their date
            let when = if date.starts_with(&age) { date } else { format!("{age}  ·  {date}") };
            p.text(Pos2::new(x, rect.center().y + 9.0), egui::Align2::LEFT_CENTER, format!("{when}  ·  {}", &o.id[..8]), egui::FontId::proportional(11.5), c.fg_dim);
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(&o.summary).color(c.fg)).wrap());
        }
        let here = target.as_ref().is_none_or(|t| t.before);
        if here {
            let what = match (self.kind, target.is_some()) {
                (DiffKind::Commit, true) => "Changed in the commit on show.",
                (DiffKind::Commit, false) => "Added in the commit on show.",
                (_, true) => "Changed here.",
                (_, false) => "Added here.",
            };
            ui.label(RichText::new(what).small().color(c.fg_dim));
        }
        ui.add_space(6.0);
        let pr = self.blame_pr(&o).map(|(_, pr)| pr.clone());
        ui.with_layout(Layout::left_to_right(Align::Center).with_main_wrap(true), |ui| {
            if let Some(t) = &target {
                let button = egui::Button::new(RichText::new(Self::open_label(t)).color(egui::Color32::WHITE)).fill(c.focus);
                let tip = if self.vim.plain { "Open that commit at this line. Alt+← comes back here" } else { "Open that commit at this line (gb). Alt+← comes back here" };
                if ui.add(button).on_hover_text(tip).clicked() {
                    self.open_blame(side, line);
                    done = true;
                }
            }
            if let Some(pr) = &pr
                && ui.button(format!("Pull request #{}", pr.number)).on_hover_text(pr.hover_text()).clicked()
            {
                pr.open(ui.ctx());
                done = true;
            }
            if !o.uncommitted() && ui.button("Copy hash").clicked() {
                self.clipboard = Some(o.id.clone());
                done = true;
            }
        });
        done
    }
}
