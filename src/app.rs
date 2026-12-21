//! The window: an activity bar, dockable panes (source control, graph,
//! stashes, diff, settings) and a status bar, like VS Code's workbench.
//! This file holds the state and the git side; `ui::panes` draws the panes.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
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
/// commits listed per side of a comparison
const COMPARE_LOG: usize = 1000;
/// re-run git diff this long after the last keystroke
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
    /// the merge editor for a conflicted file
    Merge,
    /// text searched across the history
    Search,
    /// the checked-out branch against a target, like a pull request
    Review,
    /// the git repositories under a folder; picking one switches to it
    Repos,
    /// the commit's entities before and after, and its moves
    FileMap,
}

/// Something risky waiting for the user's OK.
#[derive(Clone, Debug)]
pub enum Confirm {
    /// abort the merge / rebase / cherry-pick / revert
    Abort,
    /// mark a file resolved although it still has conflict markers
    ResolveWithMarkers(String),
    /// throw away resolution work: git's conflicted merge again
    ResetMerge(String),
    /// take one side's whole file
    TakeFile { path: String, current: bool },
    /// merge this branch into the current one
    MergeBranch(String),
    /// take files or changes out of a commit (asks: keep them or not)
    RemoveFromCommit { target: Oid, removals: Vec<crate::repo::Removal> },
    /// check out `target` and merge the reviewed `branch` into it
    MergeReview { branch: String, target: String },
}

/// Comparing two revisions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub old: Oid,
    pub new: Oid,
    /// what the user picked (the old side may be the merge base of it)
    pub old_name: String,
    pub new_name: String,
    /// old is the merge base (GitHub's base...compare)
    pub since_base: bool,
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
    /// the Commit pane compares two revisions instead
    pub compare: Option<Comparison>,
    /// the compare dialog: its fields (base, compare), open?, base mode
    pub compare_inputs: [String; 2],
    pub compare_open: bool,
    pub compare_since_base: bool,
    /// a commit picked with "Select for Compare"
    pub compare_mark: Option<Oid>,
    /// the comparison's commits: (on the compare side only, on the base side
    /// only), each with the total count (the lists stop at COMPARE_LOG)
    pub compare_log: [(Vec<Commit>, usize); 2],
    /// compared commits opened up to show their files
    pub compare_open_commits: HashMap<Oid, Vec<ChangedFile>>,
    /// merge editors of conflicted files (kept while switching files)
    pub merges: HashMap<String, crate::merge::editor::MergeEditor>,
    /// the file the merge editor shows
    pub merge_path: Option<String>,
    /// a merge / rebase / cherry-pick / revert in progress
    pub operation: Option<crate::repo::Operation>,
    pub confirm: Option<Confirm>,
    /// what the remove-from-commit dialog says about its commit (summary,
    /// commits replayed after it, already pushed), read once when it opens:
    /// walking the history every frame froze the window on big repos
    pub remove_info: Option<(Oid, String, usize, bool)>,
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
    pub blames: crate::blame::Blames,
    /// the history search being typed, and the one running or shown
    pub search_query: crate::search::Query,
    pub search: Option<crate::search::Search>,
    /// result commits folded shut
    pub search_folded: HashSet<Oid>,
    /// put the cursor here once the diff of this file is open: (path, side, line)
    pub pending_goto: Option<(String, usize, usize)>,
    /// the graph lists only commits that move code (at least this many lines)
    pub moves_filter: bool,
    pub moves_min_lines: u32,
    /// finding which commits of the graph move code, and for which history
    pub move_scan: Option<(crate::moves::Scanner, Option<Oid>, usize)>,
    /// Branch Review: the branch against its target, notes, AI chat
    pub review: crate::review::Review,
    /// the Repositories pane (kept when the repository changes)
    pub repos: crate::repos::Explorer,
    /// make this repository the working one after this frame
    pub switch_repo: Option<std::path::PathBuf>,
    /// the Code movement tab and the changeset it shows
    pub file_map: Option<(Source, crate::diff::file_map::FileMapView)>,
    /// the pane with keyboard focus (last frame's)
    pub focused_tab: Option<Tab>,
    /// screenshots: keys for the Code movement tab, once it's built
    pub map_keys: Option<String>,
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
        "merge" => Tab::Merge,
        "search" => Tab::Search,
        "review" => Tab::Review,
        "repos" => Tab::Repos,
        "filemap" => Tab::FileMap,
        _ => return None,
    })
}

/// The Repositories pane for `repo`: the folder graphite was started on, or
/// the last one browsed if it holds this repository, else the folder this
/// repository is in.
fn explorer_for(repo: &Repo, settings: &mut Settings, browse: Option<std::path::PathBuf>) -> crate::repos::Explorer {
    let canon = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let current = repo.workdir().map(|w| canon(&w));
    let saved = (!settings.repos_root.is_empty()).then(|| canon(std::path::Path::new(&settings.repos_root)));
    let root = match browse {
        Some(b) => {
            let b = canon(&b);
            settings.repos_root = b.to_string_lossy().into_owned();
            b
        }
        None => match (saved, &current) {
            (Some(r), Some(c)) if c.starts_with(&r) => r,
            (_, Some(c)) => c.parent().map_or_else(|| c.clone(), std::path::Path::to_path_buf),
            (Some(r), None) => r,
            (None, None) => std::path::PathBuf::from("."),
        },
    };
    crate::repos::Explorer::new(root, current)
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
    /// `browse`: the folder graphite was started on, when it isn't a
    /// repository itself (its repositories are listed in the Repositories pane).
    pub fn new(repo: Repo, browse: Option<std::path::PathBuf>) -> Self {
        let shot = crate::devshot::Shot::from_env();
        let ephemeral = shot.is_some();
        let mut settings = if ephemeral { Settings::default() } else { Settings::load() };
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        // screenshots: Code movement filters, "other,edited,min:3,text:foo"
        if let Some(list) = env("GRAPHITE_MAP_FILTERS") {
            let f = &mut settings.file_map_filters;
            for item in list.split(',') {
                match item.split_once(':') {
                    Some(("min", n)) => f.min_lines = n.parse().unwrap_or(0),
                    Some(("text", t)) => f.text = t.to_string(),
                    _ if item == "other" => f.other_files_only = true,
                    _ if item == "edited" => f.edited_only = true,
                    _ => {}
                }
            }
        }
        // screenshots: show whitespace and special characters
        if env("GRAPHITE_SPECIAL").is_some() {
            settings.special_chars = true;
        }
        if let Some(t) = env("GRAPHITE_THEME") {
            settings.theme = if t == "light" { Theme::Light } else { Theme::Dark };
        }
        if env("GRAPHITE_TREE").is_some() {
            settings.file_view = FileView::Tree;
        }
        if env("GRAPHITE_BLAME").is_some() {
            settings.blame = true;
        }
        if env("GRAPHITE_NO_VIM").is_some() {
            settings.vim = false;
        }
        // screenshots: "claude", "codex" or "custom:<command>"
        if let Some(a) = env("GRAPHITE_ASSISTANT") {
            use crate::review::assistant::Kind;
            settings.assistant = match a.split_once(':') {
                Some(("custom", cmd)) => crate::review::assistant::Config { kind: Kind::Custom, command: cmd.to_string() },
                _ => crate::review::assistant::Config { kind: if a == "codex" { Kind::Codex } else { Kind::ClaudeCode }, command: String::new() },
            };
        }
        if let Some(f) = env("GRAPHITE_EDITOR_FONT") {
            settings.editor_font = f;
        }
        if let Some(f) = env("GRAPHITE_UI_FONT") {
            settings.ui_font = f;
        }
        // screenshots: "off|slight|full[,subpixel][,flat]"
        if let Some(t) = env("GRAPHITE_TEXT") {
            use crate::settings::Hinting;
            settings.hinting = if t.contains("off") { Hinting::Off } else if t.contains("full") { Hinting::Full } else { Hinting::Slight };
            settings.subpixel_positioning = t.contains("subpixel");
            settings.text_contrast = !t.contains("flat");
        }
        let dock = if ephemeral { None } else { crate::settings::load_json::<DockState<Tab>>("layout.json") }.unwrap_or_else(default_layout);
        let browsing = browse.is_some();
        let repos = explorer_for(&repo, &mut settings, browse);
        let mut state = State::new(repo, settings, shot, repos);
        state.graph_focus = env("GRAPHITE_FOCUS");
        if let Some(q) = env("GRAPHITE_PICKER") {
            state.focus_query = if q == "1" { String::new() } else { q };
            state.open_picker = true;
        }
        state.reload();
        state.select_from_env();
        // screenshots: ask to remove these files from the shown commit
        if let (Some(paths), Some(Selection::Commit(id))) = (env("GRAPHITE_REMOVE"), state.selected) {
            state.confirm = Some(Confirm::RemoveFromCommit { target: id, removals: paths.split(',').map(|p| crate::repo::Removal::File(p.to_string())).collect() });
        }
        // screenshots: open the merge editor / a comparison
        if let Some(path) = env("GRAPHITE_MERGE") {
            state.open_merge(&path);
            if let (Some(keys), Some(m)) = (env("GRAPHITE_MERGE_KEYS"), state.merges.get_mut(&path)) {
                m.queue_keys(&keys);
            }
        }
        if let Some(spec) = env("GRAPHITE_COMPARE") {
            // "a...b": since their merge base; "a..b": a against b
            let (old, new, base) = match spec.split_once("...") {
                Some((a, b)) => (a.to_string(), b.to_string(), true),
                None => {
                    let (a, b) = spec.split_once("..").unwrap_or((spec.as_str(), "HEAD"));
                    (a.to_string(), b.to_string(), false)
                }
            };
            state.compare_revs(&old, &new, base);
            // and open up this compared commit
            if let Some(rev) = env("GRAPHITE_COMPARE_OPEN")
                && let Ok(id) = state.repo.resolve(&rev)
                && let Ok(files) = state.repo.changed_files(id)
            {
                state.compare_open_commits.insert(id, files);
            }
        }
        // screenshots: open the selected file at "side:line" (as a search result does)
        if let (Some(spot), Some(sel)) = (env("GRAPHITE_GOTO"), state.file.clone())
            && let Some((side, line)) = spot.split_once(':')
            && let (Ok(side), Ok(line)) = (side.parse::<usize>(), line.parse::<usize>())
            && let Source::Commit(id) = sel.source
        {
            state.open_at(id, &sel.path, side, line.saturating_sub(1));
        }
        // screenshots: search the history for this
        if env("GRAPHITE_MOVES").is_some() {
            state.moves_filter = true;
        }
        if let Some(pattern) = env("GRAPHITE_SEARCH") {
            state.search_query.pattern = pattern;
            state.search_query.regex = env("GRAPHITE_SEARCH_REGEX").is_some();
            let dir = state.repo.workdir().unwrap_or_else(|| state.repo.git_dir());
            state.search = Some(crate::search::Search::start(dir, state.search_query.clone(), || {}));
        }
        // screenshots: the Branch Review's "commits" or "diff" tab, the AI chat
        if let Some(sub) = env("GRAPHITE_REVIEW") {
            state.review.sub = match sub.as_str() {
                "commits" => crate::review::Sub::Commits,
                "notes" => crate::review::Sub::Notes,
                _ => crate::review::Sub::Diff,
            };
            if let Some(f) = env("GRAPHITE_REVIEW_FILE") {
                state.review.file = Some(f);
            }
            state.review.start_ai = env("GRAPHITE_REVIEW_AI").is_some();
            // and open "Merge…" with this method picked: merge, squash or rebase
            if let Some(m) = env("GRAPHITE_REVIEW_MERGE") {
                use crate::review::MergeMethod;
                state.settings.review_merge_method = match m.as_str() {
                    "squash" => MergeMethod::Squash,
                    "rebase" => MergeMethod::Rebase,
                    _ => MergeMethod::Merge,
                };
                state.review.refresh(&state.repo);
                state.review.merge_message = crate::review::squash_message(&state.review.branch, &state.review.commits);
                state.confirm = Some(Confirm::MergeReview { branch: state.review.branch.clone(), target: state.review.target.clone() });
            }
            // and jump to this note in the diff, as clicking it in Notes does
            if let Some(id) = env("GRAPHITE_REVIEW_JUMP").and_then(|i| i.parse().ok()) {
                state.review.refresh(&state.repo);
                state.review.jump_to(id);
            }
        }
        if env("GRAPHITE_COMPARE_DIALOG").is_some() {
            state.compare_open = true;
            state.compare_inputs = ["main".into(), "feat".into()];
        }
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
        // screenshots: open the Code movement tab of the shown commit
        if env("GRAPHITE_FILEMAP").is_some() {
            state.show = Some(Tab::FileMap);
            state.map_keys = env("GRAPHITE_MAP_KEYS");
        }
        // screenshots: switch to this repository after the first frame, as
        // picking it in the Repositories pane does
        if let Some(p) = env("GRAPHITE_SWITCH") {
            let p = std::path::PathBuf::from(p);
            state.switch_repo = Some(p.canonicalize().unwrap_or(p));
        }
        if browsing {
            state.show = Some(Tab::Repos);
            state.repos.focus = true;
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
        let fonts_changed = self.applied.as_ref().is_none_or(|a| {
            a.editor_font != s.editor_font || a.ui_font != s.ui_font || a.ui_font_size != s.ui_font_size || a.hinting != s.hinting || a.subpixel_positioning != s.subpixel_positioning
        });
        if fonts_changed {
            crate::settings::apply_fonts(ctx, s);
        }
        for dark in [true, false] {
            let mut v = theme::visuals(dark);
            v.text_options = crate::settings::text_options(s, dark);
            ctx.set_visuals_of(if dark { egui::Theme::Dark } else { egui::Theme::Light }, v);
        }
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
        crate::diff::view::set_whitespace(s.whitespace);
        crate::diff::view::set_special(s.special_chars);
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

    /// Makes the repository at `path` the working one: everything shown is
    /// read again from it; settings, fonts and the Repositories pane stay.
    /// Refused while there are unsaved edits.
    fn switch_repo(&mut self, path: std::path::PathBuf, ctx: &egui::Context) {
        let s = &mut self.state;
        if s.repos.is_current(&path) {
            return;
        }
        if s.has_unsaved() {
            s.error = Some(format!("Save or undo your edits in {} before switching repositories", s.repo.name()));
            return;
        }
        let repo = match Repo::open(&path.to_string_lossy()) {
            Ok(r) => r,
            Err(e) => {
                s.error = Some(format!("{}: {e}", path.display()));
                return;
            }
        };
        let mut repos = std::mem::take(&mut s.repos);
        repos.cursor = Some(path.clone());
        repos.current = Some(path);
        repos.reveal = true;
        let mut next = State::new(repo, s.settings.clone(), None, repos);
        next.fonts = s.fonts.take();
        next.window_focused = s.window_focused;
        next.shot = s.shot.take();
        next.show = s.show.take().or(next.show);
        next.reload();
        next.select_from_env();
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("graphite — {}", next.repo.name())));
        self.state = next;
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
            Tab::Diff | Tab::FileMap | Tab::Settings | Tab::Merge | Tab::Review => (&[Tab::Diff, Tab::FileMap, Tab::Merge, Tab::Review, Tab::Settings], &[Tab::Graph], |t, n, tabs| t.split_below(n, 0.32, tabs)),
            Tab::Changes | Tab::Stashes | Tab::Search | Tab::Repos => (&[Tab::Repos, Tab::Changes, Tab::Search, Tab::Stashes], &[], |t, n, tabs| t.split_left(n, 0.24, tabs)),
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
            None if matches!(tab, Tab::Changes | Tab::Stashes | Tab::Commit | Tab::Search | Tab::Repos) => surface.split_left(NodeIndex::root(), 0.24, vec![tab]),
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
    /// A fresh state for `repo`; nothing is read yet (`reload` does that).
    fn new(repo: Repo, settings: Settings, shot: Option<crate::devshot::Shot>, repos: crate::repos::Explorer) -> Self {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let analyses = Analyses::new(repo.git_dir());
        let review = crate::review::Review::new(repo.git_dir());
        let repo_workdir = repo.workdir().unwrap_or_else(|| repo.git_dir());
        State {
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
            compare: None,
            compare_inputs: [String::new(), String::new()],
            compare_open: false,
            compare_since_base: true,
            compare_mark: None,
            compare_log: [(Vec::new(), 0), (Vec::new(), 0)],
            compare_open_commits: HashMap::new(),
            merges: HashMap::new(),
            merge_path: None,
            operation: None,
            confirm: None,
            remove_info: None,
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
            blames: crate::blame::Blames::new(repo_workdir),
            search_query: crate::search::Query { code: true, messages: true, all: true, ..Default::default() },
            search: None,
            search_folded: HashSet::new(),
            pending_goto: None,
            moves_filter: false,
            moves_min_lines: 3,
            move_scan: None,
            review,
            repos,
            switch_repo: None,
            file_map: None,
            focused_tab: None,
            map_keys: None,
        }
    }

    /// Edits not yet written to disk: switching repositories would lose them.
    pub fn has_unsaved(&self) -> bool {
        self.parked.values().any(Buffer::dirty) || self.diff.as_ref().is_some_and(|(_, d)| d.dirty()) || self.merges.values().any(|m| m.dirty())
    }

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
            Selection::Commit(id) => self.select_commit_files(id),
        }
    }

    /// Opens a commit's diff of `path` with the cursor on `line` of `side`
    /// (0: before, 1: after), e.g. from a search result.
    pub fn open_at(&mut self, id: Oid, path: &str, side: usize, line: usize) {
        self.select(Selection::Commit(id));
        if self.commit != Some(id) {
            self.select_commit_files(id);
        }
        self.file = Some(FileSel { source: Source::Commit(id), path: path.to_string() });
        self.pending_goto = Some((path.to_string(), side, line));
        self.show = Some(Tab::Diff);
    }

    /// The Commit pane shows `id`'s files (leaving any comparison).
    pub fn select_commit_files(&mut self, id: Oid) {
        match self.repo.changed_files(id) {
            Ok(files) => {
                self.commit = Some(id);
                self.compare = None;
                self.file = files.first().map(|f| FileSel { source: Source::Commit(id), path: f.path.clone() });
                self.files = files;
            }
            Err(e) => self.error = Some(e.to_string()),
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
        self.operation = self.repo.operation();
        // merge editors of files no longer conflicted (and not mid-edit) go
        let conflicted: HashSet<&str> = self.status.conflicted.iter().map(|f| f.path.as_str()).collect();
        self.merges.retain(|p, m| conflicted.contains(p.as_str()) || m.dirty());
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

    /// Shows the comparison in the Commit pane.
    pub fn start_compare(&mut self, c: Comparison) {
        // git log both ways between the two tips (not the merge base)
        let old_tip = self.repo.resolve(&c.old_name).unwrap_or(c.old);
        let log = |a: Oid, b: Oid| self.repo.log_between(a, b, COMPARE_LOG).unwrap_or_default();
        self.compare_log = [log(c.new, old_tip), log(old_tip, c.new)];
        if self.compare.as_ref().is_none_or(|o| o.old != c.old || o.new != c.new) {
            self.compare_open_commits.clear();
        }
        match self.repo.compare_files(c.old, c.new) {
            Ok(files) => {
                self.file = files.first().map(|f| FileSel { source: Source::Compare(c.old, c.new), path: f.path.clone() });
                self.files = files;
                self.compare = Some(c);
                self.show = Some(Tab::Commit);
            }
            Err(e) => self.error = Some(format!("comparing: {e:#}")),
        }
    }

    /// Compares two revisions by name (`since_base`: from their merge base).
    pub fn compare_revs(&mut self, old: &str, new: &str, since_base: bool) {
        let resolved = self.repo.resolve(old).and_then(|a| self.repo.resolve(new).map(|b| (a, b)));
        let (a, b) = match resolved {
            Ok(x) => x,
            Err(e) => {
                self.error = Some(format!("comparing: {e:#}"));
                return;
            }
        };
        let base = if since_base { self.repo.merge_base(a, b) } else { Ok(a) };
        match base {
            Ok(base) => self.start_compare(Comparison { old: base, new: b, old_name: old.to_string(), new_name: new.to_string(), since_base }),
            Err(e) => self.error = Some(format!("no common ancestor: {e:#}")),
        }
    }

    /// Opens the merge editor for a conflicted file.
    pub fn open_merge(&mut self, path: &str) {
        if !self.merges.contains_key(path) {
            let made = (|| -> anyhow::Result<crate::merge::editor::MergeEditor> {
                let versions = self.repo.conflict_versions(path)?;
                let full = self.repo.workdir().ok_or_else(|| anyhow::anyhow!("no working tree"))?.join(path);
                let worktree = std::fs::read_to_string(&full).unwrap_or_default();
                Ok(crate::merge::editor::MergeEditor::new(path, versions, &worktree, self.repo.side_names()))
            })();
            match made {
                Ok(m) => {
                    self.merges.insert(path.to_string(), m);
                }
                Err(e) => {
                    self.error = Some(format!("can't open the merge editor: {e:#}"));
                    return;
                }
            }
        }
        self.merge_path = Some(path.to_string());
        self.show = Some(Tab::Merge);
    }

    fn save_merge(&mut self, path: &str) -> anyhow::Result<()> {
        let Some(m) = self.merges.get_mut(path) else { return Ok(()) };
        let full = self.repo.workdir().ok_or_else(|| anyhow::anyhow!("no working tree"))?.join(path);
        std::fs::write(&full, m.text())?;
        m.mark_saved();
        Ok(())
    }

    /// Saves and stages a resolved file, then moves on to the next conflict.
    pub fn resolve_merge(&mut self, path: &str) {
        let result = self.save_merge(path).and_then(|_| self.repo.stage_file(path));
        if let Err(e) = result {
            self.error = Some(format!("resolving {path}: {e:#}"));
            return;
        }
        self.merges.remove(path);
        self.after_resolve(path);
    }

    fn after_resolve(&mut self, path: &str) {
        self.refresh_local();
        let next = self.status.conflicted.iter().find(|f| f.path != path).map(|f| f.path.clone());
        match next {
            Some(n) => self.open_merge(&n),
            None => {
                self.merge_path = None;
                self.show = Some(Tab::Changes);
            }
        }
    }

    /// The merge editor pane.
    pub fn merge_ui(&mut self, ui: &mut egui::Ui) {
        let Some(path) = self.merge_path.clone() else {
            let text = if self.status.conflicted.is_empty() { "No conflicts. When a merge, rebase or cherry-pick stops on conflicts, open a conflicted file from Source Control to resolve it here." } else { "Pick a conflicted file in Source Control (MERGE CHANGES)." };
            crate::ui::panes::placeholder(ui, text);
            return;
        };
        let Some(m) = self.merges.get_mut(&path) else {
            self.merge_path = None;
            return;
        };
        m.font_size = self.settings.editor_font_size;
        m.set_vim(self.settings.vim);
        m.ui(ui);
        for r in m.take_requests() {
            use crate::merge::editor::MergeRequest as R;
            match r {
                R::Save => {
                    if let Err(e) = self.save_merge(&path) {
                        self.error = Some(format!("saving {path}: {e:#}"));
                    } else if let Some(m) = self.merges.get_mut(&path) {
                        m.set_message("Saved");
                    }
                }
                R::Resolve => {
                    let left = self.merges.get(&path).map_or(0, |m| m.conflicts());
                    if left > 0 {
                        self.confirm = Some(Confirm::ResolveWithMarkers(path.clone()));
                    } else {
                        self.resolve_merge(&path);
                    }
                }
                R::Reset => self.confirm = Some(Confirm::ResetMerge(path.clone())),
                R::TakeFile { current } => self.confirm = Some(Confirm::TakeFile { path: path.clone(), current }),
            }
        }
    }

    /// Does what the user confirmed.
    pub fn confirmed(&mut self, c: Confirm) {
        match c {
            Confirm::Abort => {
                let result = self.repo.abort_operation();
                self.error = result.err().map(|e| format!("aborting: {e:#}"));
                self.merges.clear();
                self.merge_path = None;
                self.reload_all();
            }
            Confirm::ResolveWithMarkers(path) => self.resolve_merge(&path),
            Confirm::ResetMerge(path) => {
                let result = self.repo.reset_conflict(&path);
                self.merges.remove(&path);
                match result {
                    Ok(()) => self.open_merge(&path),
                    Err(e) => self.error = Some(format!("resetting {path}: {e:#}")),
                }
            }
            Confirm::TakeFile { path, current } => {
                let result = self.repo.take_side(&path, current);
                self.merges.remove(&path);
                match result {
                    Ok(()) => self.after_resolve(&path),
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
            }
            // decided in the dialog itself (two choices)
            Confirm::RemoveFromCommit { .. } => {}
            Confirm::MergeReview { branch, target } => self.merge_review(&branch, &target, crate::review::MergeMethod::Merge),
            Confirm::MergeBranch(name) => {
                let result = self.repo.merge(&name);
                self.reload_all();
                match result {
                    Ok(false) => self.error = None,
                    Ok(true) => {
                        self.show = Some(Tab::Changes);
                        if let Some(first) = self.status.conflicted.first().map(|f| f.path.clone()) {
                            self.open_merge(&first);
                        }
                    }
                    Err(e) => self.error = Some(format!("merging {name}: {e:#}")),
                }
            }
        }
    }

    /// Brings the reviewed `branch` into `target` the way picked: a merge
    /// commit, one squashed commit, or its commits rebased on top.
    pub fn merge_review(&mut self, branch: &str, target: &str, method: crate::review::MergeMethod) {
        use crate::review::MergeMethod;
        match method {
            MergeMethod::Merge => {
                if let Err(e) = self.repo.git_cli(&["checkout", target]) {
                    self.error = Some(format!("checking out {target}: {e:#}"));
                    self.reload_all();
                    return;
                }
                self.reload_all();
                self.confirmed(Confirm::MergeBranch(branch.to_string()));
            }
            MergeMethod::Squash => {
                let message = self.review.merge_message.clone();
                let result = self.repo.squash_merge(target, branch, &message);
                self.reload_all();
                self.error = match result {
                    Ok(Ok(_)) => None,
                    Ok(Err(files)) => {
                        let shown: Vec<&str> = files.iter().take(4).map(String::as_str).collect();
                        let more = if files.len() > 4 { format!(" and {} more", files.len() - 4) } else { String::new() };
                        Some(format!("Squashing {branch} into {target} would conflict in {}{more}; nothing changed. Rebase and merge, or a merge commit, lets you resolve them.", shown.join(", ")))
                    }
                    Err(e) => Some(format!("squashing {branch}: {e:#}")),
                };
            }
            MergeMethod::Rebase => {
                let result = self.repo.rebase_merge(target, branch);
                self.reload_all();
                match result {
                    Ok(false) => self.error = None,
                    Ok(true) => {
                        self.error = Some(format!("The rebase of {branch} stopped on conflicts: resolve them and Continue, then Merge… again to fast-forward {target}."));
                        self.show = Some(Tab::Changes);
                        if let Some(first) = self.status.conflicted.first().map(|f| f.path.clone()) {
                            self.open_merge(&first);
                        }
                    }
                    Err(e) => self.error = Some(format!("rebasing {branch}: {e:#}")),
                }
            }
        }
    }

    /// Takes files or changes out of a commit (after the user chose to keep
    /// them as local changes or not), then shows the rewritten commit.
    pub fn remove_from_commit(&mut self, target: Oid, removals: &[crate::repo::Removal], keep: bool) {
        self.close_diff();
        if !keep {
            for r in removals {
                self.parked.remove(r.path());
            }
        }
        match self.repo.remove_from_commit(target, removals, keep) {
            Ok(new) => {
                self.error = None;
                self.reload_all();
                self.selected = Some(Selection::Commit(new));
                self.select_commit_files(new);
                self.show = Some(Tab::Commit);
            }
            Err(e) => self.error = Some(format!("removing from the commit: {e:#}")),
        }
    }

    /// Commits the merge / continues the rebase once conflicts are gone.
    pub fn continue_operation(&mut self) {
        let result = self.repo.continue_operation();
        self.error = result.err().map(|e| format!("continuing: {e:#}"));
        self.reload_all();
        if let Some(first) = self.status.conflicted.first().map(|f| f.path.clone()) {
            // the next rebase step stopped on conflicts too
            self.open_merge(&first);
        }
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
        let sel_source = sel.source;
        for r in requests {
            let result = match r {
                Request::Save => self.save(),
                Request::ToggleSpecial => {
                    self.settings.special_chars = !self.settings.special_chars;
                    Ok(())
                }
                // only the Branch Review's diff takes notes
                Request::AddNote { .. } | Request::ToggleNotes { .. } => Ok(()),
                Request::RemoveFromCommit { n, lines } => {
                    if let Source::Commit(target) = sel_source {
                        self.confirm = Some(Confirm::RemoveFromCommit { target, removals: vec![crate::repo::Removal::Change { path: path.clone(), n, lines }] });
                    }
                    Ok(())
                }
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
                    let e = format!("Could not diff this: {e}");
                    crate::ui::panes::placeholder(ui, &e);
                    return;
                }
                Analysis::Ready(v) => v.clone(),
            };
            let Some(idx) = views.find(&sel.path) else {
                let what = match sel.source {
                    Source::Staged => "No staged changes in",
                    Source::Unstaged => "No unstaged changes in",
                    Source::Commit(_) | Source::Compare(..) => "No diff for",
                };
                crate::ui::panes::placeholder(ui, &format!("{what} {} (or a binary file)", sel.path));
                return;
            };
            let (kind, worktree) = match sel.source {
                Source::Commit(_) | Source::Compare(..) => (DiffKind::Commit, None),
                Source::Staged => (DiffKind::Staged, None),
                Source::Unstaged => (DiffKind::Unstaged, self.worktree_buffer(&sel.path)),
            };
            let mut view = DiffView::new(views, idx, kind, worktree);
            if let Source::Commit(id) = sel.source {
                view.removable = !self.stashes.iter().any(|s| s.id == id) && self.repo.in_head_history(id);
            }
            self.diff = Some((sel.clone(), view));
        }

        self.update_blame(ui.ctx());
        let (sel_now, d) = self.diff.as_mut().unwrap();
        if let Some((path, side, line)) = self.pending_goto.take() {
            if *sel_now.path == path && d.analysed() {
                d.goto_line(side, line);
                // screenshots: select this many lines from there
                if let Some(n) = std::env::var("GRAPHITE_SELECT").ok().and_then(|n| n.parse::<usize>().ok()) {
                    d.select_lines(n);
                }
            } else if *sel_now.path == path {
                self.pending_goto = Some((path, side, line)); // once it's analysed
            }
        }
        d.font_size = self.settings.editor_font_size;
        d.set_vim(self.settings.vim);
        d.ui(ui);
        let requests = d.take_requests();
        if !requests.is_empty() {
            self.handle(requests);
        }

        // re-run git diff on the unsaved text once typing pauses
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

    /// The changeset the Code movement tab shows: the Commit pane's commit, or its
    /// comparison.
    pub fn file_map_source(&self) -> Option<Source> {
        match (&self.compare, self.commit) {
            (Some(c), _) => Some(Source::Compare(c.old, c.new)),
            (None, Some(id)) => Some(Source::Commit(id)),
            _ => None,
        }
    }

    /// Opens the Code movement tab (or brings it to the front).
    pub fn open_file_map(&mut self) {
        self.show = Some(Tab::FileMap);
    }

    /// The Code movement tab: follows the Commit pane's commit.
    pub fn file_map_ui(&mut self, ui: &mut egui::Ui) {
        let Some(source) = self.file_map_source() else {
            crate::ui::panes::placeholder(ui, "Click a commit in the graph to see the code it moves.");
            return;
        };
        let ctx = ui.ctx().clone();
        let views = match self.analyses.get(source, move || ctx.request_repaint()) {
            Analysis::Running => {
                ui.centered_and_justified(|ui| ui.spinner());
                return;
            }
            Analysis::Failed(e) => {
                let e = format!("Could not diff this: {e}");
                crate::ui::panes::placeholder(ui, &e);
                return;
            }
            Analysis::Ready(v) => v.clone(),
        };
        // another changeset (or new views of it): build the view again
        if !self.file_map.as_ref().is_some_and(|(s, m)| *s == source && Arc::ptr_eq(&m.views, &views)) {
            self.file_map = Some((source, crate::diff::file_map::FileMapView::new(views)));
        }
        let (_, m) = self.file_map.as_mut().unwrap();
        m.font_size = self.settings.editor_font_size;
        m.vim = self.settings.vim;
        m.trace = self.settings.file_map_colours;
        m.filters = self.settings.file_map_filters.clone();
        if let Some(k) = self.map_keys.take() {
            m.press(&k);
        }
        m.ui(ui, self.focused_tab == Some(Tab::FileMap));
        // (saved with the other settings when it changes)
        self.settings.file_map_colours = m.trace;
        self.settings.file_map_filters = m.filters.clone();
        for r in m.take_requests() {
            match r {
                crate::diff::file_map::MapRequest::Open { path, side, line } => {
                    // the diff of that file, in this changeset
                    self.file = Some(FileSel { source, path: path.clone() });
                    self.pending_goto = Some((path, side, line));
                    self.show = Some(Tab::Diff);
                }
            }
        }
    }

    /// Hands the open diff its line blame, when that's turned on.
    fn update_blame(&mut self, ctx: &egui::Context) {
        use crate::blame::{Key, Rev};
        let Some((sel, d)) = self.diff.as_mut() else { return };
        d.show_blame = self.settings.blame;
        if !self.settings.blame || !d.analysed() {
            return;
        }
        if d.blame_keys.is_none() {
            let commit = |id: Option<Oid>| id.map(|id| Rev::Commit(id.to_string()));
            let text = |side: usize| Some(Rev::Text { hash: crate::blame::hash(&d.analysed_text(side)) });
            let head = self.repo.resolve("HEAD").ok();
            let revs = match sel.source {
                Source::Commit(id) => [commit(self.repo.first_parent(id)), commit(Some(id))],
                Source::Compare(a, b) => [commit(Some(a)), commit(Some(b))],
                Source::Staged => [commit(head), text(1)],
                Source::Unstaged => [text(0), text(1)],
            };
            let [old, new] = revs;
            let key = |rev: Option<Rev>, side: usize| Some(Key { rev: rev?, path: d.path_of(side)? });
            d.blame_keys = Some([key(old, 0), key(new, 1)]);
        }
        let keys = d.blame_keys.clone().unwrap_or_default();
        for (side, key) in keys.iter().enumerate() {
            let Some(key) = key else { continue };
            let ctx = ctx.clone();
            if let Some(b) = self.blames.get(key, || d.analysed_text(side), move || ctx.request_repaint()) {
                d.blame[side] = Some(b);
            }
        }
    }

    /// Back from the terminal: pick up commits, stashes and file changes.
    fn on_window_focus(&mut self) {
        // new commits may own lines that weren't committed before
        self.blames.clear();
        self.review.stale = true;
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
        self.review.stale = true;
        self.close_diff();
        self.analyses.clear();
        self.reload();
        self.refresh_local();
        // the shown commit again (it may have been rewritten away)
        if let Some(c) = self.compare.clone() {
            self.start_compare(c);
        } else if let Some(id) = self.commit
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
            Tab::Commit if self.compare.is_some() => "Compare".into(),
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
            Tab::Search => "Search History".into(),
            Tab::FileMap => match (&self.file_map, self.file_map_source()) {
                (Some((_, m)), Some(Source::Compare(..))) => format!("Code movement · {} → {}", m.views.old_label, m.views.new_label).into(),
                (_, Some(Source::Commit(id))) => format!("Code movement · {}", &id.to_string()[..7]).into(),
                _ => "Code movement".into(),
            },
            Tab::Repos => match self.repos.tree.as_ref().map(crate::repos::Node::repo_count) {
                Some(n) => format!("Repositories · {n}").into(),
                None => "Repositories".into(),
            },
            Tab::Review => match self.review.open_tasks() {
                0 => "Branch Review".into(),
                n => format!("Branch Review · {n} task{}", if n == 1 { "" } else { "s" }).into(),
            },
            Tab::Merge => match self.merge_path.as_ref().and_then(|p| self.merges.get(p)) {
                Some(m) => m.title().into(),
                None => "Merge".into(),
            },
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        let c = theme::Colors::of(ui);
        let bg = if matches!(tab, Tab::Diff | Tab::FileMap | Tab::Settings | Tab::Merge | Tab::Review) { c.editor_bg } else { c.sidebar_bg };
        ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
        match tab {
            Tab::Changes => self.changes_ui(ui),
            Tab::Commit => self.commit_ui(ui),
            Tab::Graph => self.graph_ui(ui),
            Tab::Stashes => self.stashes_ui(ui),
            Tab::Diff => self.diff_ui(ui),
            Tab::Settings => self.settings_ui(ui),
            Tab::Merge => self.merge_ui(ui),
            Tab::Search => self.search_ui(ui),
            Tab::Review => self.review_ui(ui),
            Tab::Repos => self.repos_ui(ui),
            Tab::FileMap => self.file_map_ui(ui),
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
            if s.review.source() == Some(source) {
                s.review.view = None;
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
        // F11: fullscreen (no title bar), and back
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
        }

        self.state.focused_tab = self.dock.find_active_focused().map(|(_, t)| *t);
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
        self.state.confirm_ui(&ctx);
        self.state.compare_dialog(&ctx);
        if let Some(path) = self.state.switch_repo.take() {
            self.switch_repo(path, &ctx);
        }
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
