//! Runs `git diff` on background threads so the window stays responsive.
//!
//! A whole changeset is analysed at once (that is how moves between files
//! are found) and the views of all its files are kept, so switching files is
//! instant. Commits never change; local changes are re-analysed on request
//! (after staging, saving, typing), and the previous result stays on screen
//! until the new one arrives.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use git2::{Oid, Repository};

use super::git::{Git, NewSide, views};
use super::model::FileView;

/// What a diff compares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// a commit (or stash) against its first parent
    Commit(Oid),
    /// HEAD vs the index
    Staged,
    /// the index vs the working tree
    Unstaged,
    /// one commit against another (old, new)
    Compare(Oid, Oid),
}

pub struct Views {
    pub old_label: String,
    pub new_label: String,
    pub files: Vec<FileView>,
}

impl Views {
    /// The paths (either side) of files with code moved into or out of them,
    /// with how many moved blocks each has.
    pub fn moved_files(&self) -> std::collections::HashMap<&str, usize> {
        let mut out = std::collections::HashMap::new();
        for f in &self.files {
            let n = f.blocks.iter().filter(|b| b.k == "mov").count();
            if n == 0 {
                continue;
            }
            for p in [&f.new_path, &f.old_path].into_iter().flatten() {
                out.insert(p.as_str(), n);
            }
        }
        out
    }

    pub fn find(&self, path: &str) -> Option<usize> {
        let new = self.files.iter().position(|v| v.new_path.as_deref() == Some(path));
        new.or_else(|| self.files.iter().position(|v| v.old_path.as_deref() == Some(path)))
    }
}

pub enum State<'a> {
    Running,
    Ready(&'a Arc<Views>),
    Failed(&'a str),
}

type Message = (Source, u64, Result<Views, String>);

pub struct Analyses {
    git_dir: PathBuf,
    ready: HashMap<Source, Arc<Views>>,
    failed: HashMap<Source, String>,
    /// the latest request per source; older results are dropped
    running: HashMap<Source, u64>,
    next: u64,
    tx: Sender<Message>,
    rx: Receiver<Message>,
}

impl Analyses {
    pub fn new(git_dir: PathBuf) -> Self {
        let (tx, rx) = channel();
        Self { git_dir, ready: HashMap::new(), failed: HashMap::new(), running: HashMap::new(), next: 0, tx, rx }
    }

    /// The latest views of `source`, starting an analysis if there are none.
    pub fn get(&mut self, source: Source, repaint: impl Fn() + Send + 'static) -> State<'_> {
        if !self.ready.contains_key(&source) && !self.failed.contains_key(&source) && !self.running.contains_key(&source) {
            self.request(source, Vec::new(), repaint);
        }
        if let Some(v) = self.ready.get(&source) {
            State::Ready(v)
        } else if let Some(e) = self.failed.get(&source) {
            State::Failed(e)
        } else {
            State::Running
        }
    }

    /// The views of `source` if they're ready, without starting anything.
    pub fn ready(&self, source: Source) -> Option<&Arc<Views>> {
        self.ready.get(&source)
    }

    /// (Re)analyses `source`. `overrides` replace working-tree files with
    /// unsaved buffer text (repo-relative path, content).
    pub fn request(&mut self, source: Source, overrides: Vec<(String, String)>, repaint: impl Fn() + Send + 'static) {
        self.next += 1;
        let id = self.next;
        self.running.insert(source, id);
        let (tx, dir) = (self.tx.clone(), self.git_dir.clone());
        std::thread::spawn(move || {
            let result = run(&dir, source, overrides).map_err(|e| format!("{e:#}"));
            let _ = tx.send((source, id, result));
            repaint();
        });
    }

    /// Collects finished analyses; returns the sources that got new views.
    pub fn poll(&mut self) -> Vec<Source> {
        let mut updated = Vec::new();
        while let Ok((source, id, result)) = self.rx.try_recv() {
            if self.running.get(&source) != Some(&id) {
                continue; // superseded by a newer request
            }
            self.running.remove(&source);
            match result {
                Ok(v) => {
                    self.ready.insert(source, Arc::new(v));
                    self.failed.remove(&source);
                    updated.push(source);
                }
                Err(e) => {
                    self.failed.insert(source, e);
                }
            }
        }
        updated
    }

    pub fn clear(&mut self) {
        self.ready.clear();
        self.failed.clear();
        self.running.clear();
    }
}

fn run(git_dir: &PathBuf, source: Source, overrides: Vec<(String, String)>) -> anyhow::Result<Views> {
    let repo = Repository::open(git_dir)?;
    let git = Git::new(repo.workdir().unwrap_or(repo.path()));
    let short = |id: Oid| id.to_string()[..10].to_string();
    let (old_label, new_label, files) = match source {
        Source::Commit(id) => {
            let commit = repo.find_commit(id)?;
            let parent = match commit.parent_id(0) {
                Ok(p) => p.to_string(),
                Err(_) => EMPTY_TREE.to_string(),
            };
            (format!("{}^", short(id)), short(id), views(&git, &[&parent, &id.to_string()], None, &NewSide::Rev(id.to_string()))?)
        }
        Source::Compare(old, new) => (name_of(&repo, old), name_of(&repo, new), views(&git, &[&old.to_string(), &new.to_string()], None, &NewSide::Rev(new.to_string()))?),
        Source::Staged => {
            let old = if repo.head().ok().and_then(|h| h.peel_to_commit().ok()).is_some() { "HEAD" } else { "(empty)" };
            (old.to_string(), "index".to_string(), views(&git, &["--cached"], None, &NewSide::Index)?)
        }
        Source::Unstaged => ("index".to_string(), "working tree".to_string(), unstaged(&git, &repo.path().join("index"), &overrides)?),
    };
    Ok(Views { old_label, new_label, files })
}

/// git's empty tree, the old side of a root commit.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// The index against the working tree, untracked files included, and with
/// `overrides` (unsaved buffers) in place of the files on disk. git diffs
/// tracked files only, so a copy of the index is given the rest: untracked
/// files as intent-to-add, or, with overrides, the whole working tree as a
/// tree to compare the index with.
fn unstaged(git: &Git, index: &std::path::Path, overrides: &[(String, String)]) -> anyhow::Result<Vec<FileView>> {
    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(self.0.with_extension("lock"));
        }
    }
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let temp = || -> anyhow::Result<Temp> {
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let t = Temp(std::env::temp_dir().join(format!("graphite-index-{}-{n}", std::process::id())));
        if index.exists() {
            std::fs::copy(index, &t.0)?;
        }
        Ok(t)
    };
    if overrides.is_empty() {
        let untracked = git.run(&["ls-files", "-z", "--others", "--exclude-standard"], None, None)?;
        if untracked.is_empty() {
            return views(git, &[], None, &NewSide::Worktree);
        }
        let t = temp()?;
        git.run(&["add", "--intent-to-add", "--pathspec-from-file=-", "--pathspec-file-nul"], Some(&t.0), Some(&untracked))?;
        return views(git, &[], Some(&t.0), &NewSide::Worktree);
    }
    let t = temp()?;
    git.run(&["add", "--all"], Some(&t.0), None)?;
    for (path, content) in overrides {
        let blob = String::from_utf8_lossy(&git.run(&["hash-object", "-w", "--stdin", &format!("--path={path}")], None, Some(content.as_bytes()))?).trim().to_string();
        let staged = String::from_utf8_lossy(&git.run(&["ls-files", "-s", "--", path], Some(&t.0), None)?).into_owned();
        let mode = staged.split(' ').next().filter(|m| m.len() == 6).unwrap_or("100644").to_string();
        git.run(&["update-index", "--add", "--cacheinfo", &format!("{mode},{blob},{path}")], Some(&t.0), None)?;
    }
    let tree = String::from_utf8_lossy(&git.run(&["write-tree"], Some(&t.0), None)?).trim().to_string();
    // the tree against the index, reversed: the index against the tree
    views(git, &["-R", "--cached", &tree], None, &NewSide::Rev(tree.clone()))
}

/// A branch or tag at `id` (local branches first), else the short hash.
pub fn name_of(repo: &Repository, id: Oid) -> String {
    let mut best: Option<(u8, String)> = None;
    if let Ok(refs) = repo.references() {
        for r in refs.flatten() {
            let (Ok(name), Ok(target)) = (r.name(), r.peel_to_commit()) else { continue };
            if target.id() != id {
                continue;
            }
            let ranked = if let Some(b) = name.strip_prefix("refs/heads/") {
                (0, b)
            } else if let Some(t) = name.strip_prefix("refs/tags/") {
                (1, t)
            } else if let Some(b) = name.strip_prefix("refs/remotes/") {
                if b.ends_with("/HEAD") {
                    continue;
                }
                (2, b)
            } else {
                continue;
            };
            if best.as_ref().is_none_or(|(rank, _)| ranked.0 < *rank) {
                best = Some((ranked.0, ranked.1.to_string()));
            }
        }
    }
    best.map_or_else(|| id.to_string()[..8].to_string(), |(_, n)| n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn text(lines: &[Vec<super::super::model::Seg>]) -> Vec<String> {
        lines.iter().map(|l| l.iter().map(|s| s.0.as_str()).collect()).collect()
    }

    #[test]
    fn local_changes() {
        let dir = std::env::temp_dir().join(format!("graphite-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a.rs"), "fn a() {}\n").unwrap();
        git(&dir, &["add", "a.rs"]);
        git(&dir, &["commit", "-qm", "one"]);
        std::fs::write(dir.join("a.rs"), "fn a() { b(); }\n").unwrap();
        std::fs::write(dir.join("new.txt"), "hello\n").unwrap();
        let git_dir = dir.join(".git");

        let v = run(&git_dir, Source::Unstaged, Vec::new()).unwrap();
        let a = &v.files[v.find("a.rs").unwrap()];
        assert_eq!((text(&a.old_lines), text(&a.new_lines)), (vec!["fn a() {}".to_string()], vec!["fn a() { b(); }".to_string()]));
        let n = &v.files[v.find("new.txt").expect("untracked files show")];
        assert_eq!((n.old_path.as_deref(), text(&n.new_lines)), (None, vec!["hello".to_string()]));

        // unsaved text in place of the file on disk
        let v = run(&git_dir, Source::Unstaged, vec![("a.rs".into(), "fn a() { c(); }\n".into())]).unwrap();
        let a = &v.files[v.find("a.rs").unwrap()];
        assert_eq!((text(&a.old_lines), text(&a.new_lines)), (vec!["fn a() {}".to_string()], vec!["fn a() { c(); }".to_string()]));
        assert!(v.find("new.txt").is_some());

        git(&dir, &["add", "a.rs"]);
        let v = run(&git_dir, Source::Staged, Vec::new()).unwrap();
        assert_eq!(v.files.len(), 1);
        assert_eq!(text(&v.files[0].new_lines), ["fn a() { b(); }"]);
        let status = std::process::Command::new("git").arg("-C").arg(&dir).args(["status", "--porcelain"]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&status.stdout), "M  a.rs\n?? new.txt\n", "the real index is left alone");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
