//! Read-only access to the repository: history, stashes, changed files.

use anyhow::Result;
use git2::{Delta, DiffOptions, Oid, Repository, Sort};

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

pub struct Repo {
    git: Repository,
}

impl Repo {
    pub fn open(path: &str) -> Result<Self> {
        Ok(Self { git: Repository::discover(path)? })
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
}
