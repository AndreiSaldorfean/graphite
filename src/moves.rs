//! Which commits move code: each commit's files against its first parent's,
//! through tree-diff's line-level move finder (no parsing, whatever the
//! language), on background threads. Commits never change, so what's found
//! is kept in `.git/graphite/moves` and only new commits are ever scanned.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use git2::{Delta, DiffFindOptions, Oid, Repository};
use tree_diff::linemove::{Lines, changed_lines, find};

/// The code a commit moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MoveInfo {
    /// moved blocks
    pub moves: u32,
    /// lines moved (counted at the old end)
    pub lines: u32,
    /// some of it went to another file
    pub across: bool,
}

/// Files bigger than this aren't looked at (generated tables, minified code).
const MAX_FILE: usize = 2 << 20;
/// Commits touching more files than this are skipped (vendor drops, imports).
const MAX_FILES: usize = 400;

/// The moves of one commit against its first parent (none for root and
/// merge commits: a merge's first-parent diff is someone else's work).
pub fn scan_commit(repo: &Repository, id: Oid) -> MoveInfo {
    scan(repo, id).unwrap_or_default()
}

fn scan(repo: &Repository, id: Oid) -> Option<MoveInfo> {
    let commit = repo.find_commit(id).ok()?;
    if commit.parent_count() != 1 {
        return None;
    }
    let (new_tree, old_tree) = (commit.tree().ok()?, commit.parent(0).ok()?.tree().ok()?);
    let mut diff = repo.diff_tree_to_tree(Some(&old_tree), Some(&new_tree), None).ok()?;
    diff.find_similar(Some(DiffFindOptions::new().renames(true))).ok()?;
    if diff.deltas().len() > MAX_FILES {
        return None;
    }
    let text = |oid: Oid| -> Option<String> {
        let blob = repo.find_blob(oid).ok()?;
        (!blob.is_binary() && blob.size() <= MAX_FILE).then(|| String::from_utf8_lossy(blob.content()).into_owned())
    };
    let (mut old, mut new, mut pairs) = (Vec::new(), Vec::new(), Vec::new());
    for d in diff.deltas() {
        let o = match d.status() {
            Delta::Added | Delta::Untracked => None,
            _ => text(d.old_file().id()),
        };
        let n = match d.status() {
            Delta::Deleted => None,
            _ => text(d.new_file().id()),
        };
        let oi = o.map(|t| {
            old.push(Lines::of_text(&t));
            old.len() - 1
        });
        let ni = n.map(|t| {
            new.push(Lines::of_text(&t));
            new.len() - 1
        });
        if oi.is_some() || ni.is_some() {
            pairs.push((oi, ni));
        }
    }
    let changed = changed_lines(&old, &new, &pairs);
    let none = |ls: &[Lines]| ls.iter().map(|l| vec![false; l.keys.len()]).collect::<Vec<_>>();
    let found = find(&old, &new, changed, &none(&old), &none(&new));
    Some(MoveInfo {
        moves: found.len() as u32,
        lines: found.iter().map(|m| m.rows.iter().filter(|r| r[0].is_some()).count() as u32).sum(),
        across: found.iter().any(|m| pairs.iter().all(|&(o, n)| o != Some(m.old_file) || n != Some(m.new_file))),
    })
}

/// The scan of the commits in the graph, as it goes.
pub struct Scanner {
    pub found: HashMap<Oid, MoveInfo>,
    cache_file: Option<PathBuf>,
    pending: Vec<(Oid, MoveInfo)>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<(Oid, MoveInfo)>,
    running: bool,
}

impl Drop for Scanner {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.save();
    }
}

impl Scanner {
    /// Starts scanning `commits` (those not in the cache yet).
    pub fn start(git_dir: &Path, commits: &[Oid], repaint: impl Fn() + Send + Sync + 'static) -> Self {
        let cache_file = Some(git_dir.join("graphite").join("moves"));
        let found = cache_file.as_deref().map(load).unwrap_or_default();
        let todo: Vec<Oid> = commits.iter().copied().filter(|c| !found.contains_key(c)).collect();
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let running = !todo.is_empty();
        if running {
            spawn_workers(git_dir.to_path_buf(), todo, tx, cancel.clone(), Arc::new(repaint));
        }
        Self { found, cache_file, pending: Vec::new(), cancel, rx, running }
    }

    /// Takes in new results; true while the scan is still going.
    pub fn poll(&mut self) -> bool {
        loop {
            match self.rx.try_recv() {
                Ok((id, info)) => {
                    self.found.insert(id, info);
                    self.pending.push((id, info));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if self.running {
                        self.running = false;
                        self.save();
                    }
                    break;
                }
            }
        }
        if self.pending.len() >= 500 {
            self.save();
        }
        self.running
    }

    /// Commits of `commits` scanned so far.
    pub fn scanned(&self, commits: &[Oid]) -> usize {
        commits.iter().filter(|c| self.found.contains_key(c)).count()
    }

    /// Appends what was found since the last save to the cache file.
    fn save(&mut self) {
        let Some(path) = &self.cache_file else { return };
        if self.pending.is_empty() {
            return;
        }
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) else { return };
        let mut text = String::new();
        for (id, m) in self.pending.drain(..) {
            text.push_str(&format!("{id} {} {} {}\n", m.moves, m.lines, m.across as u8));
        }
        let _ = f.write_all(text.as_bytes());
    }
}

fn load(path: &Path) -> HashMap<Oid, MoveInfo> {
    let Ok(text) = std::fs::read_to_string(path) else { return HashMap::new() };
    text.lines()
        .filter_map(|l| {
            let mut w = l.split(' ');
            let id = Oid::from_str(w.next()?).ok()?;
            let moves = w.next()?.parse().ok()?;
            let lines = w.next()?.parse().ok()?;
            let across = w.next()? == "1";
            Some((id, MoveInfo { moves, lines, across }))
        })
        .collect()
}

fn spawn_workers(git_dir: PathBuf, todo: Vec<Oid>, tx: Sender<(Oid, MoveInfo)>, cancel: Arc<AtomicBool>, repaint: Arc<dyn Fn() + Send + Sync>) {
    // newest first, so what's on screen fills in first
    let queue = Arc::new(Mutex::new(todo.into_iter()));
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(1).clamp(1, 8);
    for _ in 0..workers {
        let (queue, tx, cancel, repaint, dir) = (queue.clone(), tx.clone(), cancel.clone(), repaint.clone(), git_dir.clone());
        std::thread::spawn(move || {
            let Ok(repo) = Repository::open(&dir) else { return };
            let mut since_repaint = std::time::Instant::now();
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let Some(id) = queue.lock().unwrap().next() else { break };
                if tx.send((id, scan_commit(&repo, id))).is_err() {
                    return;
                }
                if since_repaint.elapsed().as_millis() > 200 {
                    repaint();
                    since_repaint = std::time::Instant::now();
                }
            }
            repaint();
        });
    }
}

#[cfg(test)]
mod tests {
    use git2::{Oid, Repository, Signature};

    /// Commits `files` (path, text) on top of HEAD; returns the commit.
    fn commit(repo: &Repository, files: &[(&str, &str)]) -> Oid {
        let dir = repo.workdir().unwrap();
        let mut index = repo.index().unwrap();
        index.clear().unwrap();
        for (path, text) in files {
            std::fs::write(dir.join(path), text).unwrap();
            index.add_path(std::path::Path::new(path)).unwrap();
        }
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = Signature::now("t", "t@t").unwrap();
        let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
        let parents: Vec<&git2::Commit> = parent.iter().collect();
        repo.commit(Some("HEAD"), &sig, &sig, "c", &tree, &parents).unwrap()
    }

    #[test]
    fn finds_commits_that_move_code() {
        let dir = std::env::temp_dir().join(format!("graphite-moves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = Repository::init(&dir).unwrap();
        let block = "static int parse_header(struct reader *r)\n{\n  r->pos = read_u32(r->buf);\n  return validate_header(r);\n}\n";
        let a = format!("#include \"a.h\"\n\n{block}\nint main(void)\n{{\n  return run_everything();\n}}\n");
        commit(&repo, &[("a.c", &a), ("b.c", "#include \"b.h\"\n")]);
        // an edit that moves nothing
        let edited = a.replace("run_everything()", "run_everything() + 1");
        let plain = commit(&repo, &[("a.c", &edited), ("b.c", "#include \"b.h\"\n")]);
        // the function goes to b.c
        let moved = commit(&repo, &[("a.c", &edited.replace(block, "")), ("b.c", &format!("#include \"b.h\"\n\n{block}"))]);
        assert_eq!(super::scan_commit(&repo, plain).moves, 0);
        let m = super::scan_commit(&repo, moved);
        assert_eq!((m.moves, m.lines, m.across), (1, 5, true));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// GRAPHITE_MOVES_REPO=<repo> cargo test --release moves_scan -- --ignored --nocapture
    #[test]
    #[ignore]
    fn moves_scan() {
        let Ok(path) = std::env::var("GRAPHITE_MOVES_REPO") else { return };
        let repo = git2::Repository::open(&path).unwrap();
        let mut walk = repo.revwalk().unwrap();
        walk.push_head().unwrap();
        let ids: Vec<git2::Oid> = walk.take(2000).map(Result::unwrap).collect();
        let t = std::time::Instant::now();
        let mut n = 0;
        for &id in &ids {
            let m = super::scan_commit(&repo, id);
            if m.moves > 0 {
                n += 1;
                if n <= 12 {
                    let c = repo.find_commit(id).unwrap();
                    println!("{} {:?} {}", &id.to_string()[..10], m, String::from_utf8_lossy(c.summary_bytes().unwrap_or(b"")));
                }
            }
        }
        println!("{n} of {} commits move code, {:?} on one thread", ids.len(), t.elapsed());
    }
}
