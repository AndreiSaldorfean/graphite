//! Runs tree-diff on background threads so the window stays responsive.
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
use tree_diff::engine::{Options, analyze};
use tree_diff::source::{Input, RevSpec, load_commit, load_revs};
use tree_diff::view::{FileView, build_views};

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

    /// Whether an analysis is under way.
    pub fn busy(&self) -> bool {
        !self.running.is_empty()
    }

    pub fn clear(&mut self) {
        self.ready.clear();
        self.failed.clear();
        self.running.clear();
    }
}

fn run(git_dir: &PathBuf, source: Source, overrides: Vec<(String, String)>) -> anyhow::Result<Views> {
    let repo = Repository::open(git_dir)?;
    let input: Input = match source {
        Source::Commit(id) => load_commit(&repo, &id.to_string(), &[])?,
        Source::Staged => load_revs(&repo, &RevSpec { staged: true, ..Default::default() }, &[])?,
        Source::Unstaged => load_revs(&repo, &RevSpec { unstaged: true, overrides, ..Default::default() }, &[])?,
        Source::Compare(old, new) => {
            let mut input = load_revs(&repo, &RevSpec { old: Some(old.to_string()), new: Some(new.to_string()), ..Default::default() }, &[])?;
            input.old_label = name_of(&repo, old);
            input.new_label = name_of(&repo, new);
            input
        }
    };
    let (old_label, new_label) = (input.old_label.clone(), input.new_label.clone());
    let analysis = analyze(input, &Options::default());
    Ok(Views { old_label, new_label, files: build_views(&analysis, &[]) })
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
