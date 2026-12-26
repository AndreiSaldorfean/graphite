//! Diffs changesets on background threads so the window stays responsive.
//!
//! Tree-sitter colours the hunks (see `highlight`). Moved code is git's
//! `--color-moved`, across the whole changeset at once (that is how moves
//! between files are found), see `map`. The views of all its files are kept, so switching files is
//! instant. Commits never change; local changes are re-analysed on request
//! (after staging, saving, typing), and the previous result stays on screen
//! until the new one arrives.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use git2::{Oid, Repository};
use super::git::{Changeset, Git, NewSide, changeset};
use super::model::{Block, FileView, Seg};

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
    /// each file's line diff, highlighted (changeset order)
    pub files: Vec<FileView>,
    /// the code that moved, and what `refactorings` adds to it
    pub map: super::map::FileMap,
    /// the lines where a refactoring starts
    pub marks: super::refactorings::Marks,
}

impl Views {
    /// A file that didn't change, as a diff of itself.
    pub fn unchanged(path: &str, text: &str) -> Self {
        let lines = || -> Vec<Vec<Seg>> { crate::syntax::highlight(path, text).into_iter().map(|l| l.into_iter().map(|(t, class)| (t, "eq", class)).collect()).collect() };
        let (old_lines, new_lines) = (lines(), lines());
        let all = Some([0, new_lines.len()]);
        let cr: Vec<bool> = text.split_inclusive('\n').map(|l| l.ends_with("\r\n")).collect();
        let file = FileView {
            old_path: Some(path.to_owned()),
            new_path: Some(path.to_owned()),
            status: "modified",
            language: crate::syntax::language(path),
            blocks: vec![Block { k: "eq", o: all, n: all, change: None }],
            old_lines,
            new_lines,
            annotations: vec![],
            no_lf: [!text.is_empty() && !text.ends_with('\n'); 2],
            cr: [cr.clone(), cr],
        };
        Self { old_label: String::new(), new_label: String::new(), files: vec![file], map: Default::default(), marks: vec![Default::default()] }
    }

    /// How many moves the File map lists.
    pub fn move_count(&self) -> usize {
        self.map.moves().len()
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
    let git = Git::new(repo.workdir().unwrap_or(repo.path()));
    let short = |id: Oid| id.to_string()[..10].to_string();
    let (old_label, new_label, cs) = match source {
        Source::Commit(id) => {
            let commit = repo.find_commit(id)?;
            let parent = match commit.parent_id(0) {
                Ok(p) => p.to_string(),
                Err(_) => EMPTY_TREE.to_string(),
            };
            (format!("{}^", short(id)), short(id), changeset(&git, &[&parent, &id.to_string()], None, &NewSide::Rev(id.to_string()))?)
        }
        Source::Compare(old, new) => (name_of(&repo, old), name_of(&repo, new), changeset(&git, &[&old.to_string(), &new.to_string()], None, &NewSide::Rev(new.to_string()))?),
        Source::Staged => {
            let old = if repo.head().ok().and_then(|h| h.peel_to_commit().ok()).is_some() { "HEAD" } else { "(empty)" };
            (old.to_string(), "index".to_string(), changeset(&git, &["--cached"], None, &NewSide::Index)?)
        }
        Source::Unstaged => ("index".to_string(), "working tree".to_string(), unstaged(&git, &repo.path().join("index"), &overrides)?),
    };
    Ok(build(old_label, new_label, cs))
}

/// git's empty tree, the old side of a root commit.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// The index against the working tree, untracked files included, and with
/// `overrides` (unsaved buffers) in place of the files on disk. git diffs
/// tracked files only, so a copy of the index is given the rest: untracked
/// files as intent-to-add, or, with overrides, the whole working tree as a
/// tree to compare the index with.
fn unstaged(git: &Git, index: &std::path::Path, overrides: &[(String, String)]) -> anyhow::Result<Changeset> {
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
            return changeset(git, &[], None, &NewSide::Worktree);
        }
        let t = temp()?;
        git.run(&["add", "--intent-to-add", "--pathspec-from-file=-", "--pathspec-file-nul"], Some(&t.0), Some(&untracked))?;
        return changeset(git, &[], Some(&t.0), &NewSide::Worktree);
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
    changeset(git, &["-R", "--cached", &tree], None, &NewSide::Rev(tree.clone()))
}

/// The views of a changeset: each file's line diff (git's), its changed
/// lines paired up and coloured, and the moves across all of them.
pub fn build(old_label: String, new_label: String, cs: Changeset) -> Views {
    use rayon::prelude::*;
    let map = super::map::FileMap::of(&cs.files, &cs.moves);
    let files = cs
        .files
        .par_iter()
        .map(|f| {
            let mut diff = plain_diff(f);
            super::highlight::hunks(&mut diff);
            diff
        })
        .collect();
    let mut views = Views { old_label, new_label, files, map, marks: Default::default() };
    super::refactorings::find(&mut views);
    views
}

/// A file's line diff from git's: each of git's changes (histogram, see
/// `git`) re-paired, so changed lines that are alike sit side by side with
/// the words that differ marked, and lines with nothing alike on the other
/// side stand alone (any diff marks the lines carry are dropped). No
/// labels, no moves (Code movement has those).
pub fn plain_diff(f: &FileView) -> FileView {
    use super::moved::{ALIKE, Word, likeness, plain, refine, squash, tag_words, word_ops_exact};
    let text = |l: &Vec<Seg>| l.iter().map(|s| s.0.as_str()).collect::<String>();
    let (a, b): (Vec<String>, Vec<String>) = (f.old_lines.iter().map(text).collect(), f.new_lines.iter().map(text).collect());
    let mut old_lines: Vec<Vec<Seg>> = f.old_lines.iter().map(|l| plain(l)).collect();
    let mut new_lines: Vec<Vec<Seg>> = f.new_lines.iter().map(|l| plain(l)).collect();
    let block = |k: &'static str, o: Option<[usize; 2]>, n: Option<[usize; 2]>| Block { k, o, n, change: None };
    let mut blocks = Vec::new();
    for g in &f.blocks {
        if g.k == "eq" {
            blocks.push(block("eq", g.o, g.n));
            continue;
        }
        let range = |r: Option<[usize; 2]>| r.map_or(0..0, |r| r[0]..r[1]);
        let (ra, rb) = (range(g.o), range(g.n));
        // the changed run: line by line, then re-paired by likeness
        let n = ra.len().max(rb.len());
        let rows: Vec<(Option<usize>, Option<usize>)> = (0..n).map(|i| ((i < ra.len()).then_some(ra.start + i), (i < rb.len()).then_some(rb.start + i))).collect();
        let rows = refine(rows, &|l| a[l].clone(), &|l| b[l].clone());
        // a pair that isn't alike is a removal and an addition
        let rows: Vec<(Option<usize>, Option<usize>)> = rows
            .into_iter()
            .flat_map(|r| match r {
                (Some(x), Some(y)) if likeness(&a[x], &b[y]) < ALIKE && squash(&a[x]) != squash(&b[y]) => vec![(Some(x), None), (None, Some(y))],
                r => vec![r],
            })
            .collect();
        // runs of the same shape (both sides / old only / new only) are blocks
        let mut i = 0;
        while i < rows.len() {
            let shape = (rows[i].0.is_some(), rows[i].1.is_some());
            let mut j = i + 1;
            while j < rows.len() && (rows[j].0.is_some(), rows[j].1.is_some()) == shape {
                j += 1;
            }
            let span = |v: Vec<usize>| v.first().map(|&s| [s, v[v.len() - 1] + 1]);
            let (o, n) = (span(rows[i..j].iter().filter_map(|r| r.0).collect()), span(rows[i..j].iter().filter_map(|r| r.1).collect()));
            blocks.push(block("chg", o, n));
            i = j;
        }
        // the words that differ in each pair
        for r in &rows {
            if let (Some(x), Some(y)) = *r {
                let (wa, wb) = word_ops_exact(&a[x], &b[y]);
                let side = |r: Vec<super::moved::WordRange>, w: Word| r.into_iter().map(|(s, e, k)| (s, e, if k == Word::Rep { w } else { k })).collect::<Vec<_>>();
                old_lines[x] = tag_words(&old_lines[x], &side(wa, Word::Del));
                new_lines[y] = tag_words(&new_lines[y], &side(wb, Word::Ins));
            }
        }
    }
    FileView {
        old_path: f.old_path.clone(),
        new_path: f.new_path.clone(),
        status: f.status,
        language: f.language,
        old_lines,
        new_lines,
        blocks,
        annotations: Vec::new(),
        no_lf: f.no_lf,
        cr: f.cr.clone(),
    }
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
pub(crate) mod tests {
    use super::*;
    use crate::diff::map::tests::{B, KEEP};

    /// Runs git in `dir` (as a test user).
    pub(crate) fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A repository whose first commit has `old` (path, text) and whose
    /// second has `new`; (its folder, old commit, new commit).
    pub(crate) fn repo_of(old: &[(&str, &str)], new: &[(&str, &str)]) -> (std::path::PathBuf, String, String) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("graphite-changeset-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        let commit = |files: &[(&str, &str)]| {
            git(&dir, &["rm", "-rq", "--cached", "--ignore-unmatch", "."]);
            for e in std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name() != ".git") {
                std::fs::remove_file(e.path()).unwrap();
            }
            for (p, t) in files {
                std::fs::write(dir.join(p), t).unwrap();
            }
            git(&dir, &["add", "-A"]);
            git(&dir, &["commit", "-qm", "c", "--allow-empty"]);
            git(&dir, &["rev-parse", "HEAD"])
        };
        let (a, b) = (commit(old), commit(new));
        (dir, a, b)
    }

    /// git's changeset of `old` -> `new` (path, text).
    fn changeset_of(old: &[(&str, &str)], new: &[(&str, &str)]) -> Changeset {
        let (dir, a, b) = repo_of(old, new);
        let cs = changeset(&Git::new(&dir), &[&a, &b], None, &NewSide::Rev(b.clone())).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        cs
    }

    /// The views of `old` -> `new` (path, text), from git.
    pub(crate) fn views_of(old: &[(&str, &str)], new: &[(&str, &str)]) -> Views {
        build("1234567890^".into(), "1234567890".into(), changeset_of(old, new))
    }

    /// git's line diff of one file, these old and new lines (no colours).
    fn view(old: &[&str], new: &[&str]) -> FileView {
        let text = |v: &[&str]| v.iter().map(|l| format!("{l}\n")).collect::<String>();
        changeset_of(&[("f.txt", &text(old))], &[("f.txt", &text(new))]).files.remove(0)
    }

    fn text(l: &[Seg]) -> String {
        l.iter().map(|s| s.0.as_str()).collect()
    }

    /// Every line of both sides in exactly one block, in order; equal blocks
    /// really equal.
    fn check(p: &FileView) {
        for (side, len) in [(0, p.old_lines.len()), (1, p.new_lines.len())] {
            let mut next = 0;
            for b in &p.blocks {
                assert!(b.k == "eq" || b.k == "chg", "{:?}", b.k);
                if let Some([s, e]) = if side == 0 { b.o } else { b.n } {
                    assert_eq!(s, next, "{:?}", p.blocks);
                    next = e;
                }
            }
            assert_eq!(next, len);
        }
        for b in p.blocks.iter().filter(|b| b.k == "eq") {
            let (o, n) = (b.o.unwrap(), b.n.unwrap());
            for k in 0..o[1] - o[0] {
                assert_eq!(text(&p.old_lines[o[0] + k]), text(&p.new_lines[n[0] + k]));
            }
        }
    }

    #[test]
    fn moved_code_is_a_line_diff_in_the_diff_and_a_move_in_the_map() {
        let c = "int c(void)\n{\n    return 3;\n}\n";
        let v = views_of(&[("a.c", &format!("{KEEP}\n{B}")), ("b.c", c)], &[("a.c", KEEP), ("b.c", &format!("{c}\n{B}"))]);
        assert_eq!(v.map.moves().len(), 1, "the map has the move");
        for f in &v.files {
            assert!(f.annotations.is_empty());
            check(f);
        }
        // the function left a.c: deleted lines, nothing opposite
        let a_c = &v.files[v.find("a.c").unwrap()];
        assert!(a_c.blocks.iter().any(|b| b.k == "chg" && b.o.is_some() && b.n.is_none()));
        // only the hunks are coloured (parsed on their own): b()'s removed
        // lines are, keep()'s unchanged ones aren't
        let coloured = |l: &[Seg]| l.iter().any(|s| !s.2.is_empty());
        assert!(coloured(&a_c.old_lines[5]), "{:?}", a_c.old_lines[5]);
        assert!(a_c.old_lines[..4].iter().all(|l| !coloured(l)), "{:?}", &a_c.old_lines[..4]);
        assert_eq!(a_c.language, Some("c"));
    }

    /// A function deleted from a.c in one commit and added to b.c in the
    /// next: neither commit moves code, but the two squashed together (the
    /// Branch Review's Squash view) do.
    #[test]
    fn a_move_split_over_two_commits_shows_once_squashed() {
        let c = "int c(void)\n{\n    return 3;\n}\n";
        let (dir, base, cut) = repo_of(&[("a.c", &format!("{KEEP}\n{B}")), ("b.c", c)], &[("a.c", KEEP), ("b.c", c)]);
        std::fs::write(dir.join("b.c"), format!("{c}\n{B}")).unwrap();
        git(&dir, &["commit", "-qam", "paste"]);
        let head = git(&dir, &["rev-parse", "HEAD"]);
        let git_dir = dir.join(".git");
        let oid = |s: &str| Oid::from_str(s).unwrap();
        let moves = |s| run(&git_dir, s, Vec::new()).unwrap().map.moves().len();
        assert_eq!(moves(Source::Commit(oid(&cut))), 0, "the cut alone moves nothing");
        assert_eq!(moves(Source::Commit(oid(&head))), 0, "the paste alone moves nothing");
        assert_eq!(moves(Source::Compare(oid(&base), oid(&head))), 1, "squashed, it's a move");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn crlf_line_endings_are_kept_per_line() {
        let v = views_of(&[("a.txt", "one\r\ntwo\r\nthree\r\n")], &[("a.txt", "one\ntwo\r\nthree\nfour\n")]);
        let f = &v.files[0];
        assert_eq!(f.cr[0], [true, true, true]);
        assert_eq!(f.cr[1], [false, true, false, false]);
    }

    #[test]
    fn crlf_lines_come_without_their_line_ending() {
        let v = views_of(&[("a.txt", "one\r\ntwo\r\n")], &[("a.txt", "one\ntwo\r\nthree\r\n")]);
        let f = &v.files[0];
        assert_eq!(lines(&f.old_lines), ["one", "two"], "no \\r, no colour code");
        assert_eq!(lines(&f.new_lines), ["one", "two", "three"]);
    }

    #[test]
    fn an_edited_line_marks_only_its_changed_word() {
        let p = plain_diff(&view(&["a", "    return -ENOSPC;", "b"], &["a", "    return -EOVERFLOW;", "b"]));
        check(&p);
        assert_eq!(p.blocks.iter().map(|b| (b.k, b.o, b.n)).collect::<Vec<_>>(), [("eq", Some([0, 1]), Some([0, 1])), ("chg", Some([1, 2]), Some([1, 2])), ("eq", Some([2, 3]), Some([2, 3]))]);
        let marked = |l: &[Seg], c: &str| l.iter().filter(|s| s.1 == c).map(|s| s.0.clone()).collect::<Vec<_>>();
        assert_eq!(marked(&p.old_lines[1], "del"), ["ENOSPC"]);
        assert_eq!(marked(&p.new_lines[1], "ins"), ["EOVERFLOW"]);
    }

    #[test]
    fn unlike_lines_are_a_removal_and_an_addition() {
        let p = plain_diff(&view(&["{", "    alpha = compute(beta, 7);", "}"], &["{", "    log_everything();", "    alpha = compute(beta, 8);", "}"]));
        check(&p);
        // the two `alpha` lines side by side, log_everything() alone
        let side_by_side: Vec<_> = p.blocks.iter().filter(|b| b.k == "chg" && b.o.is_some() && b.n.is_some()).collect();
        assert_eq!(side_by_side.len(), 1);
        assert_eq!((side_by_side[0].o, side_by_side[0].n), (Some([1, 2]), Some([2, 3])));
        assert!(p.blocks.iter().any(|b| b.k == "chg" && b.o.is_none() && b.n == Some([1, 2])));
        let p = plain_diff(&view(&["x", "alpha = 1;", "y"], &["x", "zzz();", "y"]));
        check(&p);
        assert!(p.blocks.iter().all(|b| b.k == "eq" || b.o.is_none() || b.n.is_none()), "{:?}", p.blocks);
    }

    fn lines(l: &[Vec<Seg>]) -> Vec<String> {
        l.iter().map(|l| text(l)).collect()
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
        assert_eq!((lines(&a.old_lines), lines(&a.new_lines)), (vec!["fn a() {}".to_string()], vec!["fn a() { b(); }".to_string()]));
        let n = &v.files[v.find("new.txt").expect("untracked files show")];
        assert_eq!((n.old_path.as_deref(), lines(&n.new_lines)), (None, vec!["hello".to_string()]));

        // unsaved text in place of the file on disk
        let v = run(&git_dir, Source::Unstaged, vec![("a.rs".into(), "fn a() { c(); }\n".into())]).unwrap();
        let a = &v.files[v.find("a.rs").unwrap()];
        assert_eq!((lines(&a.old_lines), lines(&a.new_lines)), (vec!["fn a() {}".to_string()], vec!["fn a() { c(); }".to_string()]));
        assert!(v.find("new.txt").is_some());

        git(&dir, &["add", "a.rs"]);
        let v = run(&git_dir, Source::Staged, Vec::new()).unwrap();
        assert_eq!(v.files.len(), 1);
        assert_eq!(lines(&v.files[0].new_lines), ["fn a() { b(); }"]);
        let status = std::process::Command::new("git").arg("-C").arg(&dir).args(["status", "--porcelain"]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&status.stdout), "M  a.rs\n?? new.txt\n", "the real index is left alone");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refactorings_follow_each_snapshot_including_unsaved_and_stashed_text() {
        let file = |name: &str| format!("fn {name}() -> i32 {{ 123 }}\n");
        let (dir, a, b) = repo_of(&[("a.rs", &file("initial"))], &[("a.rs", &file("committed"))]);
        let git_dir = dir.join(".git");
        let check = |source, edits, from: &str, to: &str| {
            let v = run(&git_dir, source, edits).unwrap();
            assert_eq!(v.map.changes.len(), 1);
            let c = &v.map.changes[0];
            assert_eq!(c.kind, crate::diff::map::Kind::Rename);
            assert_eq!((c.old_what.as_deref(), c.what.as_deref()), (Some(from), Some(to)));
            for side in 0..2 {
                assert_eq!(v.marks[0][side].get(&0), Some(&0));
            }
        };
        let head = Oid::from_str(&b).unwrap();
        check(Source::Commit(head), vec![], "initial", "committed");
        check(Source::Compare(Oid::from_str(&a).unwrap(), head), vec![], "initial", "committed");
        std::fs::write(dir.join("a.rs"), file("indexed")).unwrap();
        git(&dir, &["add", "a.rs"]);
        std::fs::write(dir.join("a.rs"), file("disk")).unwrap();
        check(Source::Staged, vec![], "committed", "indexed");
        check(Source::Unstaged, vec![], "indexed", "disk");
        check(Source::Unstaged, vec![("a.rs".into(), file("buffer"))], "indexed", "buffer");
        assert_eq!(git(&dir, &["show", ":a.rs"]), file("indexed").trim_end());
        assert_eq!(std::fs::read_to_string(dir.join("a.rs")).unwrap(), file("disk"));
        git(&dir, &["stash", "push", "-q"]);
        let stash = git(&dir, &["rev-parse", "stash"]);
        check(Source::Commit(stash.parse().unwrap()), vec![], "committed", "disk");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
