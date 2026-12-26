//! Access to the repository: history, stashes and changed files (read
//! only), plus the few writes local changes need: staging and unstaging
//! files or parts of files, committing them, and renaming stashes.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use git2::{Delta, DiffOptions, IndexEntry, IndexTime, Oid, Repository, Sort, Status, StatusOptions};

use crate::buffer::Lines;

#[derive(Clone)]
pub struct Commit {
    pub id: Oid,
    pub summary: String,
    pub author: String,
    pub email: String,
    /// commit time, seconds since the epoch
    pub time: i64,
    pub parents: Vec<Oid>,
}

impl Commit {
    fn of(c: &git2::Commit) -> Self {
        Self {
            id: c.id(),
            summary: c.summary().ok().flatten().unwrap_or("").to_owned(),
            author: c.author().name().unwrap_or("").to_owned(),
            email: c.author().email().unwrap_or("").to_owned(),
            time: c.time().seconds(),
            parents: c.parent_ids().collect(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RefKind {
    /// the checked-out branch
    Head,
    Branch,
    Remote,
    Tag,
}

/// A branch or tag pointing at a commit.
#[derive(Clone, Debug)]
pub struct Ref {
    pub name: String,
    pub kind: RefKind,
}

/// See `Repo::move_plan`.
struct MovePlan<'r> {
    head: git2::Commit<'r>,
    base: Oid,
    old: Vec<git2::Commit<'r>>,
    rest: Vec<git2::Commit<'r>>,
}

/// A commit's id as git shows it short.
fn short(id: Oid) -> String {
    id.to_string()[..8].to_string()
}

pub struct Stash {
    pub index: usize,
    pub message: String,
    pub id: Oid,
}

/// A file of a tree-to-tree diff, its old path if it was renamed.
fn changed_file(d: &git2::DiffDelta) -> ChangedFile {
    let path = |f: git2::DiffFile| f.path().map(|p| p.display().to_string());
    let status = match d.status() {
        Delta::Added => 'A',
        Delta::Deleted => 'D',
        Delta::Renamed => 'R',
        Delta::Copied => 'C',
        _ => 'M',
    };
    ChangedFile {
        path: path(d.new_file()).or_else(|| path(d.old_file())).unwrap_or_default(),
        status,
        old_path: matches!(status, 'R' | 'C').then(|| path(d.old_file())).flatten(),
    }
}

#[derive(Clone)]
pub struct ChangedFile {
    pub path: String,
    pub status: char,
    /// a renamed (or copied) file's path before
    pub old_path: Option<String>,
}

/// Local changes, as `git status` sees them.
#[derive(Default)]
pub struct LocalStatus {
    /// files with unresolved conflicts (merge, rebase, ...)
    pub conflicted: Vec<ChangedFile>,
    pub staged: Vec<ChangedFile>,
    pub unstaged: Vec<ChangedFile>,
}

/// Which version of a file to read.
#[derive(Clone, Copy)]
pub enum Version {
    #[allow(dead_code)] // for the merge resolver
    Head,
    Index,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

/// A merge, rebase, cherry-pick or revert that stopped (on conflicts).
#[derive(Clone, Debug)]
pub struct Operation {
    pub kind: OpKind,
    /// "Merge branch 'feature'", "Rebasing feature onto 1a2b3c4d (step 2 of 3)"
    pub title: String,
}

/// A change to take out of a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    /// the whole file: back to how the commit's parent had it
    File(String),
    /// one change: the commit's lines `n` (0-based, half-open) become
    /// `lines` (the parent's)
    Change { path: String, n: [usize; 2], lines: Vec<String> },
}

impl Removal {
    pub fn path(&self) -> &str {
        match self {
            Removal::File(p) | Removal::Change { path: p, .. } => p,
        }
    }
}

/// Amending the staged changes into a commit.
#[derive(Clone, Debug)]
pub struct AmendPlan {
    pub target: Oid,
    /// commits after the target that get rewritten (0: it's HEAD)
    pub rewrites: usize,
    /// the target is already on a remote branch
    pub pushed: bool,
}

/// A path's (blob, mode) in a tree, if it's there.
fn entry_in(t: Option<&git2::Tree>, p: &str) -> Option<(Oid, i32)> {
    t.and_then(|t| t.get_path(Path::new(p)).ok()).map(|e| (e.id(), e.filemode()))
}

fn mode_of(m: i32) -> git2::FileMode {
    match m {
        0o100755 => git2::FileMode::BlobExecutable,
        0o120000 => git2::FileMode::Link,
        _ => git2::FileMode::Blob,
    }
}

pub struct Repo {
    git: Repository,
}

impl Repo {
    pub fn open(path: &str) -> Result<Self> {
        Ok(Self { git: Repository::discover(path)? })
    }

    /// The `.git` directory, for opening the repository on other threads.
    pub fn git_dir(&self) -> std::path::PathBuf {
        self.git.path().to_path_buf()
    }

    pub fn resolve(&self, rev: &str) -> Result<Oid> {
        Ok(self.git.revparse_single(rev)?.peel_to_commit()?.id())
    }

    pub fn name(&self) -> String {
        let dir = self.git.workdir().unwrap_or_else(|| self.git.path());
        dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// Commits reachable from `from`, or from all branches and HEAD; newest
    /// first, parents after children (what the graph layout needs).
    pub fn commits(&self, limit: usize, from: Option<Oid>) -> Result<Vec<Commit>> {
        let mut walk = self.git.revwalk()?;
        walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
        if let Some(id) = from {
            walk.push(id)?;
        } else {
            if walk.push_head().is_err() {
                return Ok(Vec::new()); // no commits yet
            }
            walk.push_glob("refs/heads/*")?;
            walk.push_glob("refs/remotes/*")?;
        }
        let mut out = Vec::new();
        for id in walk.take(limit) {
            let c = self.git.find_commit(id?)?;
            out.push(Commit::of(&c));
        }
        Ok(out)
    }

    /// A commit's first line.
    pub fn summary(&self, id: Oid) -> Option<String> {
        self.git.find_commit(id).ok()?.summary().ok().flatten().map(str::to_string)
    }

    /// The remotes: names and addresses (as `url.<base>.insteadOf` makes them).
    pub fn remotes(&self) -> Vec<(String, String)> {
        let Ok(names) = self.git.remotes() else { return Vec::new() };
        let names = names.iter().filter_map(|n| n.ok().flatten().map(str::to_string));
        names.filter_map(|n| Some((n.clone(), self.git.find_remote(&n).ok()?.url().ok()?.to_string()))).collect()
    }

    /// One commit, if it's there.
    pub fn commit(&self, id: Oid) -> Option<Commit> {
        self.git.find_commit(id).ok().map(|c| Commit::of(&c))
    }

    /// The checked-out branch (or a short commit id when detached).
    pub fn head_name(&self) -> String {
        match self.git.head() {
            Ok(h) if h.is_branch() => h.shorthand().unwrap_or("HEAD").to_string(),
            Ok(h) => h.target().map(|id| id.to_string()[..8].to_string()).unwrap_or_else(|| "HEAD".into()),
            Err(_) => self.git.find_reference("HEAD").ok().and_then(|r| r.symbolic_target().ok().flatten().map(|t| t.trim_start_matches("refs/heads/").to_string())).unwrap_or_else(|| "HEAD".into()),
        }
    }

    /// Branches and tags by the commit they point at.
    pub fn refs(&self) -> Result<std::collections::HashMap<Oid, Vec<Ref>>> {
        let head = self.git.head().ok().filter(|h| h.is_branch()).and_then(|h| h.name().ok().map(str::to_string));
        let mut out: std::collections::HashMap<Oid, Vec<Ref>> = std::collections::HashMap::new();
        for r in self.git.references()? {
            let r = r?;
            let (Ok(name), Ok(commit)) = (r.name(), r.peel_to_commit()) else { continue };
            let (kind, short) = if let Some(b) = name.strip_prefix("refs/heads/") {
                (if head.as_deref() == Some(name) { RefKind::Head } else { RefKind::Branch }, b)
            } else if let Some(b) = name.strip_prefix("refs/remotes/") {
                if b.ends_with("/HEAD") {
                    continue;
                }
                (RefKind::Remote, b)
            } else if let Some(t) = name.strip_prefix("refs/tags/") {
                (RefKind::Tag, t)
            } else {
                continue;
            };
            out.entry(commit.id()).or_default().push(Ref { name: short.to_string(), kind });
        }
        for refs in out.values_mut() {
            refs.sort_by_key(|r| (r.kind as u8, r.name.clone()));
        }
        Ok(out)
    }

    pub fn stashes(&mut self) -> Result<Vec<Stash>> {
        let mut out = Vec::new();
        self.git.stash_foreach(|index, message, id| {
            out.push(Stash { index, message: message.to_owned(), id: *id });
            true
        })?;
        Ok(out)
    }

    /// Gives stash@{`index`} a new message. Git has no command for this, so
    /// the stash reflog is written again with that entry's message changed:
    /// unlike drop + store, the stash keeps its place in the list.
    pub fn rename_stash(&self, index: usize, message: &str) -> Result<()> {
        let message = message.trim();
        if message.is_empty() {
            bail!("a stash needs a message");
        }
        let mut log = self.git.reflog("refs/stash")?;
        if index >= log.len() {
            bail!("there is no stash@{{{index}}}");
        }
        // newest first, as the reflog lists them
        let entries: Vec<(Oid, git2::Signature<'static>, String)> = log
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id_new(), e.committer().to_owned(), if i == index { message.to_owned() } else { String::from_utf8_lossy(e.message_bytes().unwrap_or_default()).into_owned() }))
            .collect();
        while !log.is_empty() {
            log.remove(0, false)?;
        }
        for (id, who, msg) in entries.iter().rev() {
            log.append(*id, who, Some(msg))?;
        }
        log.write()?;
        Ok(())
    }

    /// Files changed by a commit (against its first parent). For a stash
    /// commit this is the working-tree part of the stash.
    pub fn changed_files(&self, id: Oid) -> Result<Vec<ChangedFile>> {
        let commit = self.git.find_commit(id)?;
        let new = commit.tree()?;
        let old = match commit.parent(0) {
            Ok(p) => Some(p.tree()?),
            Err(_) => None,
        };
        let mut diff = self.git.diff_tree_to_tree(old.as_ref(), Some(&new), Some(&mut DiffOptions::new()))?;
        // renamed files as one (as git diff shows them), not deleted + added
        diff.find_similar(None)?;
        Ok(diff
            .deltas()
            .map(|d| changed_file(&d))
            .collect())
    }

    pub fn workdir(&self) -> Option<PathBuf> {
        self.git.workdir().map(Path::to_path_buf)
    }

    pub fn status(&self) -> Result<LocalStatus> {
        let mut opts = StatusOptions::new();
        opts.include_untracked(true).recurse_untracked_dirs(true).include_ignored(false);
        let mut out = LocalStatus::default();
        for e in self.git.statuses(Some(&mut opts))?.iter() {
            let Ok(path) = e.path() else { continue };
            let s = e.status();
            if s.contains(Status::CONFLICTED) {
                out.conflicted.push(ChangedFile { path: path.to_string(), status: 'U', old_path: None });
                continue;
            }
            let staged = if s.contains(Status::INDEX_NEW) {
                Some('A')
            } else if s.contains(Status::INDEX_DELETED) {
                Some('D')
            } else if s.contains(Status::INDEX_RENAMED) {
                Some('R')
            } else if s.intersects(Status::INDEX_MODIFIED | Status::INDEX_TYPECHANGE) {
                Some('M')
            } else {
                None
            };
            let unstaged = if s.contains(Status::CONFLICTED) {
                Some('U')
            } else if s.contains(Status::WT_NEW) {
                Some('?')
            } else if s.contains(Status::WT_DELETED) {
                Some('D')
            } else if s.contains(Status::WT_RENAMED) {
                Some('R')
            } else if s.intersects(Status::WT_MODIFIED | Status::WT_TYPECHANGE) {
                Some('M')
            } else {
                None
            };
            if let Some(c) = staged {
                out.staged.push(ChangedFile { path: path.to_string(), status: c, old_path: None });
            }
            if let Some(c) = unstaged {
                out.unstaged.push(ChangedFile { path: path.to_string(), status: c, old_path: None });
            }
        }
        Ok(out)
    }

    /// `git add` / `git rm --cached` for one path, whatever its state.
    pub fn stage_file(&self, path: &str) -> Result<()> {
        let mut index = self.git.index()?;
        let on_disk = self.workdir().is_some_and(|w| w.join(path).exists());
        if on_disk {
            index.add_path(Path::new(path))?;
        } else {
            index.remove_path(Path::new(path))?;
        }
        index.write()?;
        Ok(())
    }

    /// `git restore --staged` for these paths.
    pub fn unstage_files(&self, paths: &[&str]) -> Result<()> {
        match self.git.head().and_then(|h| h.peel_to_commit()) {
            Ok(head) => self.git.reset_default(Some(head.as_object()), paths.iter().copied())?,
            Err(_) => {
                // no commits yet: unstaging means leaving the index
                let mut index = self.git.index()?;
                for p in paths {
                    index.remove_path(Path::new(p))?;
                }
                index.write()?;
            }
        }
        Ok(())
    }

    /// Throws away working-tree changes: files go back to their index
    /// version; untracked files are deleted. Conflicted files are refused.
    pub fn discard_unstaged(&self, paths: &[&str]) -> Result<()> {
        let workdir = self.git.workdir().ok_or_else(|| anyhow::anyhow!("no working tree"))?.to_path_buf();
        let mut tracked = Vec::new();
        for p in paths {
            let rel = Path::new(p);
            // only plain paths inside the repository
            if rel.is_absolute() || rel.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
                bail!("refusing to touch {p}: not a path inside the repository");
            }
            let status = self.git.status_file(rel)?;
            if status.contains(Status::CONFLICTED) {
                bail!("{p} has conflicts; resolve them first");
            }
            if status == Status::WT_NEW {
                let full = workdir.join(rel);
                if full.is_dir() && !full.is_symlink() {
                    std::fs::remove_dir_all(&full)?;
                } else {
                    std::fs::remove_file(&full)?;
                }
                // and the folders that leaves empty, like `git clean`
                let mut dir = full.parent();
                while let Some(d) = dir {
                    if d == workdir || std::fs::remove_dir(d).is_err() {
                        break;
                    }
                    dir = d.parent();
                }
            } else {
                tracked.push(*p);
            }
        }
        if !tracked.is_empty() {
            let mut checkout = git2::build::CheckoutBuilder::new();
            checkout.force().disable_pathspec_match(true);
            for p in &tracked {
                checkout.path(*p);
            }
            self.git.checkout_index(None, Some(&mut checkout))?;
        }
        Ok(())
    }

    /// Throws away staged and unstaged changes: files go back to HEAD; files
    /// HEAD doesn't have are deleted.
    pub fn discard_all(&self, paths: &[&str]) -> Result<()> {
        self.unstage_files(paths)?;
        self.discard_unstaged(paths)
    }

    /// What amending the staged changes into `target` would do, or why it
    /// can't be done.
    pub fn amend_plan(&self, target: Oid) -> Result<AmendPlan> {
        if self.git.state() != git2::RepositoryState::Clean {
            bail!("a merge, rebase or cherry-pick is in progress; finish it first");
        }
        let head = self.git.head().and_then(|h| h.peel_to_commit()).map_err(|_| anyhow::anyhow!("there are no commits yet"))?;
        if !self.status()?.staged.iter().any(|_| true) {
            bail!("nothing is staged");
        }
        // the commits after target, which get rewritten
        let later = self.later_commits(target, &head)?;
        if !later.is_empty() && self.git.find_commit(target)?.parent_count() > 1 {
            bail!("can't fix up a merge commit");
        }
        // already on a remote: rewriting it means a force push
        Ok(AmendPlan { target, rewrites: later.len(), pushed: self.is_pushed(target) })
    }

    /// Folds the staged changes into `plan.target`: the commit is rewritten
    /// with them and the commits after it replayed on top, all in memory
    /// with libgit2 (no fixup commit, rebase, hooks or checkout: through the
    /// git CLI that blocked the window for seconds, and forever when git
    /// waited on a hook or a signing passphrase). The working tree isn't
    /// touched, so unstaged changes stay as they are; nothing changes if a
    /// later commit conflicts.
    pub fn amend_into(&self, plan: &AmendPlan) -> Result<()> {
        if self.git.state() != git2::RepositoryState::Clean {
            bail!("a merge, rebase or cherry-pick is in progress; finish it first");
        }
        let head = self.git.head()?.peel_to_commit()?;
        let mut index = self.git.index()?;
        if index.has_conflicts() {
            bail!("the index has conflicts; resolve them first");
        }
        let (head_tree, index_tree) = (head.tree()?, self.git.find_tree(index.write_tree()?)?);
        // the staged paths (both names of a rename)
        let mut paths: Vec<String> = Vec::new();
        for d in self.git.diff_tree_to_tree(Some(&head_tree), Some(&index_tree), None)?.deltas() {
            for f in [d.old_file(), d.new_file()] {
                if let Some(p) = f.path().and_then(|p| p.to_str())
                    && !paths.iter().any(|x| x == p)
                {
                    paths.push(p.to_string());
                }
            }
        }
        if paths.is_empty() {
            bail!("nothing is staged");
        }
        let later = self.later_commits(plan.target, &head)?;
        if later.len() != plan.rewrites {
            bail!("the history changed since; try again");
        }
        let commit = self.git.find_commit(plan.target)?;
        let new_tree = if later.is_empty() {
            index_tree.id()
        } else {
            // the staged change (HEAD -> index) applied to the commit
            let mut opts = git2::MergeOptions::new();
            opts.find_renames(false);
            let mut merged = self.git.merge_trees(&head_tree, &commit.tree()?, &index_tree, Some(&opts))?;
            if merged.has_conflicts() {
                bail!("the staged changes don't apply to that commit (later commits changed the same lines); nothing was changed");
            }
            merged.write_tree_to(&self.git)?
        };
        let committer = self.git.signature().unwrap_or_else(|_| commit.committer().to_owned());
        let parents: Vec<git2::Commit> = commit.parents().collect();
        let parent_refs: Vec<&git2::Commit> = parents.iter().collect();
        let new_target = self.git.commit(None, &commit.author(), &committer, commit.message_raw().unwrap_or(""), &self.git.find_tree(new_tree)?, &parent_refs)?;
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        let tip = self.replay(&later, self.git.find_commit(new_target)?, &paths, &committer)?;
        self.move_head(&tip, &format!("graphite: amend staged changes into {}", &plan.target.to_string()[..8]))?;
        // the index already holds the result, unless replaying merged it
        // differently: then it takes the new HEAD (the working tree keeps
        // what's on disk, so any difference shows as unstaged)
        let tip_tree = tip.tree()?;
        if tip_tree.id() != index_tree.id() {
            index.read_tree(&tip_tree)?;
            index.write()?;
        }
        Ok(())
    }

    /// The commits after `target` up to `head`, oldest first (to rewrite
    /// them); errors if `target` isn't in head's history or a merge is.
    fn later_commits(&self, target: Oid, head: &git2::Commit) -> Result<Vec<git2::Commit<'_>>> {
        let mut later = Vec::new();
        if head.id() == target {
            return Ok(later);
        }
        if !self.git.graph_descendant_of(head.id(), target)? {
            bail!("that commit isn't in the history of {}", self.head_name());
        }
        let mut walk = self.git.revwalk()?;
        walk.set_sorting(Sort::TOPOLOGICAL | Sort::REVERSE)?;
        walk.push(head.id())?;
        walk.hide(target)?;
        for id in walk {
            let c = self.git.find_commit(id?)?;
            if c.parent_count() > 1 {
                bail!("there's a merge commit after it ({}); rewriting history across merges isn't supported", &c.id().to_string()[..8]);
            }
            later.push(c);
        }
        Ok(later)
    }

    /// Replays `later` onto `onto`, in memory. Only `paths` differ between
    /// the old and the rewritten history: a commit that leaves them alone
    /// keeps its own tree with them carried over (instant); one that changes
    /// them is cherry-picked. Errors (nothing changed) on a conflict.
    fn replay<'r>(&'r self, later: &[git2::Commit], onto: git2::Commit<'r>, paths: &[&str], committer: &git2::Signature) -> Result<git2::Commit<'r>> {
        use git2::build::TreeUpdateBuilder;
        let mut tip = onto;
        for c in later {
            let (c_tree, tip_tree) = (c.tree()?, tip.tree()?);
            let c_parent_tree = c.parent(0)?.tree()?;
            let touches = paths.iter().any(|p| entry_in(Some(&c_tree), p) != entry_in(Some(&c_parent_tree), p));
            let t = if touches {
                // without rename detection, which compares every file in the tree
                let mut opts = git2::MergeOptions::new();
                opts.find_renames(false);
                let mut index = self.git.cherrypick_commit(c, &tip, 0, Some(&opts))?;
                if index.has_conflicts() {
                    bail!("it conflicts with a later commit ({} {}); nothing was changed", &c.id().to_string()[..8], c.summary().ok().flatten().unwrap_or(""));
                }
                index.write_tree_to(&self.git)?
            } else {
                let mut update = TreeUpdateBuilder::new();
                for p in paths {
                    match entry_in(Some(&tip_tree), p) {
                        Some((id, mode)) => update.upsert(*p, id, mode_of(mode)),
                        None => update.remove(*p),
                    };
                }
                update.create_updated(&self.git, &c_tree)?
            };
            let t = self.git.find_tree(t)?;
            let id = self.git.commit(None, &c.author(), committer, c.message_raw().unwrap_or(""), &t, &[&tip])?;
            tip = self.git.find_commit(id)?;
        }
        Ok(tip)
    }

    /// Gives `target` a new message. The commits after it are made again on
    /// top, with the same files, so neither the working tree nor the index
    /// changes. The reworded commit's new id.
    pub fn reword_commit(&self, target: Oid, message: &str) -> Result<Oid> {
        let message = message.trim();
        if message.is_empty() {
            bail!("a commit needs a message");
        }
        let (head, later) = self.rewritable(target)?;
        let commit = self.git.find_commit(target)?;
        let committer = self.git.signature().unwrap_or_else(|_| commit.committer().to_owned());
        let parents: Vec<git2::Commit> = commit.parents().collect();
        let parent_refs: Vec<&git2::Commit> = parents.iter().collect();
        let new = self.git.commit(None, &commit.author(), &committer, &format!("{message}\n"), &commit.tree()?, &parent_refs)?;
        let tip = self.restack(&later, self.git.find_commit(new)?, &committer)?;
        self.finish_rewrite(&head, &tip, &format!("graphite: reword {}", &target.to_string()[..8]))?;
        Ok(new)
    }

    /// Moves `id` `by` places along the branch: up (later) when positive,
    /// down (earlier) when negative. The commits it passes are made again
    /// in their new order, and the rest after them on top. Only when that
    /// ends with the same files as now (so the working tree and index are
    /// left alone); nothing changes on a conflict. The moved commit's new id.
    pub fn move_commit(&self, id: Oid, by: isize) -> Result<Oid> {
        let plan = self.move_plan(id, by)?;
        let committer = match self.git.signature() {
            Ok(s) => s,
            Err(_) => plan.old[plan.old.len() - 1].committer().to_owned(),
        };
        let base = self.git.find_commit(plan.base)?;
        // the moved commit and those it passes, in their new order
        let mut order = plan.old.clone();
        if by > 0 {
            order.rotate_left(1);
        } else {
            order.rotate_right(1);
        }
        let moved_at = if by > 0 { order.len() - 1 } else { 0 };
        let mut tip = base;
        let mut moved = None;
        for (i, c) in order.iter().enumerate() {
            tip = self.restack(std::slice::from_ref(c), tip, &committer).map_err(|_| {
                anyhow::anyhow!("it and {} \"{}\" change the same lines, so their order matters; nothing was changed", short(c.id()), c.summary().ok().flatten().unwrap_or(""))
            })?;
            if i == moved_at {
                moved = Some(tip.id());
            }
        }
        let top = plan.old.last().map(git2::Commit::tree_id);
        if Some(tip.tree_id()) != top {
            bail!("in the new order the commits end with different files than now; nothing was changed");
        }
        let tip = self.restack(&plan.rest, tip, &committer)?;
        let (dir, n) = if by > 0 { ("up", by) } else { ("down", -by) };
        self.finish_rewrite(&plan.head, &tip, &format!("graphite: move {} {dir} {n}", short(id)))?;
        moved.ok_or_else(|| anyhow::anyhow!("nothing moved"))
    }

    /// Why `id` can't move `by` places now, if it can't (cheap: no merging,
    /// so a conflict only shows when it's tried).
    pub fn move_check(&self, id: Oid, by: isize) -> Result<()> {
        self.move_plan(id, by).map(|_| ())
    }

    /// What moving `id` by `by` rewrites: the commit under the changed
    /// part, the commits in it (oldest first, `id` at one end), and those
    /// after it.
    fn move_plan(&self, id: Oid, by: isize) -> Result<MovePlan<'_>> {
        if by == 0 {
            bail!("it's already there");
        }
        let (head, later) = self.rewritable(id)?;
        let c = self.git.find_commit(id)?;
        let no_merge = |c: &git2::Commit| -> Result<()> {
            match c.parent_count() {
                1 => Ok(()),
                0 => bail!("it can't go below the first commit"),
                _ => bail!("there's a merge commit in the way ({}): commits can't be moved past merges", short(c.id())),
            }
        };
        match c.parent_count() {
            0 => bail!("it's the first commit: it can't be moved"),
            1 => {}
            _ => bail!("it's a merge commit: merges can't be moved"),
        }
        let n = by.unsigned_abs();
        if by > 0 {
            if later.is_empty() {
                bail!("it's already the newest commit");
            }
            if later.len() < n {
                bail!("there are only {} commits after it", later.len());
            }
            let mut old = vec![c];
            old.extend(later[..n].iter().cloned());
            let base = old[0].parent_id(0)?;
            Ok(MovePlan { head, base, old, rest: later[n..].to_vec() })
        } else {
            // walk down past n commits, each with one parent
            let mut old = vec![c];
            for _ in 0..n {
                let parent = old[0].parent(0)?;
                no_merge(&parent)?;
                old.insert(0, parent);
            }
            let base = old[0].parent_id(0)?;
            Ok(MovePlan { head, base, old, rest: later })
        }
    }

    /// Why `id`'s message can't be edited now, if it can't.
    pub fn reword_check(&self, id: Oid) -> Result<()> {
        self.rewritable(id).map(|_| ())
    }

    /// Whether moving `id` by `by` rewrites history a remote already has
    /// (the oldest commit it rewrites is pushed).
    pub fn move_is_pushed(&self, id: Oid, by: isize) -> bool {
        self.move_plan(id, by).is_ok_and(|p| self.is_pushed(p.old[0].id()))
    }

    /// HEAD and the commits after `target`, if history from `target` on
    /// can be rewritten now.
    fn rewritable(&self, target: Oid) -> Result<(git2::Commit<'_>, Vec<git2::Commit<'_>>)> {
        if self.git.state() != git2::RepositoryState::Clean {
            bail!("a merge, rebase or cherry-pick is in progress; finish it first");
        }
        let head = self.git.head().and_then(|h| h.peel_to_commit()).map_err(|_| anyhow::anyhow!("there are no commits yet"))?;
        let later = self.later_commits(target, &head)?;
        Ok((head, later))
    }

    /// Makes `later` (oldest first) again on top of `onto`. A commit whose
    /// parent's files are unchanged keeps its own files (no merging); one
    /// that isn't is cherry-picked. Errors (nothing changed) on a conflict.
    fn restack<'r>(&'r self, later: &[git2::Commit], onto: git2::Commit<'r>, committer: &git2::Signature) -> Result<git2::Commit<'r>> {
        let mut tip = onto;
        for c in later {
            let tree = if c.parent(0)?.tree_id() == tip.tree_id() {
                c.tree()?
            } else {
                let mut opts = git2::MergeOptions::new();
                opts.find_renames(false);
                let mut index = self.git.cherrypick_commit(c, &tip, 0, Some(&opts))?;
                if index.has_conflicts() {
                    bail!("it conflicts with a later commit ({} {}); nothing was changed", &c.id().to_string()[..8], c.summary().ok().flatten().unwrap_or(""));
                }
                self.git.find_tree(index.write_tree_to(&self.git)?)?
            };
            let id = self.git.commit(None, &c.author(), committer, c.message_raw().unwrap_or(""), &tree, &[&tip])?;
            tip = self.git.find_commit(id)?;
        }
        Ok(tip)
    }

    /// Moves the branch to the rewritten `tip`, which must have HEAD's
    /// files: then the index and working tree are already right.
    fn finish_rewrite(&self, head: &git2::Commit, tip: &git2::Commit, reflog: &str) -> Result<()> {
        if tip.tree_id() != head.tree_id() {
            bail!("the rewritten history would end with different files; nothing was changed");
        }
        self.move_head(tip, reflog)
    }

    /// Points the current branch (or a detached HEAD) at `tip`.
    fn move_head(&self, tip: &git2::Commit, reflog: &str) -> Result<()> {
        let head_ref = self.git.head()?;
        if head_ref.is_branch() {
            let name = head_ref.name().map_err(|_| anyhow::anyhow!("bad branch name"))?.to_string();
            self.git.find_reference(&name)?.set_target(tip.id(), reflog)?;
        } else {
            self.git.set_head_detached(tip.id())?;
        }
        Ok(())
    }

    /// Runs the git command line in the working tree (never waiting on an
    /// editor); the error is git's last message.
    pub fn git_cli(&self, args: &[&str]) -> Result<String> {
        let dir = self.workdir().ok_or_else(|| anyhow::anyhow!("no working tree"))?;
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&dir)
            .env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| anyhow::anyhow!("running git: {e}"))?;
        if !out.status.success() {
            let text = format!("{}\n{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
            let msg = text.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.starts_with("hint:")).unwrap_or("failed").to_string();
            bail!("git {}: {msg}", args.iter().find(|a| !a.starts_with('-') && !a.contains('=')).unwrap_or(&""));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Commits what is staged, or with `amend` puts it (and the message) into
    /// HEAD instead. Through git itself, so hooks, signing and the user's
    /// identity work as on the command line. The new commit's id.
    pub fn commit_staged(&self, message: &str, amend: bool) -> Result<Oid> {
        let message = message.trim();
        if message.is_empty() {
            bail!("a commit needs a message");
        }
        let mut args = vec!["commit", "-m", message];
        if amend {
            args.push("--amend");
        }
        self.git_cli(&args)?;
        self.resolve("HEAD")
    }

    // ------------------------------------------------------------ merging

    /// The merge, rebase, cherry-pick or revert in progress, if any.
    pub fn operation(&self) -> Option<Operation> {
        use git2::RepositoryState as S;
        let dir = self.git.path();
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok().map(|s| s.trim().to_string());
        let first_line = |f: &str| read(f).and_then(|s| s.lines().next().map(String::from));
        let short = |s: Option<String>| s.map(|s| s.chars().take(8).collect::<String>()).unwrap_or_default();
        let (kind, title) = match self.git.state() {
            S::Merge => (OpKind::Merge, first_line("MERGE_MSG").unwrap_or_else(|| format!("Merging {}", short(read("MERGE_HEAD"))))),
            S::Rebase | S::RebaseInteractive | S::RebaseMerge => {
                let onto = read("rebase-merge/onto").or_else(|| read("rebase-apply/onto"));
                let head = read("rebase-merge/head-name").or_else(|| read("rebase-apply/head-name")).map(|h| h.trim_start_matches("refs/heads/").to_string());
                let step = read("rebase-merge/msgnum").zip(read("rebase-merge/end")).map(|(a, b)| format!(" (step {a} of {b})")).unwrap_or_default();
                (OpKind::Rebase, format!("Rebasing {} onto {}{step}", head.unwrap_or_else(|| "HEAD".into()), short(onto)))
            }
            S::ApplyMailbox | S::ApplyMailboxOrRebase => (OpKind::Rebase, "Applying patches (git am)".into()),
            S::CherryPick | S::CherryPickSequence => (OpKind::CherryPick, format!("Cherry-picking {}", short(read("CHERRY_PICK_HEAD")))),
            S::Revert | S::RevertSequence => (OpKind::Revert, format!("Reverting {}", short(read("REVERT_HEAD")))),
            _ => return None,
        };
        Some(Operation { kind, title })
    }

    /// Finishes the operation once nothing is conflicted: commits the merge
    /// (with git's prepared message) or continues the rebase / pick.
    pub fn continue_operation(&self) -> Result<()> {
        let Some(op) = self.operation() else { bail!("nothing to continue") };
        let args: &[&str] = match op.kind {
            OpKind::Merge => &["commit", "--no-edit"],
            OpKind::Rebase if self.git.path().join("rebase-apply").exists() => &["am", "--continue"],
            OpKind::Rebase => &["rebase", "--continue"],
            OpKind::CherryPick => &["cherry-pick", "--continue"],
            OpKind::Revert => &["revert", "--continue"],
        };
        self.git_cli(args).map(|_| ())
    }

    /// Gives up on the operation: back to how things were before it.
    pub fn abort_operation(&self) -> Result<()> {
        let Some(op) = self.operation() else { bail!("nothing to abort") };
        let args: &[&str] = match op.kind {
            OpKind::Merge => &["merge", "--abort"],
            OpKind::Rebase if self.git.path().join("rebase-apply").exists() => &["am", "--abort"],
            OpKind::Rebase => &["rebase", "--abort"],
            OpKind::CherryPick => &["cherry-pick", "--abort"],
            OpKind::Revert => &["revert", "--abort"],
        };
        self.git_cli(args).map(|_| ())
    }

    /// `git merge <rev>` into the current branch. Ok(true): it stopped on
    /// conflicts, which are now in the working tree to resolve.
    pub fn merge(&self, rev: &str) -> Result<bool> {
        if self.git.state() != git2::RepositoryState::Clean {
            bail!("a merge, rebase or cherry-pick is already in progress");
        }
        match self.git_cli(&["merge", "--no-edit", "--no-ff", rev]) {
            Ok(_) => Ok(false),
            Err(_) if self.git.state() == git2::RepositoryState::Merge => Ok(true),
            Err(e) => Err(e),
        }
    }

    /// Squash and merge: `branch`'s changes since it left `target` as one
    /// new commit on `target` (with `message`), which is then checked out
    /// and fast-forwarded to it. The commit is built from git's merge of
    /// the two trees without touching the working tree, so when that
    /// merge conflicts nothing changes: Ok(Err(the conflicted files)).
    pub fn squash_merge(&self, target: &str, branch: &str, message: &str) -> Result<std::result::Result<Oid, Vec<String>>> {
        if self.git.state() != git2::RepositoryState::Clean {
            bail!("a merge, rebase or cherry-pick is already in progress");
        }
        if message.trim().is_empty() {
            bail!("the squashed commit needs a message");
        }
        let tip = self.resolve(target)?;
        let head = self.resolve(branch)?;
        let dir = self.workdir().ok_or_else(|| anyhow::anyhow!("no working tree"))?;
        let out = std::process::Command::new("git")
            .args(["merge-tree", "--write-tree", "--name-only", "--no-messages"])
            .arg(tip.to_string())
            .arg(head.to_string())
            .current_dir(&dir)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| anyhow::anyhow!("running git: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut lines = text.lines();
        match out.status.code() {
            Some(0) => {}
            // conflicts: the tree, then the conflicted files
            Some(1) => return Ok(Err(lines.skip(1).take_while(|l| !l.is_empty()).map(String::from).collect())),
            _ => bail!("git merge-tree: {}", String::from_utf8_lossy(&out.stderr).trim()),
        }
        let tree = lines.next().unwrap_or("").trim().to_string();
        let commit = self.git_cli(&["commit-tree", &tree, "-p", &tip.to_string(), "-m", message.trim()])?;
        let commit = commit.trim().to_string();
        self.git_cli(&["checkout", target])?;
        self.git_cli(&["merge", "--ff-only", &commit])?;
        Ok(Ok(Oid::from_str(&commit)?))
    }

    /// Rebase and merge: replays `branch`'s commits on top of `target`,
    /// then checks `target` out and fast-forwards it to them. Ok(true): the
    /// rebase stopped on conflicts (resolve, continue, then merge again:
    /// it's a fast-forward then).
    pub fn rebase_merge(&self, target: &str, branch: &str) -> Result<bool> {
        if self.git.state() != git2::RepositoryState::Clean {
            bail!("a merge, rebase or cherry-pick is already in progress");
        }
        self.git_cli(&["checkout", branch])?;
        match self.git_cli(&["rebase", target]) {
            Ok(_) => {}
            Err(_) if self.operation().is_some() => return Ok(true),
            Err(e) => return Err(e),
        }
        self.git_cli(&["checkout", target])?;
        self.git_cli(&["merge", "--ff-only", branch])?;
        Ok(false)
    }

    /// A conflicted file's three versions from the index: base, current
    /// (ours) and incoming (theirs); None where that side has no file.
    pub fn conflict_versions(&self, path: &str) -> Result<[Option<String>; 3]> {
        let index = self.git.index()?;
        let mut out = [None, None, None];
        for c in index.conflicts()? {
            let c = c?;
            let entries = [c.ancestor, c.our, c.their];
            let hit = entries.iter().flatten().any(|e| e.path == path.as_bytes());
            if !hit {
                continue;
            }
            for (slot, e) in out.iter_mut().zip(entries) {
                if let Some(e) = e {
                    let blob = self.git.find_blob(e.id)?;
                    match std::str::from_utf8(blob.content()) {
                        Ok(t) => *slot = Some(t.to_string()),
                        Err(_) => bail!("{path} is not UTF-8 text; resolve it with git"),
                    }
                }
            }
            return Ok(out);
        }
        bail!("{path} is not conflicted")
    }

    /// Takes one side's whole file for a conflicted path (deleting it if
    /// that side deleted it) and marks it resolved.
    pub fn take_side(&self, path: &str, current: bool) -> Result<()> {
        let versions = self.conflict_versions(path)?;
        match &versions[if current { 1 } else { 2 }] {
            Some(_) => {
                self.git_cli(&["checkout", if current { "--ours" } else { "--theirs" }, "--", path])?;
                self.git_cli(&["add", "--", path])?;
            }
            None => {
                self.git_cli(&["rm", "--quiet", "--", path])?;
            }
        }
        Ok(())
    }

    /// Writes git's conflicted merge of a file into the working tree again
    /// (`git checkout -m`), dropping any resolution work in it.
    pub fn reset_conflict(&self, path: &str) -> Result<()> {
        self.git_cli(&["checkout", "-m", "--", path]).map(|_| ())
    }

    /// Short names for the two sides: (current, incoming).
    pub fn side_names(&self) -> (String, String) {
        let current = self.head_name();
        let dir = self.git.path();
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok();
        let incoming = match self.git.state() {
            git2::RepositoryState::Merge => read("MERGE_MSG")
                .and_then(|m| m.lines().next().and_then(|l| l.split('\'').nth(1).map(String::from)))
                .or_else(|| read("MERGE_HEAD").map(|h| h.trim().chars().take(8).collect())),
            git2::RepositoryState::CherryPick | git2::RepositoryState::CherryPickSequence => read("CHERRY_PICK_HEAD").map(|h| h.trim().chars().take(8).collect()),
            git2::RepositoryState::Revert | git2::RepositoryState::RevertSequence => read("REVERT_HEAD").map(|h| format!("revert of {}", &h.trim()[..8.min(h.trim().len())])),
            _ => read("rebase-merge/stopped-sha").or_else(|| read("rebase-apply/original-commit")).map(|h| h.trim().chars().take(8).collect()),
        };
        (current, incoming.unwrap_or_else(|| "incoming".into()))
    }

    // ------------------------------------------------------------ compare

    /// Files that differ between two commits (old -> new).
    pub fn compare_files(&self, old: Oid, new: Oid) -> Result<Vec<ChangedFile>> {
        let (a, b) = (self.git.find_commit(old)?.tree()?, self.git.find_commit(new)?.tree()?);
        let mut opts = DiffOptions::new();
        let mut diff = self.git.diff_tree_to_tree(Some(&a), Some(&b), Some(&mut opts))?;
        diff.find_similar(None)?;
        Ok(diff
            .deltas()
            .map(|d| changed_file(&d))
            .collect())
    }

    /// `git log exclude..include`: commits `include` reaches and `exclude`
    /// doesn't, newest first (at most `limit`), and how many there are.
    pub fn log_between(&self, include: Oid, exclude: Oid, limit: usize) -> Result<(Vec<Commit>, usize)> {
        let mut walk = self.git.revwalk()?;
        walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
        walk.push(include)?;
        walk.hide(exclude)?;
        let mut out = Vec::new();
        let mut total = 0;
        for id in walk {
            let id = id?;
            total += 1;
            if out.len() < limit {
                let c = self.git.find_commit(id)?;
                out.push(Commit::of(&c));
            }
        }
        Ok((out, total))
    }

    /// The blob of `path` in commit `id`'s tree (None: not there).
    pub fn blob_at(&self, id: Oid, path: &str) -> Option<Oid> {
        let tree = self.git.find_commit(id).ok()?.tree().ok()?;
        entry_in(Some(&tree), path).map(|(b, _)| b)
    }

    /// A file's text in a commit.
    pub fn text_at(&self, id: Oid, path: &str) -> Option<String> {
        let blob = self.git.find_blob(self.blob_at(id, path)?).ok()?;
        Some(String::from_utf8_lossy(blob.content()).into_owned())
    }

    /// A commit's message after its summary line (empty if there's none).
    pub fn body(&self, id: Oid) -> String {
        self.git.find_commit(id).ok().and_then(|c| c.body().ok().flatten().map(|b| b.trim().to_string())).unwrap_or_default()
    }

    /// A commit's whole message, summary and body, without the end's blank lines.
    pub fn full_message(&self, id: Oid) -> String {
        self.git.find_commit(id).ok().map(|c| String::from_utf8_lossy(c.message_bytes()).trim_end().to_string()).unwrap_or_default()
    }

    pub fn merge_base(&self, a: Oid, b: Oid) -> Result<Oid> {
        Ok(self.git.merge_base(a, b)?)
    }

    /// commits in `new` and not in `old`, and the other way round
    pub fn ahead_behind(&self, old: Oid, new: Oid) -> Result<(usize, usize)> {
        Ok(self.git.graph_ahead_behind(new, old)?)
    }

    /// A commit's first parent (None for a root commit).
    pub fn first_parent(&self, id: Oid) -> Option<Oid> {
        self.git.find_commit(id).ok()?.parent_id(0).ok()
    }

    /// The commit is HEAD or in its history (so it can be rewritten).
    pub fn in_head_history(&self, id: Oid) -> bool {
        match self.git.head().ok().and_then(|h| h.target()) {
            Some(head) => head == id || self.git.graph_descendant_of(head, id).unwrap_or(false),
            None => false,
        }
    }

    /// The commit is on a remote branch already (rewriting it means a
    /// force push).
    pub fn is_pushed(&self, id: Oid) -> bool {
        let Ok(refs) = self.git.references_glob("refs/remotes/*") else { return false };
        let tips: std::collections::HashSet<Oid> = refs.flatten().filter_map(|r| r.resolve().ok()?.target()).collect();
        if tips.contains(&id) {
            return true;
        }
        // One walk from all remote tips that stops at the commit's parents:
        // the commit shows up in it if and only if a tip reaches it. (A
        // merge-base per remote branch walked the history once per branch.)
        let walk = || -> Result<bool> {
            let mut walk = self.git.revwalk()?;
            for t in &tips {
                walk.push(*t)?;
            }
            for p in self.git.find_commit(id)?.parent_ids() {
                walk.hide(p)?;
            }
            for c in walk {
                if c? == id {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        walk().unwrap_or(false)
    }

    /// Takes files or changes out of a commit: the commit is rewritten
    /// without them and the commits after it replayed on top (all in memory;
    /// the branch only moves at the end, and nothing changes if a later
    /// commit conflicts). `keep`: what was taken out stays in the working
    /// tree as a local change; else it is gone. Returns the new commit.
    pub fn remove_from_commit(&self, target: Oid, removals: &[Removal], keep: bool) -> Result<Oid> {
        use git2::build::TreeUpdateBuilder;
        if self.git.state() != git2::RepositoryState::Clean {
            bail!("a merge, rebase or cherry-pick is in progress; finish it first");
        }
        if removals.is_empty() {
            bail!("nothing to remove");
        }
        if !self.in_head_history(target) {
            bail!("that commit isn't in the history of {}", self.head_name());
        }
        let head = self.git.head()?.peel_to_commit()?;
        let later = self.later_commits(target, &head)?;
        let paths: Vec<&str> = removals.iter().map(Removal::path).collect();
        if !keep {
            for p in &paths {
                let st = self.git.status_file(Path::new(p)).unwrap_or(Status::CURRENT);
                if !(st - Status::IGNORED).is_empty() {
                    bail!("{p} has uncommitted changes; commit, stash or discard them first (or keep the removed change instead)");
                }
            }
        }

        // the commit's new tree
        let commit = self.git.find_commit(target)?;
        let tree = commit.tree()?;
        let parent_tree = match commit.parent(0) {
            Ok(p) => Some(p.tree()?),
            Err(_) => None,
        };
        let mut update = TreeUpdateBuilder::new();
        for r in removals {
            match r {
                Removal::File(p) => match entry_in(parent_tree.as_ref(), p) {
                    Some((id, mode)) => {
                        update.upsert(p.as_str(), id, mode_of(mode));
                    }
                    None => {
                        update.remove(p.as_str());
                    }
                },
                Removal::Change { path, n, lines } => {
                    let Some((id, mode)) = entry_in(Some(&tree), path) else { bail!("{path} isn't in that commit") };
                    let blob = self.git.find_blob(id)?;
                    let Ok(text) = std::str::from_utf8(blob.content()) else { bail!("{path} is not UTF-8 text") };
                    let old = Lines::split(text);
                    if n[1] > old.lines.len() || n[0] > n[1] {
                        bail!("the change is out of date; reopen the diff");
                    }
                    let new = old.splice(n[0], n[1], lines);
                    let id = self.git.blob(new.join().as_bytes())?;
                    update.upsert(path.as_str(), id, mode_of(mode));
                }
            }
        }
        let new_tree_id = update.create_updated(&self.git, &tree)?;
        if new_tree_id == tree.id() {
            bail!("the commit doesn't change that");
        }
        let committer = self.git.signature().unwrap_or_else(|_| commit.committer().to_owned());
        let parents: Vec<git2::Commit> = commit.parents().collect();
        let parent_refs: Vec<&git2::Commit> = parents.iter().collect();
        let message = commit.message_raw().unwrap_or("");
        let new_target = self.git.commit(None, &commit.author(), &committer, message, &self.git.find_tree(new_tree_id)?, &parent_refs)?;

        // the later commits, replayed onto it, and the branch moved there
        let tip = self.replay(&later, self.git.find_commit(new_target)?, &paths, &committer)?;
        self.move_head(&tip, &format!("graphite: remove {} from {}", paths.join(", "), &target.to_string()[..8]))?;

        // the index and working tree for those paths
        let (old_tree, new_tree) = (head.tree()?, tip.tree()?);
        let workdir = self.workdir();
        let mut index = self.git.index()?;
        for p in &paths {
            let (was, now) = (entry_in(Some(&old_tree), p), entry_in(Some(&new_tree), p));
            let staged = index.get_path(Path::new(p), 0).map(|e| (e.id, e.mode as i32));
            let set_index = |index: &mut git2::Index, now: Option<(Oid, i32)>| -> Result<()> {
                match now {
                    Some((id, mode)) => index.add(&IndexEntry {
                        ctime: IndexTime::new(0, 0),
                        mtime: IndexTime::new(0, 0),
                        dev: 0,
                        ino: 0,
                        mode: mode as u32,
                        uid: 0,
                        gid: 0,
                        file_size: 0,
                        id,
                        flags: p.len().min(0xfff) as u16,
                        flags_extended: 0,
                        path: p.as_bytes().to_vec(),
                    })?,
                    None => {
                        let _ = index.remove_path(Path::new(p));
                    }
                }
                Ok(())
            };
            if keep {
                // nothing of the user's staged for it: the removed change
                // shows as an unstaged change (the file on disk is untouched)
                if staged == was {
                    set_index(&mut index, now)?;
                }
            } else {
                set_index(&mut index, now)?;
                if let Some(w) = &workdir {
                    let full = w.join(p);
                    match now {
                        Some((id, mode)) => {
                            if let Some(d) = full.parent() {
                                std::fs::create_dir_all(d)?;
                            }
                            std::fs::write(&full, self.git.find_blob(id)?.content())?;
                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::PermissionsExt;
                                std::fs::set_permissions(&full, std::fs::Permissions::from_mode(if mode == 0o100755 { 0o755 } else { 0o644 }))?;
                            }
                            #[cfg(not(unix))]
                            let _ = mode;
                        }
                        None => {
                            let _ = std::fs::remove_file(&full);
                            let mut dir = full.parent();
                            while let Some(d) = dir {
                                if d == w.as_path() || std::fs::remove_dir(d).is_err() {
                                    break;
                                }
                                dir = d.parent();
                            }
                        }
                    }
                }
            }
        }
        index.write()?;
        Ok(new_target)
    }

    /// A file's content in HEAD or the index (empty if it isn't there).
    pub fn read(&self, version: Version, path: &str) -> Result<Lines> {
        let id = match version {
            Version::Head => match self.git.head().and_then(|h| h.peel_to_tree()) {
                Ok(tree) => tree.get_path(Path::new(path)).ok().map(|e| e.id()),
                Err(_) => None,
            },
            Version::Index => self.git.index()?.get_path(Path::new(path), 0).map(|e| e.id),
        };
        let Some(id) = id else { return Ok(Lines::split("")) };
        let blob = self.git.find_blob(id)?;
        match std::str::from_utf8(blob.content()) {
            Ok(text) => Ok(Lines::split(text)),
            Err(_) => bail!("{path} is not UTF-8 text"),
        }
    }

    /// Stages exactly this content for `path` (part of a file, like VS Code).
    pub fn write_index(&self, path: &str, text: &str) -> Result<()> {
        let mut index = self.git.index()?;
        let entry = match index.get_path(Path::new(path), 0) {
            Some(e) => e,
            None => {
                let exe = self.workdir().and_then(|w| std::fs::metadata(w.join(path)).ok()).is_some_and(|m| {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        m.permissions().mode() & 0o111 != 0
                    }
                    #[cfg(not(unix))]
                    {
                        let _ = m;
                        false
                    }
                });
                IndexEntry {
                    ctime: IndexTime::new(0, 0),
                    mtime: IndexTime::new(0, 0),
                    dev: 0,
                    ino: 0,
                    mode: if exe { 0o100755 } else { 0o100644 },
                    uid: 0,
                    gid: 0,
                    file_size: 0,
                    id: Oid::ZERO_SHA1,
                    flags: path.len().min(0xfff) as u16,
                    flags_extended: 0,
                    path: path.as_bytes().to_vec(),
                }
            }
        };
        index.add_frombuffer(&entry, text.as_bytes())?;
        index.write()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Removal, Repo};
    use std::fs;
    use std::process::Command;

    fn git(dir: &std::path::Path, args: &[&str]) {
        let ok = Command::new("git").args(args).current_dir(dir).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").status().unwrap().success();
        assert!(ok, "git {args:?}");
    }

    /// A repository with commits `messages` (oldest first), each adding a
    /// file named after it, plus an unstaged and a staged local change.
    fn history(name: &str, messages: &[&str]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("graphite-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "user.name", "t"]);
        git(&dir, &["config", "user.email", "t@t"]);
        fs::write(dir.join("base.txt"), "base\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);
        for m in messages {
            fs::write(dir.join(format!("{m}.txt")), format!("{m}\n")).unwrap();
            git(&dir, &["add", "."]);
            git(&dir, &["commit", "-qm", m]);
        }
        fs::write(dir.join("base.txt"), "base, edited\n").unwrap();
        fs::write(dir.join("new.txt"), "new\n").unwrap();
        git(&dir, &["add", "new.txt"]);
        dir
    }

    fn log(dir: &std::path::Path) -> Vec<String> {
        let out = Command::new("git").args(["log", "--format=%s"]).current_dir(dir).output().unwrap();
        String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
    }

    fn status(dir: &std::path::Path) -> String {
        String::from_utf8_lossy(&Command::new("git").args(["status", "--short"]).current_dir(dir).output().unwrap().stdout).into_owned()
    }

    #[test]
    fn rewords_a_commit_in_the_middle() {
        let dir = history("reword", &["a", "b", "c"]);
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        let before = status(&dir);
        let b = repo.resolve("HEAD~1").unwrap();
        assert!(repo.reword_commit(b, "  ").is_err());
        let new = repo.reword_commit(b, "b, said better\n\nwith why").unwrap();
        assert_eq!(log(&dir), ["c", "b, said better", "a", "base"]);
        assert_eq!(repo.resolve("HEAD~1").unwrap(), new);
        assert_eq!(repo.body(new), "with why");
        // the files and the local changes are as they were
        assert_eq!(status(&dir), before);
        assert_eq!(fs::read_to_string(dir.join("base.txt")).unwrap(), "base, edited\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn moves_commits_up_and_down() {
        let dir = history("move", &["a", "b", "c"]);
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        let before = status(&dir);
        let a = repo.resolve("HEAD~2").unwrap();
        let a = repo.move_commit(a, 1).unwrap();
        assert_eq!(log(&dir), ["c", "a", "b", "base"]);
        assert_eq!(repo.resolve("HEAD~1").unwrap(), a);
        let a = repo.move_commit(a, 1).unwrap();
        assert_eq!(log(&dir), ["a", "c", "b", "base"]);
        assert!(repo.move_commit(a, 1).is_err(), "already the newest");
        let c = repo.resolve("HEAD~1").unwrap();
        repo.move_commit(c, -1).unwrap();
        assert_eq!(log(&dir), ["a", "b", "c", "base"]);
        // each commit still adds only its own file
        let added = |rev: &str| repo.changed_files(repo.resolve(rev).unwrap()).unwrap().iter().map(|f| f.path.clone()).collect::<Vec<_>>();
        assert_eq!(added("HEAD"), ["a.txt"]);
        assert_eq!(added("HEAD~2"), ["c.txt"]);
        assert!(repo.move_commit(repo.resolve("HEAD~3").unwrap(), -1).is_err(), "the first commit");
        assert_eq!(status(&dir), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn moves_a_commit_several_places() {
        let dir = history("move-far", &["a", "b", "c", "d"]);
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        let before = status(&dir);
        // dragged from the bottom to the top, then back down two
        let a = repo.move_commit(repo.resolve("HEAD~3").unwrap(), 3).unwrap();
        assert_eq!(log(&dir), ["a", "d", "c", "b", "base"]);
        assert_eq!(repo.resolve("HEAD").unwrap(), a);
        let a = repo.move_commit(a, -2).unwrap();
        assert_eq!(log(&dir), ["d", "c", "a", "b", "base"]);
        assert_eq!(repo.resolve("HEAD~2").unwrap(), a);
        assert!(repo.move_check(a, 3).is_err(), "only 2 after it");
        assert!(repo.move_check(a, -1).is_ok());
        assert!(repo.move_check(a, -2).unwrap_err().to_string().contains("first commit"), "base is the first commit");
        assert_eq!(status(&dir), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn says_why_a_commit_cant_move() {
        let dir = history("move-why", &["a"]);
        git(&dir, &["checkout", "-qb", "side"]);
        fs::write(dir.join("s.txt"), "s\n").unwrap();
        git(&dir, &["add", "s.txt"]);
        git(&dir, &["commit", "-qm", "side"]);
        git(&dir, &["checkout", "-q", "-"]);
        git(&dir, &["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
        fs::write(dir.join("z.txt"), "z\n").unwrap();
        git(&dir, &["add", "z.txt"]);
        git(&dir, &["commit", "-qm", "after"]);
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        let head = repo.resolve("HEAD").unwrap();
        let err = repo.move_check(head, -1).unwrap_err().to_string();
        assert!(err.contains("merge"), "{err}");
        assert!(repo.move_check(head, 1).unwrap_err().to_string().contains("newest"));
        // past the merge it came in by
        let side = repo.resolve("side").unwrap();
        assert!(repo.move_check(side, 1).unwrap_err().to_string().contains("merge"));
        // a branch that isn't checked out
        git(&dir, &["branch", "other", "HEAD~1"]);
        git(&dir, &["checkout", "-q", "other"]);
        fs::write(dir.join("o.txt"), "o\n").unwrap();
        git(&dir, &["add", "o.txt"]);
        git(&dir, &["commit", "-qm", "other"]);
        git(&dir, &["checkout", "-q", "-"]);
        let other = repo.resolve("other").unwrap();
        assert!(repo.move_check(other, -1).unwrap_err().to_string().contains("history of"));
        // mid-merge, nothing can move
        git(&dir, &["checkout", "-q", "other"]);
        fs::write(dir.join("a.txt"), "x\n").unwrap();
        git(&dir, &["commit", "-qam", "x"]);
        git(&dir, &["checkout", "-q", "-"]);
        fs::write(dir.join("a.txt"), "y\n").unwrap();
        git(&dir, &["commit", "-qam", "y"]);
        assert!(!Command::new("git").args(["merge", "-q", "other"]).current_dir(&dir).output().unwrap().status.success());
        let head = repo.resolve("HEAD").unwrap();
        assert!(repo.move_check(head, -1).unwrap_err().to_string().contains("in progress"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_move_that_conflicts_changes_nothing() {
        let dir = history("move-conflict", &["a"]);
        // two commits editing the same line: their order matters
        for text in ["one", "two"] {
            fs::write(dir.join("a.txt"), format!("{text}\n")).unwrap();
            git(&dir, &["commit", "-qm", text, "a.txt"]);
        }
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        let head = repo.resolve("HEAD").unwrap();
        let err = repo.move_commit(head, -1).unwrap_err().to_string();
        assert!(err.contains("nothing was changed"), "{err}");
        assert_eq!(repo.resolve("HEAD").unwrap(), head);
        assert_eq!(log(&dir), ["two", "one", "a", "base"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn commits_only_what_is_staged() {
        let dir = std::env::temp_dir().join(format!("graphite-commit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "user.name", "t"]);
        git(&dir, &["config", "user.email", "t@t"]);
        fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "first"]);
        fs::write(dir.join("a.txt"), "a2\n").unwrap();
        fs::write(dir.join("b.txt"), "b\n").unwrap();
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        repo.stage_file("b.txt").unwrap();

        assert!(repo.commit_staged("  \n ", false).is_err());
        let id = repo.commit_staged("\nAdd b\n\nwith a body\n", false).unwrap();
        assert_eq!(repo.summary(id).as_deref(), Some("Add b"));
        assert_eq!(repo.body(id).trim(), "with a body");
        assert_eq!(repo.changed_files(id).unwrap().iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["b.txt"]);
        let status = repo.status().unwrap();
        assert!(status.staged.is_empty());
        assert_eq!(status.unstaged.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["a.txt"]);

        // amending: a new message, and the staged change goes in too
        repo.stage_file("a.txt").unwrap();
        let amended = repo.commit_staged("Add b, change a", true).unwrap();
        assert_ne!(amended, id);
        assert_eq!(repo.first_parent(amended), repo.first_parent(id));
        assert_eq!(repo.changed_files(amended).unwrap().len(), 2);
        assert!(repo.status().unwrap().unstaged.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_renamed_stash_keeps_its_place() {
        let dir = std::env::temp_dir().join(format!("graphite-stash-rename-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "first"]);
        for n in ["one", "two", "three"] {
            fs::write(dir.join("a.txt"), format!("{n}\n")).unwrap();
            git(&dir, &["stash", "push", "-qm", n]);
        }
        let mut repo = Repo::open(dir.to_str().unwrap()).unwrap();
        let before: Vec<_> = repo.stashes().unwrap().iter().map(|s| s.id).collect();
        repo.rename_stash(1, "  renamed two ").unwrap();
        assert!(repo.rename_stash(1, "   ").is_err());
        assert!(repo.rename_stash(3, "nope").is_err());

        let after = repo.stashes().unwrap();
        assert_eq!(after.iter().map(|s| s.id).collect::<Vec<_>>(), before);
        let messages: Vec<&str> = after.iter().map(|s| s.message.as_str()).collect();
        assert_eq!(messages, ["On master: three", "renamed two", "On master: one"].map(|m| m.replace("master", &repo.head_name())));
        // and git itself agrees, down to applying it
        let list = Command::new("git").args(["stash", "list", "--format=%gs"]).current_dir(&dir).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&list.stdout).lines().nth(1), Some("renamed two"));
        git(&dir, &["stash", "pop", "-q", "stash@{1}"]);
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "two\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_renamed_file_is_one_file_with_its_old_path() {
        let dir = std::env::temp_dir().join(format!("graphite-rename-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        let text: String = (0..20).map(|i| format!("line {i}\n")).collect();
        fs::write(dir.join("rx.c"), &text).unwrap();
        fs::write(dir.join("tx.c"), "tx\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        git(&dir, &["mv", "rx.c", "io.c"]);
        git(&dir, &["rm", "-q", "tx.c"]);
        fs::write(dir.join("io.c"), format!("{text}more\n")).unwrap();
        git(&dir, &["commit", "-qam", "merge"]);
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        let mut files: Vec<_> = repo.changed_files(repo.resolve("HEAD").unwrap()).unwrap().into_iter().map(|f| (f.path, f.status, f.old_path)).collect();
        files.sort();
        assert_eq!(files, [("io.c".into(), 'R', Some("rx.c".into())), ("tx.c".into(), 'D', None)]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn discard() {
        let dir = std::env::temp_dir().join(format!("graphite-discard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        fs::write(dir.join("a.txt"), "one\n").unwrap();
        fs::write(dir.join("b.txt"), "one\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);

        // unstaged edit -> back to the index version (which has a staged edit)
        fs::write(dir.join("a.txt"), "two\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        fs::write(dir.join("a.txt"), "three\n").unwrap();
        // untracked file in a new folder -> deleted, folder too
        fs::create_dir_all(dir.join("new/deep")).unwrap();
        fs::write(dir.join("new/deep/c.txt"), "x").unwrap();
        // staged + unstaged edit -> back to HEAD
        fs::write(dir.join("b.txt"), "two\n").unwrap();
        git(&dir, &["add", "b.txt"]);
        fs::write(dir.join("b.txt"), "three\n").unwrap();

        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        repo.discard_unstaged(&["a.txt", "new/deep/c.txt"]).unwrap();
        repo.discard_all(&["b.txt"]).unwrap();
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "two\n");
        assert!(!dir.join("new").exists());
        assert_eq!(fs::read_to_string(dir.join("b.txt")).unwrap(), "one\n");
        let st = repo.status().unwrap();
        assert_eq!(st.staged.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["a.txt"]);
        assert!(st.unstaged.is_empty());
        // nothing outside the repository
        assert!(repo.discard_unstaged(&["../x"]).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A repository with `develop` (one commit, a.txt) and `feat` off it
    /// (two commits: b.txt, then c.txt), `feat` checked out; `develop`
    /// gets d.txt after `feat` left it.
    fn branches(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("graphite-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "develop"]);
        // commit-tree and rebase run without the test's env: give the repo a name
        git(&dir, &["config", "user.name", "t"]);
        git(&dir, &["config", "user.email", "t@t"]);
        let commit = |file: &str, msg: &str| {
            fs::write(dir.join(file), format!("{file}\n")).unwrap();
            git(&dir, &["add", file]);
            git(&dir, &["commit", "-qm", msg]);
        };
        commit("a.txt", "base");
        git(&dir, &["checkout", "-qb", "feat"]);
        commit("b.txt", "add b");
        commit("c.txt", "add c");
        git(&dir, &["checkout", "-q", "develop"]);
        commit("d.txt", "add d");
        git(&dir, &["checkout", "-q", "feat"]);
        dir
    }

    #[test]
    fn squash_merge_makes_one_commit_on_the_target() {
        let dir = branches("squash");
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        let develop = repo.resolve("develop").unwrap();
        let made = repo.squash_merge("develop", "feat", "feat: b and c\n\n* add b\n* add c").unwrap().unwrap();
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        assert_eq!(repo.head_name(), "develop");
        assert_eq!(repo.resolve("develop").unwrap(), made);
        let c = repo.git.find_commit(made).unwrap();
        assert_eq!(c.parent_ids().collect::<Vec<_>>(), [develop], "one commit, on develop");
        assert_eq!(c.summary().ok().flatten(), Some("feat: b and c"));
        for f in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            assert!(dir.join(f).exists(), "{f}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_conflicting_squash_changes_nothing() {
        let dir = branches("squash-conflict");
        // both sides write d.txt
        fs::write(dir.join("d.txt"), "mine\n").unwrap();
        git(&dir, &["add", "d.txt"]);
        git(&dir, &["commit", "-qm", "my d"]);
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        let (feat, develop) = (repo.resolve("feat").unwrap(), repo.resolve("develop").unwrap());
        assert_eq!(repo.squash_merge("develop", "feat", "x").unwrap(), Err(vec!["d.txt".to_string()]));
        assert_eq!((repo.head_name(), repo.resolve("feat").unwrap(), repo.resolve("develop").unwrap()), ("feat".to_string(), feat, develop));
        assert_eq!(fs::read_to_string(dir.join("d.txt")).unwrap(), "mine\n");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rebase_merge_puts_the_commits_on_top_and_fast_forwards() {
        let dir = branches("rebase");
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        let develop = repo.resolve("develop").unwrap();
        assert!(!repo.rebase_merge("develop", "feat").unwrap());
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        assert_eq!(repo.head_name(), "develop");
        let tip = repo.resolve("develop").unwrap();
        assert_eq!(tip, repo.resolve("feat").unwrap(), "fast-forwarded to the rebased branch");
        let (log, n) = repo.log_between(tip, develop, 0).unwrap();
        assert_eq!(n, 2, "the two commits, on top of develop");
        assert!(log.iter().all(|c| c.parents.len() == 1), "no merge commit");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn amend_into_older_commit() {
        let dir = std::env::temp_dir().join(format!("graphite-amend-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        let commit = |name: &str, text: &str, msg: &str| {
            fs::write(dir.join(name), text).unwrap();
            git(&dir, &["add", name]);
            git(&dir, &["commit", "-qm", msg]);
        };
        commit("a.txt", "a1\n", "first");
        commit("b.txt", "b1\n", "second");
        commit("c.txt", "c1\n", "third");
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        let second = repo.resolve("HEAD~1").unwrap();

        // nothing staged
        assert!(repo.amend_plan(second).is_err());
        fs::write(dir.join("b.txt"), "b2\n").unwrap();
        git(&dir, &["add", "b.txt"]);
        fs::write(dir.join("c.txt"), "c-unstaged\n").unwrap();
        let plan = repo.amend_plan(second).unwrap();
        assert_eq!((plan.rewrites, plan.pushed), (1, false));
        repo.amend_into(&plan).unwrap();

        // still three commits; the second now has b2; the unstaged edit survives
        let log = Command::new("git").args(["log", "--format=%s"]).current_dir(&dir).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&log.stdout), "third\nsecond\nfirst\n");
        let show = Command::new("git").args(["show", "HEAD~1:b.txt"]).current_dir(&dir).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&show.stdout), "b2\n");
        assert_eq!(fs::read_to_string(dir.join("c.txt")).unwrap(), "c-unstaged\n");
        let st = repo.status().unwrap();
        assert!(st.staged.is_empty());

        // a conflicting fixup is rolled back, staged changes kept
        fs::write(dir.join("c.txt"), "c-fix\n").unwrap();
        git(&dir, &["add", "c.txt"]);
        let third = repo.resolve("HEAD").unwrap();
        commit("c.txt", "c3\n", "fourth");
        fs::write(dir.join("c.txt"), "c-conflict\n").unwrap();
        git(&dir, &["add", "c.txt"]);
        let plan = repo.amend_plan(third).unwrap();
        assert!(repo.amend_into(&plan).is_err());
        let log = Command::new("git").args(["log", "--format=%s"]).current_dir(&dir).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&log.stdout), "fourth\nthird\nsecond\nfirst\n");
        assert_eq!(repo.status().unwrap().staged.len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn merge_conflict_continue_and_abort() {
        let dir = std::env::temp_dir().join(format!("graphite-merge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        let commit = |text: &str, msg: &str| {
            fs::write(dir.join("f.txt"), text).unwrap();
            git(&dir, &["commit", "-qam", msg]);
        };
        fs::write(dir.join("f.txt"), "base\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);
        git(&dir, &["checkout", "-qb", "feature"]);
        commit("feature\n", "feature");
        git(&dir, &["checkout", "-q", "main"]);
        commit("main\n", "main");
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();

        // merge stops on the conflict
        assert!(repo.merge("feature").unwrap());
        let op = repo.operation().unwrap();
        assert_eq!(op.kind, super::OpKind::Merge);
        assert_eq!(repo.status().unwrap().conflicted.len(), 1);
        let [base, cur, inc] = repo.conflict_versions("f.txt").unwrap();
        assert_eq!((base.as_deref(), cur.as_deref(), inc.as_deref()), (Some("base\n"), Some("main\n"), Some("feature\n")));
        assert_eq!(repo.side_names(), ("main".to_string(), "feature".to_string()));
        assert!(repo.continue_operation().is_err(), "can't commit with conflicts");

        // abort: back to before
        repo.abort_operation().unwrap();
        assert!(repo.operation().is_none());
        assert_eq!(fs::read_to_string(dir.join("f.txt")).unwrap(), "main\n");

        // again, resolve, commit the merge
        assert!(repo.merge("feature").unwrap());
        fs::write(dir.join("f.txt"), "both\n").unwrap();
        repo.stage_file("f.txt").unwrap();
        assert!(repo.status().unwrap().conflicted.is_empty());
        repo.continue_operation().unwrap();
        assert!(repo.operation().is_none());
        let log = Command::new("git").args(["log", "-1", "--format=%s %p"]).current_dir(&dir).output().unwrap();
        let log = String::from_utf8_lossy(&log.stdout);
        assert!(log.starts_with("Merge branch 'feature'"), "{log}");
        assert_eq!(log.split_whitespace().count(), 5, "two parents: {log}");

        // compare: main against feature
        let (m, f) = (repo.resolve("main~1").unwrap(), repo.resolve("feature").unwrap());
        let files = repo.compare_files(m, f).unwrap();
        // git log main~1..feature: the one feature commit
        let (log, total) = repo.log_between(f, m, 10).unwrap();
        assert_eq!((log.len(), total, log[0].summary.as_str()), (1, 1, "feature"));
        assert_eq!(files.iter().map(|x| (x.path.as_str(), x.status)).collect::<Vec<_>>(), [("f.txt", 'M')]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn remove_from_commit() {
        let dir = std::env::temp_dir().join(format!("graphite-remove-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        let commit_files = |files: &[(&str, &str)], msg: &str| {
            for (f, t) in files {
                fs::write(dir.join(f), t).unwrap();
                git(&dir, &["add", f]);
            }
            git(&dir, &["commit", "-qm", msg]);
        };
        commit_files(&[("a.txt", "a1\na2\na3\na4\na5\n"), ("b.txt", "b1\n")], "first");
        commit_files(&[("a.txt", "a1\nA2\na3\na4\nA5\n"), ("c.txt", "new\n")], "second");
        commit_files(&[("b.txt", "b2\n")], "third");
        let repo = Repo::open(dir.to_str().unwrap()).unwrap();
        let show = |rev: &str| String::from_utf8_lossy(&Command::new("git").args(["show", rev]).current_dir(&dir).output().unwrap().stdout).into_owned();
        let log = || String::from_utf8_lossy(&Command::new("git").args(["log", "--format=%s"]).current_dir(&dir).output().unwrap().stdout).into_owned();

        // soft: c.txt out of "second", stays on disk as an untracked file
        let second = repo.resolve("HEAD~1").unwrap();
        repo.remove_from_commit(second, &[Removal::File("c.txt".into())], true).unwrap();
        assert_eq!(log(), "third\nsecond\nfirst\n");
        assert!(show("HEAD~1:c.txt").is_empty());
        assert_eq!(fs::read_to_string(dir.join("c.txt")).unwrap(), "new\n");
        let st = repo.status().unwrap();
        assert_eq!(st.unstaged.iter().map(|f| (f.path.as_str(), f.status)).collect::<Vec<_>>(), [("c.txt", '?')]);
        assert!(st.staged.is_empty());

        // hard: one change (A5) out of "second", gone everywhere
        fs::remove_file(dir.join("c.txt")).unwrap();
        let second = repo.resolve("HEAD~1").unwrap();
        repo.remove_from_commit(second, &[Removal::Change { path: "a.txt".into(), n: [4, 5], lines: vec!["a5".into()] }], false).unwrap();
        assert_eq!(show("HEAD~1:a.txt"), "a1\nA2\na3\na4\na5\n");
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "a1\nA2\na3\na4\na5\n");
        assert!(repo.status().unwrap().unstaged.is_empty());
        assert_eq!(show("HEAD:b.txt"), "b2\n", "later commits replayed");

        // a later commit depends on it: refused, nothing changed
        let first = repo.resolve("HEAD~2").unwrap();
        let before = repo.resolve("HEAD").unwrap();
        assert!(repo.remove_from_commit(first, &[Removal::File("b.txt".into())], true).is_err());
        assert_eq!(repo.resolve("HEAD").unwrap(), before);
        // hard with local changes in the file: refused
        fs::write(dir.join("a.txt"), "dirty\n").unwrap();
        assert!(repo.remove_from_commit(second, &[Removal::File("a.txt".into())], false).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}


