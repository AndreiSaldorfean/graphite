//! Access to the repository: history, stashes and changed files (read
//! only), plus the few writes local changes need: staging and unstaging
//! files or parts of files.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use git2::{Delta, DiffOptions, IndexEntry, IndexTime, Oid, Repository, Sort, Status, StatusOptions};

use crate::buffer::Lines;

pub struct Commit {
    pub id: Oid,
    pub summary: String,
    pub author: String,
    /// commit time, seconds since the epoch
    pub time: i64,
    pub parents: Vec<Oid>,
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

pub struct Stash {
    pub index: usize,
    pub message: String,
    pub id: Oid,
}

pub struct ChangedFile {
    pub path: String,
    pub status: char,
}

/// Local changes, as `git status` sees them.
#[derive(Default)]
pub struct LocalStatus {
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

/// Amending the staged changes into a commit.
#[derive(Clone, Debug)]
pub struct AmendPlan {
    pub target: Oid,
    /// commits after the target that get rewritten (0: it's HEAD)
    pub rewrites: usize,
    /// the target is already on a remote branch
    pub pushed: bool,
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
            out.push(Commit {
                id: c.id(),
                summary: c.summary().ok().flatten().unwrap_or("").to_owned(),
                author: c.author().name().unwrap_or("").to_owned(),
                time: c.time().seconds(),
                parents: c.parent_ids().collect(),
            });
        }
        Ok(out)
    }

    /// A commit's first line.
    pub fn summary(&self, id: Oid) -> Option<String> {
        self.git.find_commit(id).ok()?.summary().ok().flatten().map(str::to_string)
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

    /// Files changed by a commit (against its first parent). For a stash
    /// commit this is the working-tree part of the stash.
    pub fn changed_files(&self, id: Oid) -> Result<Vec<ChangedFile>> {
        let commit = self.git.find_commit(id)?;
        let new = commit.tree()?;
        let old = match commit.parent(0) {
            Ok(p) => Some(p.tree()?),
            Err(_) => None,
        };
        let diff = self.git.diff_tree_to_tree(old.as_ref(), Some(&new), Some(&mut DiffOptions::new()))?;
        Ok(diff
            .deltas()
            .map(|d| ChangedFile {
                path: d.new_file().path().or(d.old_file().path()).map(|p| p.display().to_string()).unwrap_or_default(),
                status: match d.status() {
                    Delta::Added => 'A',
                    Delta::Deleted => 'D',
                    Delta::Renamed => 'R',
                    Delta::Copied => 'C',
                    _ => 'M',
                },
            })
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
                out.staged.push(ChangedFile { path: path.to_string(), status: c });
            }
            if let Some(c) = unstaged {
                out.unstaged.push(ChangedFile { path: path.to_string(), status: c });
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
        // the commits after target, which the rebase rewrites
        let mut later = Vec::new();
        if head.id() != target {
            if !self.git.graph_descendant_of(head.id(), target)? {
                bail!("that commit isn't in the history of {}", self.head_name());
            }
            let mut walk = self.git.revwalk()?;
            walk.push(head.id())?;
            walk.hide(target)?;
            for id in walk {
                let c = self.git.find_commit(id?)?;
                if c.parent_count() > 1 {
                    bail!("there's a merge commit after it ({}); rewriting history across merges isn't supported", &c.id().to_string()[..8]);
                }
                later.push(c.id());
            }
            if self.git.find_commit(target)?.parent_count() > 1 {
                bail!("can't fix up a merge commit");
            }
        }
        // already on a remote: rewriting it means a force push
        let mut pushed = false;
        for r in self.git.references_glob("refs/remotes/*")? {
            if let Some(id) = r?.target()
                && (id == target || self.git.graph_descendant_of(id, target)?)
            {
                pushed = true;
                break;
            }
        }
        Ok(AmendPlan { target, rewrites: later.len(), pushed })
    }

    /// Folds the staged changes into `plan.target`: `git commit --amend` for
    /// HEAD, else a fixup commit and an autosquash rebase (like lazygit).
    /// Unstaged changes are kept (autostash). If the rebase stops on a
    /// conflict it is aborted and everything is put back as it was.
    pub fn amend_into(&self, plan: &AmendPlan) -> Result<()> {
        let dir = self.workdir().ok_or_else(|| anyhow::anyhow!("no working tree"))?;
        let git = |args: &[&str]| -> Result<()> {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                // never wait on an editor
                .env("GIT_EDITOR", "true")
                .env("GIT_SEQUENCE_EDITOR", "true")
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|e| anyhow::anyhow!("running git: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                let msg = err.lines().rfind(|l| !l.trim().is_empty() && !l.starts_with("hint:")).unwrap_or("failed").to_string();
                bail!("git {}: {msg}", args.first().unwrap_or(&""));
            }
            Ok(())
        };
        let target = plan.target.to_string();
        if plan.rewrites == 0 {
            return git(&["commit", "--amend", "--no-edit"]);
        }
        git(&["commit", &format!("--fixup={target}")])?;
        let base = match self.git.find_commit(plan.target)?.parent_count() {
            0 => "--root".to_string(),
            _ => format!("{target}~1"),
        };
        if let Err(e) = git(&["-c", "rebase.updateRefs=false", "rebase", "--interactive", "--autosquash", "--autostash", &base]) {
            // back to before: abort the rebase, then undo the fixup commit
            // (its changes return to the index)
            let _ = git(&["rebase", "--abort"]);
            let _ = git(&["reset", "--soft", "HEAD~1"]);
            bail!("{e:#} (it would conflict with a later commit; nothing was changed)");
        }
        Ok(())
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
    use super::Repo;
    use std::fs;
    use std::process::Command;

    fn git(dir: &std::path::Path, args: &[&str]) {
        let ok = Command::new("git").args(args).current_dir(dir).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").status().unwrap().success();
        assert!(ok, "git {args:?}");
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
}
