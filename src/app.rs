//! The window: the selection's files on the left (stashes too), the commit
//! graph on top with a "Local changes" entry, the tree-diff view below.

use std::collections::HashMap;
use std::time::Duration;

use eframe::egui::{self, Color32, Pos2, RichText, Sense, Stroke, Vec2};
use git2::Oid;

use crate::buffer::{Buffer, Lines};
use crate::diff::analysis::{Analyses, Source, State};
use crate::diff::view::{DiffKind, DiffView, Request};
use crate::graph;
use crate::repo::{ChangedFile, Commit, LocalStatus, Repo, Stash, Version};

const ROW_H: f32 = 22.0;
const LANE_W: f32 = 14.0;
const HISTORY_LIMIT: usize = 5000;
/// re-run tree-diff this long after the last keystroke
const REANALYSE_AFTER: Duration = Duration::from_millis(200);

const LANE_COLORS: [Color32; 6] = [
    Color32::from_rgb(0x4e, 0x9a, 0xf0),
    Color32::from_rgb(0xe0, 0x8a, 0x3c),
    Color32::from_rgb(0x5c, 0xb8, 0x6a),
    Color32::from_rgb(0xc0, 0x6c, 0xd8),
    Color32::from_rgb(0xd8, 0x5a, 0x5a),
    Color32::from_rgb(0x3c, 0xb8, 0xb0),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
    Local,
    Commit(Oid),
}

/// A file of the selection, and which diff of it to show.
#[derive(Clone, PartialEq, Eq)]
struct FileSel {
    source: Source,
    path: String,
}

pub struct App {
    repo: Repo,
    commits: Vec<Commit>,
    rows: Vec<graph::Row>,
    stashes: Vec<Stash>,
    status: LocalStatus,
    selected: Option<Selection>,
    /// files of the selected commit
    files: Vec<ChangedFile>,
    file: Option<FileSel>,
    analyses: Analyses,
    diff: Option<(FileSel, DiffView)>,
    /// unsaved working-tree buffers of files not on screen
    parked: HashMap<String, Buffer>,
    error: Option<String>,
    window_focused: bool,
    shot: Option<crate::devshot::Shot>,
}

impl App {
    pub fn new(repo: Repo) -> Self {
        let analyses = Analyses::new(repo.git_dir());
        let mut app = Self {
            repo,
            commits: Vec::new(),
            rows: Vec::new(),
            stashes: Vec::new(),
            status: LocalStatus::default(),
            selected: None,
            files: Vec::new(),
            file: None,
            analyses,
            diff: None,
            parked: HashMap::new(),
            error: None,
            window_focused: true,
            shot: crate::devshot::Shot::from_env(),
        };
        app.reload();
        if let Some((commit, file)) = app.shot.as_ref().map(|s| (s.commit.clone(), s.file.clone())) {
            if commit == "local" {
                app.select(Selection::Local);
                if let Some(f) = file {
                    let (source, path) = match f.strip_prefix("staged:") {
                        Some(p) => (Source::Staged, p.to_string()),
                        None => (Source::Unstaged, f),
                    };
                    app.file = Some(FileSel { source, path });
                }
            } else {
                match app.repo.resolve(&commit) {
                    Ok(id) => {
                        app.select(Selection::Commit(id));
                        if let Some(path) = file {
                            app.file = Some(FileSel { source: Source::Commit(id), path });
                        }
                    }
                    Err(e) => app.error = Some(e.to_string()),
                }
            }
        }
        app
    }

    fn reload(&mut self) {
        let result = (|| -> anyhow::Result<()> {
            self.commits = self.repo.commits(HISTORY_LIMIT)?;
            let input: Vec<_> = self.commits.iter().map(|c| (c.id, c.parents.clone())).collect();
            self.rows = graph::layout(&input);
            self.stashes = self.repo.stashes()?;
            self.status = self.repo.status()?;
            Ok(())
        })();
        self.error = result.err().map(|e| e.to_string());
    }

    fn select(&mut self, sel: Selection) {
        if self.selected == Some(sel) {
            return;
        }
        self.selected = Some(sel);
        match sel {
            Selection::Local => {
                self.refresh_local();
                let first = self.status.unstaged.first().map(|f| (Source::Unstaged, f)).or(self.status.staged.first().map(|f| (Source::Staged, f)));
                self.file = first.map(|(source, f)| FileSel { source, path: f.path.clone() });
            }
            Selection::Commit(id) => match self.repo.changed_files(id) {
                Ok(files) => {
                    self.file = files.first().map(|f| FileSel { source: Source::Commit(id), path: f.path.clone() });
                    self.files = files;
                }
                Err(e) => self.error = Some(e.to_string()),
            },
        }
    }

    /// Unsaved working-tree text, for analyses of local changes.
    fn overrides(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self.parked.iter().filter(|(_, b)| b.dirty()).map(|(p, b)| (p.clone(), b.text())).collect();
        if let Some((sel, d)) = &self.diff
            && d.kind == DiffKind::Unstaged
            && d.dirty()
        {
            out.push((sel.path.clone(), d.text()));
        }
        out
    }

    /// Git state changed (staged, saved, or changed outside): re-read the
    /// status and re-analyse local changes.
    fn refresh_local(&mut self) {
        match self.repo.status() {
            Ok(s) => self.status = s,
            Err(e) => self.error = Some(e.to_string()),
        }
        let overrides = self.overrides();
        if let Some((_, d)) = &mut self.diff
            && d.kind == DiffKind::Unstaged
        {
            d.requested_version = Some(d.version());
        }
        self.analyses.request(Source::Staged, Vec::new(), || {});
        self.analyses.request(Source::Unstaged, overrides, || {});
    }

    fn close_diff(&mut self) {
        if let Some((sel, d)) = self.diff.take()
            && let Some(buf) = d.into_buffer()
            && buf.dirty()
        {
            self.parked.insert(sel.path, buf);
        }
    }

    /// The working-tree file as an editable buffer (unsaved edits first).
    fn worktree_buffer(&mut self, path: &str) -> Option<Buffer> {
        if let Some(b) = self.parked.remove(path) {
            return Some(b);
        }
        let full = self.repo.workdir()?.join(path);
        let text = std::fs::read_to_string(full).ok()?;
        Some(Buffer::new(Lines::split(&text), false))
    }

    /// Carries out what the diff view asked for.
    fn handle(&mut self, requests: Vec<Request>) {
        let Some((sel, _)) = &self.diff else { return };
        let path = sel.path.clone();
        for r in requests {
            let result = match r {
                Request::Save => self.save(),
                Request::Stage { o, lines, old_count } => (|| {
                    let index = self.repo.read(Version::Index, &path)?;
                    if index.lines.len() != old_count {
                        anyhow::bail!("the index changed since the diff was computed; refreshed, try again");
                    }
                    self.repo.write_index(&path, &index.splice(o[0], o[1], &lines).join())
                })(),
                Request::Unstage { n, lines, new_count } => (|| {
                    let index = self.repo.read(Version::Index, &path)?;
                    if index.lines.len() != new_count {
                        anyhow::bail!("the index changed since the diff was computed; refreshed, try again");
                    }
                    self.repo.write_index(&path, &index.splice(n[0], n[1], &lines).join())
                })(),
            };
            if let Err(e) = result
                && let Some((_, d)) = &mut self.diff
            {
                d.set_message(format!("{e:#}"));
            }
            self.refresh_local();
        }
    }

    fn save(&mut self) -> anyhow::Result<()> {
        let Some((sel, d)) = &mut self.diff else { return Ok(()) };
        let full = self.repo.workdir().ok_or_else(|| anyhow::anyhow!("no working tree"))?.join(&sel.path);
        std::fs::write(&full, d.text())?;
        d.mark_saved();
        d.set_message(format!("written {}", sel.path));
        Ok(())
    }

    // ------------------------------------------------------------ panels

    fn diff_ui(&mut self, ui: &mut egui::Ui) {
        let Some(sel) = self.file.clone() else {
            ui.centered_and_justified(|ui| ui.weak("Select a commit, a stash or local changes"));
            return;
        };
        if self.diff.as_ref().is_some_and(|(s, _)| *s != sel) {
            self.close_diff();
        }
        if self.diff.is_none() {
            let ctx = ui.ctx().clone();
            let views = match self.analyses.get(sel.source, move || ctx.request_repaint()) {
                State::Running => {
                    ui.centered_and_justified(|ui| ui.spinner());
                    return;
                }
                State::Failed(e) => {
                    let e = format!("tree-diff failed: {e}");
                    ui.colored_label(ui.visuals().error_fg_color, e);
                    return;
                }
                State::Ready(v) => v.clone(),
            };
            let Some(idx) = views.find(&sel.path) else {
                let what = match sel.source {
                    Source::Staged => "No staged changes in",
                    Source::Unstaged => "No unstaged changes in",
                    Source::Commit(_) => "No tree-diff view for",
                };
                ui.centered_and_justified(|ui| ui.weak(format!("{what} {} (or a binary file)", sel.path)));
                return;
            };
            let (kind, worktree) = match sel.source {
                Source::Commit(_) => (DiffKind::Commit, None),
                Source::Staged => (DiffKind::Staged, None),
                Source::Unstaged => (DiffKind::Unstaged, self.worktree_buffer(&sel.path)),
            };
            self.diff = Some((sel.clone(), DiffView::new(views, idx, kind, worktree)));
        }

        let (_, d) = self.diff.as_mut().unwrap();
        d.ui(ui);
        let requests = d.take_requests();
        if !requests.is_empty() {
            self.handle(requests);
        }

        // re-run tree-diff on the unsaved text once typing pauses
        if let Some((_, d)) = &mut self.diff
            && d.kind == DiffKind::Unstaged
            && !d.analysed()
            && d.requested_version != Some(d.version())
        {
            let waited = d.edited_at.map_or(REANALYSE_AFTER, |t| t.elapsed());
            if waited >= REANALYSE_AFTER {
                d.requested_version = Some(d.version());
                let overrides = self.overrides();
                let ctx = ui.ctx().clone();
                self.analyses.request(Source::Unstaged, overrides, move || ctx.request_repaint());
            } else {
                ui.ctx().request_repaint_after(REANALYSE_AFTER - waited);
            }
        }
    }

    fn side_ui(&mut self, ui: &mut egui::Ui) {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        if let Some(e) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        match self.selected {
            Some(Selection::Local) => self.local_files_ui(ui),
            Some(Selection::Commit(id)) => {
                ui.heading("Files");
                egui::ScrollArea::vertical().id_salt("commit-files").max_height(ui.available_height() * 0.7).show(ui, |ui| {
                    let mut pick = None;
                    for f in &self.files {
                        let label = RichText::new(format!("{}  {}", f.status, f.path)).monospace();
                        let selected = self.file.as_ref().is_some_and(|s| s.path == f.path);
                        if ui.selectable_label(selected, label).clicked() {
                            pick = Some(FileSel { source: Source::Commit(id), path: f.path.clone() });
                        }
                    }
                    if pick.is_some() {
                        self.file = pick;
                    }
                });
            }
            None => {
                ui.weak("Select a commit, a stash or local changes");
            }
        }

        ui.add_space(8.0);
        ui.separator();
        ui.heading("Stashes");
        if self.stashes.is_empty() {
            ui.weak("No stashes");
        }
        let mut clicked = None;
        for s in &self.stashes {
            let label = format!("stash@{{{}}}  {}", s.index, s.message);
            if ui.selectable_label(self.selected == Some(Selection::Commit(s.id)), label).clicked() {
                clicked = Some(s.id);
            }
        }
        if let Some(id) = clicked {
            self.select(Selection::Commit(id));
        }
    }

    fn local_files_ui(&mut self, ui: &mut egui::Ui) {
        enum Op {
            Stage(String),
            Unstage(String),
            StageAll,
            UnstageAll,
        }
        let mut op = None;
        let mut pick = None;
        let dirty: Vec<String> = self.overrides().into_iter().map(|(p, _)| p).collect();
        let sections = [
            (Source::Staged, "Staged", &self.status.staged, "−", "Unstage all"),
            (Source::Unstaged, "Unstaged", &self.status.unstaged, "+", "Stage all"),
        ];
        egui::ScrollArea::vertical().id_salt("local-files").max_height(ui.available_height() * 0.7).show(ui, |ui| {
            for (source, title, files, button, all) in sections {
                ui.horizontal(|ui| {
                    ui.strong(format!("{title} ({})", files.len()));
                    if !files.is_empty() && ui.small_button(all).clicked() {
                        op = Some(if source == Source::Staged { Op::UnstageAll } else { Op::StageAll });
                    }
                });
                for f in files {
                    ui.horizontal(|ui| {
                        let tip = if source == Source::Staged { "Unstage file" } else { "Stage file" };
                        if ui.small_button(button).on_hover_text(tip).clicked() {
                            op = Some(if source == Source::Staged { Op::Unstage(f.path.clone()) } else { Op::Stage(f.path.clone()) });
                        }
                        let unsaved = if source == Source::Unstaged && dirty.contains(&f.path) { " ●" } else { "" };
                        let label = RichText::new(format!("{}  {}{unsaved}", f.status, f.path)).monospace();
                        let selected = self.file.as_ref().is_some_and(|s| s.source == source && s.path == f.path);
                        if ui.selectable_label(selected, label).clicked() {
                            pick = Some(FileSel { source, path: f.path.clone() });
                        }
                    });
                }
                ui.add_space(6.0);
            }
        });
        if pick.is_some() {
            self.file = pick;
        }
        if let Some(op) = op {
            let result = match op {
                Op::Stage(p) => self.repo.stage_file(&p),
                Op::Unstage(p) => self.repo.unstage_files(&[&p]),
                Op::StageAll => self.status.unstaged.iter().try_for_each(|f| self.repo.stage_file(&f.path)),
                Op::UnstageAll => {
                    let paths: Vec<&str> = self.status.staged.iter().map(|f| f.path.as_str()).collect();
                    self.repo.unstage_files(&paths)
                }
            };
            self.error = result.err().map(|e| e.to_string());
            self.refresh_local();
        }
    }

    fn graph_ui(&mut self, ui: &mut egui::Ui) {
        // local changes: pinned above the history
        let (staged, unstaged) = (self.status.staged.len(), self.status.unstaged.len());
        let label = if staged + unstaged == 0 {
            "Local changes: working tree clean".to_string()
        } else {
            format!("Local changes: {staged} staged, {unstaged} unstaged")
        };
        let selected = self.selected == Some(Selection::Local);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
        let painter = ui.painter_at(rect);
        if selected {
            painter.rect_filled(rect, 0.0, ui.visuals().selection.bg_fill);
        } else if resp.hovered() {
            painter.rect_filled(rect, 0.0, ui.visuals().widgets.hovered.weak_bg_fill);
        }
        let mid = rect.center().y;
        painter.circle_stroke(Pos2::new(rect.left() + 8.0, mid), 4.0, Stroke::new(1.5, LANE_COLORS[0]));
        let width = self.rows.iter().map(|r| r.width).max().unwrap_or(1) as f32 * LANE_W + 8.0;
        painter.text(Pos2::new(rect.left() + width, mid), egui::Align2::LEFT_CENTER, label, egui::TextStyle::Body.resolve(ui.style()), ui.visuals().strong_text_color());
        if resp.clicked() {
            self.select(Selection::Local);
        }

        let mut clicked = None;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, ROW_H, self.commits.len(), |ui, range| {
            for i in range {
                let (c, row) = (&self.commits[i], &self.rows[i]);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
                let painter = ui.painter_at(rect);
                if self.selected == Some(Selection::Commit(c.id)) {
                    painter.rect_filled(rect, 0.0, ui.visuals().selection.bg_fill);
                } else if resp.hovered() {
                    painter.rect_filled(rect, 0.0, ui.visuals().widgets.hovered.weak_bg_fill);
                }
                let x = |lane: usize| rect.left() + 8.0 + lane as f32 * LANE_W;
                let (top, mid, bottom) = (rect.top(), rect.center().y, rect.bottom());
                let color = |lane: usize| LANE_COLORS[lane % LANE_COLORS.len()];
                for &(a, b) in &row.edges_in {
                    painter.line_segment([Pos2::new(x(a), top), Pos2::new(x(b), mid)], Stroke::new(1.5, color(a)));
                }
                for &(a, b) in &row.edges_out {
                    painter.line_segment([Pos2::new(x(a), mid), Pos2::new(x(b), bottom)], Stroke::new(1.5, color(b)));
                }
                painter.circle_filled(Pos2::new(x(row.lane), mid), 4.0, color(row.lane));

                let text_x = rect.left() + width;
                let font = egui::TextStyle::Body.resolve(ui.style());
                let fg = ui.visuals().text_color();
                let weak = ui.visuals().weak_text_color();
                let id = c.id.to_string();
                painter.text(Pos2::new(text_x, mid), egui::Align2::LEFT_CENTER, &id[..8], egui::TextStyle::Monospace.resolve(ui.style()), weak);
                painter.text(Pos2::new(text_x + 80.0, mid), egui::Align2::LEFT_CENTER, &c.summary, font.clone(), fg);
                painter.text(Pos2::new(rect.right() - 8.0, mid), egui::Align2::RIGHT_CENTER, &c.author, font, weak);
                if resp.clicked() {
                    clicked = Some(c.id);
                }
            }
        });
        if let Some(id) = clicked {
            self.select(Selection::Commit(id));
        }
    }

    /// Back from the terminal: pick up commits, stashes and file changes.
    fn on_window_focus(&mut self) {
        self.reload();
        if self.selected == Some(Selection::Local) {
            // a clean working-tree view reloads from disk; unsaved edits are kept
            if self.diff.as_ref().is_some_and(|(_, d)| d.kind != DiffKind::Commit && !d.dirty()) {
                self.diff = None;
            }
            self.refresh_local();
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        for source in self.analyses.poll() {
            if let Some((sel, d)) = &mut self.diff
                && sel.source == source
                && let State::Ready(views) = self.analyses.get(source, || {})
                && !d.refresh(views.clone())
            {
                self.close_diff();
            }
        }
        let focused = ui.ctx().input(|i| i.focused);
        if focused && !self.window_focused {
            self.on_window_focus();
        }
        self.window_focused = focused;
        // F5, not a letter: letters belong to the diff view's Vim keys
        if ui.ctx().input(|i| i.key_pressed(egui::Key::F5)) {
            self.close_diff();
            self.analyses.clear();
            self.reload();
            if self.selected == Some(Selection::Local) {
                self.refresh_local();
            }
        }

        egui::Panel::left("side").default_size(300.0).resizable(true).show(ui, |ui| self.side_ui(ui));
        egui::Panel::top("graph").default_size(240.0).resizable(true).show(ui, |ui| self.graph_ui(ui));
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.diff_ui(ui));
        if let Some(shot) = &mut self.shot {
            shot.frame(ui.ctx(), self.diff.as_mut().map(|(_, d)| d));
        }
    }
}
