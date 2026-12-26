//! The Review page: the checked-out branch against a target branch,
//! as a pull request would show it, with Overview, Commits and Diff tabs, inline
//! comments and tasks on the diff, and an AI review chat beside it.

use eframe::egui::{self, Align, Color32, CornerRadius, FontId, Id, Layout, Margin, RichText, Sense, Stroke, Ui, Vec2};

mod overview;

use crate::app::{Confirm, Page, State};
use crate::diff::analysis::State as Analysis;
use crate::diff::view::{DiffKind, DiffView, NoteMark, Request};
use crate::forge::Forge;
use crate::repo::Commit;
use crate::review::assistant::{self, Role};
use crate::review::{Author, Draft, Filter, NoteKind, Sub};
use crate::ui::pages::{FileBar, file_bar, pane_title};
use crate::ui::panes::placeholder;
use crate::ui::layout::{self, Part, card, split};
use crate::ui::theme::{Colors, bold};
use crate::ui::widgets::{self, FileRow, Icon, file_row, paint_icon};

// marks on dark; chips darken them in the light theme
const TASK: Color32 = Color32::from_rgb(0xe5, 0xa5, 0x4b);
const COMMENT: Color32 = Color32::from_rgb(0x4d, 0xaa, 0xfc);
const AI: Color32 = Color32::from_rgb(0xc0, 0x8b, 0xfa);

/// Something the page's widgets asked for, done once they're drawn.
enum Op {
    Target(String),
    OpenCommit(git2::Oid),
    Source(crate::review::overview::Location),
    Move(usize),
    Explain(String, Vec<crate::review::overview::Location>),
    Dismiss(usize),
    /// turn a comment into a task
    MakeTask(u64),
    Note(NoteAct),
    File(String),
    StartReview,
    Send,
    Merge,
    /// open the Notes tab with this filter
    Notes(Filter),
    /// show a note in the diff, with the code around it
    Jump(u64),
    /// mark a file reviewed or not
    Viewed(String, bool),
}

/// What a note's buttons do, in the diff and in the Notes tab alike.
enum NoteAct {
    Resolve(u64, bool),
    Edit(u64),
    Delete(u64),
    Fold(u64),
    /// keep / drop what was typed
    Save,
    Cancel,
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

impl State {
    pub fn review_ui(&mut self, ui: &mut Ui, rect: egui::Rect) {
        if self.review.stale {
            self.review.stale = false;
            self.review.refresh(&self.repo);
        }
        self.poll_assistant();
        let c = Colors::of(ui);
        let mut ops = Vec::new();
        if std::mem::take(&mut self.review.start_ai) {
            ops.push(Op::StartReview);
        }

        let [head, mut body] = layout::strip(rect, 68.0);
        card(ui, "review-head", head, |ui| self.review_header(ui, &c, &mut ops));
        if let Some(e) = self.review.error.clone() {
            card(ui, "review-error", body, |ui| placeholder(ui, &e));
            self.review_ops(ops, ui.ctx());
            return;
        }
        if self.review.chat_open {
            let [left, chat] = split(ui, &mut self.sizes, "review-chat", body, Part::Right, 380.0, 260.0..=900.0);
            body = left;
            card(ui, "review-chat", chat, |ui| {
                egui::Frame::NONE.inner_margin(Margin::same(12)).show(ui, |ui| self.chat_ui(ui, &c, &mut ops));
            });
        }
        match self.review.sub {
            Sub::Overview => overview::show(self, ui, body, &c, &mut ops),
            Sub::Commits => self.review_commits(ui, body, &mut ops),
            Sub::Diff => self.review_diff(ui, body, &c, &mut ops),
            Sub::Moves => card(ui, "review-moves", body, |ui| self.file_map_ui(ui)),
            Sub::Notes => card(ui, "review-notes", body, |ui| self.review_notes(ui, &c, &mut ops)),
        }
        self.review_ops(ops, ui.ctx());
    }

    fn review_ops(&mut self, ops: Vec<Op>, ctx: &egui::Context) {
        for op in ops {
            match op {
                Op::Target(t) => self.review.set_target(&self.repo, t),
                Op::OpenCommit(id) => {
                    self.review.sub = Sub::Commits;
                    self.pick_commit(id);
                }
                Op::Source(loc) => {
                    let Some(v) = self.review.source().and_then(|s| self.analyses.ready(s)) else {continue};
                    let Some(f) = v.files.iter().find(|f| [f.old_path.as_ref(), f.new_path.as_ref()][loc.side] == Some(&loc.path)) else {continue};
                    self.review.file = f.new_path.clone().or_else(|| f.old_path.clone());
                    self.review.pending_jump = None;
                    self.review.pending_line = (loc.end > 0).then_some((loc.side,loc.start));
                    self.review.sub = Sub::Diff;
                }
                Op::Move(id) => {
                    self.review.sub = Sub::Moves;
                    self.show_move(id);
                }
                Op::Explain(prompt, evidence) => {
                    self.review.chat_open = true;
                    if !self.review.chat.busy() {
                        self.send_to_assistant(prompt, ctx);
                        self.review.chat.evidence = evidence;
                    }
                }
                Op::Dismiss(i) => {
                    if i < self.review.chat.suggestions.len() { self.review.chat.suggestions.remove(i); }
                }
                Op::MakeTask(id) => {
                    if let Some(n) = self.review.note_mut(id) {
                        n.kind = NoteKind::Task;
                    }
                    self.review.save();
                }
                Op::Note(act) => self.note_act(act),
                Op::File(path) => {
                    self.review.file = Some(path);
                    self.review.sub = Sub::Diff;
                }
                Op::StartReview => {
                    self.review.chat_open = true;
                    if self.review.chat.messages.is_empty() {
                        self.send_to_assistant(assistant::REVIEW_REQUEST.to_string(), ctx);
                    }
                }
                Op::Send => {
                    let text = std::mem::take(&mut self.review.chat.input);
                    self.send_to_assistant(text, ctx);
                }
                Op::Notes(f) => {
                    self.review.filter = f;
                    self.review.sub = Sub::Notes;
                }
                Op::Jump(id) => self.review.jump_to(id),
                Op::Viewed(path, on) => self.review.set_viewed(&path, on),
                Op::Merge => {
                    self.review.merge_message = crate::review::squash_message(&self.review.branch, &self.review.commits);
                    self.confirm = Some(Confirm::MergeReview { branch: self.review.branch.clone(), target: self.review.target.clone() });
                }
            }
        }
    }

    fn send_to_assistant(&mut self, text: String, ctx: &egui::Context) {
        let r = &mut self.review;
        let (Some(base), Some(head)) = (r.base, r.head) else { return };
        let Some(workdir) = self.repo.workdir() else { return };
        let files: Vec<String> = r.files.iter().map(|f| format!("{} ({})", f.path, f.status)).collect();
        let notes = r.saved.notes.clone();
        let cx = assistant::Context { branch: &r.branch, target: &r.target, base: base.to_string(), head: head.to_string(), files, notes: &notes };
        let ctx = ctx.clone();
        r.chat.send(&self.settings.assistant, workdir, text, &cx, move || ctx.request_repaint());
    }

    fn poll_assistant(&mut self) {
        let suggested = self.review.chat.poll();
        self.review.chat.suggestions.extend(suggested);
        if self.review.chat.suggestions.is_empty() {
            return;
        }
        // on their lines as comments, without asking (they're easy to delete);
        // those whose line isn't there stay in the chat
        if let Some(views) = self.review.source().and_then(|s| self.analyses.ready(s)).cloned() {
            self.review.apply_suggestions(&views);
        }
    }

    // ------------------------------------------------------------ header

    fn review_header(&mut self, ui: &mut Ui, c: &Colors, ops: &mut Vec<Op>) {
        ui.spacing_mut().item_spacing.y = 4.0;
        let open_tasks = self.review.open_tasks();
        let ai_ready = self.settings.assistant.ready();
        let busy = self.review.chat.busy();
        let branch = self.review.branch.clone();
        egui::Frame::NONE.inner_margin(Margin { left: 12, right: 10, top: 10, bottom: 6 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                // branch → target
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                paint_icon(ui.painter(), ir, Icon::Branch, c.fg_dim);
                chip(ui, &branch, c.accent_fg, c);
                ui.label(RichText::new("→").color(c.fg_dim)).on_hover_text("would be merged into");
                self.target_picker(ui, ops);
                ui.add_space(12.0);
                // counted over the whole branch, as if it were one commit
                let ctx = ui.ctx().clone();
                let moves = match self.review.source().map(|s| self.analyses.get(s, move || ctx.request_repaint())) {
                    Some(Analysis::Ready(v)) => format!("Code movement  {}", v.move_count()),
                    _ => "Code movement".into(),
                };
                let r = &mut self.review;
                let notes = r.saved.notes.len();
                let tabs = [
                    (Sub::Overview, "Overview".to_owned(), "Who uses the functions this branch changes, and what tests showed"),
                    (Sub::Commits, format!("Commits  {}", r.total_commits), "What the branch adds, commit by commit"),
                    (Sub::Diff, format!("Diff  {}", r.files.len()), "Everything it changes, file by file"),
                    (Sub::Moves, moves, "Where code moved, and what was renamed, extracted or got another signature, over the whole branch as one squashed commit"),
                    (Sub::Notes, format!("Notes  {notes}"), "Every comment and task"),
                ];
                for (sub, label, tip) in tabs {
                    if tab_button(ui, &label, r.sub == sub, c).on_hover_text(tip).clicked() {
                        r.sub = sub;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // AI Review: shown once an assistant is set up
                    if ai_ready {
                        let label = if busy { "AI Review…" } else { "AI Review" };
                        let btn = egui::Button::new(RichText::new(format!("✦ {label}")).color(Color32::WHITE)).fill(c.focus);
                        let resp = ui.add(btn).on_hover_text(format!("Chat with {} about these changes. It reads the diff and your notes, and can leave its own.", self.settings.assistant.kind.label()));
                        if resp.clicked() {
                            if self.review.chat_open && !self.review.chat.messages.is_empty() {
                                self.review.chat_open = false;
                            } else {
                                ops.push(Op::StartReview);
                            }
                        }
                    } else {
                        let resp = ui.add(egui::Button::new(RichText::new("✦ AI Review").color(c.fg_dim)).frame(false)).on_hover_text("Connect Claude Code, Codex or another assistant in Settings → AI Review");
                        if resp.clicked() {
                            self.go(Page::Settings);
                        }
                    }
                    let local_target = self.repo.resolve(&format!("refs/heads/{}", self.review.target)).is_ok();
                    let can_merge = open_tasks == 0 && self.review.total_commits > 0 && local_target;
                    let why = if !local_target {
                        "Pick a local branch to merge into"
                    } else if open_tasks > 0 {
                        "Resolve the open tasks first"
                    } else if self.review.total_commits == 0 {
                        "Nothing to merge"
                    } else {
                        "Merge, squash or rebase this branch into the target, locally"
                    };
                    if ui.add_enabled(can_merge, egui::Button::new("Merge…")).on_hover_text(why).on_disabled_hover_text(why).clicked() {
                        ops.push(Op::Merge);
                    }
                    if open_tasks > 0 {
                        let text = format!("{open_tasks} open task{}", if open_tasks == 1 { "" } else { "s" });
                        if chip(ui, &text, TASK, c).interact(Sense::click()).on_hover_text("List the open tasks").clicked() {
                            ops.push(Op::Notes(Filter::OpenTasks));
                        }
                    }
                    let comments = self.review.saved.notes.iter().filter(|n| n.kind == NoteKind::Comment).count();
                    if comments > 0 {
                        let text = format!("{comments} comment{}", if comments == 1 { "" } else { "s" });
                        if chip(ui, &text, COMMENT, c).interact(Sense::click()).on_hover_text("List the comments").clicked() {
                            ops.push(Op::Notes(Filter::Comments));
                        }
                    }
                });
            });
            // where the branch stands
            let r = &self.review;
            let mut info = Vec::new();
            if let Some(b) = r.base {
                info.push(format!("{} commit{} ahead", r.total_commits, if r.total_commits == 1 { "" } else { "s" }));
                if r.behind > 0 {
                    info.push(format!("{} behind {}", r.behind, r.target));
                }
                info.push(format!("from merge base {}", &b.to_string()[..8]));
            }
            let uncommitted = self.status.staged.len() + self.status.unstaged.len();
            if uncommitted > 0 {
                info.push(format!("{uncommitted} uncommitted file{} not included", if uncommitted == 1 { "" } else { "s" }));
            }
            if !info.is_empty() {
                ui.label(RichText::new(info.join("  ·  ")).small().color(c.fg_dim));
            }
        });
    }

    fn target_picker(&mut self, ui: &mut Ui, ops: &mut Vec<Op>) {
        let current = self.review.target.clone();
        let inner = egui::ComboBox::from_id_salt("review-target").width(180.0).height(380.0).selected_text(if current.is_empty() { "pick a branch".into() } else { current.clone() }).show_ui(ui, |ui| {
            let q = &mut self.review.target_query;
            let edit = ui.add(egui::TextEdit::singleline(q).hint_text("Search branches").desired_width(f32::INFINITY));
            if !edit.has_focus() && q.is_empty() {
                edit.request_focus();
            }
            let q = q.to_lowercase();
            for b in crate::review::Review::targets(&self.repo, &self.review.branch) {
                if !q.is_empty() && !b.to_lowercase().contains(&q) {
                    continue;
                }
                if ui.selectable_label(b == current, &b).clicked() {
                    ops.push(Op::Target(b));
                    ui.close();
                }
            }
        });
        inner.response.on_hover_text("The branch this one would be merged into");
        if inner.inner.is_none() {
            self.review.target_query.clear();
        }
    }

    // ------------------------------------------------------------ commits

    /// What the branch adds: a table, or beside the commit picked in it.
    fn review_commits(&mut self, ui: &mut Ui, rect: egui::Rect, ops: &mut Vec<Op>) {
        // the branch may have been rewritten since
        if self.commit.is_some_and(|id| !self.review.commits.iter().any(|(x, _)| x.id == id)) {
            self.close_commit();
        }
        let Some(picked) = self.commit else {
            card(ui, "review-commits", rect, |ui| {
                let r = &self.review;
                if r.commits.is_empty() {
                    placeholder(ui, &format!("{} has no commits that {} doesn't have.", r.branch, r.target));
                } else {
                    ops.extend(commits_table(ui, &r.commits, &self.forge, r.total_commits).map(Op::OpenCommit));
                }
            });
            return;
        };
        self.commit_page(ui, rect, "review", |s, ui| {
            ops.extend(commit_list(ui, &s.review.commits, &s.forge, picked).map(Op::OpenCommit));
        });
    }

    // ------------------------------------------------------------ diff

    fn review_diff(&mut self, ui: &mut Ui, rect: egui::Rect, c: &Colors, ops: &mut Vec<Op>) {
        if self.review.files.is_empty() {
            card(ui, "review-empty", rect, |ui| placeholder(ui, "No changes between the branch and its merge base."));
            return;
        }
        let [list, diff] = split(ui, &mut self.sizes, "review-files", rect, Part::Left, 280.0, 180.0..=600.0);
        card(ui, "review-files", list, |ui| self.review_files(ui, c, ops));
        card(ui, "review-diff", diff, |ui| {
            self.review_file_bar(ui, c, ops);
            self.review_view(ui, c);
        });
    }

    /// The open file, with Viewed at hand, and the way to the next one.
    fn review_file_bar(&self, ui: &mut Ui, c: &Colors, ops: &mut Vec<Op>) {
        let r = &self.review;
        let Some(path) = r.file.as_deref() else { return };
        let status = r.files.iter().find(|f| f.path == path).map_or('M', |f| f.status);
        let at = r.order.iter().position(|p| p == path);
        let step = file_bar(ui, FileBar { path, status, unsaved: false, at, of: r.order.len() }, |ui| {
            let mut done = r.is_viewed(path);
            let text = RichText::new("Viewed").color(if done { c.added } else { c.fg });
            if ui.checkbox(&mut done, text).on_hover_text("Mark this file as reviewed").changed() {
                ops.push(Op::Viewed(path.to_string(), done));
            }
        });
        if let Some(p) = step.and_then(|i| r.order.get(i)) {
            ops.push(Op::File(p.clone()));
        }
    }

    fn review_files(&mut self, ui: &mut Ui, c: &Colors, ops: &mut Vec<Op>) {
        let id = Id::unique("review-files-list");
        let focused = layout::keyboard_area(ui, id);
        let tree = self.settings.file_view == crate::settings::FileView::Tree;
        let mut toggle_view = false;
        let mut toggles = Vec::new();
        let mut order: Vec<String> = Vec::new();
        {
            let r = &self.review;
            let viewed = r.files.iter().filter(|f| r.is_viewed(&f.path)).count();
            pane_title(ui, "Files", |ui| {
                let (icon, tip) = if tree { (Icon::List, "View as List") } else { (Icon::Tree, "View as Tree") };
                if widgets::icon_button(ui, icon, tip).clicked() {
                    toggle_view = true;
                }
                let color = if viewed == r.files.len() { c.added } else { c.fg_dim };
                ui.label(RichText::new(format!("{viewed} / {} viewed", r.files.len())).small().color(color));
            });
            egui::ScrollArea::vertical().id_salt("review-files-scroll").auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if tree {
                    let mut files: Vec<&crate::repo::ChangedFile> = r.files.iter().collect();
                    files.sort_by(|a, b| a.path.cmp(&b.path));
                    self.files_tree(ui, c, &files, "", 0, focused, id, ops, &mut toggles, &mut order);
                } else {
                    for f in &r.files {
                        self.review_file_row(ui, c, f, 0, parent(&f.path), focused, id, ops);
                        order.push(f.path.clone());
                    }
                }
            });
        }
        if toggle_view {
            use crate::settings::FileView;
            self.settings.file_view = if tree { FileView::List } else { FileView::Tree };
        }
        for k in toggles {
            if !self.collapsed.remove(&k) {
                self.collapsed.insert(k);
            }
        }
        // ↑ / ↓ move between the files shown while the list has the keyboard; Space marks one reviewed
        let r = &self.review;
        if focused
            && ui.input(|i| i.key_pressed(egui::Key::Space))
            && let Some(p) = r.file.clone()
        {
            ops.push(Op::Viewed(p.clone(), !r.is_viewed(&p)));
        }
        if focused {
            let (up, down) = ui.input(|i| (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown)));
            let at = r.file.as_ref().and_then(|p| order.iter().position(|f| f == p));
            let next = match (at, up, down) {
                (Some(i), true, _) if i > 0 => Some(i - 1),
                (Some(i), _, true) if i + 1 < order.len() => Some(i + 1),
                (None, _, true) if !order.is_empty() => Some(0),
                _ => None,
            };
            if let Some(i) = next {
                ops.push(Op::File(order[i].clone()));
            }
        }
        self.review.order = order;
    }

    /// The files under folder `dir` (sorted by path): sub-folders first, then files.
    #[allow(clippy::too_many_arguments)]
    fn files_tree(&self, ui: &mut Ui, c: &Colors, files: &[&crate::repo::ChangedFile], dir: &str, depth: usize, focused: bool, list: Id, ops: &mut Vec<Op>, toggles: &mut Vec<String>, order: &mut Vec<String>) {
        let rest = |p: &str| -> String { if dir.is_empty() { p.to_string() } else { p[dir.len() + 1..].to_string() } };
        let mut subdirs: Vec<String> = files.iter().filter_map(|f| rest(&f.path).split_once('/').map(|(d, _)| d.to_string())).collect();
        subdirs.dedup();
        for sub in subdirs {
            let full = if dir.is_empty() { sub.clone() } else { format!("{dir}/{sub}") };
            let inside: Vec<&crate::repo::ChangedFile> = files.iter().copied().filter(|f| f.path.starts_with(&format!("{full}/"))).collect();
            let key = format!("review-files:{full}");
            let open = !self.collapsed.contains(&key);
            // all reviewed: the folder says so
            let done = inside.iter().all(|f| self.review.is_viewed(&f.path));
            let resp_clicked = widgets::dir_row(ui, &sub, depth, open, if done { Some(c.added) } else { None });
            if resp_clicked {
                toggles.push(key);
            }
            if open {
                self.files_tree(ui, c, &inside, &full, depth + 1, focused, list, ops, toggles, order);
            }
        }
        for f in files.iter().filter(|f| !rest(&f.path).contains('/')) {
            self.review_file_row(ui, c, f, depth, "", focused, list, ops);
            order.push(f.path.clone());
        }
    }

    /// A file of the review: viewed box, name, note count.
    #[allow(clippy::too_many_arguments)]
    fn review_file_row(&self, ui: &mut Ui, c: &Colors, f: &crate::repo::ChangedFile, depth: usize, detail: &str, focused: bool, list: Id, ops: &mut Vec<Op>) {
        let r = &self.review;
        let selected = r.file.as_deref() == Some(f.path.as_str());
        let renamed = f.old_path.as_deref().map(|o| crate::ui::panes::renamed_from(o, &f.path, detail));
        let detail = renamed.as_deref().unwrap_or(detail);
        let (resp, _) = file_row(ui, FileRow { path: &f.path, name: file_name(&f.path), detail, status: f.status, depth, selected, focused, actions: &[], stripe: None });
        // how many notes, and if a task is open
        let notes: Vec<_> = r.notes_in(&f.path).collect();
        if !notes.is_empty() {
            let open = notes.iter().any(|n| n.kind == NoteKind::Task && !n.resolved);
            let color = if open { TASK } else { COMMENT };
            widgets::tinted_badge(ui.painter(), egui::pos2(resp.rect.right() - 32.0, resp.rect.center().y), &notes.len().to_string(), color, c);
        }
        // the "viewed" box, just left of the file icon
        let done = r.is_viewed(&f.path);
        let changed = r.changed_since_viewed(&f.path);
        let x = resp.rect.left() + 17.0 + depth as f32 * 12.0;
        let boxr = egui::Rect::from_center_size(egui::pos2(x, resp.rect.center().y), Vec2::splat(12.0));
        let hit = ui.interact(boxr.expand(3.0), Id::unique(("review-viewed", f.path.as_str())), Sense::click());
        let tip = if done {
            "Reviewed. Click to mark it not reviewed"
        } else if changed {
            "Changed since you reviewed it. Click to mark it reviewed again"
        } else {
            "Mark as reviewed (unchecks itself if a later commit changes the file)"
        };
        let hit = hit.on_hover_text(tip);
        let p = ui.painter();
        if done {
            // reviewed files step back, like GitHub's "Viewed"
            p.rect_filled(resp.rect, 0.0, c.panel.gamma_multiply(0.45));
            p.rect_filled(boxr, 2.0, c.added);
            p.line_segment([boxr.left_center() + Vec2::new(2.5, 0.0), boxr.center_bottom() + Vec2::new(-1.0, -3.0)], Stroke::new(1.6, Color32::BLACK));
            p.line_segment([boxr.center_bottom() + Vec2::new(-1.0, -3.0), boxr.right_top() + Vec2::new(-2.5, 3.0)], Stroke::new(1.6, Color32::BLACK));
        } else {
            let color = if changed { TASK } else if hit.hovered() || resp.hovered() { c.fg } else { c.fg_dim.gamma_multiply(0.7) };
            p.rect_stroke(boxr, 2.0, Stroke::new(1.0, color), egui::StrokeKind::Inside);
        }
        if hit.clicked() {
            ops.push(Op::Viewed(f.path.clone(), !done));
        } else if resp.clicked() {
            ui.memory_mut(|m| m.request_focus(list));
            ops.push(Op::File(f.path.clone()));
        }
    }

    fn review_view(&mut self, ui: &mut Ui, c: &Colors) {
        let (Some(source), Some(path)) = (self.review.source(), self.review.file.clone()) else {
            placeholder(ui, "Pick a file to see its changes.");
            return;
        };
        if self.review.view.as_ref().is_some_and(|(p, _)| *p != path) {
            self.review.view = None;
        }
        if self.review.view.is_none() {
            let ctx = ui.ctx().clone();
            let views = match self.analyses.get(source, move || ctx.request_repaint()) {
                Analysis::Running => {
                    ui.centered_and_justified(|ui| ui.spinner());
                    return;
                }
                Analysis::Failed(e) => {
                    let e = format!("git diff failed: {e}");
                    placeholder(ui, &e);
                    return;
                }
                Analysis::Ready(v) => v.clone(),
            };
            let Some(idx) = views.find(&path) else {
                placeholder(ui, &format!("No diff of {path} (or a binary file)"));
                return;
            };
            let mut view = DiffView::new(views, idx, DiffKind::Commit, None);
            view.commentable = true;
            view.labels = self.review.base.map(|b| [crate::app::merge_base_label(b, &self.review.target), self.review.branch.clone()]);
            let lines = [view.lines(0).to_vec(), view.lines(1).to_vec()];
            self.review.reanchor(&path, [&lines[0], &lines[1]]);
            self.review.view = Some((path.clone(), view));
        }

        // gutter marks for the notes of this file
        let marks: Vec<NoteMark> = {
            let mut m: Vec<NoteMark> = Vec::new();
            for n in self.review.notes_in(&path) {
                let open = n.kind == NoteKind::Task && !n.resolved;
                match m.iter_mut().find(|x| x.side == n.side && x.line == n.line) {
                    Some(x) => {
                        x.open_task |= open;
                        x.resolved &= n.resolved;
                    }
                    None => m.push(NoteMark { side: n.side, line: n.line, open_task: open, resolved: n.resolved }),
                }
            }
            m
        };
        let Some((_, view)) = self.review.view.as_mut() else { return };
        if let Some(id) = self.review.pending_jump.take()
            && let Some(n) = self.review.saved.notes.iter().find(|n| n.id == id && n.path == path)
        {
            view.goto_line(n.side, n.line);
        }
        if let Some((side, line)) = self.review.pending_line.take() {
            if self.review.sub == Sub::Overview {
                view.show_line(side, line);
            } else {
                view.goto_line(side, line);
            }
        }
        view.notes = marks;
        view.font_size = self.settings.editor_font_size;
        view.set_vim(self.settings.vim);
        view.show_blame = false;
        view.ui(ui);
        for req in view.take_requests() {
            match req {
                Request::ShowInMap(id) => {
                    self.show_move(id);
                    return;
                }
                Request::ToggleSpecial => self.settings.special_chars = !self.settings.special_chars,
                Request::AddNote { side, line, task } => {
                    self.review.draft = Some(Draft { path: path.clone(), side, line, kind: if task { NoteKind::Task } else { NoteKind::Comment }, text: String::new(), editing: None, fresh: true });
                }
                Request::ToggleNotes { side, line } => {
                    let ids: Vec<u64> = self.review.notes_in(&path).filter(|n| n.side == side && n.line == line).map(|n| n.id).collect();
                    let all_folded = ids.iter().all(|i| self.review.folded.contains(i));
                    for i in ids {
                        if all_folded {
                            self.review.folded.remove(&i);
                        } else {
                            self.review.folded.insert(i);
                        }
                    }
                }
                _ => {}
            }
        }
        self.note_cards(ui, c, &path);
    }

    /// The notes of the shown lines, as cards under their line.
    fn note_cards(&mut self, ui: &mut Ui, c: &Colors, path: &str) {
        let Some((_, view)) = self.review.view.as_ref() else { return };
        let Some(g) = view.geometry() else { return };
        let mut spots: Vec<(usize, usize)> = self.review.notes_in(path).filter(|n| !self.review.folded.contains(&n.id)).map(|n| (n.side, n.line)).collect();
        if let Some(d) = self.review.draft.as_ref().filter(|d| d.path == path) {
            spots.push((d.side, d.line));
        }
        spots.sort();
        spots.dedup();
        let mut acts = Vec::new();
        let clip = ui.clip_rect().intersect(g.body);
        // cards of nearby lines stack instead of covering each other
        let mut next_y = [f32::NEG_INFINITY; 2];
        for (side, line) in spots {
            let Some(row) = view.line_rect(side, line) else { continue };
            let x = row.left() + g.gutter;
            let width = (g.pane_w - g.gutter - 14.0).clamp(220.0, 520.0);
            let pos = egui::pos2(x, (row.bottom() + 2.0).max(next_y[side.min(1)]));
            if pos.y > clip.bottom() - 30.0 {
                continue;
            }
            let notes: Vec<_> = self.review.notes_in(path).filter(|n| n.side == side && n.line == line && !self.review.folded.contains(&n.id)).cloned().collect();
            let draft_here = self.review.draft.as_ref().is_some_and(|d| d.path == path && d.side == side && d.line == line);
            let shown = egui::Area::new(Id::unique(("review-note", path.to_string(), side, line)))
                .fixed_pos(pos)
                .order(egui::Order::Middle)
                .constrain_to(clip)
                .show(ui.ctx(), |ui| {
                    ui.set_clip_rect(clip);
                    egui::Frame::NONE
                        .fill(c.raised)
                        .stroke(Stroke::new(1.0, c.border))
                        .corner_radius(CornerRadius::same(6))
                        .shadow(egui::epaint::Shadow { offset: [0, 3], blur: 10, spread: 0, color: Color32::from_black_alpha(90) })
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(width);
                            for (i, n) in notes.iter().enumerate() {
                                if i > 0 {
                                    ui.separator();
                                }
                                if self.review.draft.as_ref().is_some_and(|d| d.editing == Some(n.id)) {
                                    continue;
                                }
                                ui.horizontal(|ui| {
                                    let (who, color) = match n.author {
                                        Author::You => ("You", COMMENT),
                                        Author::Assistant => (self.settings.assistant.kind.label(), AI),
                                    };
                                    avatar(ui, if n.author == Author::You { "Y" } else { "A" }, color);
                                    ui.label(RichText::new(who).strong().color(c.fg));
                                    let (kind, kc) = if n.kind == NoteKind::Task { ("TASK", TASK) } else { ("COMMENT", COMMENT) };
                                    chip(ui, kind, kc, c);
                                    if n.resolved {
                                        chip(ui, "RESOLVED", c.added, c);
                                    }
                                });
                                note_text(ui, &mut self.review.markdown, n, c);
                                ui.horizontal(|ui| {
                                    note_buttons(ui, n, &mut acts);
                                    if ui.small_button("Hide").on_hover_text("Fold it into the marker in the gutter (click the marker to show it again)").clicked() {
                                        acts.push(NoteAct::Fold(n.id));
                                    }
                                });
                            }
                            if draft_here && let Some(d) = self.review.draft.as_mut() {
                                if !notes.is_empty() {
                                    ui.separator();
                                }
                                draft_form(ui, d, c, &mut acts);
                            }
                        });
                });
            next_y[side.min(1)] = shown.response.rect.bottom() + 4.0;
        }
        for a in acts {
            self.note_act(a);
        }
    }

    fn note_act(&mut self, act: NoteAct) {
        match act {
            NoteAct::Resolve(id, done) => {
                if let Some(n) = self.review.note_mut(id) {
                    n.resolved = done;
                }
                self.review.save();
            }
            NoteAct::Edit(id) => {
                if let Some(n) = self.review.saved.notes.iter().find(|n| n.id == id) {
                    self.review.draft = Some(Draft { path: n.path.clone(), side: n.side, line: n.line, kind: n.kind, text: n.text.clone(), editing: Some(id), fresh: true });
                }
            }
            NoteAct::Delete(id) => self.review.remove_note(id),
            NoteAct::Fold(id) => {
                self.review.folded.insert(id);
            }
            NoteAct::Cancel => self.review.draft = None,
            NoteAct::Save => {
                let Some(d) = self.review.draft.take() else { return };
                let text = d.text.trim().to_string();
                match d.editing {
                    Some(id) => {
                        if let Some(n) = self.review.note_mut(id) {
                            n.text = text;
                            n.kind = d.kind;
                        }
                        self.review.save();
                    }
                    None => {
                        let lt = self.review.view.as_ref().and_then(|(_, v)| v.line_text(d.side, d.line)).unwrap_or("").to_string();
                        self.review.add_note(&d.path, d.side, d.line, lt, d.kind, Author::You, text);
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ notes

    /// Every comment and task, by file (a flat list of files, or a folder
    /// tree); click one to see it in the diff, or resolve, edit or delete
    /// it right here.
    fn review_notes(&mut self, ui: &mut Ui, c: &Colors, ops: &mut Vec<Op>) {
        let mut toggle_view = false;
        let tree = self.settings.file_view == crate::settings::FileView::Tree;
        {
            let r = &self.review;
            egui::Frame::NONE.inner_margin(Margin { left: 12, right: 8, top: 8, bottom: 4 }).show(ui, |ui| {
                ui.horizontal(|ui| {
                    for f in [Filter::All, Filter::OpenTasks, Filter::Tasks, Filter::Comments] {
                        let n = r.saved.notes.iter().filter(|n| f.keeps(n)).count();
                        if ui.selectable_label(r.filter == f, format!("{}  {n}", f.label())).clicked() {
                            ops.push(Op::Notes(f));
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (icon, tip) = if tree { (Icon::List, "View as List") } else { (Icon::Tree, "View as Tree") };
                        if widgets::icon_button(ui, icon, tip).clicked() {
                            toggle_view = true;
                        }
                    });
                });
            });
        }
        if toggle_view {
            use crate::settings::FileView;
            self.settings.file_view = if tree { FileView::List } else { FileView::Tree };
        }
        // the list reads the review while its open editor writes
        let mut draft = self.review.draft.take();
        let mut md = std::mem::take(&mut self.review.markdown);
        self.notes_list(ui, c, &mut NoteCx { draft: &mut draft, markdown: &mut md }, ops);
        self.review.draft = draft;
        self.review.markdown = md;
    }

    fn notes_list(&mut self, ui: &mut Ui, c: &Colors, cx: &mut NoteCx, ops: &mut Vec<Op>) {
        let tree = self.settings.file_view == crate::settings::FileView::Tree;
        let r = &self.review;
        let mut notes: Vec<&crate::review::Note> = r.saved.notes.iter().filter(|n| r.filter.keeps(n)).collect();
        if notes.is_empty() {
            let what = match r.filter {
                Filter::OpenTasks => "No open tasks.",
                Filter::Tasks => "No tasks yet.",
                Filter::Comments => "No comments yet.",
                Filter::All => "No comments or tasks yet. In the Diff tab, click the + at the left of a line (or right-click it) to add one.",
            };
            placeholder(ui, what);
            return;
        }
        // list: in the order of the file list; tree: by folder
        let order = |p: &str| r.files.iter().position(|f| f.path == p).unwrap_or(usize::MAX);
        if tree {
            notes.sort_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)).then(a.side.cmp(&b.side)).then(a.id.cmp(&b.id)));
        } else {
            notes.sort_by_key(|n| (order(&n.path), n.path.clone(), n.line, n.side, n.id));
        }
        let mut toggles = Vec::new();
        egui::ScrollArea::vertical().id_salt("review-notes").auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if tree {
                self.notes_tree(ui, c, cx, &notes, "", 0, ops, &mut toggles);
            } else {
                let mut i = 0;
                while i < notes.len() {
                    let path = notes[i].path.as_str();
                    let j = notes[i..].iter().position(|n| n.path != path).map_or(notes.len(), |k| i + k);
                    self.notes_file(ui, c, cx, &notes[i..j], 0, false, ops, &mut toggles);
                    i = j;
                }
            }
        });
        for k in toggles {
            if !self.collapsed.remove(&k) {
                self.collapsed.insert(k);
            }
        }
    }

    /// The notes under folder `dir` (sorted by path): its sub-folders, then its files.
    #[allow(clippy::too_many_arguments)]
    fn notes_tree(&self, ui: &mut Ui, c: &Colors, cx: &mut NoteCx, notes: &[&crate::review::Note], dir: &str, depth: usize, ops: &mut Vec<Op>, toggles: &mut Vec<String>) {
        let rest = |p: &'_ str| -> String { if dir.is_empty() { p.to_string() } else { p[dir.len() + 1..].to_string() } };
        let mut subdirs: Vec<String> = notes.iter().filter_map(|n| rest(&n.path).split_once('/').map(|(d, _)| d.to_string())).collect();
        subdirs.dedup();
        for sub in subdirs {
            let full = if dir.is_empty() { sub.clone() } else { format!("{dir}/{sub}") };
            let inside: Vec<&crate::review::Note> = notes.iter().copied().filter(|n| n.path.starts_with(&format!("{full}/"))).collect();
            let key = format!("review-notes:{full}");
            let open = !self.collapsed.contains(&key);
            let label = format!("{sub}  ({})", inside.len());
            if widgets::dir_row(ui, &label, depth, open, None) {
                toggles.push(key);
            }
            if open {
                self.notes_tree(ui, c, cx, &inside, &full, depth + 1, ops, toggles);
            }
        }
        let files: Vec<&crate::review::Note> = notes.iter().copied().filter(|n| !rest(&n.path).contains('/')).collect();
        let mut i = 0;
        while i < files.len() {
            let path = files[i].path.as_str();
            let j = files[i..].iter().position(|n| n.path != path).map_or(files.len(), |k| i + k);
            self.notes_file(ui, c, cx, &files[i..j], depth, true, ops, toggles);
            i = j;
        }
    }

    /// One file's header and its notes (`tree`: indented, folds).
    #[allow(clippy::too_many_arguments)]
    fn notes_file(&self, ui: &mut Ui, c: &Colors, cx: &mut NoteCx, notes: &[&crate::review::Note], depth: usize, tree: bool, ops: &mut Vec<Op>, toggles: &mut Vec<String>) {
        let Some(first) = notes.first() else { return };
        let path = first.path.as_str();
        let key = format!("review-notes-file:{path}");
        let open = !tree || !self.collapsed.contains(&key);
        let indent = depth as f32 * 12.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), if tree { widgets::ROW_H } else { 28.0 }), Sense::click());
        let p = ui.painter_at(rect);
        if tree && resp.hovered() {
            p.rect_filled(rect, 0.0, c.list_hover);
        }
        let mut x = rect.left() + 4.0 + indent;
        if tree {
            paint_icon(&p, egui::Rect::from_center_size(egui::pos2(x + 8.0, rect.center().y), Vec2::splat(16.0)), if open { Icon::ChevronDown } else { Icon::ChevronRight }, c.fg);
            x += 18.0;
        } else {
            x += 8.0;
        }
        let icon = crate::ui::file_icons::for_path(path, c.dark);
        p.text(egui::pos2(x + 8.0, rect.center().y), egui::Align2::CENTER_CENTER, icon.glyph.to_string(), crate::ui::file_icons::font(18.0), icon.color.unwrap_or(c.fg));
        let g = p.text(egui::pos2(x + 20.0, rect.center().y), egui::Align2::LEFT_CENTER, file_name(path), FontId::proportional(13.0), c.fg);
        let mut detail = if tree { String::new() } else { parent(path).to_string() };
        if !self.review.files.iter().any(|f| f.path == path) {
            detail.push_str(if detail.is_empty() { "(no longer changed)" } else { "  (no longer changed)" });
        }
        let open_tasks = notes.iter().filter(|n| n.kind == NoteKind::Task && !n.resolved).count();
        if !detail.is_empty() {
            p.text(egui::pos2(g.right() + 6.0, rect.center().y), egui::Align2::LEFT_CENTER, detail, FontId::proportional(11.5), c.fg_dim);
        }
        let color = if open_tasks > 0 { TASK } else { COMMENT };
        widgets::tinted_badge(&p, egui::pos2(rect.right() - 10.0, rect.center().y), &notes.len().to_string(), color, c);
        if tree && resp.clicked() {
            toggles.push(key);
        }
        if !open {
            return;
        }
        let now = crate::review::now_secs();
        let left = (28 + indent as i32 + if tree { 18 } else { 0 }).min(120) as i8;
        for n in notes {
            let mut acts = Vec::new();
            // the row takes the clicks its buttons don't
            let back = ui.painter().add(egui::Shape::Noop);
            let row = ui.scope_builder(egui::UiBuilder::new().id_salt(("review-note-row", n.id)).sense(Sense::click()), |ui| {
                ui.style_mut().interaction.selectable_labels = false;
                egui::Frame::NONE.inner_margin(Margin { left, right: 12, top: 6, bottom: 6 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.horizontal(|ui| {
                        let (who, color) = match n.author {
                            Author::You => ("You", COMMENT),
                            Author::Assistant => (self.settings.assistant.kind.label(), AI),
                        };
                        avatar(ui, if n.author == Author::You { "Y" } else { "A" }, color);
                        ui.label(RichText::new(who).strong().color(c.fg));
                        let (kind, kc) = if n.kind == NoteKind::Task { ("TASK", TASK) } else { ("COMMENT", COMMENT) };
                        chip(ui, kind, kc, c);
                        if n.resolved {
                            chip(ui, "RESOLVED", c.added, c);
                        }
                        let side = if n.side == 0 { "before" } else { "after" };
                        ui.label(RichText::new(format!("line {} ({side})", n.line + 1)).small().color(c.fg_dim));
                        if n.created > 0 {
                            ui.label(RichText::new(widgets::format_time(n.created, now)).small().color(c.fg_dim));
                        }
                    });
                    if let Some(d) = cx.draft.as_mut().filter(|d| d.editing == Some(n.id)) {
                        draft_form(ui, d, c, &mut acts);
                        return;
                    }
                    note_text(ui, cx.markdown, n, c);
                    if !n.line_text.trim().is_empty() {
                        ui.add(egui::Label::new(RichText::new(n.line_text.trim()).family(egui::FontFamily::Monospace).size(11.5).color(c.fg_dim)).truncate());
                    }
                    ui.horizontal(|ui| note_buttons(ui, n, &mut acts));
                });
            });
            ops.extend(acts.into_iter().map(Op::Note));
            let rect = row.response.rect;
            let resp = row.response.on_hover_text("Show it in the diff");
            if resp.hovered() {
                ui.painter().set(back, egui::Shape::rect_filled(rect, 0.0, c.list_hover.gamma_multiply(0.5)));
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let bar = if n.kind == NoteKind::Task && !n.resolved { TASK } else if n.resolved { c.fg_dim } else { COMMENT };
            let bx = rect.left() + left as f32 - 14.0;
            ui.painter().rect_filled(egui::Rect::from_min_size(egui::pos2(bx, rect.top() + 6.0), Vec2::new(3.0, rect.height() - 12.0)), 1.0, bar);
            if resp.clicked() {
                ops.push(Op::Jump(n.id));
            }
        }
        ui.add_space(4.0);
    }

    // ------------------------------------------------------------ chat

    fn chat_ui(&mut self, ui: &mut Ui, c: &Colors, ops: &mut Vec<Op>) {
        ui.spacing_mut().item_spacing.y = 4.0;
        let kind = self.settings.assistant.kind.label();
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("✦ AI Review · {kind}")).strong().color(c.fg));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("×").on_hover_text("Close the chat").clicked() {
                    self.review.chat_open = false;
                }
                if ui.add_enabled(!self.review.chat.busy(), egui::Button::new("New").small()).on_hover_text("Start the conversation over").clicked() {
                    self.review.chat.clear();
                }
            });
        });
        ui.add_space(4.0);
        // the input at the bottom, the conversation above it
        egui::Panel::bottom("review-chat-input").frame(egui::Frame::NONE).show(ui, |ui| {
            ui.add_space(6.0);
            let busy = self.review.chat.busy();
            let edit = ui.add(egui::TextEdit::multiline(&mut self.review.chat.input).hint_text(format!("Ask {kind} about the changes…")).desired_rows(3).desired_width(f32::INFINITY));
            let enter = edit.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command);
            ui.horizontal(|ui| {
                let can = !busy && !self.review.chat.input.trim().is_empty();
                if ui.add_enabled(can, egui::Button::new(RichText::new("Send").color(Color32::WHITE)).fill(c.focus)).clicked() || (enter && can) {
                    ops.push(Op::Send);
                }
                if ui.add_enabled(!busy, egui::Button::new("Summarize")).on_hover_text("Ask for a short summary of the branch").clicked() {
                    self.review.chat.input = "Summarize what this branch changes, in a few bullet points.".into();
                    ops.push(Op::Send);
                }
                ui.label(RichText::new("Ctrl+Enter").small().color(c.fg_dim));
            });
        });
        egui::ScrollArea::vertical().id_salt("review-chat-scroll").auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
            if self.review.chat.messages.is_empty() {
                ui.label(RichText::new(format!("{kind} reads the branch's diff with git, and your comments and tasks. Ask it to review, or press AI Review to start.")).color(c.fg_dim));
            }
            for m in &self.review.chat.messages {
                let (who, color) = match m.role {
                    Role::You => ("You", COMMENT),
                    Role::Assistant => (kind, AI),
                    Role::Error => ("Error", c.deleted),
                };
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    avatar(ui, if m.role == Role::You { "Y" } else { "A" }, color);
                    ui.label(RichText::new(who).strong().color(color));
                });
                if m.role == Role::Assistant {
                    markdown(ui, &mut self.review.markdown, &m.text);
                } else {
                    ui.add(egui::Label::new(RichText::new(&m.text).color(c.fg)).wrap().selectable(true));
                }
                for (i,loc) in m.evidence.iter().enumerate() {
                    let tag = format!("[E{}]",i+1);
                    if m.text.contains(&tag) && ui.link(format!("{tag} {}",loc.label())).clicked() {
                        ops.push(Op::Source(loc.clone()));
                    }
                }
                // the comments it left on the diff (those not deleted since)
                let left: Vec<_> = m.notes.iter().filter_map(|&(id, task)| Some((self.review.saved.notes.iter().find(|n| n.id == id)?, task))).collect();
                if !left.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("{} inline comment{} added to the diff", left.len(), if left.len() == 1 { "" } else { "s" })).strong().color(c.fg));
                }
                for (n, task) in left {
                    ui.horizontal(|ui| {
                        if ui.link(format!("{}:{}", file_name(&n.path), n.line + 1)).on_hover_text(&n.text).clicked() {
                            ops.push(Op::Jump(n.id));
                        }
                        if task && n.kind == NoteKind::Comment && !n.resolved && ui.small_button("Make it a task").on_hover_text(format!("{kind} would fix this before merging. A task holds back Merge until it's resolved")).clicked() {
                            ops.push(Op::MakeTask(n.id));
                        }
                    });
                }
            }
            let ready = self.review.source().is_some_and(|s| self.analyses.ready(s).is_some());
            for (i, s) in self.review.chat.suggestions.iter().enumerate() {
                ui.separator();
                markdown(ui, &mut self.review.markdown, &s.text);
                ui.small(if ready { format!("Not in the diff: {}:{} isn't a line of this branch", s.path, s.line) } else { "Waiting for the diff…".into() });
                if ui.small_button("Dismiss").clicked() {
                    ops.push(Op::Dismiss(i));
                }
            }
            if self.review.chat.busy() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(format!("{kind} is reviewing…")).color(c.fg_dim));
                });
            }
        });
    }
}

/// Commits with their messages' bodies, as a table. Returns the one clicked.
pub fn commits_table(ui: &mut Ui, commits: &[(Commit, String)], forge: &Forge, total: usize) -> Option<git2::Oid> {
    let c = Colors::of(ui);
    let mut clicked = None;
    let now = crate::review::now_secs();
    egui::ScrollArea::vertical().id_salt("commits-table").auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        // column header
        let (hr, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
        let cols = columns(hr);
        let p = ui.painter_at(hr);
        for (x, label) in [(cols[1], "Commit"), (cols[2], "Title"), (cols[3], "Description"), (cols[4], "Author"), (cols[5], "Date")] {
            p.text(egui::pos2(x, hr.center().y), egui::Align2::LEFT_CENTER, label, FontId::proportional(11.5), c.fg_dim);
        }
        p.line_segment([hr.left_bottom(), hr.right_bottom()], Stroke::new(1.0, c.border));
        for (commit, body) in commits {
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::click());
            let p = ui.painter_at(rect);
            if resp.hovered() {
                p.rect_filled(widgets::row_shape(rect), 6.0, c.list_hover);
            }
            let cols = columns(rect);
            let y = rect.center().y;
            p.circle_stroke(egui::pos2(cols[0] + 8.0, y), 5.0, Stroke::new(1.5, c.accent));
            p.text(egui::pos2(cols[1], y), egui::Align2::LEFT_CENTER, &commit.id.to_string()[..7], FontId::monospace(12.0), c.fg_dim);
            let clip = |a: f32, b: f32| p.with_clip_rect(egui::Rect::from_min_max(egui::pos2(a, rect.top()), egui::pos2(b - 12.0, rect.bottom())));
            let title = clip(cols[2], cols[3]);
            let mut tx = cols[2];
            if let Some(pr) = forge.link(commit.id, &commit.summary) {
                tx += widgets::pr_chip(ui, &title, egui::pos2(tx, y), &pr, commit.id) + 6.0;
            }
            title.text(egui::pos2(tx, y), egui::Align2::LEFT_CENTER, &commit.summary, FontId::proportional(13.0), c.fg);
            let desc = body.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            clip(cols[3], cols[4]).text(egui::pos2(cols[3], y), egui::Align2::LEFT_CENTER, desc, FontId::proportional(12.5), c.fg_dim);
            widgets::avatar(&p, egui::pos2(cols[4] + 9.0, y), 9.0, &commit.author, &commit.email);
            clip(cols[4], cols[5]).text(egui::pos2(cols[4] + 25.0, y), egui::Align2::LEFT_CENTER, &commit.author, FontId::proportional(12.5), c.fg_dim);
            p.text(egui::pos2(cols[5], y), egui::Align2::LEFT_CENTER, widgets::format_time(commit.time, now), FontId::proportional(12.5), c.fg_dim);
            p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, c.border.gamma_multiply(0.5)));
            let resp = if body.is_empty() { resp } else { resp.on_hover_text(format!("{}\n\n{body}", commit.summary)) };
            if resp.clicked() {
                clicked = Some(commit.id);
            }
        }
        if total > commits.len() {
            ui.add_space(8.0);
            ui.label(RichText::new(format!("  …and {} more", total - commits.len())).color(c.fg_dim));
        }
    });
    clicked
}

/// The same commits as a narrow list, beside the `picked` one. Returns the
/// one clicked.
pub fn commit_list(ui: &mut Ui, commits: &[(Commit, String)], forge: &Forge, picked: git2::Oid) -> Option<git2::Oid> {
    let now = crate::review::now_secs();
    let mut clicked = None;
    pane_title(ui, "Commits", |_| {});
    egui::ScrollArea::vertical().id_salt("commit-list").auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (commit, _) in commits {
            if widgets::commit_row(ui, commit, forge.link(commit.id, &commit.summary).as_ref(), now, commit.id == picked).clicked() {
                clicked = Some(commit.id);
            }
        }
    });
    clicked
}

/// x of each column of the Commits table: dot, hash, title, description, author, date.
fn columns(r: egui::Rect) -> [f32; 6] {
    let w = r.width();
    let x = r.left() + 10.0;
    [x, x + 24.0, x + 100.0, x + 100.0 + (w * 0.34).max(160.0), r.right() - 290.0, r.right() - 130.0]
}

/// A small rounded label.
fn chip(ui: &mut Ui, text: &str, color: Color32, c: &Colors) -> egui::Response {
    let color = match color {
        TASK if !c.dark => c.modified,
        COMMENT if !c.dark => c.ref_branch,
        _ => color,
    };
    let font = FontId::proportional(11.0);
    let g = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 12.0, 18.0), Sense::hover());
    ui.painter().rect_filled(r, 9.0, color.gamma_multiply(if c.dark { 0.18 } else { 0.14 }));
    ui.painter().galley(egui::pos2(r.left() + 6.0, r.center().y - g.size().y / 2.0), g, color);
    resp
}

fn avatar(ui: &mut Ui, letter: &str, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 9.0, color);
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, letter, FontId::proportional(11.0), Color32::BLACK);
}

pub fn tab_button(ui: &mut Ui, label: &str, active: bool, c: &Colors) -> egui::Response {
    let font = if active { bold(13.0) } else { FontId::proportional(13.0) };
    let color = if active { c.fg } else { c.fg_dim };
    let g = ui.painter().layout_no_wrap(label.to_string(), font, color);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 16.0, 26.0), Sense::click());
    if resp.hovered() && !active {
        ui.painter().rect_filled(r, 4.0, c.list_hover);
    }
    ui.painter().galley(egui::pos2(r.left() + 8.0, r.center().y - g.size().y / 2.0), g, color);
    if active {
        ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(r.left() + 4.0, r.bottom() - 2.0), egui::pos2(r.right() - 4.0, r.bottom())), 1.0, c.accent);
    }
    resp
}

/// What drawing the Notes tab's rows changes.
struct NoteCx<'a> {
    draft: &'a mut Option<Draft>,
    markdown: &'a mut egui_commonmark::CommonMarkCache,
}

/// A note's text; the assistant writes Markdown.
fn note_text(ui: &mut Ui, cache: &mut egui_commonmark::CommonMarkCache, n: &crate::review::Note, c: &Colors) {
    if n.author == Author::Assistant {
        ui.scope(|ui| {
            ui.multiply_opacity(if n.resolved { 0.6 } else { 1.0 });
            markdown(ui, cache, &n.text);
        });
        return;
    }
    let text = RichText::new(&n.text).color(if n.resolved { c.fg_dim } else { c.fg });
    ui.add(egui::Label::new(if n.resolved { text.strikethrough() } else { text }).wrap());
}

fn note_buttons(ui: &mut Ui, n: &crate::review::Note, acts: &mut Vec<NoteAct>) {
    ui.spacing_mut().item_spacing.x = 4.0;
    let mut done = n.resolved;
    let tip = if n.kind == NoteKind::Task { "Done: it no longer holds back Merge" } else { "Dealt with: close it, but keep it" };
    if ui.checkbox(&mut done, "Resolved").on_hover_text(tip).changed() {
        acts.push(NoteAct::Resolve(n.id, done));
    }
    if ui.small_button("Edit").clicked() {
        acts.push(NoteAct::Edit(n.id));
    }
    if ui.small_button("Delete").clicked() {
        acts.push(NoteAct::Delete(n.id));
    }
}

/// A note being written or edited.
fn draft_form(ui: &mut Ui, d: &mut Draft, c: &Colors, acts: &mut Vec<NoteAct>) {
    ui.horizontal(|ui| {
        ui.radio_value(&mut d.kind, NoteKind::Comment, "Comment");
        ui.radio_value(&mut d.kind, NoteKind::Task, "Task").on_hover_text("Something to do before merging; it holds back Merge until resolved");
    });
    let hint = if d.kind == NoteKind::Task { "What needs doing here?" } else { "Leave a comment" };
    let edit = ui.add(egui::TextEdit::multiline(&mut d.text).hint_text(hint).desired_rows(3).desired_width(f32::INFINITY));
    if std::mem::take(&mut d.fresh) {
        edit.request_focus();
    }
    let (save, cancel) = ui.input(|i| (i.key_pressed(egui::Key::Enter) && i.modifiers.command, i.key_pressed(egui::Key::Escape)));
    ui.horizontal(|ui| {
        let label = if d.editing.is_some() { "Save" } else if d.kind == NoteKind::Task { "Add Task" } else { "Add Comment" };
        let filled = !d.text.trim().is_empty();
        if ui.add_enabled(filled, egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(c.focus)).clicked() || (save && filled) {
            acts.push(NoteAct::Save);
        }
        if ui.button("Cancel").clicked() || cancel {
            acts.push(NoteAct::Cancel);
        }
        ui.label(RichText::new("Ctrl+Enter / Esc").small().color(c.fg_dim));
    });
}

/// Markdown as it reads: headings, lists, tables, code. Pictures aren't
/// loaded.
fn markdown(ui: &mut Ui, cache: &mut egui_commonmark::CommonMarkCache, text: &str) {
    // two answers can say the same, and what's drawn is told apart by its id
    let id = ui.next_auto_id();
    ui.push_id(id, |ui| {
        // bold is only a stronger colour there: set it off from the rest
        let (dark, w) = (ui.visuals().dark_mode, &mut ui.visuals_mut().widgets);
        w.noninteractive.fg_stroke.color = w.noninteractive.fg_stroke.color.gamma_multiply(0.82);
        w.active.fg_stroke.color = if dark { Color32::WHITE } else { Color32::BLACK };
        egui_commonmark::CommonMarkViewer::new().show(ui, cache, text)
    });
}
