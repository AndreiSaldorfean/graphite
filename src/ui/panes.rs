//! What the pages' cards hold: file lists (flat or as a tree), the commit
//! graph, stashes, search, settings, plus the dialogs and the status bar.

use eframe::egui::{self, Align, Align2, Color32, FontId, Id, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

use super::pages::pane_title;
use super::theme::{Colors, bold};
use super::widgets::{self, Accent, FileRow, Icon, dir_row, file_row, icon_button, paint_icon, section_header};
use crate::app::{Confirm, FileSel, Page, State};
use crate::diff::analysis::Source;
use crate::repo::{ChangedFile, RefKind};
use crate::settings::{FileView, Fonts, Hinting, Theme};

const LANE_W: f32 = 16.0;
/// a commit in the full-width graph
const GRAPH_ROW_H: f32 = 34.0;

/// Centred, dimmed text for an empty pane.
pub fn placeholder(ui: &mut Ui, text: &str) {
    let c = Colors::of(ui);
    ui.centered_and_justified(|ui| ui.label(RichText::new(text).color(c.fg_dim)));
}

/// An empty page: what belongs here, and how it gets here.
pub fn empty(ui: &mut Ui, icon: Icon, title: &str, text: &str) {
    let c = Colors::of(ui);
    let rect = ui.available_rect_before_wrap();
    let at = rect.center() - Vec2::new(0.0, 60.0);
    ui.painter().circle_filled(at, 30.0, c.accent.gamma_multiply(0.14));
    paint_icon(ui.painter(), Rect::from_center_size(at, Vec2::splat(28.0)), icon, c.accent_fg);
    let width = (rect.width() - 32.0).min(420.0);
    let text_rect = Rect::from_min_size(Pos2::new(rect.center().x - width / 2.0, at.y + 46.0), Vec2::new(width, 120.0));
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(text_rect).layout(Layout::top_down(Align::Center)));
    ui.label(RichText::new(title).font(bold(16.0)).color(c.fg));
    ui.add(egui::Label::new(RichText::new(text).color(c.fg_dim)).wrap());
}

/// A folder of the tree view (single-child folders are merged: `src/diff`).
#[derive(Default)]
struct Dir<'a> {
    name: String,
    path: String,
    dirs: Vec<Dir<'a>>,
    files: Vec<&'a ChangedFile>,
}

fn tree(files: &[ChangedFile]) -> Dir<'_> {
    let mut root = Dir::default();
    for f in files {
        let mut d = &mut root;
        let parts: Vec<&str> = f.path.split('/').collect();
        for part in &parts[..parts.len() - 1] {
            let i = match d.dirs.iter().position(|c| c.name == *part) {
                Some(i) => i,
                None => {
                    let path = if d.path.is_empty() { part.to_string() } else { format!("{}/{part}", d.path) };
                    d.dirs.push(Dir { name: part.to_string(), path, ..Default::default() });
                    d.dirs.len() - 1
                }
            };
            d = &mut d.dirs[i];
        }
        d.files.push(f);
    }
    fn tidy(d: &mut Dir) {
        for c in &mut d.dirs {
            tidy(c);
            while c.files.is_empty() && c.dirs.len() == 1 {
                let only = c.dirs.pop().unwrap();
                c.name = format!("{}/{}", c.name, only.name);
                c.path = only.path;
                c.dirs = only.dirs;
                c.files = only.files;
            }
        }
        d.dirs.sort_by_key(|c| c.name.to_lowercase());
        d.files.sort_by_key(|f| file_name(&f.path).to_lowercase());
    }
    tidy(&mut root);
    root
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// Draws one file row: (ui, file, depth, folder shown after the name, order, ops).
type RowFn<'a> = dyn FnMut(&mut Ui, &ChangedFile, usize, &str, &mut Vec<FileSel>, &mut Vec<Op>) + 'a;

/// What a click in the file lists asked for.
enum Op {
    /// open a conflicted file in the merge editor
    OpenMerge(String),
    Continue,
    Abort,
    /// open / close a compared commit's files
    ToggleCompareCommit(git2::Oid),
    /// show a commit on the History page
    OpenCommit(git2::Oid),
    /// ask to take these files out of the commit
    RemoveFromCommit(git2::Oid, Vec<String>),
    /// a click, with Ctrl / Shift for multiple selection
    Click(FileSel, egui::Modifiers),
    Stage(Vec<FileSel>),
    Unstage(Vec<FileSel>),
    Discard(Vec<FileSel>),
    Toggle(String),
    /// show the code the changeset moves
    OpenFileMap,
}

fn paths(files: &[FileSel], source: Source) -> Vec<String> {
    files.iter().filter(|f| f.source == source).map(|f| f.path.clone()).collect()
}

impl State {
    // ------------------------------------------------------------ source control

    /// The page's files: local changes, or those of its commit, stash or
    /// comparison.
    pub fn files_pane(&mut self, ui: &mut Ui) {
        // find the moved code whatever file is open
        if let Some(source) = self.file_map_source() {
            let ctx = ui.ctx().clone();
            let _ = self.analyses.get(source, move || ctx.request_repaint());
        }
        let pane = Id::unique(("files-pane", self.page));
        let focused = super::layout::keyboard_area(ui, pane);
        let local = self.page == Page::Changes;

        let title = match self.page {
            Page::Changes => "Local changes".to_string(),
            Page::Compare => "Compared".to_string(),
            _ => format!("Files  {}", self.files.len()),
        };
        pane_title(ui, &title, |ui| {
            let (icon, tip, other) = match self.settings.file_view {
                FileView::List => (Icon::Tree, "View as Tree", FileView::Tree),
                FileView::Tree => (Icon::List, "View as List", FileView::List),
            };
            if icon_button(ui, icon, tip).clicked() {
                self.settings.file_view = other;
            }
        });

        let mut ops = Vec::new();
        let mut order = Vec::new();
        // where code moved, over the files: it's about all of them
        if let Some(n) = self.move_count().filter(|&n| n > 0)
            && widgets::file_map_row(ui, n, self.shows_map(), focused).on_hover_text("The code moved here: where each block was, and where it went").clicked()
        {
            ops.push(Op::OpenFileMap);
        }
        // the commit box sits under the list: leave it the room it took last time
        let commit_box = local && self.operation.is_none();
        let box_id = Id::unique("commit-box-height");
        let box_h = if commit_box { ui.data(|d| d.get_temp::<f32>(box_id)).unwrap_or(150.0) } else { 0.0 };
        egui::ScrollArea::vertical().id_salt("files-scroll").auto_shrink(false).max_height((ui.available_height() - box_h).max(60.0)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            match self.commit {
                _ if local => self.local_lists(ui, focused, &mut ops, &mut order),
                _ if self.page == Page::Compare => self.compare_files_ui(ui, focused, &mut ops, &mut order),
                Some(id) => self.file_rows(ui, &self.files, Source::Commit(id), "commit", &[], focused, &[], None, &mut ops, &mut order),
                None => {}
            }
            ui.add_space(8.0);
        });
        if commit_box {
            let top = ui.cursor().top();
            self.commit_box(ui);
            let h = ui.min_rect().bottom() - top;
            ui.data_mut(|d| d.insert_temp(box_id, h));
        }
        self.order = order;
        if local
            && let Some(i) = self.pending_row.take()
            && !self.order.is_empty()
        {
            self.open(self.order[i.min(self.order.len() - 1)].clone());
        }
        if !ops.is_empty() {
            ui.memory_mut(|m| m.request_focus(pane));
        }
        for op in ops {
            match op {
                Op::Click(sel, mods) => self.click_file(sel, mods),
                Op::Stage(files) => self.stage_files(&paths(&files, Source::Unstaged)),
                Op::Unstage(files) => self.unstage_files(&paths(&files, Source::Staged)),
                Op::Discard(files) => self.confirm_discard = Some(files),
                Op::OpenMerge(path) => self.open_merge(&path),
                Op::RemoveFromCommit(target, paths) => {
                    self.confirm = Some(Confirm::RemoveFromCommit { target, removals: paths.into_iter().map(crate::repo::Removal::File).collect() });
                }
                Op::ToggleCompareCommit(id) => {
                    if self.compare_open_commits.remove(&id).is_none() {
                        match self.repo.changed_files(id) {
                            Ok(files) => {
                                self.file = files.first().map(|f| FileSel { source: Source::Commit(id), path: f.path.clone() });
                                self.compare_open_commits.insert(id, files);
                            }
                            Err(e) => self.error = Some(e.to_string()),
                        }
                    }
                }
                Op::OpenCommit(id) => self.show_in_history(id),
                Op::Continue => self.continue_operation(),
                Op::Abort => self.confirm = Some(Confirm::Abort),
                Op::OpenFileMap => self.open_file_map(),
                Op::Toggle(key) => {
                    if !self.collapsed.remove(&key) {
                        self.collapsed.insert(key);
                    }
                }
            }
        }

        // keyboard (like lazygit): ↑↓ / j k move, Shift extends the selection,
        // Space stages or unstages, d / Delete discards, Ctrl+A selects all
        if focused && self.confirm_discard.is_none() {
            let (up, down, space, discard, all, escape, shift) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowUp) || i.key_pressed(egui::Key::K),
                    i.key_pressed(egui::Key::ArrowDown) || i.key_pressed(egui::Key::J),
                    i.key_pressed(egui::Key::Space),
                    i.key_pressed(egui::Key::D) || i.key_pressed(egui::Key::Delete),
                    i.modifiers.command && i.key_pressed(egui::Key::A),
                    i.key_pressed(egui::Key::Escape),
                    i.modifiers.shift,
                )
            });
            let at = self.file.as_ref().and_then(|f| self.order.iter().position(|o| o == f));
            let next = match at {
                Some(i) if down && i + 1 < self.order.len() => Some(i + 1),
                Some(i) if up && i > 0 => Some(i - 1),
                None if (up || down) && !self.order.is_empty() => Some(0),
                _ => None,
            };
            if let Some(n) = next {
                let sel = self.order[n].clone();
                if shift {
                    if let Some(i) = at {
                        self.picked.insert(self.order[i].clone());
                    }
                    self.picked.insert(sel.clone());
                } else {
                    self.picked.clear();
                }
                self.open(sel);
            }
            if all {
                self.picked = self.order.iter().cloned().collect();
            }
            if escape {
                self.picked.clear();
            }
            if local && (space || discard) {
                let targets = self.targets(None);
                if space && !targets.is_empty() {
                    // stay on the same row: the next file moves up into it
                    self.pending_row = at;
                    let (unstaged, staged) = (paths(&targets, Source::Unstaged), paths(&targets, Source::Staged));
                    if !unstaged.is_empty() {
                        self.stage_and_advance(&unstaged, at);
                    }
                    self.unstage_files(&staged);
                    self.picked.clear();
                }
                if discard && !targets.is_empty() {
                    self.confirm_discard = Some(targets);
                }
            }
        }
    }

    /// The selected files in display order, or the shown one. With `row`:
    /// the selection if that row is part of it, else just that row.
    fn targets(&self, row: Option<&FileSel>) -> Vec<FileSel> {
        let picked: Vec<FileSel> = self.order.iter().filter(|o| self.picked.contains(o)).cloned().collect();
        match row {
            Some(r) if picked.len() > 1 && picked.contains(r) => picked,
            Some(r) => vec![r.clone()],
            None if picked.len() > 1 => picked,
            None => self.file.iter().cloned().collect(),
        }
    }

    /// Click: select and show; Ctrl+click: add / remove; Shift+click: range.
    fn click_file(&mut self, sel: FileSel, mods: egui::Modifiers) {
        if mods.shift
            && let Some(anchor) = self.file.as_ref().and_then(|f| self.order.iter().position(|o| o == f))
            && let Some(to) = self.order.iter().position(|o| *o == sel)
        {
            let (a, b) = (anchor.min(to), anchor.max(to));
            self.picked = self.order[a..=b].iter().cloned().collect();
            self.open(sel);
            return;
        }
        if mods.command {
            if self.picked.is_empty()
                && let Some(f) = &self.file
            {
                self.picked.insert(f.clone());
            }
            if !self.picked.remove(&sel) {
                self.picked.insert(sel.clone());
            }
            self.open(sel);
            return;
        }
        self.picked.clear();
        self.open(sel);
    }

    /// "Amend staged changes into …?" for the amend waiting on it.
    /// Editing a commit's message: the whole message, then Save.
    pub fn reword_ui(&mut self, ctx: &egui::Context) {
        let Some((id, _)) = self.reword.as_ref() else { return };
        let id = *id;
        let c = Colors::new(ctx.global_style().visuals.dark_mode);
        // looked up once per dialog: the push check walks the remote branches
        let info_id = Id::unique(("reword-info", id));
        let (later, pushed) = ctx.data(|d| d.get_temp::<(usize, bool)>(info_id)).unwrap_or_else(|| {
            let later = self.repo.resolve("HEAD").ok().and_then(|h| self.repo.ahead_behind(id, h).ok()).map_or(0, |(ahead, _)| ahead);
            let info = (later, self.repo.is_pushed(id));
            ctx.data_mut(|d| d.insert_temp(info_id, info));
            info
        });
        let short = id.to_string()[..8].to_string();
        let mut decided = None;
        let modal = egui::Modal::new(Id::unique("reword")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(RichText::new("Edit commit message").font(bold(16.0)).color(c.fg));
            ui.label(RichText::new(&short).monospace().color(c.fg_dim));
            let Some((_, text)) = self.reword.as_mut() else { return };
            let edit = ui.add(egui::TextEdit::multiline(text).id_salt("reword-message").desired_rows(6).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
            if !edit.has_focus() && ui.memory(|m| m.focused().is_none()) {
                edit.request_focus();
            }
            let empty = text.trim().is_empty();
            let after = match later {
                0 => "It's the latest commit.".to_string(),
                1 => "The 1 commit after it is made again on top, unchanged.".to_string(),
                n => format!("The {n} commits after it are made again on top, unchanged."),
            };
            ui.label(RichText::new(format!("{after} Files and local changes stay as they are.")).color(c.fg_dim));
            if pushed {
                ui.label(RichText::new("It's already pushed: the remote branch will need a force push.").color(c.danger));
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(!empty, egui::Button::new(RichText::new("Save").color(Color32::WHITE)).fill(c.focus)).on_disabled_hover_text("A commit needs a message").clicked() {
                    decided = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    decided = Some(false);
                }
                ui.label(RichText::new("Ctrl+Enter / Esc").small().color(c.fg_dim));
            });
            if !empty && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)) {
                decided = Some(true);
            }
        });
        if modal.should_close() && decided.is_none() {
            decided = Some(false);
        }
        if decided.is_some() {
            ctx.data_mut(|d| d.remove_temp::<(usize, bool)>(info_id));
        }
        match decided {
            Some(true) => {
                if let Some((id, text)) = self.reword.take() {
                    self.reword_commit(id, &text);
                }
            }
            Some(false) => self.reword = None,
            None => {}
        }
    }

    pub fn confirm_amend_ui(&mut self, ctx: &egui::Context) {
        let Some(plan) = self.confirm_amend.clone() else { return };
        let c = Colors::new(ctx.global_style().visuals.dark_mode);
        let short = plan.target.to_string()[..8].to_string();
        let summary = self.repo.summary(plan.target).unwrap_or_default();
        let staged = self.status.staged.len();
        let unsaved = !self.overrides().is_empty();
        let mut decided = None;
        let modal = egui::Modal::new(Id::unique("confirm-amend")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(RichText::new("Amend staged changes into this commit?").font(bold(16.0)).color(c.fg));
            ui.horizontal(|ui| {
                ui.label(RichText::new(&short).monospace().color(c.fg_dim));
                ui.label(RichText::new(&summary).color(c.fg));
            });
            ui.add_space(2.0);
            let files = if staged == 1 { "1 staged file".to_string() } else { format!("{staged} staged files") };
            ui.label(RichText::new(format!("The changes in {files} become part of it; the message stays.")).color(c.fg));
            for f in self.status.staged.iter().take(6) {
                ui.label(RichText::new(format!("  {}", f.path)).monospace().color(c.staged()));
            }
            if staged > 6 {
                ui.label(RichText::new(format!("  … and {} more", staged - 6)).color(c.fg_dim));
            }
            match plan.rewrites {
                0 => ui.label(RichText::new("It's the latest commit (like git commit --amend). Unstaged changes are kept.").color(c.fg_dim)),
                n => ui.label(RichText::new(format!("{} after it will be replayed on top. Unstaged changes are kept; if a later commit would conflict, nothing changes.", if n == 1 { "1 commit".to_string() } else { format!("{n} commits") })).color(c.fg)),
            };
            if plan.pushed {
                ui.label(RichText::new("This commit is already pushed: you'll need to force push afterwards.").color(c.modified));
            }
            if unsaved {
                ui.label(RichText::new("Unsaved edits in the editor are not included; save them (:w) first to include them.").color(c.fg_dim));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let go = egui::Button::new(RichText::new("Amend").color(Color32::WHITE)).fill(c.focus);
                if ui.add(go).clicked() {
                    decided = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    decided = Some(false);
                }
                ui.label(RichText::new("Enter / Esc").small().color(c.fg_dim));
            });
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                decided = Some(true);
            }
        });
        if modal.should_close() && decided.is_none() {
            decided = Some(false);
        }
        match decided {
            Some(true) => {
                self.confirm_amend = None;
                self.amend(&plan);
            }
            Some(false) => self.confirm_amend = None,
            None => {}
        }
    }

    /// "Discard changes?" for the files waiting on it.
    pub fn confirm_discard_ui(&mut self, ctx: &egui::Context) {
        let Some(files) = self.confirm_discard.clone() else { return };
        let c = Colors::new(ctx.global_style().visuals.dark_mode);
        let status_of = |f: &FileSel| {
            let list = if f.source == Source::Staged { &self.status.staged } else { &self.status.unstaged };
            list.iter().find(|x| x.path == f.path).map_or('M', |x| x.status)
        };
        let untracked = files.iter().filter(|f| f.source == Source::Unstaged && status_of(f) == '?').count();
        let staged = files.iter().filter(|f| f.source == Source::Staged).count();
        let tracked = files.len() - untracked - staged;
        let unsaved = self.overrides().iter().any(|(p, _)| files.iter().any(|f| &f.path == p));
        let plural = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };

        let mut decided = None;
        let modal = egui::Modal::new(Id::unique("confirm-discard")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            let title = match files.as_slice() {
                [f] if untracked == 1 => format!("Delete {}?", file_name(&f.path)),
                [f] => format!("Discard changes in {}?", file_name(&f.path)),
                _ => format!("Discard changes in {} files?", files.len()),
            };
            ui.label(RichText::new(title).font(bold(16.0)).color(c.fg));
            ui.add_space(2.0);
            if tracked > 0 {
                ui.label(RichText::new(format!("{}: their unstaged changes are lost.", plural(tracked, "file", "files"))).color(c.fg));
            }
            if untracked > 0 {
                ui.label(RichText::new(format!("{} will be deleted from disk.", plural(untracked, "untracked file", "untracked files"))).color(c.deleted));
            }
            if staged > 0 {
                ui.label(RichText::new(format!("{} go back to HEAD: staged and unstaged changes are lost, new files are deleted.", plural(staged, "staged file", "staged files"))).color(c.fg));
            }
            if unsaved {
                ui.label(RichText::new("Unsaved edits of these files in the editor are lost too.").color(c.fg));
            }
            if files.len() > 1 {
                ui.add_space(2.0);
                for f in files.iter().take(8) {
                    ui.label(RichText::new(format!("  {}", f.path)).monospace().color(c.fg_dim));
                }
                if files.len() > 8 {
                    ui.label(RichText::new(format!("  … and {} more", files.len() - 8)).color(c.fg_dim));
                }
            }
            ui.add_space(4.0);
            ui.label(RichText::new("This can't be undone.").strong().color(c.fg));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let verb = if untracked == files.len() { "Delete" } else { "Discard" };
                let danger = egui::Button::new(RichText::new(verb).color(Color32::WHITE)).fill(c.danger);
                if ui.add(danger).clicked() {
                    decided = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    decided = Some(false);
                }
                ui.label(RichText::new("Enter / Esc").small().color(c.fg_dim));
            });
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                decided = Some(true);
            }
        });
        if modal.should_close() && decided.is_none() {
            decided = Some(false);
        }
        match decided {
            Some(true) => {
                self.confirm_discard = None;
                self.discard(&files);
            }
            Some(false) => self.confirm_discard = None,
            None => {}
        }
    }

    fn local_lists(&self, ui: &mut Ui, focused: bool, ops: &mut Vec<Op>, order: &mut Vec<FileSel>) {
        let c = Colors::of(ui);
        // git status's own words for the two sides
        let sections = [
            (Source::Staged, "Staged", "will be committed", "staged", &self.status.staged, c.staged()),
            (Source::Unstaged, "Unstaged", "not staged for commit", "unstaged", &self.status.unstaged, c.unstaged()),
        ];
        let unsaved: Vec<String> = self.overrides().into_iter().map(|(p, _)| p).collect();
        self.operation_banner(ui, ops);
        if !self.status.conflicted.is_empty() {
            let key = "conflicts";
            let open = !self.collapsed.contains(key);
            let n = self.status.conflicted.len();
            let (toggle, _) = section_header(ui, "Conflicts", n, open, Accent { color: Some(c.deleted), hint: "to resolve" }, &[]);
            if toggle {
                ops.push(Op::Toggle(key.into()));
            }
            if open {
                for f in &self.status.conflicted {
                    let selected = self.merge_path.as_deref() == Some(f.path.as_str());
                    let dirty = self.merges.get(&f.path).is_some_and(|m| m.dirty());
                    let name = format!("{}{}", file_name(&f.path), if dirty { " ●" } else { "" });
                    let (resp, _) = file_row(ui, FileRow { path: &f.path, name: &name, detail: parent(&f.path), status: '!', depth: 0, selected, focused, actions: &[], stripe: None });
                    if resp.clicked() {
                        ops.push(Op::OpenMerge(f.path.clone()));
                    }
                    resp.on_hover_text("Open in the merge editor");
                }
            }
            ui.add_space(8.0);
        }
        for (source, title, hint, key, files, color) in sections {
            if source == Source::Unstaged {
                ui.add_space(8.0);
            }
            let open = !self.collapsed.contains(key);
            let header_actions: &[(Icon, &str)] = match source {
                _ if files.is_empty() => &[],
                Source::Staged => &[(Icon::Minus, "Unstage All Changes")],
                _ => &[(Icon::Discard, "Discard All Changes"), (Icon::Plus, "Stage All Changes")],
            };
            let (toggle, action) = section_header(ui, title, files.len(), open, Accent { color: Some(color), hint }, header_actions);
            if toggle {
                ops.push(Op::Toggle(key.into()));
            }
            if let Some(a) = action {
                let all: Vec<FileSel> = files.iter().map(|f| FileSel { source, path: f.path.clone() }).collect();
                ops.push(match (source, a) {
                    (Source::Staged, _) => Op::Unstage(all),
                    (_, 0) => Op::Discard(all),
                    _ => Op::Stage(all),
                });
            }
            if !open {
                continue;
            }
            if files.is_empty() {
                let empty = match source {
                    Source::Staged => "Nothing staged yet: stage a file with + or Space, a change with dp.",
                    _ => "No unstaged changes.",
                };
                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    ui.add_space(23.0);
                    ui.add(egui::Label::new(RichText::new(empty).color(c.fg_dim)).wrap());
                });
                ui.add_space(5.0);
                continue;
            }
            let actions: &[(Icon, &str)] = match source {
                Source::Staged => &[(Icon::Minus, "Unstage Changes")],
                _ => &[(Icon::Discard, "Discard Changes"), (Icon::Plus, "Stage Changes")],
            };
            self.file_rows(ui, files, source, key, actions, focused, &unsaved, None, ops, order);
        }
    }

    /// The merge / rebase in progress: what it is, Continue and Abort.
    /// Under the local changes: the message, and the button that commits
    /// what is staged (or amends the last commit). Ctrl+Enter commits too.
    fn commit_box(&mut self, ui: &mut Ui) {
        let c = Colors::of(ui);
        let staged = self.status.staged.len();
        let unsaved = !self.overrides().is_empty();
        super::layout::rule(ui);
        egui::Frame::NONE.inner_margin(Margin { left: 12, right: 12, top: 10, bottom: 10 }).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            let hint = if self.commit_amend { "The last commit's message" } else { "Commit message" };
            let edit = ui.add(egui::TextEdit::multiline(&mut self.commit_message).id_salt("commit-message").hint_text(hint).desired_rows(3).desired_width(f32::INFINITY));
            let ctrl_enter = edit.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));

            let empty = self.commit_message.trim().is_empty();
            let why = if empty {
                Some("Write a message first")
            } else if staged == 0 && !self.commit_amend {
                Some("Stage the files to commit first")
            } else {
                None
            };
            let mut amend = self.commit_amend;
            let mut go = false;
            ui.horizontal(|ui| {
                ui.checkbox(&mut amend, "Amend").on_hover_text("Put the staged changes and this message into the last commit instead (git commit --amend)");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let files = match staged {
                        0 => String::new(),
                        1 => " 1 file".into(),
                        n => format!(" {n} files"),
                    };
                    let label = if self.commit_amend { format!("Amend{files}") } else { format!("Commit{files} to {}", self.branch) };
                    let button = egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(c.focus);
                    let r = ui.add_enabled(why.is_none(), button);
                    let r = match why {
                        Some(w) => r.on_disabled_hover_text(w),
                        None => r.on_hover_text("Ctrl+Enter in the message"),
                    };
                    go = r.clicked();
                });
            });
            if unsaved {
                ui.label(RichText::new("Unsaved edits in the editor aren't part of it until they're saved and staged.").small().color(c.fg_dim));
            }
            if amend != self.commit_amend {
                self.set_commit_amend(amend);
            }
            if (go || ctrl_enter) && why.is_none() {
                self.commit_changes();
            }
        });
    }

    fn operation_banner(&self, ui: &mut Ui, ops: &mut Vec<Op>) {
        let Some(op) = &self.operation else { return };
        let c = Colors::of(ui);
        let n = self.status.conflicted.len();
        let accent = if n > 0 { c.deleted } else { c.staged() };
        egui::Frame::NONE.fill(accent.gamma_multiply(0.12)).stroke(Stroke::new(1.0, accent.gamma_multiply(0.6))).inner_margin(Margin::same(10)).outer_margin(Margin { left: 10, right: 10, top: 2, bottom: 10 }).corner_radius(8).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.add(egui::Label::new(RichText::new(&op.title).strong().color(c.fg)).wrap());
            let what = match n {
                0 => "All conflicts resolved.".to_string(),
                1 => "1 file has conflicts.".to_string(),
                n => format!("{n} files have conflicts."),
            };
            ui.label(RichText::new(what).color(if n > 0 { c.deleted } else { c.fg_dim }));
            ui.horizontal(|ui| {
                use crate::repo::OpKind;
                let verb = match op.kind {
                    OpKind::Merge => "Commit Merge",
                    _ => "Continue",
                };
                let go = egui::Button::new(RichText::new(verb).color(Color32::WHITE)).fill(c.focus);
                let r = ui.add_enabled(n == 0, go);
                let r = if n > 0 { r.on_disabled_hover_text("Resolve the conflicts first") } else { r };
                if r.clicked() {
                    ops.push(Op::Continue);
                }
                if ui.button("Abort").clicked() {
                    ops.push(Op::Abort);
                }
            });
        });
    }

    /// Two revisions compared: what against what, then the files.
    fn compare_files_ui(&self, ui: &mut Ui, focused: bool, ops: &mut Vec<Op>, order: &mut Vec<FileSel>) {
        let Some(cmp) = &self.compare else { return };
        let c = Colors::of(ui);
        egui::Frame::NONE.inner_margin(Margin { left: 12, right: 8, top: 2, bottom: 8 }).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            let what = if cmp.since_base {
                format!("changes on {} since it branched off {} (merge base {})", cmp.new_name, cmp.old_name, &cmp.old.to_string()[..8])
            } else {
                format!("{} → {}", &cmp.old.to_string()[..8], &cmp.new.to_string()[..8])
            };
            ui.add(egui::Label::new(RichText::new(what).small().color(c.fg_dim)).wrap());
            if let (Ok(a), Ok(b)) = (self.repo.resolve(&cmp.old_name), self.repo.resolve(&cmp.new_name))
                && let Ok((ahead, behind)) = self.repo.ahead_behind(a, b)
            {
                let commits = |n: usize| if n == 1 { "1 commit".to_string() } else { format!("{n} commits") };
                ui.label(RichText::new(format!("{} is {} ahead of {} and {behind} behind", cmp.new_name, commits(ahead), cmp.old_name)).small().color(c.fg_dim));
            }
        });
        // git log: what each side has that the other doesn't
        let ahead_hint = format!("on {}, not on {}", cmp.new_name, cmp.old_name);
        let behind_hint = format!("on {}, not on {}", cmp.old_name, cmp.new_name);
        let logs = [("Commits", "compare-ahead", &self.compare_log[0], ahead_hint, c.added), (&*format!("Only on {}", cmp.old_name), "compare-behind", &self.compare_log[1], behind_hint, c.deleted)];
        for (i, (title, key, (commits, total), hint, color)) in logs.into_iter().enumerate() {
            if i == 1 && *total == 0 {
                continue; // nothing on the base side: no section
            }
            // the base side's commits start folded
            let open = if i == 0 { !self.collapsed.contains(key) } else { self.collapsed.contains(key) };
            let (toggle, _) = section_header(ui, title, *total, open, Accent { color: Some(color), hint: &hint }, &[]);
            if toggle {
                ops.push(Op::Toggle(key.into()));
            }
            if !open {
                continue;
            }
            if commits.is_empty() {
                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    ui.add_space(23.0);
                    ui.label(RichText::new("No commits.").color(c.fg_dim));
                });
                ui.add_space(5.0);
            }
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
            for commit in commits {
                let files = self.compare_open_commits.get(&commit.id);
                let resp = log_row(ui, commit, files.is_some(), now, Some(color));
                if resp.clicked() {
                    ops.push(Op::ToggleCompareCommit(commit.id));
                }
                resp.context_menu(|ui| {
                    if ui.button("Open in History").clicked() {
                        ops.push(Op::OpenCommit(commit.id));
                        ui.close();
                    }
                    if ui.button("Copy Commit Hash").clicked() {
                        ui.ctx().copy_text(commit.id.to_string());
                        ui.close();
                    }
                });
                if let Some(files) = files {
                    let fkey = format!("compare-commit-{}", commit.id);
                    ui.indent(fkey.clone(), |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        self.file_rows(ui, files, Source::Commit(commit.id), &fkey, &[], focused, &[], None, ops, order);
                    });
                }
            }
            if *total > commits.len() {
                ui.horizontal(|ui| {
                    ui.add_space(23.0);
                    ui.label(RichText::new(format!("… and {} more", total - commits.len())).color(c.fg_dim));
                });
            }
            ui.add_space(6.0);
        }

        // git diff: the whole change
        let key = "compare";
        let open = !self.collapsed.contains(key);
        let (toggle, _) = section_header(ui, "Files changed", self.files.len(), open, Accent::default(), &[]);
        if toggle {
            ops.push(Op::Toggle(key.into()));
        }
        if self.files.is_empty() {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(23.0);
                ui.label(RichText::new("No differences.").color(c.fg_dim));
            });
        } else if open {
            self.file_rows(ui, &self.files, Source::Compare(cmp.old, cmp.new), key, &[], focused, &[], None, ops, order);
        }
    }

    /// "Merge…" in the Branch Review: how to bring the branch into its
    /// target (merge commit, squash, rebase), then do it.
    fn merge_review_dialog(&mut self, ctx: &egui::Context, branch: &str, target: &str) {
        use crate::review::MergeMethod;
        let c = Colors::new(ctx.global_style().visuals.dark_mode);
        let n = self.review.total_commits;
        let commits = if n == 1 { "1 commit".to_string() } else { format!("{n} commits") };
        let behind = self.review.behind;
        let pushed = self.review.head.is_some_and(|h| self.repo.is_pushed(h));
        let mut method = self.settings.review_merge_method;
        let mut decided = None;
        let modal = egui::Modal::new(Id::unique("confirm-merge-review")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(RichText::new(format!("Merge {branch} into {target}")).font(bold(16.0)).color(c.fg));
            ui.add_space(2.0);
            let about = |m: MergeMethod| match m {
                MergeMethod::Merge => format!("The {commits} keep their place, joined to {target} by a merge commit (git merge --no-ff). Conflicts open on the Changes page to resolve."),
                MergeMethod::Squash => format!("The {commits} become one new commit on {target}, with the message below. Nothing changes if it would conflict."),
                MergeMethod::Rebase if behind == 0 => format!("{branch} is already on top of {target}: {target} only fast-forwards to its {commits}."),
                MergeMethod::Rebase => format!("The {commits} are replayed on top of {target}, then {target} fast-forwards to them. If one conflicts, resolve it and Continue, then Merge… again."),
            };
            for m in [MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase] {
                ui.radio_value(&mut method, m, RichText::new(m.label()).font(bold(13.0)).color(c.fg));
                ui.indent(m.label(), |ui| {
                    ui.add(egui::Label::new(RichText::new(about(m)).color(c.fg_dim)).wrap());
                });
            }
            match method {
                MergeMethod::Squash => {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Commit message").color(c.fg));
                    // a branch of many commits has a long one
                    egui::ScrollArea::vertical().id_salt("merge-message").max_height(220.0).show(ui, |ui| {
                        ui.add(egui::TextEdit::multiline(&mut self.review.merge_message).desired_rows(6).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
                    });
                }
                MergeMethod::Rebase if pushed && behind > 0 => {
                    ui.label(RichText::new(format!("{branch} is already pushed: its commits get new hashes, so it would need a force push.")).color(c.modified));
                }
                _ => {}
            }
            ui.add_space(2.0);
            ui.label(RichText::new(format!("Checks out {target} and does it locally: nothing is pushed.")).small().color(c.fg_dim));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ok = method != MergeMethod::Squash || !self.review.merge_message.trim().is_empty();
                if ui.add_enabled(ok, egui::Button::new(RichText::new(method.verb()).color(Color32::WHITE)).fill(c.focus)).on_disabled_hover_text("Write a commit message").clicked() {
                    decided = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    decided = Some(false);
                }
                ui.label(RichText::new("Esc").small().color(c.fg_dim));
            });
        });
        self.settings.review_merge_method = method;
        if modal.should_close() && decided.is_none() {
            decided = Some(false);
        }
        match decided {
            Some(true) => {
                self.confirm = None;
                self.merge_review(branch, target, method);
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    /// "Remove from commit": keep what's taken out as local changes, or
    /// delete it for good.
    fn remove_dialog(&mut self, ctx: &egui::Context, target: git2::Oid, removals: &[crate::repo::Removal]) {
        use crate::repo::Removal;
        let c = Colors::new(ctx.global_style().visuals.dark_mode);
        if self.remove_info.as_ref().is_none_or(|i| i.0 != target) {
            let summary = self.repo.summary(target).unwrap_or_default();
            // the commits replayed: target..HEAD
            let later = self.repo.resolve("HEAD").and_then(|h| self.repo.log_between(h, target, 0)).map_or(0, |(_, n)| n);
            self.remove_info = Some((target, summary, later, self.repo.is_pushed(target)));
        }
        let Some((_, summary, later, pushed)) = self.remove_info.clone() else { return };
        let what = match removals {
            [Removal::File(p)] => format!("Remove {} from this commit?", file_name(p)),
            [Removal::Change { path, .. }] => format!("Remove this change to {} from the commit?", file_name(path)),
            r => format!("Remove {} files from this commit?", r.len()),
        };
        let mut decided: Option<Option<bool>> = None;
        let modal = egui::Modal::new(Id::unique("confirm-remove")).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(RichText::new(what).font(bold(16.0)).color(c.fg));
            ui.horizontal(|ui| {
                ui.label(RichText::new(&target.to_string()[..8]).monospace().color(c.fg_dim));
                ui.label(RichText::new(&summary).color(c.fg));
            });
            if removals.len() > 1 {
                for r in removals.iter().take(6) {
                    ui.label(RichText::new(format!("  {}", r.path())).monospace().color(c.fg_dim));
                }
                if removals.len() > 6 {
                    ui.label(RichText::new(format!("  … and {} more", removals.len() - 6)).color(c.fg_dim));
                }
            }
            ui.add_space(2.0);
            ui.add(egui::Label::new(RichText::new("Keep in Local Changes: the commit no longer has it, and it shows as an uncommitted change, ready to commit again or discard.").color(c.fg)).wrap());
            ui.add(egui::Label::new(RichText::new("Delete Permanently: it's gone from the commit and from your files.").color(c.fg)).wrap());
            if later > 0 {
                let n = if later == 1 { "1 later commit is".to_string() } else { format!("{later} later commits are") };
                ui.label(RichText::new(format!("{n} replayed on top; if one depends on it, nothing changes.")).color(c.fg_dim));
            }
            if pushed {
                ui.label(RichText::new("This commit is already pushed: you'll need to force push afterwards.").color(c.modified));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("Keep in Local Changes").color(Color32::WHITE)).fill(c.focus)).clicked() {
                    decided = Some(Some(true));
                }
                if ui.add(egui::Button::new(RichText::new("Delete Permanently").color(Color32::WHITE)).fill(c.danger)).clicked() {
                    decided = Some(Some(false));
                }
                if ui.button("Cancel").clicked() {
                    decided = Some(None);
                }
            });
        });
        if modal.should_close() && decided.is_none() {
            decided = Some(None);
        }
        if let Some(choice) = decided {
            self.confirm = None;
            self.remove_info = None;
            if let Some(keep) = choice {
                self.remove_from_commit(target, removals, keep);
            }
        }
    }

    /// Yes / no for risky operations (abort, merge, reset, take a file).
    pub fn confirm_ui(&mut self, ctx: &egui::Context) {
        let Some(what) = self.confirm.clone() else { return };
        let c = Colors::new(ctx.global_style().visuals.dark_mode);
        if let Confirm::RemoveFromCommit { target, removals } = &what {
            self.remove_dialog(ctx, *target, removals);
            return;
        }
        if let Confirm::MergeReview { branch, target } = &what {
            self.merge_review_dialog(ctx, branch, target);
            return;
        }
        let op = self.operation.as_ref().map(|o| o.title.clone()).unwrap_or_default();
        let (title, body, verb, danger): (String, String, &str, bool) = match &what {
            Confirm::Abort => (format!("Abort? {op}"), "Everything goes back to how it was before it started: resolutions and other changes made during it are lost.".into(), "Abort", true),
            Confirm::ResolveWithMarkers(p) => {
                let n = self.merges.get(p).map_or(0, |m| m.conflicts());
                (format!("{} still has {n} conflict{}", file_name(p), if n == 1 { "" } else { "s" }), "The conflict markers (<<<<<<< ======= >>>>>>>) would be committed as they are. Mark it as resolved anyway?".into(), "Mark as Resolved", false)
            }
            Confirm::ResetMerge(p) => (format!("Reset {}?", file_name(p)), "The result goes back to git's merge, conflict markers included. Your resolutions in it are lost.".into(), "Reset", true),
            Confirm::TakeFile { path, current } => {
                let side = if *current { "Current" } else { "Incoming" };
                (format!("Use the {side} version of {}?", file_name(path)), format!("The whole file becomes the {side} side's version (deleted if that side deleted it) and is marked resolved. Any resolution work in it is lost."), "Use It", true)
            }
            Confirm::RemoveFromCommit { .. } => return, // its own dialog
            Confirm::MergeReview { .. } => return, // its own dialog
            Confirm::MoveCommit { id, by } => {
                let summary = self.repo.summary(*id).unwrap_or_default();
                let n = by.unsigned_abs();
                let places = if n == 1 { "1 place".to_string() } else { format!("{n} places") };
                (
                    format!("Move \"{summary}\" {} {places}?", if *by > 0 { "up" } else { "down" }),
                    format!("It's already pushed: the remote's {} will need a force push (git push --force-with-lease) to take the new order, and anyone who pulled it will have to rebase.", self.branch),
                    "Move It",
                    true,
                )
            }
            Confirm::MergeBranch(name) => (format!("Merge {name} into {}?", self.branch), "Runs git merge. If it conflicts, the conflicted files open on the Changes page to resolve in the merge editor (or Abort to undo).".into(), "Merge", false),
        };
        let mut decided = None;
        let modal = egui::Modal::new(Id::unique("confirm-op")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(RichText::new(title).font(bold(16.0)).color(c.fg));
            ui.add(egui::Label::new(RichText::new(body).color(c.fg)).wrap());
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let fill = if danger { c.danger } else { c.focus };
                if ui.add(egui::Button::new(RichText::new(verb).color(Color32::WHITE)).fill(fill)).clicked() {
                    decided = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    decided = Some(false);
                }
                ui.label(RichText::new("Enter / Esc").small().color(c.fg_dim));
            });
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                decided = Some(true);
            }
        });
        if modal.should_close() && decided.is_none() {
            decided = Some(false);
        }
        match decided {
            Some(true) => {
                self.confirm = None;
                self.confirmed(what);
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    /// Files as a list (name, then the folder dimmed) or as a folder tree.
    #[allow(clippy::too_many_arguments)]
    fn file_rows(&self, ui: &mut Ui, files: &[ChangedFile], source: Source, key: &str, actions: &[(Icon, &str)], focused: bool, unsaved: &[String], accent: Option<Color32>, ops: &mut Vec<Op>, order: &mut Vec<FileSel>) {
        let mut row = |ui: &mut Ui, f: &ChangedFile, depth: usize, detail: &str, order: &mut Vec<FileSel>, ops: &mut Vec<Op>| {
            let sel = FileSel { source, path: f.path.clone() };
            let selected = (self.file.as_ref() == Some(&sel) && !self.shows_map()) || self.picked.contains(&sel);
            let mut name = file_name(&f.path).to_string();
            if source == Source::Unstaged && unsaved.contains(&f.path) {
                name.push_str(" ●");
            }
            // a renamed file: where it was, after it
            let renamed = f.old_path.as_deref().map(|o| renamed_from(o, &f.path, detail));
            let detail = renamed.as_deref().unwrap_or(detail);
            let (resp, action) = file_row(ui, FileRow { path: &f.path, name: &name, detail, status: f.status, depth, selected, focused, actions, stripe: accent });
            let resp = match &f.old_path {
                Some(o) => resp.on_hover_text(format!("Renamed from {o}")),
                None => resp,
            };
            // buttons and the menu act on the selection when this row is in it
            let targets = || self.targets(Some(&sel));
            match (source, action) {
                (Source::Staged, Some(_)) => ops.push(Op::Unstage(targets())),
                (_, Some(0)) => ops.push(Op::Discard(targets())),
                (_, Some(_)) => ops.push(Op::Stage(targets())),
                (_, None) if resp.clicked() => ops.push(Op::Click(sel.clone(), ui.input(|i| i.modifiers))),
                _ => {}
            }
            // right-clicking outside the selection selects that row first
            if resp.secondary_clicked() && !(selected && self.picked.len() > 1) {
                ops.push(Op::Click(sel.clone(), egui::Modifiers::NONE));
            }
            resp.context_menu(|ui| {
                let t = targets();
                let n = if t.len() > 1 { format!(" ({} files)", t.len()) } else { String::new() };
                if !matches!(source, Source::Commit(_)) {
                    if t.iter().any(|x| x.source == Source::Unstaged) && ui.button(format!("Stage Changes{n}")).clicked() {
                        ops.push(Op::Stage(t.clone()));
                    }
                    if t.iter().any(|x| x.source == Source::Staged) && ui.button(format!("Unstage Changes{n}")).clicked() {
                        ops.push(Op::Unstage(t.clone()));
                    }
                    if ui.button(format!("Discard Changes{n}…")).clicked() {
                        ops.push(Op::Discard(t.clone()));
                    }
                    ui.separator();
                }
                if let Source::Commit(id) = source {
                    let stash = self.stashes.iter().any(|s| s.id == id);
                    let ok = !stash && self.repo.in_head_history(id);
                    let why = if stash { "Stashes can't be rewritten" } else { "Only commits in the current branch's history" };
                    let r = ui.add_enabled(ok, egui::Button::new(format!("Remove from Commit{n}…"))).on_disabled_hover_text(why);
                    if r.clicked() {
                        ops.push(Op::RemoveFromCommit(id, t.iter().map(|x| x.path.clone()).collect()));
                        ui.close();
                    }
                    ui.separator();
                }
                if t.len() == 1 && ui.button("Open Changes").clicked() {
                    ops.push(Op::Click(sel.clone(), egui::Modifiers::NONE));
                }
                if ui.button("Copy Relative Path").clicked() {
                    ui.ctx().copy_text(t.iter().map(|x| x.path.as_str()).collect::<Vec<_>>().join("\n"));
                }
                if let Some(root) = self.repo.workdir()
                    && ui.button("Copy Path").clicked()
                {
                    ui.ctx().copy_text(t.iter().map(|x| root.join(&x.path).display().to_string()).collect::<Vec<_>>().join("\n"));
                }
            });
            order.push(sel);
        };
        if self.settings.file_view == FileView::List {
            for f in files {
                row(ui, f, 0, parent(&f.path), order, ops);
            }
            return;
        }
        #[allow(clippy::too_many_arguments)]
        fn walk(ui: &mut Ui, d: &Dir, depth: usize, key: &str, accent: Option<Color32>, collapsed: &std::collections::HashSet<String>, row: &mut RowFn, order: &mut Vec<FileSel>, ops: &mut Vec<Op>) {
            for sub in &d.dirs {
                let k = format!("{key}:{}", sub.path);
                let open = !collapsed.contains(&k);
                if dir_row(ui, &sub.name, depth, open, accent) {
                    ops.push(Op::Toggle(k));
                }
                if open {
                    walk(ui, sub, depth + 1, key, accent, collapsed, row, order, ops);
                }
            }
            for f in &d.files {
                row(ui, f, depth, "", order, ops);
            }
        }
        walk(ui, &tree(files), 0, key, accent, &self.collapsed, &mut row, order, ops);
    }

    // ------------------------------------------------------------ graph

    /// The commit graph. With a commit open beside it (`narrow`) a row has
    /// two lines instead of columns.
    pub fn graph_ui(&mut self, ui: &mut Ui, narrow: bool) {
        let c = Colors::of(ui);
        let full = ui.available_rect_before_wrap();
        let row_h = if narrow { widgets::COMMIT_ROW_H } else { GRAPH_ROW_H };
        let lanes = self.rows.iter().map(|r| r.width).max().unwrap_or(1).min(if narrow { 6 } else { 12 });
        let graph_w = lanes as f32 * LANE_W + 26.0;
        let (author_w, date_w, hash_w) = if narrow { (0.0, 0.0, 14.0) } else { (190.0, 120.0, 92.0) };
        let cols = move |r: Rect| {
            let hash_x = r.right() - hash_w;
            let date_x = hash_x - date_w;
            let author_x = date_x - author_w;
            (r.left() + graph_w, author_x, date_x, hash_x)
        };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);

        // branch picker: all branches, or the history of one branch / tag / commit
        let mut pick: Option<Option<String>> = None;
        ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 46.0), Layout::left_to_right(Align::Center), |ui| {
            ui.add_space(12.0);
            let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
            paint_icon(ui.painter(), r, Icon::Branch, c.fg_dim);
            let label = self.graph_focus.clone().unwrap_or_else(|| "All branches".into());
            let combo = egui::ComboBox::from_id_salt("graph-focus")
                .width(if narrow { (full.width() - 130.0).clamp(80.0, 280.0) } else { 280.0 })
                .truncate()
                .height(440.0)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .selected_text(label)
                .show_ui(ui, |ui| {
                    let current = self.graph_focus.clone();
                    pick = self.rev_picker(ui, current.as_deref(), true);
                    if pick.is_some() {
                        ui.close();
                    }
                });
            if std::mem::take(&mut self.open_picker) {
                egui::Popup::open_id(ui.ctx(), combo.response.id.with("popup"));
            }
            combo.response.on_hover_text("Show the history of one branch, tag or commit");
            if self.graph_focus.is_some() && !narrow {
                if ui.button("Show All Branches").clicked() {
                    pick = Some(None);
                }
                ui.label(RichText::new(format!("{} commits", self.commits.len())).color(c.fg_dim));
            }
            if let Some(n) = self.focus_notice.as_ref().filter(|_| !narrow) {
                ui.label(RichText::new(n).color(c.modified));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(8.0);
                let tip = "Only the commits that move code, within a file or between files";
                let moved = if narrow {
                    icon_button(ui, Icon::Moved, tip)
                } else {
                    ui.add(egui::Button::new(RichText::new("⇄ Moved code").color(if self.moves_filter { c.accent_fg } else { c.fg })).selected(self.moves_filter)).on_hover_text(tip)
                };
                if moved.clicked() {
                    self.moves_filter = !self.moves_filter;
                }
                if self.moves_filter && !narrow {
                    ui.add(egui::DragValue::new(&mut self.moves_min_lines).range(1..=500).speed(0.2).prefix("≥ ").suffix(" lines"))
                        .on_hover_text("Only moves of at least this many lines (in all)");
                }
            });
        });

        // why the last move or reword didn't happen, until dismissed
        if let Some(notice) = self.history_notice.clone() {
            let mut close = false;
            egui::Frame::NONE.fill(c.deleted.gamma_multiply(0.12)).stroke(Stroke::new(1.0, c.deleted.gamma_multiply(0.6))).inner_margin(Margin::symmetric(10, 6)).outer_margin(Margin { left: 10, right: 10, top: 0, bottom: 8 }).corner_radius(6).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close = icon_button(ui, Icon::Close, "Dismiss").clicked();
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(egui::Label::new(RichText::new(notice).color(c.fg)).wrap());
                        });
                    });
                });
            });
            if close {
                self.history_notice = None;
            }
        }

        // only commits that move code: scanned in the background, newest first
        let filter = self.moves_filter;
        let mut visible: Vec<usize> = (0..self.commits.len()).collect();
        if filter {
            let key = (self.commits.first().map(|c| c.id), self.commits.len());
            if self.move_scan.as_ref().is_none_or(|(_, first, n)| (*first, *n) != key) {
                let ids: Vec<git2::Oid> = self.commits.iter().map(|c| c.id).collect();
                let ctx = ui.ctx().clone();
                self.move_scan = Some((crate::moves::Scanner::start(&self.repo.git_dir(), &ids, move || ctx.request_repaint()), key.0, key.1));
            }
            let (scan, ..) = self.move_scan.as_mut().unwrap();
            let running = scan.poll();
            let min = self.moves_min_lines;
            visible.retain(|&i| scan.found.get(&self.commits[i].id).is_some_and(|m| m.moves > 0 && m.lines >= min));
            let ids: Vec<git2::Oid> = self.commits.iter().map(|c| c.id).collect();
            let done = scan.scanned(&ids);
            let text = if running {
                format!("Looking for moved code… {done} of {} commits · {} found", ids.len(), visible.len())
            } else {
                format!("{} of {} commits move code", visible.len(), ids.len())
            };
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                if running {
                    ui.spinner();
                }
                ui.label(RichText::new(text).small().color(c.fg_dim));
            });
        }

        if narrow {
            super::layout::rule(ui);
        } else {
            let (head, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::hover());
            let p = ui.painter_at(head);
            let (desc_x, author_x, date_x, hash_x) = cols(head);
            for (x, label) in [(head.left() + 14.0, "Graph"), (desc_x, "Commit"), (author_x, "Author"), (date_x, "Date"), (hash_x, "Hash")] {
                p.text(Pos2::new(x, head.center().y - 2.0), Align2::LEFT_CENTER, label, FontId::proportional(11.5), c.fg_dim);
            }
            p.line_segment([head.left_bottom(), head.right_bottom()], Stroke::new(1.0, c.border));
        }
        ui.spacing_mut().item_spacing.y = 0.0;

        let row_bg = |ui: &Ui, rect: Rect, selected: bool, hovered: bool| {
            if selected {
                ui.painter().rect_filled(widgets::row_shape(rect), 6.0, c.list_active);
            } else if hovered {
                ui.painter().rect_filled(widgets::row_shape(rect), 6.0, c.list_hover);
            }
        };
        let lane_x = |rect: Rect, lane: usize| rect.left() + 18.0 + lane as f32 * LANE_W;

        // local changes, pinned above the history
        let (staged, unstaged) = (self.status.staged.len(), self.status.unstaged.len());
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), GRAPH_ROW_H), Sense::click());
        row_bg(ui, rect, false, resp.hovered());
        let p = ui.painter_at(rect);
        let mid = rect.center().y;
        // a dashed ring: not a commit yet
        let ring: Vec<Pos2> = (0..=24).map(|i| Pos2::new(lane_x(rect, self.rows.first().map_or(0, |r| r.lane)), mid) + 5.0 * Vec2::angled(i as f32 / 24.0 * std::f32::consts::TAU)).collect();
        p.extend(egui::Shape::dashed_line(&ring, Stroke::new(1.5, c.fg_dim), 2.6, 2.0));
        let (desc_x, ..) = cols(rect);
        let fg = c.fg;
        let body = egui::TextStyle::Body.resolve(ui.style());
        let conflicted = self.status.conflicted.len();
        if let Some(op) = &self.operation {
            let r = p.text(Pos2::new(desc_x, mid), Align2::LEFT_CENTER, &op.title, body, fg);
            if conflicted > 0 {
                p.circle_filled(Pos2::new(r.right() + 16.0, mid), 4.0, c.deleted);
                p.text(Pos2::new(r.right() + 24.0, mid), Align2::LEFT_CENTER, format!("{conflicted} conflicted"), FontId::proportional(12.0), c.deleted);
            }
        } else if staged + unstaged == 0 {
            p.text(Pos2::new(desc_x, mid), Align2::LEFT_CENTER, "Working tree clean", body, fg);
        } else {
            let r = p.text(Pos2::new(desc_x, mid), Align2::LEFT_CENTER, "Uncommitted changes", body, fg);
            let mut x = r.right() + 12.0;
            for (n, word, color) in [(staged, "staged", c.staged()), (unstaged, "unstaged", c.unstaged())] {
                if n > 0 {
                    p.circle_filled(Pos2::new(x + 4.0, mid), 4.0, color);
                    let r = p.text(Pos2::new(x + 12.0, mid), Align2::LEFT_CENTER, format!("{n} {word}"), FontId::proportional(12.0), color);
                    x = r.right() + 12.0;
                }
            }
        }
        if resp.on_hover_text("Open the Changes page").clicked() {
            self.go(Page::Changes);
            return;
        }

        let mut clicked = None;
        let mut amend_into = None;
        let mut reword = None;
        let mut move_commit = None;
        let mut compare: Option<(String, String)> = None;
        let mut compare_base: Option<(String, String)> = None;
        let mut mark_for_compare = None;
        // dragging a commit along the branch: where each of the branch's
        // commits sits on it (newest 0), following first parents from HEAD
        let chain: std::collections::HashMap<git2::Oid, usize> = if self.dragging.is_some() { self.head_chain() } else { Default::default() };
        let mut drop_at: Option<(Rect, isize)> = None;
        let mut drag_started = None;
        let mut drag_stopped = false;
        let pointer = ui.ctx().pointer_interact_pos();
        let move_info = |id: &git2::Oid| self.move_scan.as_ref().filter(|_| filter).and_then(|(s, ..)| s.found.get(id).copied());
        let mut scroll = egui::ScrollArea::vertical().id_salt((if filter { "graph-moves-scroll" } else { "graph-scroll" }, narrow)).auto_shrink(false);
        if std::mem::take(&mut self.reveal_commit)
            && let Some(at) = visible.iter().position(|&i| Some(self.commits[i].id) == self.commit)
        {
            scroll = scroll.vertical_scroll_offset((at as f32 * row_h - ui.available_height() * 0.35).max(0.0));
        }
        scroll.show_rows(ui, row_h, visible.len(), |ui, range| {
            for i in range.map(|k| visible[k]) {
                let (commit, row) = (&self.commits[i], &self.rows[i]);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), if filter { Sense::click() } else { Sense::click_and_drag() });
                let selected = self.commit == Some(commit.id);
                let dragged = self.dragging == Some(commit.id);
                row_bg(ui, rect, selected || dragged, resp.hovered() && self.dragging.is_none());
                if resp.drag_started() {
                    drag_started = Some(commit.id);
                }
                if resp.drag_stopped() {
                    drag_stopped = true;
                }
                // the row under the pointer, if it's on the branch: the drop place
                if let (Some(d), Some(at)) = (self.dragging, pointer)
                    && rect.contains(at)
                    && let (Some(&from), Some(&to)) = (chain.get(&d), chain.get(&commit.id))
                {
                    drop_at = Some((rect, from as isize - to as isize));
                }
                let p = ui.painter_at(rect);
                let (desc_x, author_x, date_x, hash_x) = cols(rect);
                let gp = p.with_clip_rect(p.clip_rect().intersect(Rect::from_min_max(rect.min, Pos2::new(desc_x - 4.0, rect.bottom()))));
                let x = |lane: usize| lane_x(rect, lane);
                let (top, mid, bottom) = (rect.top(), rect.center().y, rect.bottom());
                let color = |lane: usize| LANE_COLORS[lane % LANE_COLORS.len()];
                // a commit is a ring, as in the logo; the checked-out one is filled
                let node = |lane: usize, color: Color32| {
                    let head = self.refs.get(&commit.id).is_some_and(|r| r.iter().any(|r| r.kind == RefKind::Head));
                    let at = Pos2::new(x(lane), mid);
                    let hole = if head { color } else if selected { c.list_active } else { c.panel };
                    gp.circle(at, 4.5, hole, Stroke::new(2.0, color));
                };
                if filter {
                    // a filtered list: no lanes, just where each commit sits
                    gp.line_segment([Pos2::new(x(0), top), Pos2::new(x(0), bottom)], Stroke::new(1.5, c.border));
                    node(0, crate::diff::view::Palette::new(c.dark).mov_border);
                } else {
                    let edge = |a: Pos2, b: Pos2, color: Color32| {
                        let stroke = Stroke::new(2.0, color);
                        if a.x == b.x {
                            gp.line_segment([a, b], stroke);
                        } else {
                            let bend = (b.y - a.y) * 0.6;
                            gp.add(egui::epaint::CubicBezierShape::from_points_stroke([a, a + Vec2::new(0.0, bend), b - Vec2::new(0.0, bend), b], false, Color32::TRANSPARENT, stroke));
                        }
                    };
                    for &(a, b) in &row.edges_in {
                        edge(Pos2::new(x(a), top), Pos2::new(x(b), mid), color(a));
                    }
                    for &(a, b) in &row.edges_out {
                        edge(Pos2::new(x(a), mid), Pos2::new(x(b), bottom), color(b));
                    }
                    node(row.lane, color(row.lane));
                }

                let body = egui::TextStyle::Body.resolve(ui.style());
                let fg = if selected { c.list_active_fg } else { c.fg };
                let dim = if selected { c.list_active_fg.gamma_multiply(0.8) } else { c.fg_dim };
                let end = if narrow { hash_x } else { author_x - 12.0 };
                let dp = p.with_clip_rect(p.clip_rect().intersect(Rect::from_min_max(Pos2::new(desc_x, top), Pos2::new(end, bottom))));
                // two lines: the summary over branches, author and age
                let (title_y, meta_y) = if narrow { (mid - 9.0, mid + 10.0) } else { (mid, mid) };
                let mut tx = desc_x;
                for r in self.refs.get(&commit.id).map(Vec::as_slice).unwrap_or(&[]) {
                    tx += ref_badge(&dp, Pos2::new(tx, meta_y), &r.name, r.kind, &c) + 5.0;
                }
                if let Some(m) = move_info(&commit.id) {
                    // "⇄ 3 moves · 46 lines" (↔ files: some went to another file)
                    let what = format!("⇄ {} {} · {} {}{}", m.moves, if m.moves == 1 { "move" } else { "moves" }, m.lines, if m.lines == 1 { "line" } else { "lines" }, if m.across { " · across files" } else { "" });
                    let purple = if c.dark { crate::diff::view::Palette::new(true).mov_border } else { c.accent_fg };
                    let g = dp.layout_no_wrap(what, FontId::proportional(11.5), purple);
                    let r = Rect::from_min_size(Pos2::new(tx, meta_y - 8.5), Vec2::new(g.size().x + 10.0, 17.0));
                    dp.rect_filled(r, 8.5, purple.gamma_multiply(0.15));
                    dp.rect_stroke(r, 8.5, Stroke::new(1.0, purple.gamma_multiply(0.5)), egui::StrokeKind::Inside);
                    dp.galley(Pos2::new(r.left() + 5.0, meta_y - g.size().y / 2.0), g, purple);
                    tx = r.right() + 6.0;
                }
                let small = FontId::proportional(12.0);
                let age = widgets::format_time(commit.time, now);
                if narrow {
                    dp.text(Pos2::new(desc_x, title_y), Align2::LEFT_CENTER, &commit.summary, body.clone(), fg);
                    widgets::avatar(&dp, Pos2::new(tx + 7.0, meta_y), 7.0, &commit.author);
                    dp.text(Pos2::new(tx + 20.0, meta_y), Align2::LEFT_CENTER, format!("{}  ·  {age}", commit.author), FontId::proportional(11.5), dim);
                } else {
                    dp.text(Pos2::new(tx, title_y), Align2::LEFT_CENTER, &commit.summary, body.clone(), fg);
                    let cell = |a: f32, b: f32| p.with_clip_rect(p.clip_rect().intersect(Rect::from_min_max(Pos2::new(a, top), Pos2::new(b - 8.0, bottom))));
                    widgets::avatar(&p, Pos2::new(author_x + 10.0, mid), 10.0, &commit.author);
                    cell(author_x, date_x).text(Pos2::new(author_x + 28.0, mid), Align2::LEFT_CENTER, &commit.author, small.clone(), dim);
                    cell(date_x, hash_x).text(Pos2::new(date_x, mid), Align2::LEFT_CENTER, age, small, dim);
                    p.text(Pos2::new(hash_x, mid), Align2::LEFT_CENTER, &commit.id.to_string()[..8], FontId::monospace(12.0), dim);
                }
                if resp.clicked() {
                    clicked = Some(commit.id);
                }
                if self.dragging.is_some() {
                    continue;
                }
                resp.context_menu(|ui| {
                    if self.graph_focus.is_some() {
                        if ui.button("Show All Branches").clicked() {
                            pick = Some(None);
                            ui.close();
                        }
                        ui.separator();
                    }
                    let short = commit.id.to_string()[..8].to_string();
                    let mark = self.compare_mark;
                    if let Some(m) = mark
                        && m != commit.id
                        && ui.button(format!("Compare with Selected ({})", &m.to_string()[..8])).clicked()
                    {
                        compare = Some((m.to_string(), short.clone()));
                        ui.close();
                    }
                    if ui.button("Select for Compare").clicked() {
                        mark_for_compare = Some(commit.id);
                        ui.close();
                    }
                    if ui.button(format!("Compare with {}", self.branch)).clicked() {
                        compare = Some(("HEAD".to_string(), short.clone()));
                        ui.close();
                    }
                    for r in self.refs.get(&commit.id).map(Vec::as_slice).unwrap_or(&[]) {
                        if r.kind == RefKind::Head {
                            continue;
                        }
                        if ui.button(format!("Compare {} with {}…", r.name, self.branch)).on_hover_text("What it changed since branching off").clicked() {
                            compare_base = Some((self.branch.clone(), r.name.clone()));
                            ui.close();
                        }
                    }
                    ui.separator();
                    // what can't be done says why, under it
                    let stash = self.stashes.iter().any(|s| s.id == commit.id);
                    let check = |r: anyhow::Result<()>| if stash { Err("Stashes can't be rewritten".to_string()) } else { r.map_err(|e| sentence(&format!("{e:#}"))) };
                    let item = |ui: &mut Ui, label: &str, keys: &str, why: &Result<(), String>| -> bool {
                        let clicked = ui.add_enabled(why.is_ok(), egui::Button::new(label).shortcut_text(keys)).clicked();
                        if let Err(w) = why {
                            ui.add(egui::Label::new(RichText::new(w).small().color(c.fg_dim)).wrap());
                        }
                        clicked
                    };
                    if item(ui, "Edit Commit Message…", "R", &check(self.repo.reword_check(commit.id))) {
                        reword = Some(commit.id);
                        ui.close();
                    }
                    if item(ui, "Move Up (Later)", "Alt+↑", &check(self.repo.move_check(commit.id, 1))) {
                        move_commit = Some((commit.id, 1));
                        ui.close();
                    }
                    if item(ui, "Move Down (Earlier)", "Alt+↓", &check(self.repo.move_check(commit.id, -1))) {
                        move_commit = Some((commit.id, -1));
                        ui.close();
                    }
                    if !filter && check(Ok(())).is_ok() {
                        ui.label(RichText::new("Or drag it to its new place").small().color(c.fg_dim));
                    }
                    let staged = self.status.staged.len();
                    let amend = egui::Button::new("Amend Staged Changes into This Commit…").shortcut_text("Shift+A");
                    let r = ui.add_enabled(staged > 0, amend).on_disabled_hover_text("Stage some changes first");
                    if r.clicked() {
                        amend_into = Some(commit.id);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Copy Commit Hash").clicked() {
                        ui.ctx().copy_text(commit.id.to_string());
                        ui.close();
                    }
                });
            }
            // the drop place: a line where the commit goes, and what it says
            if let Some(d) = self.dragging
                && let Some(at) = pointer
            {
                let (text, ok) = match drop_at {
                    Some((_, 0)) => ("Drop it on another commit of the branch".to_string(), true),
                    Some((rect, by)) => {
                        let check = self.repo.move_check(d, by);
                        let y = if by > 0 { rect.top() } else { rect.bottom() };
                        let color = if check.is_ok() { c.focus } else { c.deleted };
                        ui.painter().line_segment([Pos2::new(rect.left() + 8.0, y), Pos2::new(rect.right() - 8.0, y)], Stroke::new(2.5, color));
                        ui.painter().circle_filled(Pos2::new(rect.left() + 8.0, y), 4.0, color);
                        match check {
                            Ok(()) => (format!("Move {} {}", if by > 0 { "up" } else { "down" }, if by.abs() == 1 { "1 place".into() } else { format!("{} places", by.abs()) }), true),
                            Err(e) => (sentence(&format!("{e:#}")), false),
                        }
                    }
                    None => ("Only along the current branch".to_string(), false),
                };
                let summary = self.repo.summary(d).unwrap_or_default();
                egui::Area::new(Id::unique("commit-drag")).order(egui::Order::Tooltip).fixed_pos(at + Vec2::new(14.0, 10.0)).interactable(false).show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.label(RichText::new(summary).strong().color(c.fg));
                        ui.label(RichText::new(text).small().color(if ok { c.fg_dim } else { c.deleted }));
                    });
                });
                // near an edge, the list scrolls to more of the branch
                let view = ui.clip_rect();
                let edge = 36.0;
                if at.y < view.top() + edge {
                    ui.scroll_with_delta(Vec2::new(0.0, 10.0));
                } else if at.y > view.bottom() - edge {
                    ui.scroll_with_delta(Vec2::new(0.0, -10.0));
                }
                ui.ctx().request_repaint();
            }
        });
        // a drag starts a move only on a commit that can be rewritten here
        if let Some(id) = drag_started {
            match self.repo.reword_check(id) {
                // not opened yet: that would narrow the graph under the pointer
                Ok(()) if !self.stashes.iter().any(|s| s.id == id) => self.dragging = Some(id),
                Ok(()) => {}
                Err(e) => self.history_notice = Some(format!("Can't move {}: {}", &id.to_string()[..8], sentence(&format!("{e:#}")))),
            }
        }
        if self.dragging.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.dragging = None;
        }
        if (drag_stopped || (self.dragging.is_some() && !ui.input(|i| i.pointer.any_down())))
            && let Some(id) = self.dragging.take()
            && let Some((_, by)) = drop_at.filter(|(_, by)| *by != 0)
        {
            move_commit = Some((id, by));
        }
        if let Some(id) = clicked {
            self.pick_commit(id);
        }
        // Shift+A over the graph (like lazygit): amend into the selected commit
        let shift_a = ui.rect_contains_pointer(full) && ui.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none()) && ui.input(|i| i.modifiers.shift_only() && i.key_pressed(egui::Key::A));
        if shift_a && let Some(id) = self.commit && self.commits.iter().any(|c| c.id == id) {
            amend_into = Some(id);
        }
        if let Some(id) = amend_into {
            self.request_amend(id);
        }
        // over the graph, for the selected commit: R rewords it, Alt+↑/↓ moves it
        let keys = ui.rect_contains_pointer(full) && ui.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none());
        if keys && let Some(id) = self.commit && self.commits.iter().any(|c| c.id == id) {
            ui.input(|i| {
                if i.modifiers.is_none() && i.key_pressed(egui::Key::R) {
                    reword = Some(id);
                }
                for (key, by) in [(egui::Key::ArrowUp, 1), (egui::Key::ArrowDown, -1)] {
                    if i.modifiers.alt && i.key_pressed(key) {
                        move_commit = Some((id, by));
                    }
                }
            });
        }
        if let Some(id) = reword {
            self.start_reword(id);
        }
        if let Some((id, by)) = move_commit {
            self.request_move(id, by);
        }
        if let Some(id) = mark_for_compare {
            self.compare_mark = Some(id);
        }
        if let Some((a, b)) = compare {
            self.compare_revs(&a, &b, false);
        }
        if let Some((a, b)) = compare_base {
            self.compare_revs(&a, &b, true);
        }
        if let Some(rev) = pick {
            self.focus_query.clear();
            self.focus_graph(rev);
        }
    }

    /// The picker's popup: a search box, then branches, remote branches and
    /// tags matching it, or the commit a typed revision names. With `all`,
    /// "All branches" (None) can be picked too.
    pub fn rev_picker(&mut self, ui: &mut Ui, current: Option<&str>, all: bool) -> Option<Option<String>> {
        let c = Colors::of(ui);
        let edit = ui.add(egui::TextEdit::singleline(&mut self.focus_query).hint_text("Branch, tag or commit (abc123, HEAD~3)").desired_width(f32::INFINITY));
        edit.request_focus();
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        let query = self.focus_query.trim().to_string();
        let q = query.to_lowercase();
        ui.add_space(4.0);
        if all && q.is_empty() && ui.selectable_label(current.is_none(), "All branches").clicked() {
            return Some(None);
        }

        let mut groups: [(&str, Vec<&str>); 3] = [("Branches", vec![]), ("Remote Branches", vec![]), ("Tags", vec![])];
        for r in self.refs.values().flatten() {
            if !r.name.to_lowercase().contains(&q) {
                continue;
            }
            let g = match r.kind {
                RefKind::Head | RefKind::Branch => 0,
                RefKind::Remote => 1,
                RefKind::Tag => 2,
            };
            groups[g].1.push(&r.name);
        }
        let mut first = None;
        let mut picked = None;
        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            for (title, names) in &mut groups {
                if names.is_empty() {
                    continue;
                }
                names.sort_by_key(|n| n.to_lowercase());
                names.dedup();
                ui.add_space(4.0);
                ui.label(RichText::new(*title).small().color(c.fg_dim));
                for name in names.iter() {
                    first.get_or_insert(name.to_string());
                    if ui.selectable_label(current == Some(*name), *name).clicked() {
                        picked = Some(Some(name.to_string()));
                    }
                }
            }
        });
        if picked.is_some() {
            return picked;
        }

        // not a branch or tag: any revision git understands
        let exact = groups.iter().any(|(_, names)| names.iter().any(|n| n.eq_ignore_ascii_case(&query)));
        if !query.is_empty() && !exact {
            ui.add_space(4.0);
            match self.repo.resolve(&query) {
                Ok(id) => {
                    let summary = self.repo.summary(id).unwrap_or_default();
                    ui.label(RichText::new("Commit").small().color(c.fg_dim));
                    if ui.selectable_label(false, format!("{}  {summary}", &id.to_string()[..8])).clicked() || (enter && first.is_none()) {
                        return Some(Some(query));
                    }
                }
                Err(_) if first.is_none() => {
                    ui.label(RichText::new("No branch, tag or commit by that name").color(c.fg_dim));
                }
                Err(_) => {}
            }
        }
        if enter && let Some(name) = first {
            return Some(Some(name));
        }
        None
    }

    // ------------------------------------------------------------ stashes

    pub fn stashes_ui(&mut self, ui: &mut Ui) {
        let c = Colors::of(ui);
        let query = self.stash_query.trim().to_lowercase();
        let shown: Vec<usize> = (0..self.stashes.len()).filter(|&i| stash_matches(&self.stashes[i], &query)).collect();
        let count = if query.is_empty() { self.stashes.len().to_string() } else { format!("{} of {}", shown.len(), self.stashes.len()) };
        pane_title(ui, &format!("Stashes  {count}"), |_| {});
        egui::Frame::NONE.inner_margin(Margin { left: 12, right: 12, top: 0, bottom: 6 }).show(ui, |ui| {
            let edit = ui.add(egui::TextEdit::singleline(&mut self.stash_query).id_salt("stash-filter").hint_text("Search stashes").desired_width(f32::INFINITY));
            if edit.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.stash_query.clear();
            }
        });

        // F2 renames the open stash, as in a file manager
        if self.stash_rename.is_none() && ui.ctx().memory(|m| m.focused().is_none()) && ui.input(|i| i.key_pressed(egui::Key::F2))
            && let Some(id) = self.commit
        {
            self.start_stash_rename(ui.ctx(), id);
        }

        let now = crate::review::now_secs();
        let (mut clicked, mut rename, mut save, mut cancel) = (None, None, false, false);
        egui::ScrollArea::vertical().id_salt("stash-scroll").auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if shown.is_empty() && !query.is_empty() {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| ui.label(RichText::new("No stash matches").color(c.fg_dim)));
            }
            for &i in &shown {
                let s = &self.stashes[i];
                if let Some((_, text)) = self.stash_rename.as_mut().filter(|(id, _)| *id == s.id) {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), widgets::COMMIT_ROW_H), Sense::hover());
                    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(12.0, 3.0))).layout(Layout::top_down(Align::Min)));
                    row.spacing_mut().item_spacing.y = 3.0;
                    let edit = row.add(egui::TextEdit::singleline(text).id(rename_id()).hint_text("Stash message").desired_width(f32::INFINITY));
                    row.horizontal(|ui| {
                        ui.add_space(6.0);
                        ui.label(RichText::new(format!("stash@{{{}}}  ·  Enter to rename, Esc to cancel", s.index)).small().color(c.fg_dim));
                    });
                    if edit.lost_focus() {
                        if row.input(|i| i.key_pressed(egui::Key::Enter)) {
                            save = true;
                        } else {
                            cancel = true;
                        }
                    }
                    continue;
                }
                let age = self.repo.commit(s.id).map_or_else(String::new, |c| widgets::format_time(c.time, now));
                let resp = widgets::stash_row(ui, s, &age, self.commit == Some(s.id));
                if resp.clicked() {
                    clicked = Some(s.id);
                }
                if resp.double_clicked() {
                    rename = Some(s.id);
                }
                resp.context_menu(|ui| {
                    if ui.button("Rename…").clicked() {
                        rename = Some(s.id);
                        ui.close();
                    }
                    if ui.button(format!("Copy stash@{{{}}}", s.index)).clicked() {
                        ui.ctx().copy_text(format!("stash@{{{}}}", s.index));
                        ui.close();
                    }
                });
            }
        });
        if let Some(id) = clicked {
            self.pick_commit(id);
        }
        if save && let Some((id, text)) = self.stash_rename.take() {
            self.rename_stash(id, &text);
        } else if cancel {
            self.stash_rename = None;
        }
        if let Some(id) = rename {
            self.pick_commit(id);
            self.start_stash_rename(ui.ctx(), id);
        }
    }

    /// Opens stash `id`'s message for editing, in its row of the list.
    pub fn start_stash_rename(&mut self, ctx: &egui::Context, id: git2::Oid) {
        let Some(s) = self.stashes.iter().find(|s| s.id == id) else { return };
        self.stash_rename = Some((id, s.message.clone()));
        ctx.memory_mut(|m| m.request_focus(rename_id()));
    }

    // ------------------------------------------------------------ search

    /// What to search the history for, on one line.
    pub fn search_bar(&mut self, ui: &mut Ui) {
        let c = Colors::of(ui);
        let mut run = false;
        let q = &mut self.search_query;
        ui.horizontal_centered(|ui| {
            ui.add_space(14.0);
            let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
            paint_icon(ui.painter(), r, Icon::Search, c.fg_dim);
            // the boxes share what the switches leave
            let room = (ui.available_width() - 455.0).max(200.0);
            let edit = ui.add(egui::TextEdit::singleline(&mut q.pattern).id_salt("search-pattern").hint_text(if q.regex { "Regular expression" } else { "Search every commit" }).desired_width(room * 0.62));
            let enter = |ui: &Ui, r: &egui::Response| r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if enter(ui, &edit) {
                run = true;
                edit.request_focus();
            }
            let toggle = |ui: &mut Ui, on: &mut bool, label: &str, tip: &str| {
                let text = RichText::new(label).monospace().color(if *on { c.accent_fg } else { c.fg_dim });
                if ui.add(egui::Button::new(text).selected(*on).min_size(Vec2::new(30.0, 26.0))).on_hover_text(tip).clicked() {
                    *on = !*on;
                }
            };
            toggle(ui, &mut q.match_case, "Aa", "Match Case");
            toggle(ui, &mut q.regex, ".*", "Use Regular Expression (POSIX extended, as git log -G: \\w \\s \\b work)");
            let paths = ui.add(egui::TextEdit::singleline(&mut q.paths).id_salt("search-paths").hint_text("in files, e.g. src/*.c").desired_width(room * 0.38));
            run |= enter(ui, &paths);
            ui.add_space(4.0);
            ui.checkbox(&mut q.code, "Changes").on_hover_text("Lines added or removed by a commit");
            ui.checkbox(&mut q.messages, "Messages").on_hover_text("Commit messages");
            ui.checkbox(&mut q.all, "All branches").on_hover_text("Off: only HEAD's history");
            let go = egui::Button::new(RichText::new("Search").color(Color32::WHITE)).fill(c.focus);
            run |= ui.add_enabled(!q.pattern.is_empty() && (q.code || q.messages), go).on_hover_text("Enter").clicked();
        });
        let q = self.search_query.clone();
        if run && !q.pattern.is_empty() && (q.code || q.messages) {
            if q.regex && crate::search::matcher(&q).is_none() {
                self.error = Some("that regular expression doesn't parse; lines are listed unhighlighted".into());
            }
            let ctx = ui.ctx().clone();
            let dir = self.repo.workdir().unwrap_or_else(|| self.repo.git_dir());
            self.search_folded.clear();
            self.close_commit();
            self.search = Some(crate::search::Search::start(dir, q, move || ctx.request_repaint()));
        }

    }

    /// The commits found, each with the lines that matched; a line opens the
    /// commit's diff there, beside the list.
    pub fn search_results(&mut self, ui: &mut Ui) {
        let c = Colors::of(ui);
        if let Some(s) = &mut self.search {
            s.poll();
            if !s.done {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
            }
        }
        // the first match opens by itself
        if self.commit.is_none()
            && let Some((id, path, side, line)) = self.search.as_ref().filter(|s| s.done).and_then(|s| {
                let r = s.results.first()?;
                let f = r.files.first();
                let hit = f.and_then(|f| f.hits.first());
                Some((r.id, f.map(|f| f.path.clone()), hit.map_or(1, |h| usize::from(h.added)), hit.map_or(0, |h| h.line)))
            })
        {
            match path {
                Some(path) => self.open_at(id, &path, side, line),
                None => self.pick_commit(id),
            }
        }
        let Some(search) = &self.search else { return };
        // progress / summary
        let (scanned, total) = (search.scanned.load(std::sync::atomic::Ordering::Relaxed), search.total.load(std::sync::atomic::Ordering::Relaxed));
        let lines: usize = search.results.iter().flat_map(|r| &r.files).map(|f| f.hits.len() + f.more).sum();
        let status = if let Some(e) = &search.error {
            e.clone()
        } else if !search.done {
            format!("Searching… {scanned} of {total} commits · {} found", search.results.len())
        } else {
            let more = if search.truncated { " (first ones only)" } else { "" };
            format!("{} commits{more}, {lines} lines · {:.1}s", search.results.len(), search.elapsed().as_secs_f32())
        };
        let mut cancel = false;
        egui::Frame::NONE.inner_margin(Margin { left: 14, right: 10, top: 10, bottom: 8 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(status).small().color(if search.error.is_some() { c.conflict } else { c.fg_dim }));
                if !search.done {
                    ui.spinner();
                    if ui.small_button("Stop").clicked() {
                        cancel = true;
                    }
                }
            });
        });
        super::layout::rule(ui);

        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let matcher = search.matcher.clone();
        let mut open: Option<(git2::Oid, String, usize, usize)> = None;
        let mut fold: Option<git2::Oid> = None;
        let mut pick: Option<git2::Oid> = None;
        let mono = FontId::monospace(12.0);
        egui::ScrollArea::vertical().id_salt("search-scroll").auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for r in &search.results {
                let folded = self.search_folded.contains(&r.id);
                let commit = crate::repo::Commit { id: r.id, summary: r.summary.clone(), author: r.author.clone(), time: r.time, parents: Vec::new() };
                let stripe = r.in_message.then_some(c.accent);
                let resp = log_row(ui, &commit, !folded, now, stripe);
                if resp.clicked() {
                    fold = Some(r.id);
                }
                if resp.double_clicked() {
                    pick = Some(r.id);
                }
                if folded {
                    continue;
                }
                for f in &r.files {
                    // the file, then its lines
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::click());
                    let p = ui.painter_at(rect);
                    if resp.hovered() {
                        p.rect_filled(rect, 0.0, c.list_hover);
                    }
                    let icon = crate::ui::file_icons::for_path(&f.path, c.dark);
                    let x = rect.left() + 26.0;
                    p.text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, icon.glyph.to_string(), crate::ui::file_icons::font(15.0), icon.color.unwrap_or(c.fg_dim));
                    let (name, dir) = match f.path.rsplit_once('/') {
                        Some((d, n)) => (n, d),
                        None => (f.path.as_str(), ""),
                    };
                    let n = p.text(Pos2::new(x + 18.0, rect.center().y), Align2::LEFT_CENTER, name, FontId::proportional(12.5), c.fg);
                    p.text(Pos2::new(n.right() + 6.0, rect.center().y), Align2::LEFT_CENTER, dir, FontId::proportional(11.5), c.fg_dim);
                    if resp.clicked() {
                        let first = f.hits.first().map_or((1, 0), |h| (if h.added { 1 } else { 0 }, h.line));
                        open = Some((r.id, f.path.clone(), first.0, first.1));
                    }
                    for h in &f.hits {
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 19.0), Sense::click());
                        let p = ui.painter_at(rect);
                        if resp.hovered() {
                            p.rect_filled(rect, 0.0, c.list_hover);
                        }
                        let sign_color = if h.added { c.added } else { c.deleted };
                        let y = rect.center().y;
                        let ln = p.text(Pos2::new(rect.left() + 44.0, y), Align2::LEFT_CENTER, format!("{}{:>5}", if h.added { '+' } else { '−' }, h.line + 1), mono.clone(), sign_color);
                        // the line, trimmed, its matches highlighted
                        let text = h.text.trim_start();
                        let mut job = egui::text::LayoutJob::default();
                        let plain = egui::TextFormat { font_id: mono.clone(), color: c.fg, ..Default::default() };
                        let hit = egui::TextFormat { font_id: mono.clone(), color: c.fg, background: c.modified.gamma_multiply(0.35), ..Default::default() };
                        let mut at = 0;
                        if let Some(re) = &matcher {
                            for m in re.find_iter(text).take(20) {
                                job.append(&text[at..m.start()], 0.0, plain.clone());
                                job.append(&text[m.start()..m.end()], 0.0, hit.clone());
                                at = m.end();
                            }
                        }
                        job.append(&text[at..], 0.0, plain);
                        job.wrap = egui::text::TextWrapping { max_width: (rect.right() - ln.right() - 16.0).max(10.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                        let g = ui.fonts_mut(|fo| fo.layout_job(job));
                        p.galley(Pos2::new(ln.right() + 10.0, y - g.size().y / 2.0), g, c.fg);
                        if resp.on_hover_text(format!("{}:{} ({})", f.path, h.line + 1, if h.added { "added" } else { "removed" })).clicked() {
                            open = Some((r.id, f.path.clone(), if h.added { 1 } else { 0 }, h.line));
                        }
                    }
                    if f.more > 0 {
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.add_space(50.0);
                            ui.label(RichText::new(format!("… {} more lines", f.more)).small().color(c.fg_dim));
                        });
                    }
                }
                if r.files.is_empty() && r.in_message {
                    ui.horizontal(|ui| {
                        ui.add_space(30.0);
                        ui.label(RichText::new("matched in the commit message").small().color(c.fg_dim));
                    });
                    ui.add_space(2.0);
                }
            }
        });
        if cancel && let Some(s) = &mut self.search {
            s.cancel();
        }
        if let Some(id) = fold
            && !self.search_folded.remove(&id)
        {
            self.search_folded.insert(id);
        }
        if let Some(id) = pick {
            self.search_folded.remove(&id);
            self.show_in_history(id);
            return;
        }
        if let Some((id, path, side, line)) = open {
            self.open_at(id, &path, side, line);
        }
    }

    // ------------------------------------------------------------ settings

    pub fn settings_ui(&mut self, ui: &mut Ui) {
        let c = Colors::of(ui);
        let fonts = self.fonts.get_or_insert_with(Fonts::scan);
        let s = &mut self.settings;
        let mut reset_layout = false;
        ui.spacing_mut().item_spacing.y = 4.0;
        egui::ScrollArea::vertical().id_salt("settings-scroll").auto_shrink(false).show(ui, |ui| {
            // a readable column in the middle of the page
            let column = (ui.available_width() - 48.0).min(820.0);
            let side = (ui.available_width() - column) / 2.0;
            ui.horizontal_top(|ui| {
                ui.add_space(side);
                ui.vertical(|ui| {
                    ui.set_width(column);
                    ui.add_space(24.0);
                    ui.label(RichText::new("Settings").font(bold(22.0)).color(c.fg));
                    ui.label(RichText::new("Changes apply right away and are saved to ~/.config/graphite.").color(c.fg_dim));

                    group(ui, &c, "Appearance");
                    setting(ui, &c, "Appearance", "Color Theme", "The colours of the whole window.", |ui| {
                        egui::ComboBox::from_id_salt("theme")
                            .width(320.0)
                            .selected_text(match s.theme {
                                Theme::Dark => "Graphite Dark",
                                Theme::Light => "Graphite Light",
                                Theme::System => "Follow the system",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut s.theme, Theme::Dark, "Graphite Dark");
                                ui.selectable_value(&mut s.theme, Theme::Light, "Graphite Light");
                                ui.selectable_value(&mut s.theme, Theme::System, "Follow the system");
                            });
                    });
                    setting(ui, &c, "Appearance", "Font Family", "The font of the pages, lists and menus.", |ui| {
                        font_combo(ui, "ui-font", &mut s.ui_font, &fonts.all, &[], "Built-in (Inter)");
                    });
                    setting(ui, &c, "Appearance", "Font Size", "The size of that font, in points.", |ui| {
                        ui.add(egui::DragValue::new(&mut s.ui_font_size).range(9.0..=24.0).speed(0.1).fixed_decimals(0));
                    });

                    group(ui, &c, "Editor");
                    setting(ui, &c, "Editor", "Font Family", "The font of the diff editor. Monospaced fonts are listed first; type to search.", |ui| {
                        font_combo(ui, "editor-font", &mut s.editor_font, &fonts.mono, &fonts.all, "Built-in (Hack)");
                    });
                    setting(ui, &c, "Editor", "Font Size", "The size of the diff editor's font, in points.", |ui| {
                        ui.add(egui::DragValue::new(&mut s.editor_font_size).range(8.0..=32.0).speed(0.1).fixed_decimals(0));
                    });
                    setting(ui, &c, "Editor", "Vim", "Vim key bindings in the diff editor: modes, motions, operators, visual mode, `dp` / `do` to stage / discard, `:w`. Off: ordinary editing (Shift+arrows select, Ctrl+Z / Ctrl+Y, F7 next change).", |ui| {
                        ui.checkbox(&mut s.vim, "Enable Vim key bindings");
                    });
                    setting(ui, &c, "Editor", "Whitespace", "Show spaces as faint · and tabs as →, as VS Code's Render Whitespace does. Boundary marks only indentation and trailing whitespace. (Changed whitespace is highlighted in the diff either way.)", |ui| {
                        use crate::diff::view::Whitespace;
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut s.whitespace, Whitespace::Off, "Off");
                            ui.radio_value(&mut s.whitespace, Whitespace::Boundary, "Boundary");
                            ui.radio_value(&mut s.whitespace, Whitespace::All, "All");
                        });
                    });
                    setting(ui, &c, "Editor", "Special Characters", "Show every space (·) and tab (→), CRLF line endings (↵), and characters you can't otherwise see: no-break spaces (°), zero-width and direction marks and control characters (▯ on amber), as Bitbucket does. The ¶ button over a diff turns it on and off.", |ui| {
                        ui.checkbox(&mut s.special_chars, "Show whitespace and special characters");
                    });
                    setting(ui, &c, "Editor", "Inline Blame", "Who last changed each line and when, beside the diff (like GitLens or gitsigns). Hover the line for the full commit; the cursor line's blame shows at the end of the line.", |ui| {
                        ui.checkbox(&mut s.blame, "Show git blame in the diff view");
                    });

                    group(ui, &c, "Text Rendering");
                    setting(ui, &c, "Text Rendering", "Hinting", "How hard letters are snapped to the pixel grid. Slight matches GNOME's default; Full is the crispest on low-resolution screens; Off keeps the font's exact shapes.", |ui| {
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut s.hinting, Hinting::Off, "Off");
                            ui.radio_value(&mut s.hinting, Hinting::Slight, "Slight");
                            ui.radio_value(&mut s.hinting, Hinting::Full, "Full");
                        });
                    });
                    setting(ui, &c, "Text Rendering", "Sub-pixel Positioning", "Place letters at fractional pixel offsets: more even spacing, softer edges. Off snaps every letter to whole pixels, which is sharper.", |ui| {
                        ui.checkbox(&mut s.subpixel_positioning, "Position letters between pixels");
                    });
                    setting(ui, &c, "Text Rendering", "Contrast", "Thicken light text on dark backgrounds. Bolder, but edges look blockier.", |ui| {
                        ui.checkbox(&mut s.text_contrast, "Boost text contrast in dark themes");
                    });

                    group(ui, &c, "File Lists");
                    setting(ui, &c, "File Lists", "View Mode", "Show changed files as a flat list or as a folder tree.", |ui| {
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut s.file_view, FileView::List, "List");
                            ui.radio_value(&mut s.file_view, FileView::Tree, "Tree");
                        });
                    });

                    group(ui, &c, "AI Review");
                    setting(ui, &c, "AI Review", "Code Assistant", "The assistant that reviews a branch in Branch Review. Once it's connected, an AI Review button opens a chat beside the diff: it reads the changes with git (read-only) and your comments and tasks, gives a summary, and can leave its own inline notes.", |ui| {
                        use crate::review::assistant::{Connection, Kind};
                        let a = &mut s.assistant;
                        egui::ComboBox::from_id_salt("assistant").width(320.0).selected_text(a.kind.label()).show_ui(ui, |ui| {
                            for k in [Kind::None, Kind::ClaudeCode, Kind::Codex, Kind::Custom] {
                                ui.selectable_value(&mut a.kind, k, k.label());
                            }
                        });
                        if a.kind != Kind::None {
                            ui.add_space(4.0);
                            let hint = match a.kind {
                                Kind::Custom => "Command, e.g. my-reviewer --stdin (prompt on stdin, answer on stdout)",
                                Kind::ClaudeCode => "Path to claude (empty: found on PATH)",
                                _ => "Path to codex (empty: found on PATH)",
                            };
                            ui.add(egui::TextEdit::singleline(&mut a.command).hint_text(hint).desired_width(420.0));
                            let (text, color) = match a.connection() {
                                Connection::Ready(t) => (format!("● Connected. {t}"), c.added),
                                Connection::Missing(t) => (format!("● Not connected. {t}"), c.deleted),
                                Connection::Off => (String::new(), c.fg_dim),
                            };
                            ui.label(RichText::new(text).color(color));
                            if a.kind == Kind::ClaudeCode {
                                ui.label(RichText::new("Uses your Claude Code sign-in. Runs `claude -p` in the repository with only read tools allowed.").small().color(c.fg_dim));
                            } else if a.kind == Kind::Codex {
                                ui.label(RichText::new("Uses your Codex sign-in. Runs `codex exec --sandbox read-only` in the repository.").small().color(c.fg_dim));
                            }
                        }
                    });

                    group(ui, &c, "Layout");
                    setting(ui, &c, "Layout", "Panel Sizes", "Drag the gap between two panels to resize them; double-click it to put that one back. Sizes are remembered for each page.", |ui| {
                        if ui.button("Reset All Panel Sizes").clicked() {
                            reset_layout = true;
                        }
                    });
                    ui.add_space(24.0);
                });
            });
        });
        if reset_layout {
            self.sizes.clear();
        }
    }

    // ------------------------------------------------------------ status bar

    /// Moved code is what the page shows right now.
    fn map_on_screen(&self) -> bool {
        if self.page == Page::Review && self.review.sub != crate::review::Sub::Commits { self.review.sub == crate::review::Sub::Moves } else { self.shows_map() }
    }

    pub fn status_bar(&mut self, ui: &mut Ui) {
        let c = Colors::of(ui);
        let rect = ui.max_rect();
        let p = ui.painter_at(rect);
        let font = FontId::proportional(11.5);
        let y = rect.center().y;
        let mut x = rect.left() + 14.0;
        // an item: optional coloured dot, then text
        let mut item = |dot: Option<Color32>, text: &str, color: Color32| {
            if let Some(d) = dot {
                p.circle_filled(Pos2::new(x + 4.0, y), 3.5, d);
                x += 12.0;
            }
            let r = p.text(Pos2::new(x, y), Align2::LEFT_CENTER, text, font.clone(), color);
            x = r.right() + 14.0;
        };
        if let Some(op) = &self.operation {
            let word = match op.kind {
                crate::repo::OpKind::Merge => "MERGING",
                crate::repo::OpKind::Rebase => "REBASING",
                crate::repo::OpKind::CherryPick => "CHERRY-PICKING",
                crate::repo::OpKind::Revert => "REVERTING",
            };
            let n = self.status.conflicted.len();
            let text = if n > 0 { format!("{word} · {n} conflicted") } else { word.to_string() };
            item(Some(c.deleted), &text, c.fg);
        }
        let (st, un) = (self.status.staged.len(), self.status.unstaged.len());
        for (n, word, color) in [(st, "staged", c.staged()), (un, "unstaged", c.unstaged())] {
            if n > 0 {
                item(Some(color), &format!("{n} {word}"), c.fg);
            }
        }
        // the diff on screen, if the page has one
        let status = match self.page {
            Page::Settings => None,
            _ if self.map_on_screen() => self.file_maps.get(&self.page).map(|(_, m)| m.status()),
            Page::Changes if self.merge_path.is_some() => None,
            Page::Review if self.review.sub == crate::review::Sub::Diff => self.review.view.as_ref().map(|(_, d)| d.status()),
            Page::Review if self.review.sub == crate::review::Sub::Notes => None,
            _ => self.diff.as_ref().map(|(_, d)| d.status()),
        };
        if let Some(s) = &status {
            if !s.mode.is_empty() {
                item(None, &format!("-- {} --", s.mode), c.fg);
            }
            if let Some(cmd) = &s.command {
                item(None, cmd, c.fg);
            } else if let Some(m) = &s.message {
                item(None, m, c.fg_dim);
            }
        }
        if let Some(e) = &self.error {
            item(None, e, c.conflict);
        }
        let left_end = x;

        let Some(s) = status else { return };
        let mut x = rect.right() - 14.0;
        for text in [s.hints, &s.change, &s.position, &s.pending] {
            if text.is_empty() {
                continue;
            }
            let r = p.text(Pos2::new(x, y), Align2::RIGHT_CENTER, text, font.clone(), c.fg_dim);
            x = r.left() - 16.0;
        }
        // the cursor line's blame, in what room is left (like GitLens)
        if let Some(b) = &s.blame
            && x - left_end > 120.0
        {
            let mut job = egui::text::LayoutJob::simple_singleline(b.clone(), font.clone(), c.fg_dim);
            job.wrap = egui::text::TextWrapping { max_width: x - left_end - 8.0, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
            let g = ui.fonts_mut(|f| f.layout_job(job));
            p.galley(Pos2::new(x - g.size().x, y - g.size().y / 2.0), g, c.fg_dim);
        }
    }
}

const LANE_COLORS: [Color32; 6] = [
    Color32::from_rgb(0x4c, 0x94, 0xff),
    Color32::from_rgb(0xf0, 0x8c, 0x3a),
    Color32::from_rgb(0x3f, 0xb9, 0x7a),
    Color32::from_rgb(0xdf, 0x62, 0xb8),
    Color32::from_rgb(0xec, 0x5f, 0x67),
    Color32::from_rgb(0x2f, 0xb5, 0xbd),
];

/// A branch / tag label; returns its width.
fn ref_badge(p: &egui::Painter, left_center: Pos2, name: &str, kind: RefKind, c: &Colors) -> f32 {
    let color = match kind {
        RefKind::Head | RefKind::Branch => c.ref_branch,
        RefKind::Remote => c.ref_remote,
        RefKind::Tag => c.ref_tag,
    };
    let text = if kind == RefKind::Tag { format!("🏷 {name}") } else { name.to_string() };
    let (fill, fg) = if kind == RefKind::Head { (c.focus, Color32::WHITE) } else { (color.gamma_multiply(0.16), color) };
    let g = p.layout_no_wrap(text, FontId::proportional(11.5), fg);
    let w = g.size().x + 14.0;
    let r = Rect::from_min_size(Pos2::new(left_center.x, left_center.y - 8.5), Vec2::new(w, 17.0));
    p.rect_filled(r, 8.5, fill);
    if kind != RefKind::Head {
        p.rect_stroke(r, 8.5, Stroke::new(1.0, color.gamma_multiply(0.45)), egui::StrokeKind::Inside);
    }
    p.galley(Pos2::new(r.left() + 7.0, r.center().y - g.size().y / 2.0), g, fg);
    w
}

fn group(ui: &mut Ui, c: &Colors, title: &str) {
    ui.add_space(28.0);
    ui.label(RichText::new(title).font(bold(15.0)).color(c.fg));
    ui.add_space(4.0);
    super::layout::rule(ui);
}

/// One setting: what it is on the left, its control on the right.
fn setting(ui: &mut Ui, c: &Colors, category: &str, title: &str, description: &str, add: impl FnOnce(&mut Ui)) {
    ui.add_space(14.0);
    let text = |ui: &mut Ui| {
        ui.label(RichText::new(title).font(bold(13.0)).color(c.fg));
        ui.add(egui::Label::new(RichText::new(description).color(c.fg_dim)).wrap());
    };
    if ui.available_width() < 640.0 {
        text(ui);
        add(ui);
        return;
    }
    ui.push_id((category, title), |ui| {
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(Vec2::new(400.0, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(400.0);
                text(ui);
            });
            ui.add_space(32.0);
            ui.vertical(add);
        });
    });
}

/// A font picker with a search box: `first` are listed on top (monospaced
/// fonts for the editor), then the rest of `others`.
fn font_combo(ui: &mut Ui, id: &str, value: &mut String, first: &[String], others: &[String], builtin: &str) {
    let shown = if value.is_empty() { builtin.to_string() } else { value.clone() };
    let query_id = Id::unique((id, "font-query"));
    let inner = egui::ComboBox::from_id_salt(id).width(320.0).height(420.0).selected_text(shown).show_ui(ui, |ui| {
        let mut query: String = ui.data(|d| d.get_temp(query_id)).unwrap_or_default();
        let edit = ui.add(egui::TextEdit::singleline(&mut query).hint_text("Search fonts").desired_width(f32::INFINITY));
        if !edit.has_focus() && query.is_empty() {
            edit.request_focus();
        }
        ui.data_mut(|d| d.insert_temp(query_id, query.clone()));
        let q = query.to_lowercase();
        let hit = |f: &&String| q.is_empty() || f.to_lowercase().contains(&q);
        if q.is_empty() {
            ui.selectable_value(value, String::new(), builtin);
        }
        for f in first.iter().filter(hit) {
            ui.selectable_value(value, f.clone(), f);
        }
        let rest: Vec<&String> = others.iter().filter(hit).filter(|f| !first.contains(f)).collect();
        if !rest.is_empty() && !first.is_empty() {
            ui.separator();
            ui.label(RichText::new("Other fonts (may not be monospaced)").small().weak());
        }
        for f in rest {
            ui.selectable_value(value, f.clone(), f);
        }
    });
    if inner.inner.is_none() {
        ui.data_mut(|d| d.remove::<String>(query_id));
    }
}

/// A commit in a log: chevron, short hash, summary, then author and age.
fn log_row(ui: &mut Ui, commit: &crate::repo::Commit, open: bool, now: i64, stripe: Option<Color32>) -> egui::Response {
    let c = Colors::of(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), widgets::ROW_H), Sense::click());
    let p = ui.painter_at(rect);
    if resp.hovered() {
        p.rect_filled(rect, 0.0, c.list_hover);
    }
    if let Some(s) = stripe {
        p.rect_filled(Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height())), 0.0, s.gamma_multiply(0.75));
    }
    paint_icon(&p, Rect::from_center_size(Pos2::new(rect.left() + 17.0, rect.center().y), Vec2::splat(14.0)), if open { Icon::ChevronDown } else { Icon::ChevronRight }, c.fg_dim);
    let mono = FontId::monospace(11.5);
    let h = p.text(Pos2::new(rect.left() + 28.0, rect.center().y), Align2::LEFT_CENTER, &commit.id.to_string()[..7], mono, c.fg_dim);
    let age = widgets::format_time(commit.time, now);
    let small = FontId::proportional(11.5);
    let right = p.text(Pos2::new(rect.right() - 14.0, rect.center().y), Align2::RIGHT_CENTER, &age, small, c.fg_dim);
    let body = egui::TextStyle::Body.resolve(ui.style());
    let clip = p.with_clip_rect(Rect::from_min_max(Pos2::new(h.right() + 8.0, rect.top()), Pos2::new(right.left() - 8.0, rect.bottom())));
    clip.text(Pos2::new(h.right() + 8.0, rect.center().y), Align2::LEFT_CENTER, &commit.summary, body, c.fg);
    resp.on_hover_text(format!("{}\n{} · {}", commit.summary, commit.author, &commit.id.to_string()[..10]))
}

/// An error as a sentence: its first letter capital (git's are lower case).
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |f| f.to_uppercase().chain(chars).collect())
}

/// The stash message's edit box, while one is renamed.
fn rename_id() -> Id {
    Id::unique("stash-rename")
}

/// Whether a stash is one the search (already lower case) asks for: by its
/// message or its name, stash@{n}.
fn stash_matches(s: &crate::repo::Stash, query: &str) -> bool {
    query.is_empty() || s.message.to_lowercase().contains(query) || format!("stash@{{{}}}", s.index).contains(query)
}

/// What a renamed file's row shows after its name: its folder, then where
/// it came from ("← rx.c", the whole old path if the folder changed).
pub(crate) fn renamed_from(old: &str, new: &str, folder: &str) -> String {
    let dir = |p: &str| p.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    let was = if dir(old) == dir(new) { file_name(old) } else { old };
    if folder.is_empty() { format!("← {was}") } else { format!("{folder}  ← {was}") }
}
