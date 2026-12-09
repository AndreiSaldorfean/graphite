//! VS Code's Dark Modern / Light Modern colours for egui and the dock.

use eframe::egui::{self, Color32, CornerRadius, Margin, Stroke, Visuals};

/// The workbench colours (names follow VS Code's theme keys).
#[derive(Clone, Copy)]
pub struct Colors {
    pub dark: bool,
    pub editor_bg: Color32,
    pub sidebar_bg: Color32,
    pub activity_bg: Color32,
    pub activity_fg: Color32,
    pub activity_inactive: Color32,
    pub border: Color32,
    pub fg: Color32,
    pub fg_dim: Color32,
    pub accent: Color32,
    pub list_active: Color32,
    pub list_active_fg: Color32,
    pub list_inactive: Color32,
    pub list_hover: Color32,
    pub focus: Color32,
    pub badge_bg: Color32,
    pub badge_fg: Color32,
    pub input_bg: Color32,
    pub input_border: Color32,
    pub tab_inactive_fg: Color32,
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
                editor_bg: rgb(0x1f1f1f),
                sidebar_bg: rgb(0x181818),
                activity_bg: rgb(0x181818),
                activity_fg: rgb(0xd7d7d7),
                activity_inactive: rgb(0x868686),
                border: rgb(0x2b2b2b),
                fg: rgb(0xcccccc),
                fg_dim: rgb(0x9d9d9d),
                accent: rgb(0x0078d4),
                list_active: rgb(0x04395e),
                list_active_fg: rgb(0xffffff),
                list_inactive: rgb(0x37373d),
                list_hover: rgb(0x2a2d2e),
                focus: rgb(0x0078d4),
                badge_bg: rgb(0x616161),
                badge_fg: rgb(0xf8f8f8),
                input_bg: rgb(0x313131),
                input_border: rgb(0x3c3c3c),
                tab_inactive_fg: rgb(0x9d9d9d),
                added: rgb(0x81b88b),
                modified: rgb(0xe2c08d),
                deleted: rgb(0xc74e39),
                untracked: rgb(0x73c991),
                conflict: rgb(0xe4676b),
                ref_branch: rgb(0x0078d4),
                ref_remote: rgb(0x8250df),
                ref_tag: rgb(0x9a6700),
            }
        } else {
            Self {
                dark,
                editor_bg: rgb(0xffffff),
                sidebar_bg: rgb(0xf8f8f8),
                activity_bg: rgb(0xf8f8f8),
                activity_fg: rgb(0x1f1f1f),
                activity_inactive: rgb(0x616161),
                border: rgb(0xe5e5e5),
                fg: rgb(0x3b3b3b),
                fg_dim: rgb(0x717171),
                accent: rgb(0x005fb8),
                list_active: rgb(0xe4e6f1),
                list_active_fg: rgb(0x000000),
                list_inactive: rgb(0xe4e6f1),
                list_hover: rgb(0xf2f2f2),
                focus: rgb(0x005fb8),
                badge_bg: rgb(0xcccccc),
                badge_fg: rgb(0x3b3b3b),
                input_bg: rgb(0xffffff),
                input_border: rgb(0xcecece),
                tab_inactive_fg: rgb(0x868686),
                added: rgb(0x587c0c),
                modified: rgb(0x895503),
                deleted: rgb(0xad0707),
                untracked: rgb(0x007100),
                conflict: rgb(0xad0707),
                ref_branch: rgb(0x005fb8),
                ref_remote: rgb(0x8250df),
                ref_tag: rgb(0x9a6700),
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
    v.panel_fill = c.sidebar_bg;
    v.window_fill = c.editor_bg;
    v.extreme_bg_color = c.input_bg;
    v.faint_bg_color = c.list_hover;
    v.hyperlink_color = c.accent;
    v.window_stroke = Stroke::new(1.0, c.border);
    v.window_corner_radius = CornerRadius::same(6);
    v.menu_corner_radius = CornerRadius::same(5);
    v.selection.bg_fill = if dark { c.list_active } else { Color32::from_rgb(0xad, 0xd6, 0xff) };
    v.selection.stroke = Stroke::new(1.0, c.list_active_fg);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = c.sidebar_bg;
    w.noninteractive.weak_bg_fill = c.sidebar_bg;
    w.noninteractive.bg_stroke = Stroke::new(1.0, c.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, c.fg);
    for (state, bg) in [(&mut w.inactive, c.input_bg), (&mut w.hovered, if dark { rgb(0x3c3c3c) } else { rgb(0xe8e8e8) }), (&mut w.active, if dark { rgb(0x454545) } else { rgb(0xdcdcdc) }), (&mut w.open, c.input_bg)] {
        state.bg_fill = bg;
        state.weak_bg_fill = bg;
        state.fg_stroke = Stroke::new(1.0, c.fg);
        state.corner_radius = CornerRadius::same(2);
        state.expansion = 0.0;
    }
    w.inactive.bg_stroke = Stroke::new(1.0, c.input_border);
    w.hovered.bg_stroke = Stroke::new(1.0, c.input_border);
    w.active.bg_stroke = Stroke::new(1.0, c.focus);
    w.open.bg_stroke = Stroke::new(1.0, c.focus);
    v
}

/// Tabs like VS Code's editor tabs; thin separators that turn blue on hover.
pub fn dock_style(style: &egui::Style) -> egui_dock::Style {
    let c = Colors::new(style.visuals.dark_mode);
    let mut d = egui_dock::Style::from_egui(style);
    d.main_surface_border_stroke = Stroke::NONE;
    d.dock_area_padding = None;
    d.separator.width = 1.0;
    d.separator.extra_interact_width = 4.0;
    d.separator.color_idle = c.border;
    d.separator.color_hovered = c.focus;
    d.separator.color_dragged = c.focus;
    d.tab_bar.bg_fill = c.sidebar_bg;
    d.tab_bar.height = 35.0;
    d.tab_bar.hline_color = c.border;
    d.tab_bar.corner_radius = CornerRadius::ZERO;
    d.tab_bar.inner_margin = Margin::ZERO;
    let tab = |bg: Color32, fg: Color32| egui_dock::TabInteractionStyle { outline_color: c.border, corner_radius: CornerRadius::ZERO, bg_fill: bg, text_color: fg };
    let active_fg = if c.dark { rgb(0xffffff) } else { rgb(0x333333) };
    d.tab.active = tab(c.editor_bg, active_fg);
    d.tab.focused = tab(c.editor_bg, active_fg);
    d.tab.active_with_kb_focus = tab(c.editor_bg, active_fg);
    d.tab.focused_with_kb_focus = tab(c.editor_bg, active_fg);
    d.tab.inactive = tab(c.sidebar_bg, c.tab_inactive_fg);
    d.tab.inactive_with_kb_focus = tab(c.sidebar_bg, c.tab_inactive_fg);
    d.tab.hovered = tab(c.sidebar_bg, c.fg);
    d.tab.hline_below_active_tab_name = false;
    d.tab.tab_body.inner_margin = Margin::ZERO;
    d.tab.tab_body.stroke = Stroke::NONE;
    d.tab.tab_body.corner_radius = CornerRadius::ZERO;
    d.tab.tab_body.bg_fill = c.sidebar_bg;
    d.tab.minimum_width = Some(80.0);
    d.buttons.close_tab_color = c.fg_dim;
    d.buttons.close_tab_active_color = c.fg;
    d.buttons.close_tab_bg_fill = c.list_hover;
    d.overlay.selection_color = c.accent.gamma_multiply(0.35);
    d
}
