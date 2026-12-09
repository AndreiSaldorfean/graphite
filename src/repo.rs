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
    pub parents: Vec<Oid>,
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

    /// Commits reachable from all branches and HEAD, newest first, parents
    /// after children (what the graph layout needs).
    pub fn commits(&self, limit: usize) -> Result<Vec<Commit>> {
        let mut walk = self.git.revwalk()?;
        walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
        if walk.push_head().is_err() {
            return Ok(Vec::new()); // no commits yet
        }
        walk.push_glob("refs/heads/*")?;
        walk.push_glob("refs/remotes/*")?;
        let mut out = Vec::new();
        for id in walk.take(limit) {
            let c = self.git.find_commit(id?)?;
            out.push(Commit {
                id: c.id(),
                summary: c.summary().ok().flatten().unwrap_or("").to_owned(),
                author: c.author().name().unwrap_or("").to_owned(),
                parents: c.parent_ids().collect(),
            });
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
