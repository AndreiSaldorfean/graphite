//! The Repositories pane's model: the git repositories under a folder, as a
//! tree of folders, found on a background thread.
//!
//! A folder is a repository when it holds `.git` (a folder, or a file as in
//! submodules and worktrees). Repositories inside repositories are found too
//! (the tree-diff suite's `build/` holds one per case). Hidden folders,
//! `target` and `node_modules` are skipped, symlinks aren't followed, and the
//! walk stops at a depth and a folder count, so pointing it at `~` is safe.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

/// How deep below the root the walk goes.
const MAX_DEPTH: usize = 8;
/// How many folders the walk reads at most.
const MAX_FOLDERS: usize = 30_000;
const SKIP: &[&str] = &["node_modules", "target"];

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub name: String,
    pub path: PathBuf,
    pub repo: bool,
    /// only folders that are, or hold, repositories
    pub children: Vec<Node>,
}

impl Node {
    pub fn repo_count(&self) -> usize {
        self.repo as usize + self.children.iter().map(Node::repo_count).sum::<usize>()
    }
}

/// The repositories at or under `root`; None if there are none.
pub fn scan(root: &Path) -> Option<Node> {
    let mut budget = MAX_FOLDERS;
    scan_dir(root, 0, &mut budget)
}

fn scan_dir(path: &Path, depth: usize, budget: &mut usize) -> Option<Node> {
    let repo = path.join(".git").exists();
    let mut children = Vec::new();
    if depth < MAX_DEPTH
        && let Ok(rd) = std::fs::read_dir(path)
    {
        // `file_type` doesn't follow symlinks: no loops
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                let n = e.file_name();
                let n = n.to_string_lossy();
                !n.starts_with('.') && !SKIP.contains(&n.as_ref())
            })
            .map(|e| e.path())
            .collect();
        dirs.sort_by_key(|d| d.file_name().map(|n| n.to_string_lossy().to_lowercase()));
        for d in dirs {
            if *budget == 0 {
                break;
            }
            *budget -= 1;
            children.extend(scan_dir(&d, depth + 1, budget));
        }
    }
    let name = path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
    (repo || !children.is_empty()).then(|| Node { name, path: path.to_path_buf(), repo, children })
}

/// The first repository of the tree, depth first (as the pane lists them).
pub fn first_repo(n: &Node) -> Option<&Path> {
    if n.repo {
        return Some(&n.path);
    }
    n.children.iter().find_map(first_repo)
}

/// One line of the pane.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub depth: usize,
    pub name: String,
    pub path: PathBuf,
    pub repo: bool,
    /// has rows under it (a chevron)
    pub folder: bool,
    pub open: bool,
}

/// The rows shown: the tree with folded folders shut, or, with a filter,
/// every repository whose path under the root contains it (flat).
pub fn rows(root: &Node, collapsed: &HashSet<PathBuf>, filter: &str) -> Vec<Row> {
    let mut out = Vec::new();
    let filter = filter.trim().to_lowercase();
    if filter.is_empty() {
        tree_rows(root, 0, collapsed, &mut out);
    } else {
        flat_rows(root, &root.path, &filter, &mut out);
    }
    out
}

fn tree_rows(n: &Node, depth: usize, collapsed: &HashSet<PathBuf>, out: &mut Vec<Row>) {
    let folder = !n.children.is_empty();
    let open = folder && !collapsed.contains(&n.path);
    out.push(Row { depth, name: n.name.clone(), path: n.path.clone(), repo: n.repo, folder, open });
    if open {
        for c in &n.children {
            tree_rows(c, depth + 1, collapsed, out);
        }
    }
}

fn flat_rows(n: &Node, root: &Path, filter: &str, out: &mut Vec<Row>) {
    if n.repo {
        let rel = n.path.strip_prefix(root).map_or_else(|_| n.name.clone(), |r| r.to_string_lossy().into_owned());
        let rel = if rel.is_empty() { n.name.clone() } else { rel };
        if rel.to_lowercase().contains(filter) {
            out.push(Row { depth: 0, name: rel, path: n.path.clone(), repo: true, folder: false, open: false });
        }
    }
    for c in &n.children {
        flat_rows(c, root, filter, out);
    }
}

/// Where a key takes the cursor: the row index to go to.
pub fn step(rows: &[Row], at: Option<usize>, down: bool) -> Option<usize> {
    match at {
        None => (!rows.is_empty()).then_some(0),
        Some(i) if down => (i + 1 < rows.len()).then_some(i + 1),
        Some(i) => i.checked_sub(1),
    }
}

/// The pane's state; it outlives the repository being shown.
#[derive(Default)]
pub struct Explorer {
    /// the folder searched
    pub root: PathBuf,
    /// what the root field shows while it is edited
    pub root_input: String,
    pub tree: Option<Node>,
    pub scanning: Option<Receiver<Option<Node>>>,
    /// folders folded shut
    pub collapsed: HashSet<PathBuf>,
    /// the row with the cursor (a repository or a folder)
    pub cursor: Option<PathBuf>,
    /// the working repository's folder
    pub current: Option<PathBuf>,
    pub filter: String,
    /// give the pane keyboard focus on its next frame
    pub focus: bool,
    /// scroll the cursor's row into view on the next frame
    pub reveal: bool,
}

impl Explorer {
    pub fn new(root: PathBuf, current: Option<PathBuf>) -> Self {
        let mut e = Self { root_input: root.to_string_lossy().into_owned(), root, cursor: current.clone(), current, reveal: true, ..Default::default() };
        e.rescan(|| {});
        e
    }

    /// Looks for repositories again, on a thread; `done` wakes the UI.
    pub fn rescan(&mut self, done: impl FnOnce() + Send + 'static) {
        let (tx, rx) = std::sync::mpsc::channel();
        let root = self.root.clone();
        std::thread::spawn(move || {
            let _ = tx.send(scan(&root));
            done();
        });
        self.scanning = Some(rx);
    }

    /// Takes the scan's result once it is there; true while it runs.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.scanning else { return false };
        match rx.try_recv() {
            Ok(tree) => {
                self.tree = tree;
                self.scanning = None;
                false
            }
            Err(TryRecvError::Empty) => true,
            Err(TryRecvError::Disconnected) => {
                self.scanning = None;
                false
            }
        }
    }

    pub fn set_root(&mut self, root: PathBuf, done: impl FnOnce() + Send + 'static) {
        let root = root.canonicalize().unwrap_or(root);
        self.root_input = root.to_string_lossy().into_owned();
        self.root = root;
        self.tree = None;
        self.rescan(done);
    }

    pub fn rows(&self) -> Vec<Row> {
        self.tree.as_ref().map(|t| rows(t, &self.collapsed, &self.filter)).unwrap_or_default()
    }

    pub fn toggle(&mut self, folder: &Path) {
        if !self.collapsed.remove(folder) {
            self.collapsed.insert(folder.to_path_buf());
        }
    }

    pub fn is_current(&self, path: &Path) -> bool {
        self.current.as_deref() == Some(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("graphite-repos-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn repo(at: &Path) {
        std::fs::create_dir_all(at.join(".git")).unwrap();
    }

    #[test]
    fn finds_nested_repositories_and_prunes_the_rest() {
        let d = tmp("scan");
        repo(&d.join("suite"));
        repo(&d.join("suite/build/c/01-a"));
        repo(&d.join("suite/build/c/02-b"));
        std::fs::create_dir_all(d.join("suite/cases/c/01-a/old")).unwrap();
        repo(&d.join("other"));
        repo(&d.join("app/target/junk")); // skipped: target
        repo(&d.join(".hidden/x")); // skipped: hidden
        std::fs::create_dir_all(d.join("empty/deeper")).unwrap();
        // a submodule's .git is a file
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("sub/.git"), "gitdir: ../.git/modules/sub").unwrap();

        let t = scan(&d).unwrap();
        let names: Vec<&str> = t.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["other", "sub", "suite"]);
        assert_eq!(t.repo_count(), 5);
        let suite = &t.children[2];
        assert!(suite.repo);
        assert_eq!(suite.children.len(), 1, "cases/ holds no repository: pruned");

        let all = rows(&t, &HashSet::new(), "");
        assert_eq!(all.iter().filter(|r| r.repo).count(), 5);
        let shut: HashSet<PathBuf> = [suite.path.clone()].into();
        assert_eq!(rows(&t, &shut, "").iter().filter(|r| r.repo).count(), 3, "folded: suite's builds hidden");
        let found = rows(&t, &HashSet::new(), "02");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "suite/build/c/02-b");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn nothing_found_is_none() {
        let d = tmp("none");
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        assert!(scan(&d).is_none());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn steps_stop_at_the_ends() {
        let r = |n: &str| Row { depth: 0, name: n.into(), path: n.into(), repo: true, folder: false, open: false };
        let rs = [r("a"), r("b")];
        assert_eq!(step(&rs, None, true), Some(0));
        assert_eq!(step(&rs, Some(0), true), Some(1));
        assert_eq!(step(&rs, Some(1), true), None);
        assert_eq!(step(&rs, Some(0), false), None);
        assert_eq!(step(&[], None, true), None);
    }

    #[test]
    fn first_repo_is_the_first_listed() {
        let d = tmp("first");
        repo(&d.join("b/inner"));
        repo(&d.join("c"));
        std::fs::create_dir_all(d.join("a/empty")).unwrap();
        assert_eq!(first_repo(&scan(&d).unwrap()), Some(d.join("b/inner").as_path()));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
