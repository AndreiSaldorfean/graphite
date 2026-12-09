//! The window: an activity bar, dockable panes (source control, graph,
//! stashes, diff, settings) and a status bar, like VS Code's workbench.
//! This file holds the state and the git side; `ui::panes` draws the panes.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use eframe::egui::{self, Id, WidgetText};
use egui_dock::{DockArea, DockState, NodeIndex, NodePath, SurfaceIndex, TabViewer};
use git2::Oid;
use serde::{Deserialize, Serialize};

use crate::buffer::{Buffer, Lines};
use crate::diff::analysis::{Analyses, Source, State as Analysis};
use crate::diff::view::{DiffKind, DiffView, Request};
use crate::graph;
use crate::repo::{ChangedFile, Commit, LocalStatus, Ref, Repo, Stash, Version};
use crate::settings::{FileView, Fonts, Settings, Theme};
use crate::ui::theme;

const HISTORY_LIMIT: usize = 5000;
/// re-run tree-diff this long after the last keystroke
const REANALYSE_AFTER: Duration = Duration::from_millis(200);

/// The dockable panes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum Tab {
    Changes,
    /// the files of the commit (or stash) picked in the graph
    Commit,
    Graph,
    Stashes,
    Diff,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Selection {
    Local,
    Commit(Oid),
}

/// A file of the selection, and which diff of it to show.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FileSel {
    pub source: Source,
    pub path: String,
}

pub struct State {
    pub repo: Repo,
    pub branch: String,
    pub commits: Vec<Commit>,
    pub rows: Vec<graph::Row>,
    pub refs: HashMap<Oid, Vec<Ref>>,
    pub stashes: Vec<Stash>,
    pub status: LocalStatus,
    /// what the graph highlights
    pub selected: Option<Selection>,
    /// the commit or stash the Commit pane shows (stays when local changes
    /// are picked again)
    pub commit: Option<Oid>,
    /// the Commit pane's files in the order shown
    pub commit_order: Vec<FileSel>,
    /// files of the selected commit
    pub files: Vec<ChangedFile>,
    pub file: Option<FileSel>,
    pub analyses: Analyses,
    pub diff: Option<(FileSel, DiffView)>,
    /// unsaved working-tree buffers of files not on screen
    pub parked: HashMap<String, Buffer>,
    pub error: Option<String>,
    pub settings: Settings,
    pub fonts: Option<Fonts>,
    /// collapsed sections and tree folders
    pub collapsed: HashSet<String>,
    /// files in the order shown, for keyboard navigation
    pub order: Vec<FileSel>,
    /// selected files (Ctrl / Shift + click); `file` is the one shown
    pub picked: HashSet<FileSel>,
    /// files waiting for "discard?" to be confirmed
    pub confirm_discard: Option<Vec<FileSel>>,
    /// an amend waiting to be confirmed
    pub confirm_amend: Option<crate::repo::AmendPlan>,
    /// select this row of `order` once the lists are drawn again
    pub pending_row: Option<usize>,
    /// the graph shows only what this revision (branch, tag, commit) reaches
    pub graph_focus: Option<String>,
    /// the branch picker's search text
    pub focus_query: String,
    /// why the focus was dropped (the branch went away)
    pub focus_notice: Option<String>,
    /// open the picker on the first frame (screenshots)
    pub open_picker: bool,
    /// a pane to bring to the front after this frame
    pub show: Option<Tab>,
    pub reset_layout: bool,
    window_focused: bool,
    shot: Option<crate::devshot::Shot>,
}

pub struct App {
    dock: DockState<Tab>,
    state: State,
    /// settings the fonts / theme were last set up for
    applied: Option<Settings>,
    saved_layout: String,
    layout_checked: Instant,
    /// don't touch the user's config (screenshots)
    ephemeral: bool,
}

/// Splits a pane to put new tabs beside it.
type SplitFn = fn(&mut egui_dock::Tree<Tab>, NodeIndex, Vec<Tab>) -> [NodeIndex; 2];

fn tab_named(name: &str) -> Option<Tab> {
    Some(match name {
        "changes" => Tab::Changes,
        "commit" => Tab::Commit,
        "graph" => Tab::Graph,
        "stashes" => Tab::Stashes,
        "diff" => Tab::Diff,
        "settings" => Tab::Settings,
        _ => return None,
    })
}

fn default_layout() -> DockState<Tab> {
    let mut dock = DockState::new(vec![Tab::Diff]);
    let surface = dock.main_surface_mut();
    // fractions are the share of the left / top pane
    let [diff, side] = surface.split_left(NodeIndex::root(), 0.24, vec![Tab::Changes]);
    // local changes on top, the picked commit's files below, then stashes
    let [_, commit] = surface.split_below(side, 0.48, vec![Tab::Commit]);
    surface.split_below(commit, 0.68, vec![Tab::Stashes]);
    surface.split_above(diff, 0.32, vec![Tab::Graph]);
    dock
}

impl App {
    pub fn new(repo: Repo) -> Self {
        let shot = crate::devshot::Shot::from_env();
        let ephemeral = shot.is_some();
        let mut settings = if ephemeral { Settings::default() } else { Settings::load() };
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        if let Some(t) = env("GRAPHITE_THEME") {
            settings.theme = if t == "light" { Theme::Light } else { Theme::Dark };
        }
        if env("GRAPHITE_TREE").is_some() {
            settings.file_view = FileView::Tree;
        }
        if env("GRAPHITE_NO_VIM").is_some() {
            settings.vim = false;
        }
        if let Some(f) = env("GRAPHITE_EDITOR_FONT") {
            settings.editor_font = f;
        }
        if let Some(f) = env("GRAPHITE_UI_FONT") {
            settings.ui_font = f;
        }
        let dock = if ephemeral { None } else { crate::settings::load_json::<DockState<Tab>>("layout.json") }.unwrap_or_else(default_layout);
        let analyses = Analyses::new(repo.git_dir());
        let mut state = State {
            repo,
            branch: String::new(),
            commits: Vec::new(),
            rows: Vec::new(),
            refs: HashMap::new(),
            stashes: Vec::new(),
            status: LocalStatus::default(),
            selected: None,
            commit: None,
            commit_order: Vec::new(),
            files: Vec::new(),
            file: None,
            analyses,
            diff: None,
            parked: HashMap::new(),
            error: None,
            settings,
            fonts: None,
            collapsed: HashSet::new(),
            order: Vec::new(),
            picked: HashSet::new(),
            confirm_discard: None,
            confirm_amend: None,
            pending_row: None,
            graph_focus: None,
            focus_query: String::new(),
            focus_notice: None,
            open_picker: false,
            show: env("GRAPHITE_SHOW").and_then(|t| tab_named(&t)),
            reset_layout: false,
            window_focused: true,
            shot,
        };
        state.graph_focus = env("GRAPHITE_FOCUS");
        if let Some(q) = env("GRAPHITE_PICKER") {
            state.focus_query = if q == "1" { String::new() } else { q };
            state.open_picker = true;
        }
        state.reload();
        state.select_from_env();
        // screenshots: ask to amend the staged changes into this commit
        if let Some(rev) = env("GRAPHITE_AMEND")
            && let Ok(id) = state.repo.resolve(&rev)
        {
            state.request_amend(id);
        }
        // screenshots: select these unstaged files and ask to discard them
        if let Some(list) = env("GRAPHITE_DISCARD") {
            let files: Vec<FileSel> = list.split(',').map(|p| FileSel { source: Source::Unstaged, path: p.to_string() }).collect();
            state.picked = files.iter().cloned().collect();
            state.confirm_discard = Some(files);
        }
        // screenshots: start with some panes closed
        let mut dock = dock;
        for name in env("GRAPHITE_CLOSE").unwrap_or_default().split(',') {
            if let Some(path) = tab_named(name).and_then(|t| dock.find_tab(&t)) {
                dock.remove_tab(path);
            }
        }
        let saved_layout = serde_json::to_string(&dock).unwrap_or_default();
        Self { dock, state, applied: None, saved_layout, layout_checked: Instant::now(), ephemeral }
    }

    /// Fonts, theme and widget spacing, when the settings changed.
    fn apply_settings(&mut self, ctx: &egui::Context) {
        if self.applied.as_ref() == Some(&self.state.settings) {
            return;
        }
        let s = &self.state.settings;
        let fonts_changed = self.applied.as_ref().is_none_or(|a| a.editor_font != s.editor_font || a.ui_font != s.ui_font || a.ui_font_size != s.ui_font_size);
        if fonts_changed {
            crate::settings::apply_fonts(ctx, s);
        }
        ctx.set_visuals_of(egui::Theme::Dark, theme::visuals(true));
        ctx.set_visuals_of(egui::Theme::Light, theme::visuals(false));
        ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = egui::vec2(6.0, 4.0);
            style.spacing.button_padding = egui::vec2(8.0, 3.0);
            style.spacing.interact_size.y = 24.0;
        });
        ctx.set_theme(match s.theme {
            Theme::Dark => egui::ThemePreference::Dark,
            Theme::Light => egui::ThemePreference::Light,
            Theme::System => egui::ThemePreference::System,
        });
        if self.applied.is_some() && !self.ephemeral {
            s.save();
        }
        self.applied = Some(s.clone());
    }

    /// Saves the pane layout when it changed (checked every few seconds).
    fn save_layout(&mut self) {
        if self.ephemeral || self.layout_checked.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.layout_checked = Instant::now();
        if let Ok(text) = serde_json::to_string(&self.dock)
            && text != self.saved_layout
        {
            crate::settings::save_json("layout.json", &self.dock);
            self.saved_layout = text;
        }
    }

    /// Brings `tab` to the front, opening it again if it was closed: next to
    /// its kind of pane if one is open, else where the default layout has it.
    fn show_tab(&mut self, tab: Tab) {
        if let Some(path) = self.dock.find_tab(&tab) {
            let _ = self.dock.set_active_tab(path);
            self.dock.set_focused_node_and_surface(path.node_path());
            return;
        }
        let main = SurfaceIndex::main();
        let find = |dock: &DockState<Tab>, tabs: &[Tab]| tabs.iter().find_map(|t| dock.find_tab(t).filter(|p| p.surface == main));
        let (siblings, anchor, split): (&[Tab], &[Tab], SplitFn) = match tab {
            // editors: stack with the other editor, else below the graph
            Tab::Diff | Tab::Settings => (&[Tab::Diff, Tab::Settings], &[Tab::Graph], |t, n, tabs| t.split_below(n, 0.32, tabs)),
            Tab::Changes | Tab::Stashes => (&[Tab::Changes, Tab::Stashes], &[], |t, n, tabs| t.split_left(n, 0.24, tabs)),
            // never stacked over local changes: below them, so both show
            Tab::Commit => (&[], &[Tab::Changes, Tab::Stashes], |t, n, tabs| t.split_below(n, 0.5, tabs)),
            Tab::Graph => (&[], &[Tab::Diff, Tab::Settings], |t, n, tabs| t.split_above(n, 0.32, tabs)),
        };
        if let Some(path) = find(&self.dock, siblings) {
            self.dock.set_focused_node_and_surface(path.node_path());
            self.dock.push_to_focused_leaf(tab);
            return;
        }
        if self.dock.main_surface().tabs().next().is_none() {
            self.dock.push_to_first_leaf(tab);
            return;
        }
        let node = find(&self.dock, anchor).map(|p| p.node);
        let surface = self.dock.main_surface_mut();
        let [_, new] = match node {
            Some(n) => split(surface, n, vec![tab]),
            // nothing to sit next to: a column on the right (editors, graph) or left
            None if matches!(tab, Tab::Changes | Tab::Stashes | Tab::Commit) => surface.split_left(NodeIndex::root(), 0.24, vec![tab]),
            None => surface.split_right(NodeIndex::root(), 0.3, vec![tab]),
        };
        self.dock.set_focused_node_and_surface(NodePath { surface: main, node: new });
    }

    /// Panes in front in their group.
    fn visible_tabs(&self) -> Vec<Tab> {
        self.dock.iter_leaves().filter_map(|(_, leaf)| leaf.tabs().get(leaf.active.0).copied()).collect()
    }
}

impl State {
    pub fn reload(&mut self) {
        // a focused branch is looked up again, so it follows new commits
        let from = match self.graph_focus.clone() {
            Some(rev) => match self.repo.resolve(&rev) {
                Ok(id) => Some(id),
                Err(_) => {
                    self.focus_notice = Some(format!("{rev} no longer exists; showing all branches"));
                    self.graph_focus = None;
                    None
                }
            },
            None => None,
        };
        let result = (|| -> anyhow::Result<()> {
            self.commits = self.repo.commits(HISTORY_LIMIT, from)?;
            let input: Vec<_> = self.commits.iter().map(|c| (c.id, c.parents.clone())).collect();
            self.rows = graph::layout(&input);
            self.refs = self.repo.refs()?;
            self.stashes = self.repo.stashes()?;
            self.status = self.repo.status()?;
            self.branch = self.repo.head_name();
            Ok(())
        })();
        self.error = result.err().map(|e| e.to_string());
    }

    fn select_from_env(&mut self) {
        let Some((commit, file)) = self.shot.as_ref().map(|s| (s.commit.clone(), s.file.clone())) else {
            // start where the work is: local changes if there are any
            if !self.status.staged.is_empty() || !self.status.unstaged.is_empty() {
                self.select(Selection::Local);
            } else if let Some(c) = self.commits.first() {
                self.select(Selection::Commit(c.id));
            }
            return;
        };
        if commit == "local" {
            self.select(Selection::Local);
            if let Some(f) = file {
                let (source, path) = match f.strip_prefix("staged:") {
                    Some(p) => (Source::Staged, p.to_string()),
                    None => (Source::Unstaged, f),
                };
                self.file = Some(FileSel { source, path });
            }
        } else {
            match self.repo.resolve(&commit) {
                Ok(id) => {
                    self.select(Selection::Commit(id));
                    if let Some(path) = file {
                        self.file = Some(FileSel { source: Source::Commit(id), path });
                    }
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
    }

    pub fn select(&mut self, sel: Selection) {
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
                    self.commit = Some(id);
                    self.file = files.first().map(|f| FileSel { source: Source::Commit(id), path: f.path.clone() });
                    self.files = files;
                }
                Err(e) => self.error = Some(e.to_string()),
            },
        }
    }

    /// Opens a file's diff (and brings the diff pane to the front).
    pub fn open(&mut self, sel: FileSel) {
        self.file = Some(sel);
        self.show = Some(Tab::Diff);
    }

    /// Unsaved working-tree text, for analyses of local changes.
    pub fn overrides(&self) -> Vec<(String, String)> {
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
    pub fn refresh_local(&mut self) {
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

    pub fn stage_files(&mut self, paths: &[String]) {
        let result = paths.iter().try_for_each(|p| self.repo.stage_file(p));
        self.error = result.err().map(|e| e.to_string());
        self.refresh_local();
    }

    /// Throws changes away (after the user confirmed): unstaged files go back
    /// to their staged version (untracked ones are deleted), staged files go
    /// back to HEAD. Unsaved edits of those files go too.
    pub fn discard(&mut self, files: &[FileSel]) {
        let staged: Vec<&str> = files.iter().filter(|f| f.source == Source::Staged).map(|f| f.path.as_str()).collect();
        // a file picked on both sides is covered by going back to HEAD
        let unstaged: Vec<&str> = files.iter().filter(|f| f.source == Source::Unstaged && !staged.contains(&f.path.as_str())).map(|f| f.path.as_str()).collect();
        for f in files {
            self.parked.remove(&f.path);
        }
        if self.diff.as_ref().is_some_and(|(s, _)| files.iter().any(|f| f.path == s.path)) {
            self.diff = None;
        }
        let result = self.repo.discard_unstaged(&unstaged).and_then(|_| self.repo.discard_all(&staged));
        self.error = result.err().map(|e| format!("discarding: {e:#}"));
        self.pending_row = self.file.as_ref().and_then(|f| self.order.iter().position(|o| o == f));
        self.picked.clear();
        self.refresh_local();
    }

    /// Asks to amend the staged changes into `target` (or says why not).
    pub fn request_amend(&mut self, target: Oid) {
        match self.repo.amend_plan(target) {
            Ok(plan) => self.confirm_amend = Some(plan),
            Err(e) => self.error = Some(format!("can't amend: {e:#}")),
        }
    }

    /// Amends (after the user confirmed), then shows the result.
    pub fn amend(&mut self, plan: &crate::repo::AmendPlan) {
        let result = self.repo.amend_into(plan);
        self.error = result.err().map(|e| format!("amending: {e:#}"));
        let was_local = self.commit.is_none();
        self.reload_all();
        // the commit got a new id: show it (it's HEAD, or as many below it)
        if self.error.is_none() && !was_local
            && let Ok(id) = self.repo.resolve(&format!("HEAD~{}", plan.rewrites))
        {
            self.select(Selection::Commit(id));
        }
    }

    pub fn unstage_files(&mut self, paths: &[String]) {
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        self.error = self.repo.unstage_files(&paths).err().map(|e| e.to_string());
        self.refresh_local();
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

    /// The diff pane: opens the selected file's diff, runs it, re-analyses
    /// unsaved edits once typing pauses.
    pub fn diff_ui(&mut self, ui: &mut egui::Ui) {
        let Some(sel) = self.file.clone() else {
            crate::ui::panes::placeholder(ui, "Select a commit, a stash or local changes");
            return;
        };
        if self.diff.as_ref().is_some_and(|(s, _)| *s != sel) {
            self.close_diff();
        }
        if self.diff.is_none() {
            let ctx = ui.ctx().clone();
            let views = match self.analyses.get(sel.source, move || ctx.request_repaint()) {
                Analysis::Running => {
                    ui.centered_and_justified(|ui| ui.spinner());
                    return;
                }
                Analysis::Failed(e) => {
                    let e = format!("tree-diff failed: {e}");
                    crate::ui::panes::placeholder(ui, &e);
                    return;
                }
                Analysis::Ready(v) => v.clone(),
            };
            let Some(idx) = views.find(&sel.path) else {
                let what = match sel.source {
                    Source::Staged => "No staged changes in",
                    Source::Unstaged => "No unstaged changes in",
                    Source::Commit(_) => "No tree-diff view for",
                };
                crate::ui::panes::placeholder(ui, &format!("{what} {} (or a binary file)", sel.path));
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
        d.font_size = self.settings.editor_font_size;
        d.set_vim(self.settings.vim);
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

    /// Back from the terminal: pick up commits, stashes and file changes.
    fn on_window_focus(&mut self) {
        self.reload();
        {
            // a clean working-tree view reloads from disk; unsaved edits are kept
            if self.diff.as_ref().is_some_and(|(_, d)| d.kind != DiffKind::Commit && !d.dirty()) {
                self.diff = None;
            }
            self.refresh_local();
        }
    }

    /// Shows only the history of `rev` in the graph (None: all branches).
    pub fn focus_graph(&mut self, rev: Option<String>) {
        self.focus_notice = None;
        if self.graph_focus != rev {
            self.graph_focus = rev;
            self.reload();
        }
    }

    pub fn reload_all(&mut self) {
        self.close_diff();
        self.analyses.clear();
        self.reload();
        self.refresh_local();
        // the shown commit again (it may have been rewritten away)
        if let Some(id) = self.commit
            && let Ok(files) = self.repo.changed_files(id)
        {
            self.files = files;
        }
    }
}

impl TabViewer for State {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> Id {
        Id::unique(("graphite-tab", *tab))
    }

    fn title(&mut self, tab: &mut Tab) -> WidgetText {
        match tab {
            Tab::Changes => "Source Control".into(),
            Tab::Commit => match self.commit {
                Some(id) if self.stashes.iter().any(|s| s.id == id) => "Stash".into(),
                Some(id) => format!("Commit {}", &id.to_string()[..7]).into(),
                None => "Commit".into(),
            },
            Tab::Graph => "Graph".into(),
            Tab::Stashes => "Stashes".into(),
            Tab::Diff => match &self.diff {
                // the file type icon, then the title in the tab's own colour
                Some((sel, d)) => {
                    use eframe::egui::text::{LayoutJob, TextFormat};
                    let icon = crate::ui::file_icons::for_path(&sel.path, self.settings.theme != Theme::Light);
                    let mut job = LayoutJob::default();
                    let text_font = egui::FontId::proportional(self.settings.ui_font_size);
                    let icon_format = TextFormat { font_id: crate::ui::file_icons::font(self.settings.ui_font_size + 5.0), color: icon.color.unwrap_or(egui::Color32::PLACEHOLDER), valign: egui::Align::Center, ..Default::default() };
                    job.append(&icon.glyph.to_string(), 0.0, icon_format);
                    let text_format = TextFormat { font_id: text_font, color: egui::Color32::PLACEHOLDER, valign: egui::Align::Center, ..Default::default() };
                    job.append(&d.title(), 4.0, text_format);
                    job.into()
                }
                None => "Diff".into(),
            },
            Tab::Settings => "Settings".into(),
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        let c = theme::Colors::of(ui);
        let bg = if matches!(tab, Tab::Diff | Tab::Settings) { c.editor_bg } else { c.sidebar_bg };
        ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
        match tab {
            Tab::Changes => self.changes_ui(ui),
            Tab::Commit => self.commit_ui(ui),
            Tab::Graph => self.graph_ui(ui),
            Tab::Stashes => self.stashes_ui(ui),
            Tab::Diff => self.diff_ui(ui),
            Tab::Settings => self.settings_ui(ui),
        }
    }

    fn is_closeable(&self, _tab: &Tab) -> bool {
        true
    }

    fn scroll_bars(&self, _tab: &Tab) -> [bool; 2] {
        [false, false]
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.apply_settings(&ctx);
        let s = &mut self.state;
        for source in s.analyses.poll() {
            if let Some((sel, d)) = &mut s.diff
                && sel.source == source
                && let Analysis::Ready(views) = s.analyses.get(source, || {})
                && !d.refresh(views.clone())
            {
                s.close_diff();
            }
        }
        let focused = ctx.input(|i| i.focused);
        if focused && !s.window_focused {
            s.on_window_focus();
        }
        s.window_focused = focused;
        // F5, not a letter: letters belong to the diff view's Vim keys
        if ctx.input(|i| i.key_pressed(egui::Key::F5)) {
            s.reload_all();
        }

        let visible = self.visible_tabs();
        let mut clicked = None;
        egui::Panel::bottom("status").exact_size(22.0).resizable(false).frame(egui::Frame::NONE).show(ui, |ui| self.state.status_bar(ui));
        egui::Panel::left("activity").exact_size(48.0).resizable(false).frame(egui::Frame::NONE).show(ui, |ui| {
            clicked = crate::ui::panes::activity_bar(ui, &visible);
        });
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            DockArea::new(&mut self.dock)
                .id(Id::unique("graphite-dock"))
                .style(theme::dock_style(ui.style()))
                .show_leaf_collapse_buttons(false)
                .show_leaf_close_all_buttons(false)
                .show_inside(ui, &mut self.state);
        });

        self.state.confirm_discard_ui(&ctx);
        self.state.confirm_amend_ui(&ctx);
        if let Some(tab) = clicked.or(self.state.show.take()) {
            self.show_tab(tab);
        }
        if std::mem::take(&mut self.state.reset_layout) {
            self.dock = default_layout();
        }
        if let Some(shot) = &mut self.state.shot {
            shot.frame(&ctx, self.state.diff.as_mut().map(|(_, d)| d));
        }
        self.save_layout();
    }
}
