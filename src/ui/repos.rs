//! The repositories beside a page: the git repositories under a folder as a tree, like
//! a file explorer. The row under the cursor is the working repository: a
//! click, or moving with ↑↓ / j k, switches to it at once.

use std::path::PathBuf;

use eframe::egui::{self, Align, Align2, Id, Layout, Margin, Pos2, Rect, RichText, Sense, Ui, Vec2};

use super::pages::pane_title;
use super::theme::Colors;
use super::widgets::{self, Icon, icon_button, paint_icon};
use crate::app::State;
use crate::repos::{Row, step};

/// What a click or key asks for.
enum Act {
    /// put the cursor here (and switch, if it's a repository)
    Go(usize),
    Toggle(PathBuf),
}

impl State {
    pub fn repos_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let wake = move || ctx.request_repaint();
        if self.repos.poll() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        let pane = Id::unique("repos-pane");
        if std::mem::take(&mut self.repos.focus) {
            ui.memory_mut(|m| m.request_focus(pane));
        }
        let focused = super::layout::keyboard_area(ui, pane);

        // the folder searched, up, refresh; then the filter
        let mut new_root: Option<PathBuf> = None;
        let title = match self.repos.tree.as_ref().map(crate::repos::Node::repo_count) {
            Some(n) => format!("Repositories  {n}"),
            None => "Repositories".into(),
        };
        pane_title(ui, &title, |ui| {
            if icon_button(ui, Icon::Close, "Close (Ctrl+O)").clicked() {
                self.toggle_repos();
            }
        });
        egui::Frame::NONE.inner_margin(Margin { left: 12, right: 12, top: 0, bottom: 8 }).show(ui, |ui| {
            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 24.0), Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, Icon::Refresh, "Look for repositories again").clicked() {
                    new_root = Some(self.repos.root.clone());
                }
                if ui.add(egui::Button::new("..").min_size(Vec2::new(24.0, 22.0))).on_hover_text("Parent folder").clicked() {
                    new_root = self.repos.root.parent().map(PathBuf::from);
                }
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.repos.root_input).id_salt("repos-root").hint_text("Folder to look in").desired_width(ui.available_width()),
                );
                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    new_root = Some(expand_home(self.repos.root_input.trim()));
                }
            });
            ui.add_space(6.0);
            ui.add(egui::TextEdit::singleline(&mut self.repos.filter).id_salt("repos-filter").hint_text("Filter, e.g. 05 or moved").desired_width(f32::INFINITY));
        });
        if let Some(root) = new_root {
            if root.is_dir() {
                self.repos.set_root(root, wake.clone());
                self.settings.repos_root = self.repos.root.to_string_lossy().into_owned();
            } else {
                self.error = Some(format!("{} is not a folder", root.display()));
            }
        }

        let rows = self.repos.rows();
        let at = self.repos.cursor.as_ref().and_then(|p| rows.iter().position(|r| &r.path == p));
        let reveal = std::mem::take(&mut self.repos.reveal);
        let mut acts = Vec::new();
        egui::ScrollArea::vertical().id_salt("repos-scroll").auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if self.repos.scanning.is_some() && self.repos.tree.is_none() {
                note(ui, "Looking for repositories…");
            } else if self.repos.tree.is_none() {
                note(ui, &format!("No git repositories under {}.", self.repos.root.display()));
            } else if rows.is_empty() {
                note(ui, "No repository matches the filter.");
            }
            for (i, r) in rows.iter().enumerate() {
                let (resp, chevron) = repo_row(ui, r, Some(i) == at, focused, self.repos.is_current(&r.path));
                if reveal && Some(i) == at {
                    resp.scroll_to_me(Some(Align::Center));
                }
                if resp.clicked() {
                    acts.push(if chevron { Act::Toggle(r.path.clone()) } else { Act::Go(i) });
                }
                resp.on_hover_text(r.path.display().to_string());
            }
        });

        // keyboard: ↑↓ / j k move (and switch), ← → / h l fold, Enter toggles
        if focused {
            let key = |k: egui::Key| ui.input(|i| i.key_pressed(k));
            let (up, down) = (key(egui::Key::ArrowUp) || key(egui::Key::K), key(egui::Key::ArrowDown) || key(egui::Key::J));
            let (left, right) = (key(egui::Key::ArrowLeft) || key(egui::Key::H), key(egui::Key::ArrowRight) || key(egui::Key::L));
            if (up || down)
                && let Some(n) = step(&rows, at, down)
            {
                acts.push(Act::Go(n));
                self.repos.reveal = true;
            }
            if let Some(i) = at {
                let r = &rows[i];
                if (left && r.open) || (right && r.folder && !r.open) || (key(egui::Key::Enter) && r.folder) {
                    acts.push(Act::Toggle(r.path.clone()));
                } else if left && let Some(p) = rows[..i].iter().rposition(|p| p.depth + 1 == r.depth) {
                    // to the folder it's in
                    acts.push(Act::Go(p));
                    self.repos.reveal = true;
                }
            }
        }
        if !acts.is_empty() {
            ui.memory_mut(|m| m.request_focus(pane));
        }
        for act in acts {
            match act {
                Act::Go(i) => {
                    let r = &rows[i];
                    self.repos.cursor = Some(r.path.clone());
                    if r.repo {
                        self.switch_repo = Some(r.path.clone());
                    }
                }
                Act::Toggle(p) => self.repos.toggle(&p),
            }
        }
    }
}

/// One row: chevron (folders), icon, name; the working repository in the
/// accent colour. Returns the response and whether the chevron was hit.
fn repo_row(ui: &mut Ui, r: &Row, cursor: bool, focused: bool, current: bool) -> (egui::Response, bool) {
    let c = Colors::of(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), widgets::ROW_H), Sense::click());
    let p = ui.painter_at(rect);
    if cursor {
        p.rect_filled(widgets::row_shape(rect), 6.0, if focused { c.list_active } else { c.list_inactive });
    } else if resp.hovered() {
        p.rect_filled(widgets::row_shape(rect), 6.0, c.list_hover);
    }
    let x = rect.left() + 10.0 + r.depth as f32 * 12.0;
    let y = rect.center().y;
    let chevron = Rect::from_center_size(Pos2::new(x + 8.0, y), Vec2::splat(16.0));
    if r.folder {
        paint_icon(&p, chevron, if r.open { Icon::ChevronDown } else { Icon::ChevronRight }, c.fg_dim);
    }
    let fg = if cursor && focused { c.list_active_fg } else { c.fg };
    let icon_color = if current { c.accent } else { c.fg_dim };
    paint_icon(&p, Rect::from_center_size(Pos2::new(x + 26.0, y), Vec2::splat(15.0)), if r.repo { Icon::Repo } else { Icon::Folder }, icon_color);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let name = p.text(Pos2::new(x + 38.0, y), Align2::LEFT_CENTER, &r.name, font, fg);
    if current {
        p.circle_filled(Pos2::new(name.right() + 9.0, y), 3.0, c.accent);
    }
    let hit_chevron = r.folder && resp.interact_pointer_pos().is_some_and(|pos| pos.x < chevron.right() + 2.0);
    (resp, hit_chevron)
}

fn note(ui: &mut Ui, text: &str) {
    let c = Colors::of(ui);
    egui::Frame::NONE.inner_margin(Margin::symmetric(12, 6)).show(ui, |ui| {
        ui.label(RichText::new(text).color(c.fg_dim));
    });
}

/// `~/x` -> `$HOME/x`.
fn expand_home(p: &str) -> PathBuf {
    match (p.strip_prefix("~"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest.trim_start_matches('/')),
        _ => PathBuf::from(p),
    }
}
