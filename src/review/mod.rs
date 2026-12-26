//! Branch Review: look over a local branch the way a pull request would
//! show it, before anything is pushed. The branch is compared with a target
//! branch (e.g. `develop`) from their merge base, like GitHub's
//! `base...compare`, so commits that landed on the target since don't show.
//!
//! Inline notes (comments and tasks) are kept per branch in
//! `.git/graphite/review/`, never in the repository itself, so they can't
//! be pushed by accident. Open tasks hold back "Merge" until resolved.

pub mod assistant;
pub mod behavior;
pub mod overview;
mod symbols;

use std::collections::HashSet;
use std::path::PathBuf;

use git2::Oid;
use serde::{Deserialize, Serialize};

use crate::diff::view::DiffView;
use crate::repo::{ChangedFile, Commit, Repo};

/// commits listed in the Commits tab
const LOG_LIMIT: usize = 1000;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum NoteKind {
    /// something to keep in mind
    Comment,
    /// something to do before merging (can be resolved)
    Task,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Author {
    You,
    Assistant,
}

/// An inline comment or task on one line of the review's diff.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Note {
    pub id: u64,
    pub path: String,
    /// 0: the target side (before), 1: the branch side (after)
    pub side: usize,
    /// 0-based line on that side
    pub line: usize,
    /// the line's text when the note was made, to find it again after the
    /// branch gets more commits
    #[serde(default)]
    pub line_text: String,
    pub kind: NoteKind,
    pub author: Author,
    pub text: String,
    #[serde(default)]
    pub resolved: bool,
    /// seconds since the epoch
    #[serde(default)]
    pub created: i64,
}

/// What's saved for one branch.
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub target: String,
    pub notes: Vec<Note>,
    pub next_id: u64,
    /// files marked as reviewed: path -> the version that was reviewed
    /// (its blob at the branch head, "deleted" for a deleted file); a newer
    /// version of the file isn't reviewed any more
    pub viewed: std::collections::HashMap<String, String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sub {
    /// what the changed functions affect
    Overview,
    Commits,
    Diff,
    /// where code moved, over the whole branch
    Moves,
    /// every comment and task, to jump to
    Notes,
}

/// How "Merge…" brings the branch into its target, as GitHub offers it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum MergeMethod {
    /// git merge --no-ff: the commits as they are, joined by a merge commit
    #[default]
    Merge,
    /// the commits as one new commit on the target
    Squash,
    /// the commits replayed on top of the target, which fast-forwards
    Rebase,
}

impl MergeMethod {
    pub fn label(self) -> &'static str {
        match self {
            MergeMethod::Merge => "Create a merge commit",
            MergeMethod::Squash => "Squash and merge",
            MergeMethod::Rebase => "Rebase and merge",
        }
    }

    pub fn verb(self) -> &'static str {
        match self {
            MergeMethod::Merge => "Merge",
            MergeMethod::Squash => "Squash and Merge",
            MergeMethod::Rebase => "Rebase and Merge",
        }
    }
}

/// The squashed commit's message to start from: the one commit's own
/// message, else the branch's name over its commits' subjects (oldest
/// first).
pub fn squash_message(branch: &str, commits: &[(Commit, String)]) -> String {
    match commits {
        [(c, body)] if body.trim().is_empty() => c.summary.clone(),
        [(c, body)] => format!("{}\n\n{}", c.summary, body.trim()),
        _ => {
            let list: Vec<String> = commits.iter().rev().map(|(c, _)| format!("* {}", c.summary)).collect();
            format!("Squash {branch}\n\n{}", list.join("\n"))
        }
    }
}

/// Which notes the Notes tab lists.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Filter {
    All,
    OpenTasks,
    Tasks,
    Comments,
}

impl Filter {
    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::OpenTasks => "Open tasks",
            Filter::Tasks => "All tasks",
            Filter::Comments => "Comments",
        }
    }

    pub fn keeps(self, n: &Note) -> bool {
        match self {
            Filter::All => true,
            Filter::OpenTasks => n.kind == NoteKind::Task && !n.resolved,
            Filter::Tasks => n.kind == NoteKind::Task,
            Filter::Comments => n.kind == NoteKind::Comment,
        }
    }
}

/// A note being written (or edited).
#[derive(Clone, Debug)]
pub struct Draft {
    pub path: String,
    pub side: usize,
    pub line: usize,
    pub kind: NoteKind,
    pub text: String,
    /// editing this note instead of adding one
    pub editing: Option<u64>,
    /// just opened: its text box takes the keyboard
    pub fresh: bool,
}

pub struct Review {
    /// the checked-out branch being reviewed
    pub branch: String,
    pub head: Option<Oid>,
    /// the branch it would be merged into
    pub target: String,
    pub target_tip: Option<Oid>,
    /// where the branch left the target: the diff's old side
    pub base: Option<Oid>,
    pub commits: Vec<(Commit, String)>,
    pub total_commits: usize,
    /// commits on the target since the branch left it
    pub behind: usize,
    pub files: Vec<ChangedFile>,
    /// each changed file's version at the branch head (see `Saved::viewed`)
    pub versions: std::collections::HashMap<String, String>,
    /// the files in the order the Diff tab lists them
    pub order: Vec<String>,
    /// the file the Diff tab shows
    pub file: Option<String>,
    pub view: Option<(String, DiffView)>,
    pub sub: Sub,
    pub saved: Saved,
    pub draft: Option<Draft>,
    /// notes folded down to their marker
    pub folded: HashSet<u64>,
    pub target_query: String,
    pub overview: overview::Workspace,
    pub chat: assistant::Chat,
    pub chat_open: bool,
    /// what the Markdown on this page has laid out
    pub markdown: egui_commonmark::CommonMarkCache,
    pub error: Option<String>,
    /// read the branch again before drawing (after a reload)
    pub stale: bool,
    /// start the AI review on the next frame (screenshots)
    pub start_ai: bool,
    pub filter: Filter,
    /// put the diff's cursor on this note's line once its file is open
    pub pending_jump: Option<u64>,
    /// or on this (side, line), e.g. where a move ended up
    pub pending_line: Option<(usize, usize)>,
    /// the squashed commit's message, while the merge dialog is open
    pub merge_message: String,
    /// branch the saved notes belong to, so a checkout loads the right ones
    loaded_for: Option<String>,
    git_dir: PathBuf,
}

impl Review {
    pub fn new(git_dir: PathBuf) -> Self {
        Self {
            branch: String::new(),
            head: None,
            target: String::new(),
            target_tip: None,
            base: None,
            commits: Vec::new(),
            total_commits: 0,
            behind: 0,
            files: Vec::new(),
            versions: std::collections::HashMap::new(),
            order: Vec::new(),
            file: None,
            view: None,
            sub: Sub::Diff,
            saved: Saved::default(),
            draft: None,
            folded: HashSet::new(),
            target_query: String::new(),
            overview: Default::default(),
            chat: assistant::Chat::default(),
            chat_open: false,
            markdown: Default::default(),
            error: None,
            stale: true,
            start_ai: false,
            filter: Filter::All,
            pending_jump: None,
            pending_line: None,
            merge_message: String::new(),
            loaded_for: None,
            git_dir,
        }
    }

    fn file_for(&self, branch: &str) -> PathBuf {
        let safe: String = branch.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect();
        self.git_dir.join("graphite").join("review").join(format!("{safe}.json"))
    }

    fn load(&mut self, branch: &str) {
        let path = self.file_for(branch);
        self.saved = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        self.loaded_for = Some(branch.to_string());
        self.folded = self.saved.notes.iter().filter(|n| n.resolved).map(|n| n.id).collect();
        self.draft = None;
        self.chat = assistant::Chat::default();
    }

    pub fn save(&mut self) {
        let Some(branch) = self.loaded_for.clone() else { return };
        let path = self.file_for(&branch);
        let result = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| serde_json::to_string_pretty(&self.saved).map_err(std::io::Error::other))
            .and_then(|text| std::fs::write(&path, text));
        if let Err(e) = result {
            self.error = Some(format!("saving review notes: {e}"));
        }
    }

    /// Branches the review can target (local first, then remote), without
    /// the one being reviewed.
    pub fn targets(repo: &Repo, current: &str) -> Vec<String> {
        use crate::repo::RefKind;
        let mut local = Vec::new();
        let mut remote = Vec::new();
        for refs in repo.refs().unwrap_or_default().into_values() {
            for r in refs {
                match r.kind {
                    RefKind::Branch | RefKind::Head if r.name != current => local.push(r.name),
                    RefKind::Remote => remote.push(r.name),
                    _ => {}
                }
            }
        }
        local.sort();
        remote.sort();
        local.extend(remote);
        local
    }

    /// The usual branch to merge into, when none was picked yet.
    pub fn default_target(repo: &Repo, current: &str) -> String {
        let all = Self::targets(repo, current);
        for want in ["develop", "dev", "main", "master", "origin/develop", "origin/dev", "origin/main", "origin/master"] {
            if all.iter().any(|b| b == want) {
                return want.to_string();
            }
        }
        all.into_iter().next().unwrap_or_default()
    }

    /// Reads the branch, the target and what lies between them again.
    /// Returns true when the compared commits changed.
    pub fn refresh(&mut self, repo: &Repo) -> bool {
        let previous = (self.branch.clone(), self.target.clone(), self.base, self.head);
        let branch = repo.head_name();
        if self.loaded_for.as_deref() != Some(branch.as_str()) {
            let switched = self.loaded_for.is_some();
            self.load(&branch);
            self.view = None;
            if switched {
                self.file = None;
            }
        }
        self.branch = branch.clone();
        if self.saved.target.is_empty() || self.saved.target == branch {
            self.saved.target = Self::default_target(repo, &branch);
        }
        self.target = self.saved.target.clone();
        let head = repo.resolve("HEAD").ok();
        let tip = repo.resolve(&self.target).ok();
        let base = match (head, tip) {
            (Some(h), Some(t)) => repo.merge_base(h, t).ok(),
            _ => None,
        };
        let switched = previous != (self.branch.clone(), self.target.clone(), base, head);
        if switched {
            self.overview = Default::default();
            self.chat = Default::default();
            self.pending_line = None;
            self.pending_jump = None;
            self.draft = None;
        }
        let changed = switched || tip != self.target_tip;
        self.head = head;
        self.target_tip = tip;
        self.base = base;
        self.error = match (head, tip, base) {
            (None, _, _) => Some("Nothing is checked out.".into()),
            _ if self.target.is_empty() => Some("No other branch to compare with.".into()),
            (_, None, _) => Some(format!("Branch {} not found.", self.target)),
            (_, _, None) => Some(format!("{} and {} have no common history.", self.branch, self.target)),
            _ => None,
        };
        if !changed {
            return false;
        }
        self.view = None;
        let (Some(h), Some(t), Some(b)) = (head, tip, base) else {
            self.commits.clear();
            self.files.clear();
            self.total_commits = 0;
            self.behind = 0;
            return true;
        };
        let (log, total) = repo.log_between(h, t, LOG_LIMIT).unwrap_or_default();
        self.commits = log.into_iter().map(|c| {
            let body = repo.body(c.id);
            (c, body)
        }).collect();
        self.total_commits = total;
        self.behind = repo.log_between(t, h, 0).map_or(0, |(_, n)| n);
        self.files = repo.compare_files(b, h).unwrap_or_default();
        self.versions = self.files.iter().map(|f| (f.path.clone(), repo.blob_at(h, &f.path).map_or_else(|| "deleted".to_string(), |b| b.to_string()))).collect();
        if self.file.as_ref().is_none_or(|f| !self.files.iter().any(|x| &x.path == f)) {
            self.file = self.files.first().map(|f| f.path.clone());
        }
        true
    }

    pub fn set_target(&mut self, repo: &Repo, target: String) {
        self.saved.target = target;
        self.save();
        self.refresh(repo);
    }

    /// The diff the review shows: (merge base, branch head).
    pub fn source(&self) -> Option<crate::diff::analysis::Source> {
        Some(crate::diff::analysis::Source::Compare(self.base?, self.head?))
    }

    /// Shows a note in the Diff tab: its file, its line, its card unfolded.
    pub fn jump_to(&mut self, id: u64) {
        if let Some(n) = self.saved.notes.iter().find(|n| n.id == id) {
            self.file = Some(n.path.clone());
            self.sub = Sub::Diff;
            self.folded.remove(&id);
            self.pending_jump = Some(id);
        }
    }

    /// The file was marked reviewed, and hasn't changed since.
    pub fn is_viewed(&self, path: &str) -> bool {
        self.saved.viewed.get(path).is_some_and(|v| self.versions.get(path) == Some(v))
    }

    /// Marked reviewed once, then changed by a later commit.
    pub fn changed_since_viewed(&self, path: &str) -> bool {
        self.saved.viewed.contains_key(path) && !self.is_viewed(path)
    }

    pub fn set_viewed(&mut self, path: &str, on: bool) {
        match (on, self.versions.get(path)) {
            (true, Some(v)) => {
                self.saved.viewed.insert(path.to_string(), v.clone());
            }
            _ => {
                self.saved.viewed.remove(path);
            }
        }
        self.save();
    }

    pub fn open_tasks(&self) -> usize {
        self.saved.notes.iter().filter(|n| n.kind == NoteKind::Task && !n.resolved).count()
    }

    pub fn notes_in<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a Note> + 'a {
        self.saved.notes.iter().filter(move |n| n.path == path)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_note(&mut self, path: &str, side: usize, line: usize, line_text: String, kind: NoteKind, author: Author, text: String) -> u64 {
        self.saved.next_id += 1;
        let id = self.saved.next_id;
        self.saved.notes.push(Note { id, path: path.to_string(), side, line, line_text, kind, author, text, resolved: false, created: now_secs() });
        self.save();
        id
    }

    /// Puts the notes the assistant suggested on their lines, as comments:
    /// what holds back Merge is the reviewer's to decide. The ones whose
    /// line isn't in `views` stay suggestions.
    pub fn apply_suggestions(&mut self, views: &crate::diff::analysis::Views) {
        for s in std::mem::take(&mut self.chat.suggestions) {
            let Some((path, line_text)) = s.anchor(views) else {
                self.chat.suggestions.push(s);
                continue;
            };
            let (side, line, text) = (s.side(), s.line - 1, s.text.trim().to_owned());
            let same = self.notes_in(&path).find(|n| n.side == side && n.line == line && n.text == text).map(|n| n.id);
            let id = same.unwrap_or_else(|| self.add_note(&path, side, line, line_text, NoteKind::Comment, Author::Assistant, text));
            if let Some(m) = self.chat.messages.iter_mut().rfind(|m| m.role == assistant::Role::Assistant)
                && !m.notes.iter().any(|n| n.0 == id)
            {
                m.notes.push((id, s.kind() == NoteKind::Task));
            }
        }
    }

    pub fn note_mut(&mut self, id: u64) -> Option<&mut Note> {
        self.saved.notes.iter_mut().find(|n| n.id == id)
    }

    pub fn remove_note(&mut self, id: u64) {
        self.saved.notes.retain(|n| n.id != id);
        self.save();
    }

    /// Puts notes back on their line after the file changed under them:
    /// the nearest line with the same text, else where they were.
    pub fn reanchor(&mut self, path: &str, lines: [&[String]; 2]) {
        let mut moved = false;
        for n in self.saved.notes.iter_mut().filter(|n| n.path == path && !n.line_text.is_empty()) {
            let side = lines[n.side.min(1)];
            if side.get(n.line).is_some_and(|l| *l == n.line_text) {
                continue;
            }
            let found = side.iter().enumerate().filter(|(_, l)| **l == n.line_text).min_by_key(|(i, _)| i.abs_diff(n.line)).map(|(i, _)| i);
            if let Some(i) = found {
                n.line = i;
                moved = true;
            }
        }
        if moved {
            self.save();
        }
    }
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: u64, line: usize, text: &str) -> Note {
        Note { id, path: "a.rs".into(), side: 1, line, line_text: text.into(), kind: NoteKind::Task, author: Author::You, text: "x".into(), resolved: false, created: 0 }
    }

    #[test]
    fn notes_follow_their_line() {
        let dir = std::env::temp_dir().join(format!("graphite-review-test-{}", std::process::id()));
        let mut r = Review::new(dir.clone());
        r.loaded_for = Some("feat".into());
        r.saved.notes = vec![note(1, 1, "b"), note(2, 0, "gone")];
        let old: Vec<String> = vec![];
        let new: Vec<String> = ["x", "y", "a", "b"].iter().map(|s| s.to_string()).collect();
        r.reanchor("a.rs", [&old, &new]);
        assert_eq!(r.saved.notes[0].line, 3);
        assert_eq!(r.saved.notes[1].line, 0, "a line that's gone keeps its place");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_newer_version_is_not_viewed() {
        let dir = std::env::temp_dir().join(format!("graphite-viewed-test-{}", std::process::id()));
        let mut r = Review::new(dir.clone());
        r.loaded_for = Some("feat".into());
        r.versions.insert("a.rs".into(), "v1".into());
        r.set_viewed("a.rs", true);
        assert!(r.is_viewed("a.rs"));
        r.versions.insert("a.rs".into(), "v2".into());
        assert!(!r.is_viewed("a.rs"));
        assert!(r.changed_since_viewed("a.rs"));
        r.set_viewed("a.rs", false);
        assert!(!r.changed_since_viewed("a.rs"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn suggestions_become_comments_on_their_lines() {
        use assistant::{Message, Role, Suggested};
        let dir = std::env::temp_dir().join(format!("graphite-suggest-test-{}", std::process::id()));
        let views = crate::diff::analysis::tests::views_of(&[("a.rs", "fn a() {}\n")], &[("a.rs", "fn a() {}\nfn b() {}\n")]);
        let mut r = Review::new(dir.clone());
        r.loaded_for = Some("feat".into());
        r.chat.messages.push(Message { evidence: vec![], role: Role::Assistant, text: "ok".into(), notes: vec![] });
        let s = |line: usize, kind: &str| Suggested { path: "a.rs".into(), line, side: "new".into(), kind: kind.into(), text: " No caller. ".into() };
        r.chat.suggestions = vec![s(2, "task"), s(2, "comment"), s(9, "comment")];
        r.apply_suggestions(&views);
        let n = &r.saved.notes[..];
        assert_eq!(n.len(), 1, "the same remark once");
        assert_eq!((n[0].line, n[0].line_text.as_str(), n[0].kind, n[0].author, n[0].text.as_str()), (1, "fn b() {}", NoteKind::Comment, Author::Assistant, "No caller."));
        assert_eq!(r.open_tasks(), 0, "only the reviewer holds back Merge");
        assert_eq!(r.chat.messages[0].notes, [(n[0].id, true)]);
        assert_eq!(r.chat.suggestions, [s(9, "comment")], "no such line: it stays in the chat");
        r.apply_suggestions(&views);
        assert_eq!((r.saved.notes.len(), r.chat.suggestions.len()), (1, 1));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn open_tasks_skip_resolved_and_comments() {
        let mut r = Review::new(std::env::temp_dir());
        let mut a = note(1, 0, "");
        a.resolved = true;
        let mut b = note(2, 0, "");
        b.kind = NoteKind::Comment;
        r.saved.notes = vec![a, b, note(3, 0, "")];
        assert_eq!(r.open_tasks(), 1);
    }
}
