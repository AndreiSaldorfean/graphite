//! The Compare page: what differs between two branches, tags or commits.
//! Laid out like the Review page: the two sides on top, then the commits,
//! the diff file by file, the moved code, or the whole patch as text.

use eframe::egui::{self, Align, Color32, FontId, Label, Layout, Margin, Rect, RichText, Sense, Ui, Vec2};

use super::layout::{Part, card, rule, split, strip};
use super::panes::{empty, placeholder};
use super::review::{commit_list, commits_table, tab_button};
use super::theme::Colors;
use super::widgets::{Icon, icon_button};
use crate::app::{CompareTab, State};
use crate::diff::raw::{Kind, Patch, RawDiff};

/// Longest part of a line the raw diff draws (a minified file is one line).
const RAW_COLUMNS: usize = 2000;

impl State {
    pub fn compare_page(&mut self, ui: &mut Ui, rect: Rect) {
        // also counts the lines for the header
        if let Some(cmp) = &self.compare
            && cmp.old != cmp.new
            && self.compare_raw.as_ref().is_none_or(|r| r.of != (cmp.old, cmp.new))
        {
            let dir = self.repo.workdir().unwrap_or_else(|| self.repo.git_dir());
            let ctx = ui.ctx().clone();
            self.compare_raw = Some(RawDiff::start(dir, cmp.old, cmp.new, move || ctx.request_repaint()));
        }
        let [head, body] = strip(rect, 68.0);
        card(ui, "compare-head", head, |ui| self.compare_header(ui));
        let Some(cmp) = self.compare.clone() else {
            card(ui, "compare-empty", body, |ui| empty(ui, Icon::Compare, "Compare two revisions", "Pick two branches, tags or commits above to see what differs between them."));
            return;
        };
        if cmp.old == cmp.new {
            card(ui, "compare-same", body, |ui| empty(ui, Icon::Compare, "Nothing to compare", &format!("{} and {} are the same commit.", short(&cmp.old_name), short(&cmp.new_name))));
            return;
        }
        match self.compare_tab {
            CompareTab::Commits => self.compare_commits(ui, body),
            CompareTab::Diff | CompareTab::Raw if self.compare_files.is_empty() => {
                card(ui, "compare-equal", body, |ui| empty(ui, Icon::Compare, "No differences", &format!("Every file is the same in {} and {}.", short(&cmp.old_name), short(&cmp.new_name))));
            }
            CompareTab::Diff => {
                let [list, main] = split(ui, &mut self.sizes, "compare", body, Part::Left, 280.0, 180.0..=600.0);
                card(ui, "compare-files", list, |ui| self.files_pane(ui));
                card(ui, "compare-diff", main, |ui| self.file_view(ui));
            }
            CompareTab::Moves => card(ui, "compare-moves", body, |ui| self.file_map_ui(ui)),
            CompareTab::Raw => card(ui, "compare-raw", body, |ui| self.compare_raw_ui(ui)),
        }
    }

    // ------------------------------------------------------------ header

    /// From what to what, the tabs, and a line that says what is shown.
    fn compare_header(&mut self, ui: &mut Ui) {
        let c = Colors::of(ui);
        ui.spacing_mut().item_spacing.y = 4.0;
        egui::Frame::NONE.inner_margin(Margin { left: 12, right: 10, top: 10, bottom: 6 }).show(ui, |ui| {
            // the pickers give way before the tabs do
            let picker = ((ui.available_width() - 620.0) / 2.0).clamp(110.0, 220.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let mut changed = false;
                for (i, label, tip) in [(0, "From", "The starting point: the old side of the diff"), (1, "To", "Where it ends up: the new side of the diff")] {
                    ui.label(RichText::new(label).color(c.fg_dim)).on_hover_text(tip);
                    changed |= self.compare_picker(ui, i, picker, tip);
                    if i == 0 && icon_button(ui, Icon::Compare, "Swap the two sides").clicked() {
                        self.compare_inputs.swap(0, 1);
                        changed = true;
                    }
                }
                if changed {
                    self.compare_picked();
                }
                if self.compare.as_ref().is_none_or(|x| x.old == x.new) {
                    return;
                }
                ui.add_space(8.0);
                self.compare_tabs(ui, &c);
            });
            self.compare_summary(ui, &c);
        });
    }

    /// Picks side `i`. Returns true once another revision was picked.
    fn compare_picker(&mut self, ui: &mut Ui, i: usize, width: f32, tip: &str) -> bool {
        let current = self.compare_inputs[i].clone();
        let shown = if current.is_empty() { "Pick a revision".to_string() } else { short(&current) };
        let mut changed = false;
        let combo = egui::ComboBox::from_id_salt(("compare", i)).width(width).height(440.0).truncate().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let resp = combo.selected_text(shown).show_ui(ui, |ui| {
            ui.set_min_width(260.0);
            if let Some(Some(rev)) = self.rev_picker(ui, Some(&current), false) {
                self.compare_inputs[i] = rev;
                self.focus_query.clear();
                changed = true;
                ui.close();
            }
        });
        resp.response.on_hover_text(if current.is_empty() { tip.to_string() } else { format!("{current}\n{tip}") });
        changed
    }

    fn compare_tabs(&mut self, ui: &mut Ui, c: &Colors) {
        // found whatever tab is open, for its count
        let ctx = ui.ctx().clone();
        let source = self.compare.as_ref().map(|x| x.source());
        let moves = match source.map(|s| self.analyses.get(s, move || ctx.request_repaint())) {
            Some(crate::diff::analysis::State::Ready(v)) => format!("Code movement  {}", v.move_count()),
            _ => "Code movement".into(),
        };
        let tabs = [
            (CompareTab::Commits, format!("Commits  {}", self.compare_total), "The commits To has and From doesn't"),
            (CompareTab::Diff, format!("Diff  {}", self.compare_files.len()), "Every file that differs, side by side"),
            (CompareTab::Moves, moves, "Where code moved between the two"),
            (CompareTab::Raw, "Raw diff".into(), "The whole difference as one patch, as git diff prints it"),
        ];
        for (tab, label, tip) in tabs {
            if tab_button(ui, &label, self.compare_tab == tab, c).on_hover_text(tip).clicked() {
                self.show_compare_tab(tab);
            }
        }
    }

    fn compare_summary(&mut self, ui: &mut Ui, c: &Colors) {
        let Some(cmp) = self.compare.clone() else { return };
        let small = |text: String, color: Color32| RichText::new(text).small().color(color);
        let (old, new) = (short(&cmp.old_name), short(&cmp.new_name));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if cmp.old == cmp.new {
                ui.label(small(format!("{old} and {new} are the same commit"), c.fg_dim));
                return;
            }
            let n = self.compare_files.len();
            ui.label(small(format!("{} between {old} and {new}", if n == 1 { "1 file differs".into() } else { format!("{n} files differ") }), c.fg_dim));
            if let Some(Ok(p)) = self.compare_raw.as_mut().and_then(RawDiff::get) {
                ui.label(small(format!("+{}", p.added), c.added));
                ui.label(small(format!("−{}", p.deleted), c.deleted));
            }
            // without it, their changes undone in the diff look like a mistake
            if self.compare_behind > 0 {
                let text = format!("·  {} only on {old}, so {new} lacks {} changes", count(self.compare_behind, "commit"), if self.compare_behind == 1 { "its" } else { "their" });
                ui.add(Label::new(small(text, c.fg_dim)).truncate()).on_hover_text(format!("The diff compares the files of the two sides as they are. What {old} gained on its own shows as removed.\nSwap the two sides to list those commits."));
            }
        });
    }

    // ------------------------------------------------------------ commits

    /// The commits: a table, or beside the commit picked in it.
    fn compare_commits(&mut self, ui: &mut Ui, rect: Rect) {
        if self.commit.is_some_and(|id| !self.compare_log.iter().any(|(x, _)| x.id == id)) {
            self.close_commit();
        }
        let mut open = None;
        if let Some(picked) = self.commit {
            self.commit_page(ui, rect, "compare-commit", |s, ui| open = commit_list(ui, &s.compare_log, picked));
        } else if self.compare_log.is_empty() {
            let [old, new] = [0, 1].map(|i| short(&self.compare_inputs[i]));
            let mut text = format!("{new} has no commits that {old} doesn't have.");
            if self.compare_behind > 0 {
                text += &format!(" {old} has {} of its own: swap the two sides to list {}.", count(self.compare_behind, "commit"), if self.compare_behind == 1 { "it" } else { "them" });
            }
            card(ui, "compare-no-commits", rect, |ui| empty(ui, Icon::Compare, "No commits", &text));
        } else {
            card(ui, "compare-commits", rect, |ui| open = commits_table(ui, &self.compare_log, self.compare_total));
        }
        if let Some(id) = open {
            self.pick_commit(id);
        }
    }

    // ------------------------------------------------------------ raw diff

    fn compare_raw_ui(&mut self, ui: &mut Ui) {
        let c = Colors::of(ui);
        let size = self.settings.editor_font_size;
        let Some(cmp) = &self.compare else { return };
        let command = format!("git diff {} {}", short(&cmp.old_name), short(&cmp.new_name));
        // Offer the same operation list without changing a single byte of
        // the patch or the clipboard payload.
        let source = crate::diff::analysis::Source::Compare(cmp.old, cmp.new);
        let ctx = ui.ctx().clone();
        if let crate::diff::analysis::State::Ready(views) = self.analyses.get(source, move || ctx.request_repaint())
            && let Some(raw) = &mut self.compare_raw
            && let Some(j) = raw.raid.show(ui, views, None, true)
        {
            self.show_compare_tab(CompareTab::Diff);
            self.open(crate::app::FileSel { source, path: j.path.clone() });
            self.pending_goto = Some((j.path, j.side, j.line));
            return;
        }
        let patch = match self.compare_raw.as_mut().and_then(RawDiff::get) {
            None => {
                ui.centered_and_justified(|ui| ui.spinner());
                return;
            }
            Some(Err(e)) => {
                placeholder(ui, &format!("Could not diff this: {e}"));
                return;
            }
            Some(Ok(p)) => p,
        };
        ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 42.0), Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(12.0);
            if ui.button("Copy patch").on_hover_text("Copy all of it, to paste or git apply elsewhere").clicked() {
                ui.ctx().copy_text(patch.text.clone());
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add_space(16.0);
                ui.add(Label::new(RichText::new(command).monospace().color(c.fg_dim)).truncate());
            });
        });
        rule(ui);
        patch_ui(ui, patch, size, &c);
    }
}

/// A patch's lines, coloured as in a terminal; only those in sight are drawn.
fn patch_ui(ui: &mut Ui, patch: &Patch, size: f32, c: &Colors) {
    let font = FontId::monospace(size);
    let (row_h, char_w) = ui.fonts_mut(|f| (f.row_height(&font).ceil() + 2.0, f.glyph_width(&font, '0')));
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::both().id_salt("raw-diff").auto_shrink(false).show_rows(ui, row_h, patch.lines.len(), |ui, rows| {
        // as wide as the longest line, so it doesn't change while scrolling
        let width = (patch.width.min(RAW_COLUMNS) as f32 * char_w + 32.0).max(ui.available_width());
        for (range, kind) in &patch.lines[rows] {
            let line = &patch.text[range.clone()];
            let line = line.char_indices().nth(RAW_COLUMNS).map_or(line, |(i, _)| &line[..i]);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
            let (color, fill) = match kind {
                Kind::File => (c.fg, Some(c.raised)),
                Kind::Meta => (c.fg_dim, None),
                Kind::Hunk => (c.accent_fg, None),
                Kind::Context => (c.fg, None),
                Kind::Added => (c.added, Some(c.added.gamma_multiply(0.12))),
                Kind::Deleted => (c.deleted, Some(c.deleted.gamma_multiply(0.12))),
            };
            if let Some(fill) = fill {
                ui.painter().rect_filled(rect, 0.0, fill);
            }
            let text = RichText::new(line).font(font.clone()).color(color);
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(16.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
            row.add(Label::new(text).extend().selectable(true));
        }
    });
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// A full hash cut short; names as they are.
fn short(rev: &str) -> String {
    if rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()) { rev[..10].to_string() } else { rev.to_string() }
}

#[cfg(test)]
mod tests {
    use super::short;

    #[test]
    fn only_hashes_are_shortened() {
        assert_eq!(short("0123456789abcdef0123456789abcdef01234567"), "0123456789");
        assert_eq!(short("feature/a-branch-with-a-rather-long-name"), "feature/a-branch-with-a-rather-long-name");
    }
}
