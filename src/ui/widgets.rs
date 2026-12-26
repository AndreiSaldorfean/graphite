//! Painted icons and the pieces lists are made of: section headers, file,
//! folder and commit rows, badges, avatars, icon buttons.

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, epaint::CubicBezierShape};

use crate::forge::Link;
use super::theme::{Colors, bold};

pub const ROW_H: f32 = 26.0;
/// a commit on two lines: summary, then author and age
pub const COMMIT_ROW_H: f32 = 46.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Changes,
    Graph,
    Stash,
    Compare,
    Close,
    Copy,
    Moved,
    External,
    ChevronLeft,
    /// arrows: to where a line was blamed from, and forward again
    Back,
    Forward,
    Settings,
    List,
    Tree,
    Plus,
    Minus,
    Discard,
    Refresh,
    Branch,
    ChevronRight,
    ChevronDown,
    Search,
    /// a pull request: Branch Review
    Review,
    /// a folder, in the list of repositories
    Folder,
    /// a git repository (a branch mark in a box)
    Repo,
    /// the File map: two boxes joined by a line
    FileMap,
}

/// Paints `icon` into `rect` (drawn on a 24×24 grid).
pub fn paint_icon(p: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height()) / 24.0;
    let o = rect.center() - Vec2::splat(12.0 * s);
    let at = |x: f32, y: f32| Pos2::new(o.x + x * s, o.y + y * s);
    let w = (1.5 * s).max(1.2);
    let stroke = Stroke::new(w, color);
    let line = |a: (f32, f32), b: (f32, f32)| p.line_segment([at(a.0, a.1), at(b.0, b.1)], stroke);
    let ring = |x: f32, y: f32, r: f32| p.circle_stroke(at(x, y), r * s, stroke);
    let curve = |a: (f32, f32), b: (f32, f32), c: (f32, f32), d: (f32, f32)| {
        p.add(CubicBezierShape::from_points_stroke([at(a.0, a.1), at(b.0, b.1), at(c.0, c.1), at(d.0, d.1)], false, Color32::TRANSPARENT, stroke));
    };
    match icon {
        Icon::Branch => {
            ring(7.0, 5.5, 2.5);
            ring(7.0, 18.5, 2.5);
            ring(17.0, 8.0, 2.5);
            line((7.0, 8.0), (7.0, 16.0));
            curve((17.0, 10.5), (17.0, 14.0), (8.0, 12.5), (7.5, 16.0));
        }
        Icon::Graph => {
            line((8.0, 3.0), (8.0, 21.0));
            for y in [6.0, 12.0, 18.0] {
                p.circle_filled(at(8.0, y), 2.4 * s, color);
            }
            curve((8.0, 12.0), (8.0, 9.0), (16.0, 10.0), (16.0, 6.5));
            p.circle_filled(at(16.0, 6.0), 2.4 * s, color);
        }
        Icon::Changes => {
            // a sheet with a plus and a minus
            p.rect_stroke(Rect::from_min_max(at(4.5, 3.0), at(19.5, 21.0)), CornerRadius::same(2), stroke, egui::StrokeKind::Middle);
            line((12.0, 6.5), (12.0, 12.5));
            line((9.0, 9.5), (15.0, 9.5));
            line((9.0, 16.5), (15.0, 16.5));
        }
        Icon::Compare => {
            line((4.0, 8.0), (19.5, 8.0));
            line((19.5, 8.0), (15.5, 4.0));
            line((19.5, 8.0), (15.5, 12.0));
            line((20.0, 16.0), (4.5, 16.0));
            line((4.5, 16.0), (8.5, 12.0));
            line((4.5, 16.0), (8.5, 20.0));
        }
        Icon::Moved => {
            p.rect_stroke(Rect::from_min_max(at(3.5, 4.0), at(12.5, 10.0)), CornerRadius::same(1), stroke, egui::StrokeKind::Middle);
            p.rect_stroke(Rect::from_min_max(at(11.5, 14.0), at(20.5, 20.0)), CornerRadius::same(1), stroke, egui::StrokeKind::Middle);
            curve((15.0, 7.0), (18.0, 7.0), (18.0, 8.0), (18.0, 11.5));
            line((18.0, 11.5), (15.5, 9.5));
            line((18.0, 11.5), (20.5, 9.5));
        }
        Icon::Close => {
            line((6.5, 6.5), (17.5, 17.5));
            line((17.5, 6.5), (6.5, 17.5));
        }
        Icon::Copy => {
            p.rect_stroke(Rect::from_min_max(at(8.5, 8.5), at(20.0, 20.0)), CornerRadius::same(2), stroke, egui::StrokeKind::Middle);
            line((15.5, 5.0), (4.5, 5.0));
            line((4.5, 5.0), (4.5, 15.5));
        }
        Icon::External => {
            line((5.0, 6.0), (5.0, 19.0));
            line((5.0, 19.0), (18.0, 19.0));
            line((10.0, 14.0), (19.0, 5.0));
            line((12.5, 5.0), (19.0, 5.0));
            line((19.0, 5.0), (19.0, 11.5));
        }
        Icon::Back => {
            line((19.0, 12.0), (5.0, 12.0));
            line((5.0, 12.0), (11.0, 6.0));
            line((5.0, 12.0), (11.0, 18.0));
        }
        Icon::Forward => {
            line((5.0, 12.0), (19.0, 12.0));
            line((19.0, 12.0), (13.0, 6.0));
            line((19.0, 12.0), (13.0, 18.0));
        }
        Icon::ChevronLeft => {
            line((15.0, 6.0), (9.0, 12.0));
            line((9.0, 12.0), (15.0, 18.0));
        }
        Icon::Stash => {
            p.rect_stroke(Rect::from_min_max(at(3.5, 5.0), at(20.5, 9.5)), CornerRadius::same(1), stroke, egui::StrokeKind::Middle);
            p.rect_stroke(Rect::from_min_max(at(5.0, 9.5), at(19.0, 20.0)), CornerRadius::same(1), stroke, egui::StrokeKind::Middle);
            line((10.0, 13.5), (14.0, 13.5));
        }
        Icon::Review => {
            // a branch leaving a line and an arrow bringing it back
            ring(6.0, 5.5, 2.5);
            ring(6.0, 18.5, 2.5);
            ring(18.0, 18.5, 2.5);
            line((6.0, 8.0), (6.0, 16.0));
            line((18.0, 16.0), (18.0, 9.0));
            curve((18.0, 9.0), (18.0, 6.5), (16.0, 5.5), (13.0, 5.5));
            line((13.0, 5.5), (15.5, 3.0));
            line((13.0, 5.5), (15.5, 8.0));
        }
        Icon::Search => {
            ring(10.0, 10.0, 6.0);
            line((14.5, 14.5), (20.0, 20.0));
        }
        Icon::Settings => {
            ring(12.0, 12.0, 3.0);
            let n = 8;
            let pts: Vec<Pos2> = (0..n * 4)
                .map(|i| {
                    let a = i as f32 / (n * 4) as f32 * std::f32::consts::TAU;
                    let r = if (i % 4) < 2 { 9.0 } else { 7.0 };
                    at(12.0 + r * a.cos(), 12.0 + r * a.sin())
                })
                .collect();
            p.add(Shape::closed_line(pts, stroke));
        }
        Icon::List => {
            for y in [7.0, 12.0, 17.0] {
                line((5.0, y), (19.0, y));
            }
        }
        Icon::Tree => {
            line((5.0, 6.0), (13.0, 6.0));
            line((9.0, 12.0), (19.0, 12.0));
            line((9.0, 18.0), (19.0, 18.0));
            line((6.5, 6.0), (6.5, 18.0));
            line((6.5, 12.0), (9.0, 12.0));
            line((6.5, 18.0), (9.0, 18.0));
        }
        Icon::Plus => {
            line((12.0, 6.0), (12.0, 18.0));
            line((6.0, 12.0), (18.0, 12.0));
        }
        Icon::Minus => {
            line((6.0, 12.0), (18.0, 12.0));
        }
        Icon::Discard => {
            // an arrow turning back
            curve((7.0, 10.0), (9.0, 5.0), (19.0, 4.5), (19.0, 12.0));
            curve((19.0, 12.0), (19.0, 18.0), (12.0, 20.0), (8.0, 18.0));
            line((7.0, 10.0), (6.0, 5.0));
            line((7.0, 10.0), (12.0, 9.5));
        }
        Icon::Refresh => {
            curve((18.0, 8.0), (15.0, 3.5), (6.0, 4.0), (5.0, 11.0));
            curve((6.0, 16.0), (9.0, 20.5), (18.0, 20.0), (19.0, 13.0));
            line((18.0, 8.0), (18.0, 3.5));
            line((18.0, 8.0), (13.5, 8.0));
        }
        Icon::ChevronRight => {
            line((9.0, 6.0), (15.0, 12.0));
            line((15.0, 12.0), (9.0, 18.0));
        }
        Icon::ChevronDown => {
            line((6.0, 9.0), (12.0, 15.0));
            line((12.0, 15.0), (18.0, 9.0));
        }
        Icon::Folder => {
            let pts = [(3.0, 6.0), (9.5, 6.0), (11.5, 8.5), (21.0, 8.5), (21.0, 19.0), (3.0, 19.0), (3.0, 6.0)];
            p.add(Shape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), stroke));
        }
        Icon::FileMap => {
            p.rect_stroke(Rect::from_min_max(at(3.0, 4.0), at(10.0, 10.0)), CornerRadius::same(1), stroke, egui::StrokeKind::Middle);
            p.rect_stroke(Rect::from_min_max(at(14.0, 14.0), at(21.0, 20.0)), CornerRadius::same(1), stroke, egui::StrokeKind::Middle);
            curve((10.0, 7.0), (14.0, 7.0), (10.0, 17.0), (14.0, 17.0));
        }
        Icon::Repo => {
            p.rect_stroke(Rect::from_min_max(at(4.0, 3.5), at(20.0, 20.5)), CornerRadius::same(2), stroke, egui::StrokeKind::Middle);
            ring(9.5, 8.0, 1.8);
            ring(9.5, 16.0, 1.8);
            ring(15.0, 10.0, 1.8);
            line((9.5, 9.8), (9.5, 14.2));
            curve((15.0, 11.8), (15.0, 14.0), (10.5, 12.5), (9.8, 14.4));
        }
    }
}

/// A 26×26 icon button with a hover background and tooltip.
pub fn icon_button(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    let c = Colors::of(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    let on = ui.is_enabled();
    if resp.hovered() && on {
        ui.painter().rect_filled(rect, 6.0, c.badge_bg);
    }
    let color = if !on { c.fg_dim.gamma_multiply(0.4) } else if resp.hovered() { c.fg } else { c.fg_dim };
    paint_icon(ui.painter(), rect.shrink(4.5), icon, color);
    resp.on_hover_text(tooltip)
}

/// Small action icons drawn at the right end of a row. Returns the index of
/// the clicked one, and the hovered one (for its tooltip).
fn row_actions(ui: &Ui, resp: &Response, rect: Rect, right: f32, actions: &[(Icon, &str)], show: bool, c: &Colors) -> (Option<usize>, Option<usize>, f32) {
    if !show || actions.is_empty() {
        return (None, None, right);
    }
    let mut x = right;
    let (mut clicked, mut hovered) = (None, None);
    let pointer = resp.hover_pos();
    for (i, (icon, _)) in actions.iter().enumerate().rev() {
        let r = Rect::from_center_size(Pos2::new(x - 11.0, rect.center().y), Vec2::splat(20.0));
        x -= 22.0;
        let over = pointer.is_some_and(|p| r.contains(p));
        if over {
            hovered = Some(i);
            ui.painter().rect_filled(r, 4.0, if c.dark { Color32::from_white_alpha(20) } else { Color32::from_black_alpha(18) });
            if resp.clicked() {
                clicked = Some(i);
            }
        }
        paint_icon(ui.painter(), r.shrink(3.0), *icon, c.fg);
    }
    (clicked, hovered, x)
}

/// A section's look: an accent colour (stripe, title, badge) and a hint
/// after the title ("will be committed").
#[derive(Clone, Copy, Default)]
pub struct Accent<'a> {
    pub color: Option<Color32>,
    pub hint: &'a str,
}

/// A collapsible section header ("● Staged  will be committed  2  [-]").
pub fn section_header(ui: &mut Ui, title: &str, count: usize, open: bool, accent: Accent, actions: &[(Icon, &str)]) -> (bool, Option<usize>) {
    let c = Colors::of(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H + 6.0), Sense::click());
    let p = ui.painter_at(rect);
    if resp.hovered() {
        p.rect_filled(row_shape(rect), 6.0, c.list_hover);
    }
    paint_icon(&p, Rect::from_center_size(Pos2::new(rect.left() + 17.0, rect.center().y), Vec2::splat(14.0)), if open { Icon::ChevronDown } else { Icon::ChevronRight }, c.fg_dim);
    let mut x = rect.left() + 28.0;
    if let Some(color) = accent.color {
        p.circle_filled(Pos2::new(x + 4.0, rect.center().y), 4.0, color);
        x += 14.0;
    }
    let t = p.text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, title, bold(12.5), c.fg);
    let (clicked, hovered, mut right) = row_actions(ui, &resp, rect, rect.right() - 12.0, actions, resp.hovered(), &c);
    if !resp.hovered() {
        right = rect.right() - 10.0;
    }
    if !accent.hint.is_empty() {
        let hp = p.with_clip_rect(Rect::from_min_max(Pos2::new(t.right() + 8.0, rect.top()), Pos2::new(right - 34.0, rect.bottom())));
        hp.text(Pos2::new(t.right() + 8.0, rect.center().y), Align2::LEFT_CENTER, accent.hint, FontId::proportional(11.5), c.fg_dim);
    }
    match accent.color {
        Some(color) => tinted_badge(&p, Pos2::new(right - 4.0, rect.center().y), &count.to_string(), color, &c),
        None => badge(&p, Pos2::new(right - 4.0, rect.center().y), &count.to_string(), &c),
    }
    let resp = match hovered {
        Some(i) => resp.on_hover_text(actions[i].1),
        None => resp,
    };
    (resp.clicked() && clicked.is_none(), clicked)
}

/// A count badge, right-aligned at `right_center`.
pub fn badge(p: &egui::Painter, right_center: Pos2, text: &str, c: &Colors) {
    let g = p.layout_no_wrap(text.to_string(), FontId::proportional(11.0), c.badge_fg);
    let w = (g.size().x + 10.0).max(18.0);
    let r = Rect::from_min_size(Pos2::new(right_center.x - w, right_center.y - 9.0), Vec2::new(w, 18.0));
    p.rect_filled(r, 9.0, c.badge_bg);
    p.galley(r.center() - g.size() / 2.0, g, c.badge_fg);
}

/// A count badge in an accent colour.
pub fn tinted_badge(p: &egui::Painter, right_center: Pos2, text: &str, color: Color32, c: &Colors) {
    let fg = if c.dark { color } else { color.gamma_multiply(0.9) };
    let g = p.layout_no_wrap(text.to_string(), FontId::proportional(11.0), fg);
    let w = (g.size().x + 10.0).max(18.0);
    let r = Rect::from_min_size(Pos2::new(right_center.x - w, right_center.y - 9.0), Vec2::new(w, 18.0));
    p.rect_filled(r, 9.0, color.gamma_multiply(0.22));
    p.galley(r.center() - g.size() / 2.0, g, fg);
}

/// A row's highlight: inset from the card's edges.
pub fn row_shape(rect: Rect) -> Rect {
    rect.shrink2(Vec2::new(6.0, 0.5))
}

/// The stripe down the left of a section's rows.
fn stripe(p: &egui::Painter, rect: Rect, color: Option<Color32>) {
    if let Some(color) = color {
        p.rect_filled(Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height())), 0.0, color.gamma_multiply(0.75));
    }
}

pub struct FileRow<'a> {
    /// the full path (for the file type icon)
    pub path: &'a str,
    pub name: &'a str,
    /// the folder, dimmed after the name (list view)
    pub detail: &'a str,
    pub status: char,
    pub depth: usize,
    pub selected: bool,
    pub focused: bool,
    pub actions: &'a [(Icon, &'a str)],
    /// the section's accent colour
    pub stripe: Option<Color32>,
}

/// A file row. Returns the row's response and the clicked action, if any.
pub fn file_row(ui: &mut Ui, row: FileRow) -> (Response, Option<usize>) {
    let c = Colors::of(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
    let p = ui.painter_at(rect);
    if row.selected {
        p.rect_filled(row_shape(rect), 6.0, if row.focused { c.list_active } else { c.list_inactive });
    } else if resp.hovered() {
        p.rect_filled(row_shape(rect), 6.0, c.list_hover);
    }
    stripe(&p, rect, row.stripe);
    let letter_x = rect.right() - 20.0;
    let color = c.status(row.status);
    p.text(Pos2::new(letter_x, rect.center().y), Align2::CENTER_CENTER, row.status.to_string(), FontId::proportional(12.0), color);
    let (clicked, hovered, right) = row_actions(ui, &resp, rect, letter_x - 10.0, row.actions, resp.hovered() || row.selected, &c);
    let x = rect.left() + 26.0 + row.depth as f32 * 12.0;
    let icon = super::file_icons::for_path(row.path, c.dark);
    let icon_clip = p.with_clip_rect(Rect::from_min_max(Pos2::new(x - 2.0, rect.top()), Pos2::new(right - 4.0, rect.bottom())));
    icon_clip.text(Pos2::new(x + 8.0, rect.center().y), Align2::CENTER_CENTER, icon.glyph.to_string(), super::file_icons::font(20.0), icon.color.unwrap_or(c.fg));
    let x = x + 20.0;
    let text_clip = Rect::from_min_max(Pos2::new(x, rect.top()), Pos2::new(right - 4.0, rect.bottom()));
    let tp = p.with_clip_rect(text_clip);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let g = tp.layout_no_wrap(row.name.to_string(), font, color);
    let name_w = g.size().x;
    let y = rect.center().y - g.size().y / 2.0;
    tp.galley(Pos2::new(x, y), g, color);
    if row.status == 'D' {
        tp.line_segment([Pos2::new(x, rect.center().y), Pos2::new(x + name_w, rect.center().y)], Stroke::new(1.0, color));
    }
    if !row.detail.is_empty() {
        tp.text(Pos2::new(x + name_w + 6.0, rect.center().y), Align2::LEFT_CENTER, row.detail, FontId::proportional(11.5), c.fg_dim);
    }
    let resp = match hovered {
        Some(i) => resp.on_hover_text(row.actions[i].1),
        None => resp,
    };
    (resp, clicked)
}

/// A folder row of the tree view. Returns true when clicked (toggle).
pub fn dir_row(ui: &mut Ui, name: &str, depth: usize, open: bool, accent: Option<Color32>) -> bool {
    let c = Colors::of(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
    let p = ui.painter_at(rect);
    if resp.hovered() {
        p.rect_filled(row_shape(rect), 6.0, c.list_hover);
    }
    stripe(&p, rect, accent);
    let x = rect.left() + 8.0 + depth as f32 * 12.0;
    paint_icon(&p, Rect::from_center_size(Pos2::new(x + 8.0, rect.center().y), Vec2::splat(16.0)), if open { Icon::ChevronDown } else { Icon::ChevronRight }, c.fg);
    p.text(Pos2::new(x + 18.0, rect.center().y), Align2::LEFT_CENTER, name, egui::TextStyle::Body.resolve(ui.style()), c.fg);
    resp.clicked()
}

/// The entry for moved code above a list of files: icon, "Code movement", and a
/// pill with how many moves it has (none without moves).
pub fn file_map_row(ui: &mut Ui, what: &str, selected: bool, focused: bool) -> Response {
    let c = Colors::of(ui);
    let pal = crate::diff::view::Palette::new(ui.visuals().dark_mode);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
    let p = ui.painter_at(rect);
    if selected {
        p.rect_filled(row_shape(rect), 6.0, if focused { c.list_active } else { c.list_inactive });
    } else if resp.hovered() {
        p.rect_filled(row_shape(rect), 6.0, c.list_hover);
    }
    let x = rect.left() + 16.0;
    paint_icon(&p, Rect::from_center_size(Pos2::new(x + 7.0, rect.center().y), Vec2::splat(15.0)), Icon::FileMap, pal.mov_border);
    let fg = if selected && focused { c.list_active_fg } else { c.fg };
    p.text(Pos2::new(x + 20.0, rect.center().y), Align2::LEFT_CENTER, "Code movement", egui::TextStyle::Body.resolve(ui.style()), fg);
    // the pill: how many moves and refactorings
    let pill_fg = if pal.dark { Color32::from_rgb(0xd8, 0xcc, 0xff) } else { pal.mov_border };
    let g = p.layout_no_wrap(what.to_string(), FontId::proportional(11.5), pill_fg);
    let pill = Rect::from_min_size(Pos2::new(rect.right() - 16.0 - g.size().x - 14.0, rect.center().y - 8.0), Vec2::new(g.size().x + 14.0, 16.0));
    p.rect_filled(pill, 8.0, pal.mov_border.gamma_multiply(0.25));
    p.galley(Pos2::new(pill.left() + 7.0, pill.center().y - g.size().y / 2.0), g, pill_fg);
    resp
}

/// One of the two-line rows: a title, and what's dimmed under it.
fn two_lines(ui: &mut Ui, selected: bool, title: &str) -> (Response, egui::Painter, Pos2) {
    let c = Colors::of(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), COMMIT_ROW_H), Sense::click());
    if selected {
        ui.painter_at(rect).rect_filled(row_shape(rect), 6.0, c.list_active);
    } else if resp.hovered() {
        ui.painter_at(rect).rect_filled(row_shape(rect), 6.0, c.list_hover);
    }
    let x = rect.left() + 18.0;
    let p = ui.painter_at(rect).with_clip_rect(rect.intersect(ui.clip_rect()).with_max_x(rect.right() - 14.0));
    let body = egui::TextStyle::Body.resolve(ui.style());
    p.text(Pos2::new(x, rect.center().y - 9.0), Align2::LEFT_CENTER, title, body, if selected { c.list_active_fg } else { c.fg });
    (resp, p, Pos2::new(x, rect.center().y + 10.0))
}

/// A stash: its message, then its name and age.
pub fn stash_row(ui: &mut Ui, stash: &crate::repo::Stash, age: &str, selected: bool) -> Response {
    let c = Colors::of(ui);
    let (resp, p, at) = two_lines(ui, selected, &stash.message);
    p.text(at, Align2::LEFT_CENTER, format!("stash@{{{}}}  ·  {age}", stash.index), FontId::proportional(11.5), c.fg_dim);
    resp.on_hover_text(&stash.message)
}

/// A commit in a narrow list: its summary, then author, age and hash.
pub fn commit_row(ui: &mut Ui, commit: &crate::repo::Commit, pr: Option<&Link>, now: i64, selected: bool) -> Response {
    let c = Colors::of(ui);
    let (resp, p, at) = two_lines(ui, selected, &commit.summary);
    let mut at = at;
    if let Some(pr) = pr {
        at.x += pr_chip(ui, &p, at, pr, commit.id) + 6.0;
    }
    avatar(&p, Pos2::new(at.x + 7.0, at.y), 7.0, &commit.author, &commit.email);
    let meta = format!("{}  ·  {}  ·  {}", commit.author, format_time(commit.time, now), &commit.id.to_string()[..7]);
    p.text(Pos2::new(at.x + 20.0, at.y), Align2::LEFT_CENTER, meta, FontId::proportional(11.5), c.fg_dim);
    resp.on_hover_text(&commit.summary)
}

/// The pull request a commit came in with, "#12": a click opens it. Returns
/// its width. Quiet on the commits inside one, so that merges stand out.
pub fn pr_chip(ui: &Ui, p: &egui::Painter, left_center: Pos2, pr: &Link, commit: git2::Oid) -> f32 {
    let c = Colors::of(ui);
    let r = Rect::from_min_size(left_center - Vec2::new(0.0, 8.5), Vec2::new(pr_chip_width(p, pr), 17.0));
    let resp = ui.interact(r.intersect(p.clip_rect()), ui.scope_id().with(("pull-request", commit)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let on = resp.hovered();
    let quiet = pr.inside && !on;
    if !quiet {
        p.rect_filled(r, 8.5, c.accent_fg.gamma_multiply(if on { 0.3 } else { 0.12 }));
    }
    let line = if quiet { c.border } else { c.accent_fg.gamma_multiply(if on { 1.0 } else { 0.45 }) };
    p.rect_stroke(r, 8.5, Stroke::new(1.0, line), egui::StrokeKind::Inside);
    p.text(r.center(), Align2::CENTER_CENTER, format!("#{}", pr.number), FontId::proportional(11.5), if quiet { c.fg_dim } else { c.accent_fg });
    if resp.on_hover_text(pr.hover_text()).clicked() {
        pr.open(ui.ctx());
    }
    r.width()
}

pub fn pr_chip_width(p: &egui::Painter, pr: &Link) -> f32 {
    p.layout_no_wrap(format!("#{}", pr.number), FontId::proportional(11.5), Color32::WHITE).size().x + 14.0
}

/// Someone's picture, or until there is one their initials on a disc, always
/// in the same colour for a name.
pub fn avatar(p: &egui::Painter, center: Pos2, radius: f32, name: &str, email: &str) {
    if let Some(id) = crate::forge::faces::texture(p.ctx(), email, radius) {
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        p.add(egui::epaint::RectShape::filled(Rect::from_center_size(center, Vec2::splat(radius * 2.0)), radius, Color32::WHITE).with_texture(id, uv));
        return;
    }
    const DISCS: [Color32; 6] = [
        Color32::from_rgb(0x5a, 0x45, 0xc9),
        Color32::from_rgb(0x1f, 0x6f, 0xb8),
        Color32::from_rgb(0x1b, 0x7d, 0x6b),
        Color32::from_rgb(0xa8, 0x4d, 0x17),
        Color32::from_rgb(0xa8, 0x36, 0x72),
        Color32::from_rgb(0x4d, 0x74, 0x2a),
    ];
    let hash = name.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ u32::from(b));
    p.circle_filled(center, radius, DISCS[hash as usize % DISCS.len()]);
    p.text(center, Align2::CENTER_CENTER, initials(name), bold((radius * 0.9).max(7.0)), Color32::WHITE);
}

fn initials(name: &str) -> String {
    let mut words = name.split_whitespace().filter_map(|w| w.chars().next());
    let first = words.next().unwrap_or('?');
    first.to_uppercase().chain(words.next_back().into_iter().flat_map(char::to_uppercase)).collect()
}

/// "3 hours ago", or a date for older times.
pub fn format_time(t: i64, now: i64) -> String {
    let d = now - t;
    let plural = |n: i64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match d {
        _ if d < 60 => "just now".into(),
        _ if d < 3600 => plural(d / 60, "minute"),
        _ if d < 86_400 => plural(d / 3600, "hour"),
        _ if d < 86_400 * 7 => plural(d / 86_400, "day"),
        _ => civil(t).0,
    }
}

/// "2025-12-10 14:03 UTC"
pub fn format_date(t: i64) -> String {
    let (date, secs) = civil(t);
    format!("{date} {:02}:{:02} UTC", secs / 3600, secs % 3600 / 60)
}

/// The UTC date of a time, and the seconds into that day.
fn civil(t: i64) -> (String, i64) {
    // days since the epoch to a civil date (Howard Hinnant's algorithm)
    let z = t.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (format!("{year}-{month:02}-{day:02}"), t.rem_euclid(86_400))
}

#[cfg(test)]
mod tests {
    #[test]
    fn initials() {
        assert_eq!(super::initials("Ada Lovelace"), "AL");
        assert_eq!(super::initials("ada"), "A");
        assert_eq!(super::initials("Ana Maria de Sousa"), "AS");
        assert_eq!(super::initials(""), "?");
    }

    #[test]
    fn dates() {
        assert_eq!(super::format_time(0, 30), "just now");
        assert_eq!(super::format_time(0, 7200), "2 hours ago");
        assert_eq!(super::format_time(1_765_324_800, 1_800_000_000), "2025-12-10");
    }
}
