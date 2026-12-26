//! graphite's colours: cool greys and the logo's violet, dark and light.

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, Visuals};

/// The window's colours.
#[derive(Clone, Copy)]
pub struct Colors {
    pub dark: bool,
    /// the window behind the cards
    pub canvas: Color32,
    /// cards: lists, diffs
    pub panel: Color32,
    /// what sits on a card: notes, menus, dialogs, the active page's tab
    pub raised: Color32,
    pub border: Color32,
    pub fg: Color32,
    pub fg_dim: Color32,
    /// marks and lines in the brand colour
    pub accent: Color32,
    /// text and icons in it, readable on a card
    pub accent_fg: Color32,
    pub list_active: Color32,
    pub list_active_fg: Color32,
    pub list_inactive: Color32,
    pub list_hover: Color32,
    /// filled buttons (white text on them)
    pub focus: Color32,
    /// filled buttons that destroy something
    pub danger: Color32,
    pub badge_bg: Color32,
    pub badge_fg: Color32,
    pub input_bg: Color32,
    pub input_border: Color32,
    pub added: Color32,
    pub modified: Color32,
    pub deleted: Color32,
    pub untracked: Color32,
    pub conflict: Color32,
    pub ref_branch: Color32,
    pub ref_remote: Color32,
    pub ref_tag: Color32,
}

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

impl Colors {
    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                dark,
                canvas: rgb(0x0e1015),
                panel: rgb(0x171a21),
                raised: rgb(0x20242e),
                border: rgb(0x282d39),
                fg: rgb(0xdfe3ec),
                fg_dim: rgb(0x98a1b3),
                accent: rgb(0x7c5cff),
                accent_fg: rgb(0xaa99ff),
                list_active: rgb(0x2f2960),
                list_active_fg: rgb(0xffffff),
                list_inactive: rgb(0x252a36),
                list_hover: rgb(0x1e222c),
                focus: rgb(0x6a48f5),
                danger: rgb(0xc93a48),
                badge_bg: rgb(0x2b303d),
                badge_fg: rgb(0xc3cad8),
                input_bg: rgb(0x20242e),
                input_border: rgb(0x353b4a),
                added: rgb(0x5ccb8f),
                modified: rgb(0xe8b86d),
                deleted: rgb(0xf2757b),
                untracked: rgb(0x5fd0b5),
                conflict: rgb(0xf2757b),
                ref_branch: rgb(0x5b9dff),
                ref_remote: rgb(0xc792ea),
                ref_tag: rgb(0xe8b86d),
            }
        } else {
            Self {
                dark,
                canvas: rgb(0xeceef4),
                panel: rgb(0xffffff),
                raised: rgb(0xffffff),
                border: rgb(0xdadfe9),
                fg: rgb(0x1f2430),
                fg_dim: rgb(0x5b6476),
                accent: rgb(0x6644ff),
                accent_fg: rgb(0x5533dd),
                list_active: rgb(0xe4deff),
                list_active_fg: rgb(0x1f1a40),
                list_inactive: rgb(0xe9ecf3),
                list_hover: rgb(0xf3f5f9),
                focus: rgb(0x5f3df0),
                danger: rgb(0xc22f3d),
                badge_bg: rgb(0xe4e8f0),
                badge_fg: rgb(0x3f4757),
                input_bg: rgb(0xf6f7fa),
                input_border: rgb(0xcdd3df),
                added: rgb(0x1a7a45),
                modified: rgb(0x8a5300),
                deleted: rgb(0xbf2633),
                untracked: rgb(0x0b7466),
                conflict: rgb(0xbf2633),
                ref_branch: rgb(0x1f62c9),
                ref_remote: rgb(0x8a3fb8),
                ref_tag: rgb(0x8a5300),
            }
        }
    }

    /// Staged changes are green, unstaged amber, wherever they show.
    pub fn staged(&self) -> Color32 {
        self.added
    }

    pub fn unstaged(&self) -> Color32 {
        self.modified
    }

    pub fn of(ui: &egui::Ui) -> Self {
        Self::new(ui.visuals().dark_mode)
    }

    /// Git decoration colour for a status letter.
    pub fn status(&self, status: char) -> Color32 {
        match status {
            'A' => self.added,
            'D' => self.deleted,
            'U' => self.conflict,
            '?' | 'R' | 'C' => self.untracked,
            _ => self.modified,
        }
    }
}

pub fn visuals(dark: bool) -> Visuals {
    let c = Colors::new(dark);
    let mut v = if dark { Visuals::dark() } else { Visuals::light() };
    v.panel_fill = c.canvas;
    v.window_fill = c.raised;
    v.extreme_bg_color = c.input_bg;
    v.faint_bg_color = c.list_hover;
    v.hyperlink_color = c.accent_fg;
    v.window_stroke = Stroke::new(1.0, c.border);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(8);
    v.selection.bg_fill = c.list_active;
    v.selection.stroke = Stroke::new(1.0, c.list_active_fg);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = c.panel;
    w.noninteractive.weak_bg_fill = c.panel;
    w.noninteractive.bg_stroke = Stroke::new(1.0, c.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, c.fg);
    for (state, bg) in [(&mut w.inactive, c.input_bg), (&mut w.hovered, if dark { rgb(0x2b303d) } else { rgb(0xe9ecf3) }), (&mut w.active, if dark { rgb(0x343a49) } else { rgb(0xdde2ec) }), (&mut w.open, c.input_bg)] {
        state.bg_fill = bg;
        state.weak_bg_fill = bg;
        state.fg_stroke = Stroke::new(1.0, c.fg);
        state.corner_radius = CornerRadius::same(6);
        state.expansion = 0.0;
    }
    w.inactive.bg_stroke = Stroke::new(1.0, c.input_border);
    w.hovered.bg_stroke = Stroke::new(1.0, c.input_border);
    w.active.bg_stroke = Stroke::new(1.0, c.focus);
    w.open.bg_stroke = Stroke::new(1.0, c.focus);
    v
}

/// The semibold face, for titles.
pub const BOLD: &str = "graphite-bold";

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color32) -> f32 {
        let f = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// WCAG AA for text (4.5:1) wherever these colours carry any.
    #[test]
    fn text_is_readable() {
        for dark in [true, false] {
            let c = Colors::new(dark);
            for bg in [c.canvas, c.panel, c.raised, c.list_hover, c.list_inactive] {
                for fg in [c.fg, c.fg_dim, c.accent_fg, c.added, c.modified, c.deleted, c.untracked] {
                    assert!(contrast(fg, bg) >= 4.5, "{fg:?} on {bg:?} (dark: {dark}): {}", contrast(fg, bg));
                }
            }
            for fill in [c.focus, c.danger] {
                assert!(contrast(Color32::WHITE, fill) >= 4.5, "white on {fill:?}: {}", contrast(Color32::WHITE, fill));
            }
            assert!(contrast(c.list_active_fg, c.list_active) >= 4.5);
        }
    }
}
