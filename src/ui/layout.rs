//! The building blocks of a page: rounded cards on the window's canvas, and
//! the gaps between them that drag to resize. Pages decide what is where;
//! only the sizes are the user's, and they are remembered per page.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use eframe::egui::{self, Align, Color32, CornerRadius, CursorIcon, EventFilter, Id, Layout, Mesh, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2};

use super::theme::Colors;

pub const GAP: f32 = 8.0;
pub const RADIUS: f32 = 10.0;

/// Sizes the user dragged a split to (points, or a share for `Top`).
pub type Sizes = BTreeMap<String, f32>;

/// The part of a split whose size is kept.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Left,
    Right,
    /// sized as a share of the height, so it follows the window
    Top,
}

/// A card filling `rect`: its contents are clipped to its rounded outline.
pub fn card<R>(ui: &mut Ui, id: &str, rect: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    let c = Colors::of(ui);
    ui.painter().rect_filled(rect, RADIUS, c.panel);
    let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect).layout(Layout::top_down(Align::Min)));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    // bars, rules and lists stack without gaps
    child.spacing_mut().item_spacing.y = 0.0;
    let out = add(&mut child);
    // contents paint square corners: cover them with the canvas again
    round_off(ui.painter(), rect, c.canvas);
    ui.painter().rect_stroke(rect, RADIUS, Stroke::new(1.0, c.border), StrokeKind::Inside);
    out
}

fn round_off(p: &egui::Painter, rect: Rect, color: Color32) {
    const STEPS: u32 = 8;
    for (corner, sx, sy) in [(rect.left_top(), 1.0, 1.0), (rect.right_top(), -1.0, 1.0), (rect.right_bottom(), -1.0, -1.0), (rect.left_bottom(), 1.0, -1.0)] {
        let center = corner + Vec2::new(sx * RADIUS, sy * RADIUS);
        let mut mesh = Mesh::default();
        mesh.colored_vertex(corner, color);
        for i in 0..=STEPS {
            let a = i as f32 / STEPS as f32 * std::f32::consts::FRAC_PI_2;
            mesh.colored_vertex(Pos2::new(center.x - sx * RADIUS * a.cos(), center.y - sy * RADIUS * a.sin()), color);
            if i > 0 {
                mesh.add_triangle(0, i, i + 1);
            }
        }
        p.add(Shape::mesh(mesh));
    }
}

/// How long the kept part is, in points, out of `total` (gap excluded).
fn length(saved: Option<f32>, default: f32, range: &RangeInclusive<f32>, total: f32, share: bool) -> f32 {
    let want = saved.unwrap_or(default) * if share { total } else { 1.0 };
    // whatever the window's size, the other part keeps a third of it
    let max = range.end().min(total * 0.67);
    want.min(max).max(range.start().min(max))
}

/// Cuts `rect` in two with a draggable gap; double-click it to go back to
/// the default. Returns the parts in reading order.
pub fn split(ui: &mut Ui, sizes: &mut Sizes, key: &str, rect: Rect, part: Part, default: f32, range: RangeInclusive<f32>) -> [Rect; 2] {
    let c = Colors::of(ui);
    let across = part == Part::Top;
    let total = (if across { rect.height() } else { rect.width() } - GAP).max(1.0);
    let len = length(sizes.get(key).copied(), default, &range, total, across);
    let at = match part {
        Part::Left => rect.left() + len,
        Part::Right => rect.right() - len - GAP,
        Part::Top => rect.top() + len,
    };
    let gap = if across {
        Rect::from_min_size(Pos2::new(rect.left(), at), Vec2::new(rect.width(), GAP))
    } else {
        Rect::from_min_size(Pos2::new(at, rect.top()), Vec2::new(GAP, rect.height()))
    };
    let resp = ui.interact(gap, Id::unique(("split", key)), Sense::click_and_drag());
    if resp.double_clicked() {
        sizes.remove(key);
    } else if resp.dragged()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let len = match part {
            Part::Left => p.x - rect.left(),
            Part::Right => rect.right() - p.x,
            Part::Top => p.y - rect.top(),
        } - GAP / 2.0;
        let len = length(Some(len), default, &range, total, false);
        sizes.insert(key.to_string(), if across { len / total } else { len });
    }
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(if across { CursorIcon::ResizeVertical } else { CursorIcon::ResizeHorizontal });
        let grip = if across { Vec2::new(48.0, 3.0) } else { Vec2::new(3.0, 48.0) };
        ui.painter().rect_filled(Rect::from_center_size(gap.center(), grip), CornerRadius::same(2), c.accent);
    }
    if across {
        [Rect::from_min_max(rect.min, Pos2::new(rect.right(), gap.top())), Rect::from_min_max(Pos2::new(rect.left(), gap.bottom()), rect.max)]
    } else {
        [Rect::from_min_max(rect.min, Pos2::new(gap.left(), rect.bottom())), Rect::from_min_max(Pos2::new(gap.right(), rect.top()), rect.max)]
    }
}

/// A strip of `height` off the top of `rect`, and what's left below the gap.
pub fn strip(rect: Rect, height: f32) -> [Rect; 2] {
    let y = rect.top() + height;
    [Rect::from_min_max(rect.min, Pos2::new(rect.right(), y)), Rect::from_min_max(Pos2::new(rect.left(), y + GAP), rect.max)]
}

/// Makes the rest of the card an area the keyboard can be in, and says if it
/// is. egui takes the focus back from an id that isn't a widget this frame,
/// and moves it on with the arrows unless the area keeps them.
pub fn keyboard_area(ui: &Ui, id: Id) -> bool {
    let focused = ui.interact(ui.available_rect_before_wrap(), id, Sense::focusable_noninteractive()).has_focus();
    if focused {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, EventFilter { vertical_arrows: true, horizontal_arrows: true, escape: true, ..Default::default() }));
    }
    focused
}

/// A hairline across the card.
pub fn rule(ui: &mut Ui) {
    let c = Colors::of(ui);
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, c.border);
}

#[cfg(test)]
mod tests {
    use super::length;

    #[test]
    fn split_sizes_stay_usable() {
        // the default, then a saved size, each within the range
        assert_eq!(length(None, 300.0, &(200.0..=600.0), 1400.0, false), 300.0);
        assert_eq!(length(Some(50.0), 300.0, &(200.0..=600.0), 1400.0, false), 200.0);
        assert_eq!(length(Some(900.0), 300.0, &(200.0..=600.0), 1400.0, false), 600.0);
        // a size saved in a big window never swallows a small one
        assert!(length(Some(600.0), 300.0, &(200.0..=600.0), 300.0, false) <= 201.0);
        // shares follow the window
        assert_eq!(length(Some(0.5), 0.6, &(100.0..=9999.0), 800.0, true), 400.0);
    }
}
