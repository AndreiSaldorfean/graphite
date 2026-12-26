//! The window: a bar with the pages (changes, history, review, compare,
//! stashes, search, settings), the page itself, and a status bar. A page has
//! all its task needs, so nothing has to be opened beside it.
//! This file holds the state and the git side; `ui::pages` lays the pages
//! out and `ui::panes` draws what's in them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui;
use git2::Oid;

use crate::buffer::{Buffer, Lines};
use crate::diff::analysis::{Analyses, Source, State as Analysis};
use crate::diff::view::{DiffKind, DiffView, Request};
use crate::graph;
use crate::repo::{ChangedFile, Commit, LocalStatus, Ref, Repo, Stash, Version};
use crate::settings::{FileView, Fonts, Settings, Theme};
use crate::ui::{layout::Sizes, theme};

const HISTORY_LIMIT: usize = 5000;
/// commits listed per side of a comparison
const COMPARE_LOG: usize = 1000;
/// re-run git diff this long after the last keystroke
const REANALYSE_AFTER: Duration = Duration::from_millis(200);

/// The pages, in the order the bar shows them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Page {
    /// staged, unstaged and conflicted files, with their diff or merge editor
    Changes,
    /// the commit graph, and the commit picked in it
    History,
    /// the checked-out branch against a target, like a pull request
    Review,
    /// two branches, tags or commits against each other
    Compare,
    Stashes,
    /// text searched across the history
    Search,
    Settings,
}

impl Page {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "changes" => Page::Changes,
            "history" => Page::History,
            "review" => Page::Review,
            "compare" => Page::Compare,
            "stashes" => Page::Stashes,
            "search" => Page::Search,
            "settings" => Page::Settings,
            _ => return None,
        })
    }
}

/// What a page was showing when it was left, to find it that way again.
#[derive(Default)]
struct Place {
    commit: Option<Oid>,
    files: Vec<ChangedFile>,
    file: Option<FileSel>,
    order: Vec<FileSel>,
    picked: HashSet<FileSel>,
    /// the diff's cursor: (side, line)
    cursor: Option<(usize, usize)>,
    map_open: bool,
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
    /// move a commit a remote already has `by` places (up when positive)
    MoveCommit { id: Oid, by: isize },
}

/// Comparing two revisions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub old: Oid,
    pub new: Oid,
    /// what the user picked
    pub old_name: String,
    pub new_name: String,
}

impl Comparison {
    /// The diff of the two, as they are.
    pub fn source(&self) -> Source {
        Source::Compare(self.old, self.new)
    }
}

/// The Compare page's tabs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CompareTab {
    /// what the new side has and the old one doesn't, commit by commit
    Commits,
    /// what differs, file by file
    Diff,
    /// where code moved between the two
    Moves,
    /// the whole patch as text
    Raw,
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
    pub page: Page,
    /// the other pages, as they were left
    places: HashMap<Page, Place>,
    /// panel sizes the user dragged
    pub sizes: Sizes,
    /// the logo, once it's on the GPU
    pub logo: Option<egui::TextureHandle>,
    /// this page's commit or stash (its files are in `files`)
    pub commit: Option<Oid>,
    /// what the Compare page compares
    pub compare: Option<Comparison>,
    /// refs may have moved since: compare again when the page is opened
    compare_stale: bool,
    /// the Compare page's pickers: from, to
    pub compare_inputs: [String; 2],
    pub compare_tab: CompareTab,
    /// its other tabs, as they were left
    compare_places: HashMap<CompareTab, Place>,
    /// a commit picked with "Select for Compare"
    pub compare_mark: Option<Oid>,
    /// the commits only the new side has, with their messages' bodies (at
    /// most COMPARE_LOG), and how many there are
    pub compare_log: Vec<(Commit, String)>,
    pub compare_total: usize,
    /// how many only the old side has
    pub compare_behind: usize,
    /// the files that differ
    pub compare_files: Vec<ChangedFile>,
    /// the patch as text
    pub compare_raw: Option<crate::diff::raw::RawDiff>,
    /// merge editors of conflicted files (kept while switching files)
    pub merges: HashMap<String, crate::merge::editor::MergeEditor>,
    /// the conflicted file the Changes page shows, in the merge editor
    pub merge_path: Option<String>,
    /// a merge / rebase / cherry-pick / revert in progress
    pub operation: Option<crate::repo::Operation>,
    pub confirm: Option<Confirm>,
    /// what the remove-from-commit dialog says about its commit (summary,
    /// commits replayed after it, already pushed), read once when it opens:
    /// walking the history every frame froze the window on big repos
    pub remove_info: Option<(Oid, String, usize, bool)>,
    /// files of this page's commit, stash or comparison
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
    /// scroll the graph to the picked commit (its rows changed height)
    pub reveal_commit: bool,
    window_focused: bool,
    shot: Option<crate::devshot::Shot>,
    pub blames: crate::blame::Blames,
    /// the history search being typed, and the one running or shown
    pub search_query: crate::search::Query,
    pub search: Option<crate::search::Search>,
    /// the Changes page's commit message, as typed so far
    pub commit_message: String,
    /// the commit goes into HEAD instead (git commit --amend)
    pub commit_amend: bool,
    /// why the last history rewrite (move, reword) didn't happen, over the graph
    pub history_notice: Option<String>,
    /// the commit being dragged to a new place in the graph
    pub dragging: Option<Oid>,
    /// the commit whose message is being edited, and the message so far
    pub reword: Option<(Oid, String)>,
    /// the Stashes page's filter text
    pub stash_query: String,
    /// the stash being renamed, and its new message as typed so far
    pub stash_rename: Option<(Oid, String)>,
    /// result commits folded shut
    pub search_folded: HashSet<Oid>,
    /// put the cursor here once the diff of this file is open: (path, side, line)
    pub pending_goto: Option<(String, usize, usize)>,
    /// and this row at the top, if it was scrolled there before
    pub pending_top: Option<f32>,
    /// the places lines were blamed from, to go back to
    pub trail: crate::trail::Trail,
    /// the graph lists only commits that move code (at least this many lines)
    pub moves_filter: bool,
    pub moves_min_lines: u32,
    /// finding which commits of the graph move code, and for which history
    pub move_scan: Option<(crate::moves::Scanner, Option<Oid>, usize)>,
    /// Branch Review: the branch against its target, notes, AI chat
    pub review: crate::review::Review,
    /// GitHub or Bitbucket: the commits' pull requests, the authors' pictures
    pub forge: crate::forge::Forge,
    /// the repositories to switch between (kept when the repository changes)
    pub repos: crate::repos::Explorer,
    /// they're listed beside the page
    pub repos_open: bool,
    /// make this repository the working one after this frame
    pub switch_repo: Option<std::path::PathBuf>,
    /// show the moved code of the page's commit or comparison, not a file
    pub map_open: bool,
    /// pick this move once the moved code is on screen
    pub pending_move: Option<usize>,
    /// the moved code each page shows, and of which changeset
    pub file_maps: HashMap<Page, (Source, crate::diff::file_map::FileMapView)>,
    /// screenshots: keys for the moved code, once it's on screen
    pub map_keys: Option<String>,
}

pub struct App {
    state: State,
    /// settings the fonts / theme were last set up for
    applied: Option<Settings>,
    saved_sizes: Sizes,
    /// don't touch the user's config (screenshots)
    ephemeral: bool,
}

/// The old side of a pull request's diff.
pub fn merge_base_label(base: Oid, target: &str) -> String {
    format!("{} · where it left {target}", &base.to_string()[..8])
}

const SIZES_FILE: &str = "panels.json";

/// The list of repositories for `repo`: the folder graphite was started on, or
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

impl App {
    /// `browse`: the folder graphite was started on, when it isn't a
    /// repository itself (its repositories are listed beside the page).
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
        // screenshots: ask this address for pull requests and pictures
        if ephemeral {
            settings.connect = env("GRAPHITE_FORGE").is_some();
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
        let sizes: Sizes = if ephemeral { None } else { crate::settings::load_json(SIZES_FILE) }.unwrap_or_default();
        let browsing = browse.is_some();
        let repos = explorer_for(&repo, &mut settings, browse);
        let mut state = State::new(repo, settings, shot, repos);
        state.sizes = sizes.clone();
        state.graph_focus = env("GRAPHITE_FOCUS");
        if let Some(q) = env("GRAPHITE_PICKER") {
            state.focus_query = if q == "1" { String::new() } else { q };
            state.open_picker = true;
        }
        state.reload();
        state.refresh_local();
        let page = env("GRAPHITE_SHOW").and_then(|p| Page::named(&p));
        state.open_first_page(page);
        // screenshots: a commit message typed on the Changes page
        if let Some(m) = env("GRAPHITE_COMMIT_MESSAGE") {
            state.commit_message = m.replace("\\n", "\n");
        }
        // screenshots: the shown commit's message being edited
        if env("GRAPHITE_REWORD").is_some()
            && let Some(id) = state.commit
        {
            state.start_reword(id);
        }
        // screenshots: the Stashes page searched, or its open stash renamed
        if let Some(q) = env("GRAPHITE_STASH_QUERY") {
            state.stash_query = q;
        }
        if let (Some(text), Some(id)) = (env("GRAPHITE_STASH_RENAME"), state.commit) {
            state.stash_rename = Some((id, text));
        }
        // screenshots: ask to remove these files from the shown commit
        if let (Some(paths), Some(id)) = (env("GRAPHITE_REMOVE"), state.commit) {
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
            let (old, new) = spec.split_once("..").unwrap_or((spec.as_str(), "HEAD"));
            state.compare_revs(old, new);
            match env("GRAPHITE_COMPARE_TAB").as_deref() {
                Some("commits") => state.show_compare_tab(CompareTab::Commits),
                Some("moves") => state.show_compare_tab(CompareTab::Moves),
                Some("raw") => state.show_compare_tab(CompareTab::Raw),
                _ => {}
            }
            // and open one of its commits
            if let Some(id) = env("GRAPHITE_COMPARE_OPEN").and_then(|rev| state.repo.resolve(&rev).ok()) {
                state.show_compare_tab(CompareTab::Commits);
                state.pick_commit(id);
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
            state.go(Page::Review);
            state.review.sub = match sub.as_str() {
                "overview" => crate::review::Sub::Overview,
                "commits" => crate::review::Sub::Commits,
                "notes" => crate::review::Sub::Notes,
                "moves" => crate::review::Sub::Moves,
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
        // screenshots: show the moved code of the shown commit
        if env("GRAPHITE_FILEMAP").is_some() {
            state.open_file_map();
            state.map_keys = env("GRAPHITE_MAP_KEYS");
        }
        // screenshots: switch to this repository after the first frame, as
        // picking it in the list does
        if let Some(p) = env("GRAPHITE_SWITCH") {
            let p = std::path::PathBuf::from(p);
            state.switch_repo = Some(p.canonicalize().unwrap_or(p));
        }
        if browsing {
            // stepping through repositories: each opens on its latest commit
            if state.page == Page::History && state.commit.is_none() {
                state.pick_latest();
            }
            state.toggle_repos();
        } else if env("GRAPHITE_REPOS").is_some() {
            state.toggle_repos();
        }
        Self { state, applied: None, saved_sizes: sizes, ephemeral }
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
            style.spacing.button_padding = egui::vec2(10.0, 4.0);
            style.spacing.interact_size.y = 26.0;
            style.spacing.window_margin = egui::Margin::same(18);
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

    /// Saves the panel sizes once a drag is over.
    fn save_sizes(&mut self, ctx: &egui::Context) {
        if !self.ephemeral && self.state.sizes != self.saved_sizes && !ctx.input(|i| i.pointer.any_down()) {
            self.saved_sizes = self.state.sizes.clone();
            crate::settings::save_json(SIZES_FILE, &self.saved_sizes);
        }
    }

    /// Makes the repository at `path` the working one: everything shown is
    /// read again from it; the page, the settings and the list of repositories stay.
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
        next.sizes = std::mem::take(&mut s.sizes);
        next.logo = s.logo.take();
        next.repos_open = s.repos_open;
        next.map_open = s.map_open;
        next.reload();
        next.refresh_local();
        next.go(s.page);
        // a commit was open: so is this repository's latest one
        if s.page == Page::History && s.commit.is_some() {
            next.pick_latest();
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("graphite — {}", next.repo.name())));
        self.state = next;
    }
}

impl State {
    /// A fresh state for `repo`; nothing is read yet (`reload` does that).
    fn new(repo: Repo, settings: Settings, shot: Option<crate::devshot::Shot>, repos: crate::repos::Explorer) -> Self {
        let analyses = Analyses::new(repo.git_dir());
        let review = crate::review::Review::new(repo.git_dir());
        let repo_workdir = repo.workdir().unwrap_or_else(|| repo.git_dir());
        let forge = crate::forge::Forge::new(&repo.remotes(), repo_workdir.clone(), repo.git_dir());
        State {
            repo,
            branch: String::new(),
            commits: Vec::new(),
            rows: Vec::new(),
            refs: HashMap::new(),
            stashes: Vec::new(),
            status: LocalStatus::default(),
            page: Page::History,
            places: HashMap::new(),
            sizes: Sizes::new(),
            logo: None,
            commit: None,
            compare: None,
            compare_stale: false,
            compare_inputs: [String::new(), String::new()],
            compare_tab: CompareTab::Diff,
            compare_places: HashMap::new(),
            compare_mark: None,
            compare_log: Vec::new(),
            compare_total: 0,
            compare_behind: 0,
            compare_files: Vec::new(),
            compare_raw: None,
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
            reveal_commit: false,
            window_focused: true,
            shot,
            blames: crate::blame::Blames::new(repo_workdir),
            search_query: crate::search::Query { code: true, messages: true, all: true, ..Default::default() },
            search: None,
            commit_message: String::new(),
            commit_amend: false,
            reword: None,
            history_notice: None,
            dragging: None,
            stash_query: String::new(),
            stash_rename: None,
            search_folded: HashSet::new(),
            pending_goto: None,
            pending_top: None,
            trail: Default::default(),
            moves_filter: false,
            moves_min_lines: 3,
            move_scan: None,
            review,
            forge,
            repos,
            repos_open: false,
            switch_repo: None,
            map_open: false,
            pending_move: None,
            file_maps: HashMap::new(),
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
            self.forge.set_tips(self.refs.keys());
            self.stashes = self.repo.stashes()?;
            self.status = self.repo.status()?;
            self.branch = self.repo.head_name();
            Ok(())
        })();
        self.error = result.err().map(|e| e.to_string());
    }

    /// The page to start on: where the work is, or what a screenshot asks for.
    fn open_first_page(&mut self, wanted: Option<Page>) {
        let dirty = !(self.status.staged.is_empty() && self.status.unstaged.is_empty() && self.status.conflicted.is_empty());
        let shot = self.shot.as_ref().map(|s| (s.commit.clone(), s.file.clone()));
        let (commit, file) = shot.unwrap_or_default();
        self.go(wanted.unwrap_or(if commit.as_deref() == Some("local") || (commit.is_none() && dirty) { Page::Changes } else { Page::History }));
        match commit.as_deref() {
            Some("local") => {
                if let Some(f) = file {
                    let (source, path) = match f.strip_prefix("staged:") {
                        Some(p) => (Source::Staged, p.to_string()),
                        None => (Source::Unstaged, f),
                    };
                    self.file = Some(FileSel { source, path });
                }
            }
            Some(rev) => match self.repo.resolve(rev) {
                Ok(id) => {
                    self.pick_commit(id);
                    if let Some(path) = file {
                        self.file = Some(FileSel { source: Source::Commit(id), path });
                    }
                }
                Err(e) => self.error = Some(e.to_string()),
            },
            None => {}
        }
    }

    /// Takes down what's on show, to find it that way again.
    fn leave_place(&mut self) -> Place {
        // not on screen yet: where it was about to go
        self.pending_top = None;
        let goto = self.pending_goto.take().map(|(_, side, line)| (side, line));
        let cursor = goto.or(self.diff.as_ref().map(|(_, d)| d.cursor()));
        self.close_diff();
        Place {
            commit: self.commit.take(),
            files: std::mem::take(&mut self.files),
            file: self.file.take(),
            order: std::mem::take(&mut self.order),
            picked: std::mem::take(&mut self.picked),
            cursor,
            map_open: std::mem::take(&mut self.map_open),
        }
    }

    fn enter_place(&mut self, place: Place) {
        self.commit = place.commit;
        self.files = place.files;
        self.file = place.file;
        self.order = place.order;
        self.picked = place.picked;
        self.map_open = place.map_open;
        self.pending_goto = self.file.as_ref().zip(place.cursor).map(|(f, (side, line))| (f.path.clone(), side, line));
        self.reveal_commit = true;
    }

    /// Turns to a tab of the Compare page, as it was left.
    pub fn show_compare_tab(&mut self, tab: CompareTab) {
        if tab != self.compare_tab {
            let left = self.leave_place();
            self.compare_places.insert(self.compare_tab, left);
            let back = self.compare_places.remove(&tab).unwrap_or_default();
            self.enter_place(back);
            self.compare_tab = tab;
        }
    }

    /// Turns to a page, which shows what it did when it was left.
    pub fn go(&mut self, page: Page) {
        if page != self.page {
            let left = self.leave_place();
            self.places.insert(self.page, left);
            let back = self.places.remove(&page).unwrap_or_default();
            self.enter_place(back);
            self.page = page;
        }
        match page {
            Page::Changes if self.file.is_none() && self.merge_path.is_none() => self.first_change(),
            Page::Compare => {
                if self.compare_inputs.iter().all(String::is_empty) {
                    // this branch against the usual one to merge into
                    self.compare_inputs = [crate::review::Review::default_target(&self.repo, &self.branch), self.branch.clone()];
                    self.compare_picked();
                } else if std::mem::take(&mut self.compare_stale)
                    && let Some(c) = self.compare.clone()
                {
                    self.compare_revs(&c.old_name, &c.new_name);
                }
            }
            Page::Stashes => self.check_stash(),
            _ => {}
        }
    }

    /// Shows the first conflicted or changed file.
    fn first_change(&mut self) {
        if let Some(f) = self.status.conflicted.first() {
            let path = f.path.clone();
            self.open_merge(&path);
            return;
        }
        let first = self.status.unstaged.first().map(|f| (Source::Unstaged, f)).or(self.status.staged.first().map(|f| (Source::Staged, f)));
        self.file = first.map(|(source, f)| FileSel { source, path: f.path.clone() });
    }

    /// The Stashes page always has a stash open, if there is one: the first
    /// one, unless the one shown is still there.
    fn check_stash(&mut self) {
        if self.commit.is_some_and(|id| self.stashes.iter().any(|s| s.id == id)) {
            return;
        }
        self.close_commit();
        if let Some(s) = self.stashes.first() {
            self.pick_commit(s.id);
        }
    }

    /// Commits the staged files with the typed message (or amends HEAD).
    pub fn commit_changes(&mut self) {
        let amend = self.commit_amend;
        match self.repo.commit_staged(&self.commit_message, amend) {
            Ok(_) => {
                self.commit_message.clear();
                self.commit_amend = false;
                self.error = None;
                self.reload_all();
            }
            Err(e) => self.error = Some(format!("{}: {e:#}", if amend { "amending" } else { "committing" })),
        }
    }

    /// Turns amending on or off. On, an empty message box gets HEAD's
    /// message to edit; off, that message goes again if it wasn't changed.
    pub fn set_commit_amend(&mut self, on: bool) {
        let head = self.repo.resolve("HEAD").ok().map(|id| self.repo.full_message(id));
        let has_head = head.is_some();
        match head {
            Some(m) if on && self.commit_message.trim().is_empty() => self.commit_message = m,
            Some(m) if !on && self.commit_message == m => self.commit_message.clear(),
            _ => {}
        }
        self.commit_amend = on && has_head;
    }

    /// Whether commit `id`'s history can be rewritten here: it's in the
    /// current branch's history, and not a stash.
    pub fn can_rewrite(&self, id: Oid) -> bool {
        !self.stashes.iter().any(|s| s.id == id) && self.repo.in_head_history(id)
    }

    /// Opens the message of commit `id` for editing.
    pub fn start_reword(&mut self, id: Oid) {
        if self.can_rewrite(id) {
            self.reword = Some((id, self.repo.full_message(id)));
        }
    }

    /// Gives commit `id` a new message, then shows it.
    pub fn reword_commit(&mut self, id: Oid, message: &str) {
        let result = self.repo.reword_commit(id, message);
        self.after_rewrite(result, "Can't edit the message");
    }

    /// Moves commit `id` `by` places, up (later) when positive; asks first
    /// if a remote has what it rewrites. Why not, if it can't be moved.
    pub fn request_move(&mut self, id: Oid, by: isize) {
        if let Err(e) = self.repo.move_check(id, by) {
            self.history_notice = Some(format!("Can't move {} {}: {e:#}", &id.to_string()[..8], self.repo.summary(id).unwrap_or_default()));
            return;
        }
        if self.repo.move_is_pushed(id, by) {
            self.confirm = Some(Confirm::MoveCommit { id, by });
        } else {
            self.move_commit(id, by);
        }
    }

    pub fn move_commit(&mut self, id: Oid, by: isize) {
        let result = self.repo.move_commit(id, by);
        self.after_rewrite(result, "Can't move the commit");
    }

    /// The current branch's commits among those listed, following first
    /// parents from HEAD: each one's place on it, newest 0.
    pub fn head_chain(&self) -> HashMap<Oid, usize> {
        let index: HashMap<Oid, usize> = self.commits.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
        let mut out = HashMap::new();
        let mut at = self.repo.resolve("HEAD").ok();
        while let Some(id) = at
            && let Some(&i) = index.get(&id)
        {
            out.insert(id, out.len());
            at = self.commits[i].parents.first().copied();
        }
        out
    }

    /// After history was rewritten: everything again, the commit (new id) shown.
    fn after_rewrite(&mut self, result: anyhow::Result<Oid>, what: &str) {
        self.reload_all();
        match result {
            Ok(id) => {
                self.error = None;
                self.history_notice = None;
                if self.page == Page::History {
                    self.pick_commit(id);
                    self.reveal_commit = true;
                }
            }
            // over the graph, where it's seen (the status bar is easy to miss)
            Err(e) => self.history_notice = Some(format!("{what}: {e:#}")),
        }
    }

    /// Gives stash `id` a new message; it stays where it is in the list.
    pub fn rename_stash(&mut self, id: Oid, message: &str) {
        let Some(index) = self.stashes.iter().find(|s| s.id == id).map(|s| s.index) else { return };
        match self.repo.rename_stash(index, message) {
            Ok(()) => self.reload(),
            Err(e) => self.error = Some(format!("renaming stash@{{{index}}}: {e:#}")),
        }
    }

    /// Opens a commit on the History page.
    pub fn show_in_history(&mut self, id: Oid) {
        self.go(Page::History);
        if self.graph_focus.is_some() && !self.commits.iter().any(|c| c.id == id) {
            self.focus_graph(None);
        }
        self.pick_commit(id);
        self.reveal_commit = true;
    }

    /// Back to the page's list alone.
    pub fn close_commit(&mut self) {
        self.close_diff();
        self.commit = None;
        self.files.clear();
        self.file = None;
        self.picked.clear();
        self.reveal_commit = true;
    }

    /// Opens a commit's diff of `path` with the cursor on `line` of `side`
    /// (0: before, 1: after), e.g. from a search result.
    pub fn open_at(&mut self, id: Oid, path: &str, side: usize, line: usize) {
        self.pick_commit(id);
        self.open(FileSel { source: Source::Commit(id), path: path.to_string() });
        self.pending_goto = Some((path.to_string(), side, line));
    }

    /// This page shows commit (or stash) `id`: its files, the first one open.
    pub fn pick_commit(&mut self, id: Oid) {
        if self.commit == Some(id) {
            return;
        }
        match self.repo.changed_files(id) {
            Ok(files) => {
                // the list makes room for the commit
                self.reveal_commit |= self.commit.is_none();
                self.commit = Some(id);
                self.picked.clear();
                self.file = files.first().map(|f| FileSel { source: Source::Commit(id), path: f.path.clone() });
                self.files = files;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// Opens the newest commit of the checked-out branch.
    fn pick_latest(&mut self) {
        if let Some(id) = self.repo.resolve("HEAD").ok().or(self.commits.first().map(|c| c.id)) {
            self.pick_commit(id);
        }
    }

    /// Lists the repositories beside the page, or puts them away.
    pub fn toggle_repos(&mut self) {
        self.repos_open = !self.repos_open;
        self.repos.focus = self.repos_open;
        self.repos.reveal = self.repos_open;
    }

    /// Opens a file's diff.
    pub fn open(&mut self, sel: FileSel) {
        if self.page == Page::Changes {
            self.merge_path = None;
        }
        self.map_open = false;
        self.file = Some(sel);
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

    /// Compares the two picked revisions, once both name one.
    pub fn compare_picked(&mut self) {
        let [a, b] = self.compare_inputs.clone();
        if !a.is_empty() && !b.is_empty() {
            self.compare_revs(&a, &b);
        }
    }

    /// Compares two revisions, by name, on the Compare page: their files as
    /// they are, whatever either side did since they diverged.
    pub fn compare_revs(&mut self, old: &str, new: &str) {
        let found = (|| {
            let (a, b) = (self.repo.resolve(old)?, self.repo.resolve(new)?);
            let (log, total) = self.repo.log_between(b, a, COMPARE_LOG)?;
            let (_, behind) = self.repo.log_between(a, b, 0)?;
            anyhow::Ok((a, b, log, total, behind, self.repo.compare_files(a, b)?))
        })();
        let (a, b, log, total, behind, files) = match found {
            Ok(x) => x,
            Err(e) => {
                self.error = Some(format!("comparing: {e:#}"));
                return;
            }
        };
        self.compare_inputs = [old.to_string(), new.to_string()];
        self.compare_stale = false;
        self.go(Page::Compare);
        let cmp = Comparison { old: a, new: b, old_name: old.to_string(), new_name: new.to_string() };
        if self.compare.as_ref() != Some(&cmp) {
            self.close_diff(); // it names the two sides
        }
        self.compare_log = log.into_iter().map(|c| {
            let body = self.repo.body(c.id);
            (c, body)
        }).collect();
        (self.compare_total, self.compare_behind) = (total, behind);
        // the Diff tab's files, open or not
        let tab = self.compare_tab;
        self.show_compare_tab(CompareTab::Diff);
        let source = cmp.source();
        // comparing again keeps the open file
        if !self.file.as_ref().is_some_and(|s| s.source == source && files.iter().any(|f| f.path == s.path)) {
            self.file = files.first().map(|f| FileSel { source, path: f.path.clone() });
            self.pending_goto = None;
            self.picked.clear();
        }
        self.files = files.clone();
        self.compare_files = files;
        self.show_compare_tab(tab);
        self.compare = Some(cmp);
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
        self.go(Page::Changes);
        self.close_diff();
        self.file = None;
        self.picked.clear();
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
                self.first_change();
            }
        }
    }

    /// The merge editor pane.
    pub fn merge_ui(&mut self, ui: &mut egui::Ui) {
        let Some(path) = self.merge_path.clone() else {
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
            Confirm::MoveCommit { id, by } => self.move_commit(id, by),
            Confirm::MergeReview { branch, target } => self.merge_review(&branch, &target, crate::review::MergeMethod::Merge),
            Confirm::MergeBranch(name) => {
                let result = self.repo.merge(&name);
                self.reload_all();
                match result {
                    Ok(false) => self.error = None,
                    Ok(true) => {
                        self.go(Page::Changes);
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
                        self.go(Page::Changes);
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
                // the comparison lists the commit too: show it by itself
                if self.page == Page::Compare {
                    self.go(Page::History);
                }
                self.pick_commit(new);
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
        let shown = self.commit.is_some();
        self.reload_all();
        // the commit got a new id: show it (it's HEAD, or as many below it)
        if self.error.is_none() && shown
            && let Ok(id) = self.repo.resolve(&format!("HEAD~{}", plan.rewrites))
        {
            self.pick_commit(id);
        }
    }

    /// Stages files, then shows the one that moves up into row `at`.
    pub fn stage_and_advance(&mut self, paths: &[String], at: Option<usize>) {
        let before = self.status.staged.len();
        self.stage_files(paths);
        // staged files are listed first, so the rows below them shift
        self.pending_row = at.map(|i| i + self.status.staged.len().saturating_sub(before));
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
                Request::ShowInMap(id) => {
                    self.show_move(id);
                    continue;
                }
                Request::Save => self.save(),
                Request::OpenBlame { from, commit, path, line } => {
                    self.follow_blame(from, commit, &path, line);
                    return;
                }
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
            crate::ui::panes::placeholder(ui, "Pick a file to see its changes.");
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
                view.commit = Some(id);
                view.removable = !self.stashes.iter().any(|s| s.id == id) && self.repo.in_head_history(id);
            }
            if let Source::Compare(..) = sel.source
                && let Some(c) = &self.compare
            {
                view.labels = Some([c.old_name.clone(), c.new_name.clone()]);
            }
            self.diff = Some((sel.clone(), view));
        }

        self.update_blame(ui.ctx());
        let (sel_now, d) = self.diff.as_mut().unwrap();
        if let Some((path, side, line)) = self.pending_goto.take() {
            let top = self.pending_top.take();
            if *sel_now.path == path && d.analysed() {
                d.goto_line(side, line);
                d.restore_rows = top;
                // screenshots: select this many lines from there
                if let Some(n) = std::env::var("GRAPHITE_SELECT").ok().and_then(|n| n.parse::<usize>().ok()) {
                    d.select_lines(n);
                }
            } else if *sel_now.path == path {
                self.pending_goto = Some((path, side, line)); // once it's analysed
                self.pending_top = top;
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

    /// The changeset whose moved code this page can show.
    pub fn file_map_source(&self) -> Option<Source> {
        match self.page {
            Page::Review if self.review.sub == crate::review::Sub::Moves => self.review.source(),
            Page::Compare if self.compare_tab != CompareTab::Commits => self.compare.as_ref().map(Comparison::source),
            // staged or unstaged, as the open file
            Page::Changes => self.file.as_ref().map(|f| f.source),
            Page::Settings => None,
            _ => self.commit.map(Source::Commit),
        }
    }

    /// How many blocks of code that changeset moves, once it's known.
    pub fn move_count(&self) -> Option<usize> {
        self.analyses.ready(self.file_map_source()?).map(|v| v.move_count())
    }

    /// "13 moves, 2 refactorings", once it's known and if there are any.
    pub fn move_summary(&self) -> Option<String> {
        self.analyses.ready(self.file_map_source()?).filter(|v| v.move_count() > 0).map(|v| v.map.summary())
    }

    /// Whether the page shows its moved code in place of a file. Commits
    /// that move nothing show their files, without leaving it for the next.
    pub fn shows_map(&self) -> bool {
        self.map_open && self.file_map_source().is_some() && self.move_count() != Some(0)
    }

    /// Whether the moved code has a row over the page's files: a comparison
    /// has a tab for it instead.
    pub fn shows_map_row(&self) -> bool {
        self.page != Page::Compare || self.compare_tab == CompareTab::Commits
    }

    /// Shows where the code of the page's changeset moved.
    pub fn open_file_map(&mut self) {
        self.map_open = true;
        self.picked.clear();
    }

    /// Shows one of the page's moves or refactorings in Code movement.
    pub fn show_move(&mut self, id: usize) {
        match self.page {
            Page::Review if self.review.sub != crate::review::Sub::Commits => self.review.sub = crate::review::Sub::Moves,
            Page::Compare if self.compare_tab != CompareTab::Commits => self.show_compare_tab(CompareTab::Moves),
            _ => self.open_file_map(),
        }
        self.pending_move = Some(id);
    }

    /// The moved code: a map of the files, and the two ends of a move.
    pub fn file_map_ui(&mut self, ui: &mut egui::Ui) {
        let Some(source) = self.file_map_source() else {
            crate::ui::panes::placeholder(ui, "Pick a commit to see the code it moves.");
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
        if !self.file_maps.get(&self.page).is_some_and(|(s, m)| *s == source && Arc::ptr_eq(&m.views, &views)) {
            self.file_maps.insert(self.page, (source, crate::diff::file_map::FileMapView::new(views)));
        }
        let Some((_, m)) = self.file_maps.get_mut(&self.page) else { return };
        m.font_size = self.settings.editor_font_size;
        m.vim = self.settings.vim;
        m.trace = self.settings.file_map_colours;
        m.filters = self.settings.file_map_filters.clone();
        if let Some(id) = self.pending_move.take() {
            m.reveal_move(id);
        }
        if let Some(k) = self.map_keys.take() {
            m.press(&k);
        }
        // it has the keyboard from a click in it until one elsewhere
        let id = egui::Id::unique(("file-map-keys", self.page));
        let area = ui.available_rect_before_wrap();
        let focused = crate::ui::layout::keyboard_area(ui, id);
        if ui.rect_contains_pointer(area) && ui.input(|i| i.pointer.primary_pressed()) {
            ui.memory_mut(|m| m.request_focus(id));
        }
        m.ui(ui, focused);
        // (saved with the other settings when it changes)
        self.settings.file_map_colours = m.trace;
        self.settings.file_map_filters = m.filters.clone();
        for r in m.take_requests() {
            match r {
                crate::diff::file_map::MapRequest::Open { path, side, line } => {
                    // the diff of that file, in this changeset
                    if self.page == Page::Review && self.review.sub == crate::review::Sub::Moves {
                        self.review.file = Some(path);
                        self.review.sub = crate::review::Sub::Diff;
                        self.review.pending_line = Some((side, line));
                    } else {
                        if self.page == Page::Compare && self.compare_tab == CompareTab::Moves {
                            self.show_compare_tab(CompareTab::Diff);
                        }
                        self.open(FileSel { source, path: path.clone() });
                        self.pending_goto = Some((path, side, line));
                    }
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
        // the pull requests of the lines the cursor and the pointer are on
        d.blame_prs.clear();
        for o in d.blamed() {
            let Ok(id) = Oid::from_str(&o.id) else { continue };
            match self.forge.link(id, &o.summary) {
                Some(pr) => {
                    d.blame_prs.insert(id, pr);
                }
                None if !o.uncommitted() => self.forge.ask(ctx, id, true),
                None => {}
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
        self.compare_stale = true;
        if self.page == Page::Stashes {
            self.check_stash();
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
        self.forge.refresh();
        self.review.stale = true;
        self.close_diff();
        self.analyses.clear();
        self.reload();
        self.refresh_local();
        // branches may have moved: compare again, now or when the page opens
        if self.page == Page::Compare
            && let Some(c) = self.compare.clone()
        {
            self.compare_revs(&c.old_name, &c.new_name);
        } else {
            self.compare_stale = true;
        }
        if self.page == Page::Stashes {
            self.check_stash();
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if let Some(shot) = &mut self.state.shot {
            shot.input(raw_input);
        }
    }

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
        s.forge.update(&ctx, s.settings.connect, &s.commits);
        // F5, not a letter: letters belong to the diff view's Vim keys
        if ctx.input(|i| i.key_pressed(egui::Key::F5)) {
            s.reload_all();
        }
        // F11: fullscreen (no title bar), and back
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
        }

        // Ctrl+1 … Ctrl+7, before the diff view sees the keys
        for (i, &(page, ..)) in crate::ui::pages::PAGES.iter().enumerate() {
            let key = [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6, egui::Key::Num7][i];
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key)) {
                s.go(page);
            }
        }
        // back and forward along what was blamed, as in a browser
        if !s.trail.is_empty() {
            let step = ctx.input_mut(|i| {
                let back = i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowLeft) || i.pointer.button_pressed(egui::PointerButton::Extra1);
                let forward = i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowRight) || i.pointer.button_pressed(egui::PointerButton::Extra2);
                (back || forward).then_some(back)
            });
            if let Some(back) = step {
                s.step_trail(back);
            }
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O)) {
            s.toggle_repos();
        }
        s.window_ui(ui);

        self.state.confirm_discard_ui(&ctx);
        self.state.confirm_amend_ui(&ctx);
        self.state.reword_ui(&ctx);
        self.state.confirm_ui(&ctx);
        if let Some(path) = self.state.switch_repo.take() {
            self.switch_repo(path, &ctx);
        }
        let overview_busy = self.state.page == Page::Review
            && self.state.review.sub == crate::review::Sub::Overview
            && matches!(self.state.review.overview.job, crate::review::overview::Job::Running(..));
        let busy = overview_busy || self.state.forge.busy() || self.state.analyses.busy() || self.state.compare_raw.as_ref().is_some_and(|r| r.busy());
        if let Some(shot) = &mut self.state.shot {
            shot.frame(&ctx, self.state.diff.as_mut().map(|(_, d)| d), busy);
        }
        self.save_sizes(&ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn git(dir: &std::path::Path, args: &[&str]) {
        let ok = Command::new("git").args(args).current_dir(dir).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").output().unwrap().status.success();
        assert!(ok, "git {args:?}");
    }

    /// A repository with two commits, a branch, a stash and a local change.
    fn sample(name: &str) -> (std::path::PathBuf, State) {
        let dir = std::env::temp_dir().join(format!("graphite-pages-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        for (text, message) in [("one\n", "first"), ("two\n", "second")] {
            fs::write(dir.join("a.txt"), text).unwrap();
            fs::write(dir.join("b.txt"), text).unwrap();
            git(&dir, &["add", "."]);
            git(&dir, &["commit", "-qm", message]);
        }
        git(&dir, &["branch", "old", "HEAD~1"]);
        fs::write(dir.join("a.txt"), "stashed\n").unwrap();
        git(&dir, &["stash", "-q"]);
        fs::write(dir.join("b.txt"), "local\n").unwrap();
        let state = App::new(Repo::open(dir.to_str().unwrap()).unwrap(), None).state;
        (dir, state)
    }

    #[test]
    fn pages_keep_what_they_showed() {
        let (dir, mut s) = sample("keep");
        // local changes: that's where the work is
        assert_eq!(s.page, Page::Changes);
        let local = FileSel { source: Source::Unstaged, path: "b.txt".into() };
        assert_eq!(s.file.as_ref(), Some(&local));

        // a commit's second file, then away and back
        s.go(Page::History);
        assert!(s.commit.is_none() && s.file.is_none());
        let head = s.repo.resolve("HEAD").unwrap();
        s.pick_commit(head);
        let picked = FileSel { source: Source::Commit(head), path: "b.txt".into() };
        s.open(picked.clone());
        s.go(Page::Changes);
        assert_eq!(s.file.as_ref(), Some(&local));
        s.go(Page::History);
        assert_eq!((s.commit, s.file.as_ref(), s.files.len()), (Some(head), Some(&picked), 2));

        // the first stash opens by itself, and leaves the history alone
        s.go(Page::Stashes);
        assert_eq!(s.commit, Some(s.stashes[0].id));
        assert_eq!(s.files.len(), 1);
        s.go(Page::History);
        assert_eq!(s.commit, Some(head));
        s.close_commit();
        assert!(s.commit.is_none() && s.file.is_none() && s.files.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn staging_moves_on_to_the_next_file() {
        let (dir, mut s) = sample("stage");
        for f in ["c.txt", "d.txt"] {
            fs::write(dir.join(f), "new\n").unwrap();
        }
        s.refresh_local();
        // rows: b, c, d; staging c leaves d in its place, a row further down
        s.stage_and_advance(&["c.txt".into()], Some(1));
        let rows: Vec<&str> = s.status.staged.iter().chain(&s.status.unstaged).map(|f| f.path.as_str()).collect();
        assert_eq!(rows, ["c.txt", "b.txt", "d.txt"]);
        assert_eq!(s.pending_row.map(|i| rows[i]), Some("d.txt"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn comparing_opens_its_page() {
        let (dir, mut s) = sample("compare");
        s.go(Page::History);
        let head = s.repo.resolve("HEAD").unwrap();
        s.pick_commit(head);
        s.compare_revs("old", "main");
        assert_eq!(s.page, Page::Compare);
        assert_eq!(s.compare_inputs, ["old", "main"]);
        assert_eq!(s.files.len(), 2);
        // another file stays open when the refs are read again
        let second = FileSel { path: "b.txt".into(), ..s.file.clone().unwrap() };
        s.open(second.clone());
        s.reload_all();
        assert_eq!(s.file.as_ref(), Some(&second));
        // each tab keeps what it showed; a compared commit opens in its own
        s.show_compare_tab(CompareTab::Commits);
        assert_eq!((s.compare_log.len(), s.compare_total, s.compare_behind), (1, 1, 0));
        assert!(s.commit.is_none() && s.files.is_empty());
        s.pick_commit(head);
        s.reload_all();
        assert_eq!((s.compare_tab, s.commit, s.files.len()), (CompareTab::Commits, Some(head), 2));
        s.show_compare_tab(CompareTab::Diff);
        assert_eq!((s.commit, s.file.as_ref()), (None, Some(&second)));
        s.show_compare_tab(CompareTab::Commits);
        assert_eq!(s.commit, Some(head));
        // and in the History
        s.show_in_history(s.repo.resolve("old").unwrap());
        assert_eq!((s.page, s.commit), (Page::History, s.repo.resolve("old").ok()));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn comparing_shows_the_files_as_they_are() {
        let (dir, _) = sample("raw");
        git(&dir, &["checkout", "-q", "-f", "-b", "side", "old"]);
        fs::write(dir.join("c.txt"), "side\n").unwrap();
        git(&dir, &["add", "c.txt"]);
        git(&dir, &["commit", "-qm", "side"]);
        let mut s = App::new(Repo::open(dir.to_str().unwrap()).unwrap(), None).state;
        s.compare_revs("main", "side");
        // main went on too: its files differ as well, its commit is only counted
        let files: Vec<&str> = s.compare_files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(files, ["a.txt", "b.txt", "c.txt"]);
        let log: Vec<&str> = s.compare_log.iter().map(|(c, _)| c.summary.as_str()).collect();
        assert_eq!((log, s.compare_behind), (vec!["side"], 1));
        // the text is the same diff
        let cmp = s.compare.clone().unwrap();
        let mut raw = crate::diff::raw::RawDiff::start(dir.clone(), cmp.old, cmp.new, || {});
        while raw.get().is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let patch = raw.get().unwrap().as_ref().unwrap();
        assert_eq!((patch.added, patch.deleted), (3, 2));
        assert!(patch.text.contains("+++ b/c.txt"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn conflicts_open_in_the_merge_editor() {
        let (dir, _) = sample("conflict");
        git(&dir, &["checkout", "-q", "-f", "-b", "side", "old"]);
        fs::write(dir.join("a.txt"), "side\n").unwrap();
        git(&dir, &["commit", "-qam", "side"]);
        git(&dir, &["checkout", "-q", "main"]);
        let mut s = App::new(Repo::open(dir.to_str().unwrap()).unwrap(), None).state;
        s.go(Page::History);
        s.confirmed(Confirm::MergeBranch("side".into()));
        assert_eq!((s.page, s.merge_path.as_deref()), (Page::Changes, Some("a.txt")));
        // resolved: the page moves on to what's left to look at
        s.resolve_merge("a.txt");
        assert!(s.merge_path.is_none());
        assert_eq!(s.file.as_ref().map(|f| f.source), Some(Source::Staged));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Commits a file, then moves a function from it into another one.
    fn move_code(dir: &std::path::Path) {
        let block = "fn moved_function(value: usize) -> usize {\n    let doubled = value * 2;\n    let shifted = doubled + 17;\n    shifted.saturating_sub(value)\n}\n";
        fs::write(dir.join("from.rs"), format!("// from\n{block}")).unwrap();
        fs::write(dir.join("to.rs"), "// to\n").unwrap();
        git(dir, &["add", "from.rs", "to.rs"]);
        git(dir, &["commit", "-qm", "before"]);
        fs::write(dir.join("from.rs"), "// from\n").unwrap();
        fs::write(dir.join("to.rs"), format!("// to\n{block}")).unwrap();
        git(dir, &["commit", "-qm", "move", "from.rs", "to.rs"]);
    }

    /// Runs the page's analysis to the end.
    fn analyse(s: &mut State) {
        let source = s.file_map_source().unwrap();
        while matches!(s.analyses.get(source, || {}), Analysis::Running) {
            std::thread::sleep(Duration::from_millis(5));
            s.analyses.poll();
        }
    }

    #[test]
    fn code_movement_takes_the_place_of_the_diff() {
        let (dir, mut s) = sample("moves");
        move_code(&dir);
        s.reload();
        s.go(Page::History);
        let head = s.repo.resolve("HEAD").unwrap();
        s.pick_commit(head);
        analyse(&mut s);
        assert_eq!(s.move_count(), Some(1));
        s.open_file_map();
        assert!(s.shows_map());
        // each page has its own
        s.go(Page::Changes);
        assert!(!s.shows_map());
        s.go(Page::History);
        assert!(s.shows_map());
        // a commit that moves nothing shows its files, the next one that does, the map
        let old = s.repo.resolve("old").unwrap();
        s.pick_commit(old);
        analyse(&mut s);
        assert!(!s.shows_map());
        s.pick_commit(head);
        assert!(s.shows_map());
        // picking a file goes back to its diff
        s.open(FileSel { source: Source::Commit(head), path: "to.rs".into() });
        assert!(!s.shows_map());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_refactoring_marker_opens_code_movement_on_each_page() {
        let (dir, mut s) = sample("markers");
        let f = |name: &str| format!("fn {name}(x: i32) -> i32 {{ x + 1 }}\n");
        let save = |name: &str| fs::write(dir.join("f.rs"), f(name)).unwrap();
        save("one");
        git(&dir, &["add", "f.rs"]);
        git(&dir, &["commit", "-qm", "one"]);
        git(&dir, &["branch", "-f", "base"]);
        save("two");
        git(&dir, &["commit", "-qam", "two"]);
        save("three");
        s.reload_all();
        let ctx = egui::Context::default();
        crate::settings::apply_fonts(&ctx, &s.settings);
        let show = |s: &mut State| {
            s.show_move(0);
            analyse(s);
            assert_eq!(s.move_count(), Some(1), "{:?}", s.page);
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440., 860.))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| s.window_ui(ui));
            out.textures_delta.clear();
            assert!(out.shapes.iter().any(|x| matches!(&x.shape, egui::Shape::Text(t) if t.galley.text() == "⇄ Renamed")), "{:?}", s.page);
            assert!(s.pending_move.is_none());
        };
        let head = s.repo.resolve("HEAD").unwrap();
        s.go(Page::Changes);
        s.open(FileSel { source: Source::Unstaged, path: "f.rs".into() });
        show(&mut s);
        s.go(Page::History);
        s.pick_commit(head);
        show(&mut s);
        s.go(Page::Review);
        s.review.saved.target = "base".into();
        s.review.refresh(&s.repo);
        s.review.sub = crate::review::Sub::Diff;
        show(&mut s);
        assert_eq!(s.review.sub, crate::review::Sub::Moves);
        s.compare_revs("base", "HEAD");
        s.show_compare_tab(CompareTab::Diff);
        show(&mut s);
        assert_eq!(s.compare_tab, CompareTab::Moves);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn overview_renders_and_drops_stale_evidence() {
        use crate::review::{Sub, overview::Job};
        let (dir, mut s) = sample("overview");
        let ctx = egui::Context::default();
        crate::settings::apply_fonts(&ctx, &s.settings);
        s.go(Page::Review);
        s.review.saved.target = "old".into();
        s.review.refresh(&s.repo);
        s.review.sub = Sub::Overview;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            s.analyses.poll();
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280., 760.))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| s.review_ui(ui, ui.available_rect_before_wrap()));
            out.textures_delta.clear();
            if let Job::Ready(data) = &s.review.overview.job {
                assert_eq!(data.items.len(), 2);
                assert!(out.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == "Changed functions")));
                break;
            }
            assert!(std::time::Instant::now() < deadline, "overview did not become ready");
            std::thread::sleep(Duration::from_millis(5));
        }
        s.review.overview.import.text = "earlier snapshot".into();
        s.review.chat.suggestions.push(crate::review::assistant::Suggested {
            path: "a.txt".into(), line: 1, side: "new".into(), kind: "task".into(), text: "Check".into(),
        });
        assert_eq!(s.review.open_tasks(), 0);
        git(&dir, &["commit", "-qam", "changed"]);
        s.review.refresh(&s.repo);
        assert!(matches!(s.review.overview.job, Job::Idle));
        assert!(s.review.overview.import.text.is_empty());
        assert!(s.review.chat.suggestions.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn blame_leads_from_commit_to_commit_and_back() {
        let (dir, mut s) = sample("blame-trail");
        // line 150 is written, then changed, then moved down by a rename
        let text = |x: &str, above: usize| (0..above).map(|i| format!("new {i}\n")).chain((0..300).map(|i| if i == 150 { format!("the line {x}\n") } else { format!("line {i}\n") })).collect::<String>();
        let mut ids = Vec::new();
        for (name, body, message) in [("old name.txt", text("one", 0), "write"), ("old name.txt", text("two", 0), "change"), ("new.txt", text("two", 20), "rename")] {
            let _ = fs::remove_file(dir.join("old name.txt"));
            fs::write(dir.join(name), body).unwrap();
            git(&dir, &["add", "-A", "old name.txt", name]);
            git(&dir, &["commit", "-qm", message]);
            ids.push(s.repo.resolve("HEAD").unwrap());
        }
        s.settings.blame = true;
        s.reload();
        let ctx = egui::Context::default();
        crate::settings::apply_fonts(&ctx, &s.settings);
        let show = |s: &mut State| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            for left in (0..4).rev() {
                loop {
                    s.analyses.poll();
                    let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280., 760.))), ..Default::default() };
                    ctx.run_ui(raw, |ui| s.diff_ui(ui)).textures_delta.clear();
                    if left == 0 || s.diff.as_ref().is_some_and(|(_, d)| d.blame_keys.as_ref().is_some_and(|k| k.iter().zip(&d.blame).all(|(k, b)| k.is_none() || b.is_some()))) && s.pending_goto.is_none() {
                        break;
                    }
                    assert!(std::time::Instant::now() < deadline, "no blame: {:?} {:?} {:?}", s.file, s.pending_goto, s.diff.as_ref().map(|(_, d)| (d.blame_keys.clone(), d.blame.each_ref().map(Option::is_some))));
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        let at = |s: &State| (s.commit, s.file.as_ref().unwrap().path.clone(), s.diff.as_ref().unwrap().1.cursor());
        let blame = |s: &mut State| {
            s.diff.as_mut().unwrap().1.queue_keys("gb");
            // the keys, then the commit they open
            show(s);
            show(s);
        };
        let places = [(Some(ids[2]), "new.txt".to_string(), (1, 170)), (Some(ids[1]), "old name.txt".to_string(), (1, 150)), (Some(ids[0]), "old name.txt".to_string(), (1, 150))];

        s.go(Page::History);
        s.open_at(ids[2], "new.txt", 1, 170);
        show(&mut s);
        s.diff.as_mut().unwrap().1.restore_rows = Some(160.0);
        show(&mut s);
        blame(&mut s);
        assert_eq!(at(&s), places[1]);
        // changed in this very commit: on to the one before
        blame(&mut s);
        assert_eq!(at(&s), places[2]);
        // written there: nowhere to go
        blame(&mut s);
        assert_eq!(at(&s), places[2]);

        s.step_trail(true);
        show(&mut s);
        assert_eq!(at(&s), places[1]);
        // from another page as well
        s.go(Page::Changes);
        s.step_trail(true);
        show(&mut s);
        assert_eq!((s.page, at(&s)), (Page::History, places[1].clone()));
        s.step_trail(true);
        show(&mut s);
        assert_eq!(at(&s), places[0]);
        assert_eq!(s.diff.as_ref().unwrap().1.scroll_rows(), Some(160.0));
        s.step_trail(false);
        show(&mut s);
        assert_eq!(at(&s), places[1]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn overview_shows_code_in_the_diff_view() {
        use crate::review::{Sub, overview::Job};
        let (dir, mut s) = sample("overview-code");
        let filler = "\n".repeat(200);
        let work = |x: i32| format!("{filler}pub fn work() -> i32 {{\n    {x}\n}}\n");
        fs::write(dir.join("work.rs"), work(1)).unwrap();
        fs::write(dir.join("caller.rs"), format!("{filler}fn caller() -> i32 {{\n    work()\n}}\n")).unwrap();
        git(&dir, &["add", "work.rs", "caller.rs"]);
        git(&dir, &["commit", "-qm", "code"]);
        git(&dir, &["branch", "before"]);
        fs::write(dir.join("work.rs"), work(2)).unwrap();
        git(&dir, &["commit", "-qm", "edit", "work.rs"]);
        let ctx = egui::Context::default();
        crate::settings::apply_fonts(&ctx, &s.settings);
        s.go(Page::Review);
        s.review.saved.target = "before".into();
        s.review.refresh(&s.repo);
        s.review.file = Some("elsewhere.rs".into());
        s.review.sub = Sub::Overview;
        let frame = |s: &mut State| {
            s.analyses.poll();
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280., 760.))),
                ..Default::default()
            };
            ctx.run_ui(raw, |ui| s.review_ui(ui, ui.available_rect_before_wrap())).textures_delta.clear();
        };
        let wait = |s: &mut State| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                frame(s);
                if matches!(s.review.overview.job, Job::Ready(_)) && s.review.overview.browser.item.is_some() {
                    break;
                }
                assert!(std::time::Instant::now() < deadline, "overview did not become ready");
                std::thread::sleep(Duration::from_millis(5));
            }
            frame(s);
        };
        let on_screen = |s: &State, path: &str| {
            let (p, view) = s.review.overview.code.view.as_ref().unwrap();
            assert_eq!(p, path);
            assert!(view.line_rect(1, 200).is_some(), "the function is scrolled into view");
        };
        wait(&mut s);
        on_screen(&s, "work.rs");
        // typing in the filter goes on, and the Diff tab keeps its file
        assert!(ctx.memory(|m| m.focused()).is_none());
        assert_eq!(s.review.file.as_deref(), Some("elsewhere.rs"));

        // a caller in a file the branch doesn't change shows the same way
        let source = s.review.source().unwrap();
        let views = s.analyses.ready(source).unwrap().clone();
        let ids = [s.review.base.unwrap(), s.review.head.unwrap()];
        s.review.overview.browser.item = None;
        s.review.overview.job = Job::start(s.repo.git_dir(), ids, views, true, || {});
        wait(&mut s);
        let b = &mut s.review.overview.browser;
        assert_eq!(b.steps.len(), 2);
        b.selected = 1;
        frame(&mut s);
        frame(&mut s);
        on_screen(&s, "caller.rs");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn switching_repositories_stays_on_the_page() {
        let (dir, _) = sample("switch-a");
        let (other, _) = sample("switch-b");
        let mut app = App::new(Repo::open(dir.to_str().unwrap()).unwrap(), None);
        app.ephemeral = true;
        let s = &mut app.state;
        s.go(Page::History);
        s.pick_latest();
        s.toggle_repos();
        let ctx = egui::Context::default();
        let path = other.canonicalize().unwrap();
        app.switch_repo(path.clone(), &ctx);
        let s = &mut app.state;
        assert!(s.repos.is_current(&path) && s.repos_open);
        assert_eq!((s.page, s.commit), (Page::History, s.repo.resolve("HEAD").ok()));
        // unsaved edits hold it back
        let mut edited = Buffer::new(Lines::split("x\n"), false);
        edited.replace(0, 1, vec!["y\n".into()]);
        s.parked.insert("b.txt".into(), edited);
        app.switch_repo(dir.canonicalize().unwrap(), &ctx);
        assert!(app.state.repos.is_current(&path) && app.state.error.is_some());
        for d in [&dir, &other] {
            fs::remove_dir_all(d).unwrap();
        }
    }
}
