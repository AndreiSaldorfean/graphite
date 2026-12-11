//! Searching the history: commits whose changes add or remove lines that
//! match (like `git log -G`), or whose message matches (`git log --grep`).
//!
//! The commits are listed once (`git rev-list`), cut into chunks, and the
//! chunks searched by one `git log` per core; results stream back as they
//! are found and are kept in history order.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Query {
    pub pattern: String,
    /// a regular expression (POSIX extended, as `git log -G` takes it)
    pub regex: bool,
    pub match_case: bool,
    /// search the added / removed lines
    pub code: bool,
    /// search the commit messages
    pub messages: bool,
    /// limit to these paths (git pathspecs, space separated)
    pub paths: String,
    /// every branch, else HEAD's history
    pub all: bool,
}

/// A matching line of a commit's diff.
#[derive(Clone, Debug)]
pub struct Hit {
    /// added (true) or removed
    pub added: bool,
    /// 0-based line in the new file (added) or the old file (removed)
    pub line: usize,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct FileHits {
    pub path: String,
    pub hits: Vec<Hit>,
    /// matching lines past the per-file limit
    pub more: usize,
}

#[derive(Clone, Debug)]
pub struct Found {
    /// position in the history (0: newest)
    pub order: usize,
    pub id: git2::Oid,
    pub author: String,
    pub time: i64,
    pub summary: String,
    pub in_message: bool,
    pub files: Vec<FileHits>,
}

const CHUNK: usize = 400;
const MAX_HITS_PER_FILE: usize = 40;
const MAX_RESULTS: usize = 5000;

pub struct Search {
    pub results: Vec<Found>,
    pub error: Option<String>,
    /// commits searched so far, of `total`
    pub scanned: Arc<AtomicUsize>,
    pub total: Arc<AtomicUsize>,
    pub done: bool,
    pub truncated: bool,
    /// the line matcher for highlighting (None: the pattern is git-only syntax)
    pub matcher: Option<regex::Regex>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Msg>,
    started: std::time::Instant,
}

enum Msg {
    Found(Found),
    Error(String),
    Done,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// The pattern as POSIX extended regex for git (literal text escaped).
fn git_pattern(q: &Query) -> String {
    if q.regex {
        return q.pattern.clone();
    }
    let mut out = String::new();
    for c in q.pattern.chars() {
        if ".[]{}()\\*+?^$|".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The matcher for lines: the same pattern, case folded unless asked not to.
pub fn matcher(q: &Query) -> Option<regex::Regex> {
    let pat = if q.regex { q.pattern.clone() } else { regex::escape(&q.pattern) };
    regex::RegexBuilder::new(&pat).case_insensitive(!q.match_case).build().ok()
}

impl Search {
    pub fn start(workdir: PathBuf, query: Query, repaint: impl Fn() + Send + Sync + 'static) -> Self {
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let scanned = Arc::new(AtomicUsize::new(0));
        let total = Arc::new(AtomicUsize::new(0));
        let matcher = matcher(&query);
        {
            let (q, cancel, scanned, total, line_re) = (query.clone(), cancel.clone(), scanned.clone(), total.clone(), matcher.clone());
            let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(repaint);
            std::thread::spawn(move || {
                if let Err(e) = run(&workdir, &q, &line_re, &tx, &cancel, &scanned, &total, repaint.clone()) {
                    let _ = tx.send(Msg::Error(e));
                }
                let _ = tx.send(Msg::Done);
                repaint();
            });
        }
        Self {
            results: Vec::new(),
            error: None,
            scanned,
            total,
            done: false,
            truncated: false,
            matcher,
            cancel,
            rx,
            started: std::time::Instant::now(),
        }
    }

    /// Takes in what the workers found; true if anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            changed = true;
            match msg {
                Msg::Found(f) => {
                    if self.results.len() >= MAX_RESULTS {
                        self.truncated = true;
                        self.cancel.store(true, Ordering::Relaxed);
                        continue;
                    }
                    // a commit found by both its message and its changes shows once
                    match self.results.binary_search_by_key(&f.order, |r| r.order) {
                        Ok(i) => {
                            let r = &mut self.results[i];
                            r.in_message |= f.in_message;
                            if r.files.is_empty() {
                                r.files = f.files;
                            }
                        }
                        Err(i) => self.results.insert(i, f),
                    }
                }
                Msg::Error(e) => self.error = Some(e),
                Msg::Done => self.done = true,
            }
        }
        changed
    }

    pub fn elapsed(&self) -> std::time::Duration {
        self.started.elapsed()
    }

    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    dir: &PathBuf,
    q: &Query,
    line_re: &Option<regex::Regex>,
    tx: &Sender<Msg>,
    cancel: &Arc<AtomicBool>,
    scanned: &Arc<AtomicUsize>,
    total: &Arc<AtomicUsize>,
    repaint: Arc<dyn Fn() + Send + Sync>,
) -> Result<(), String> {
    let paths: Vec<String> = q.paths.split_whitespace().map(String::from).collect();
    // the commits to search, newest first
    let mut cmd = Command::new("git");
    cmd.current_dir(dir).arg("rev-list");
    cmd.arg(if q.all { "--all" } else { "HEAD" });
    cmd.arg("--").args(&paths);
    let out = cmd.output().map_err(|e| format!("running git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let commits: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect();
    let order: Arc<HashMap<String, usize>> = Arc::new(commits.iter().enumerate().map(|(i, c)| (c.clone(), i)).collect());
    let pattern = git_pattern(q);
    let ignore_case = !q.match_case;
    total.store(commits.len(), Ordering::Relaxed);

    // messages: one pass, quick
    if q.messages {
        let mut cmd = Command::new("git");
        cmd.current_dir(dir).args(["log", "--format=%x1e%H%x1f%an%x1f%at%x1f%s"]);
        cmd.arg(if q.all { "--all" } else { "HEAD" });
        cmd.arg(if q.regex { "-E" } else { "-F" });
        if ignore_case {
            cmd.arg("-i");
        }
        cmd.arg(format!("--grep={}", q.pattern)).arg("--").args(&paths);
        let child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("running git: {e}"))?;
        parse_log(child, &order, true, None, tx, cancel, &*repaint)?;
    }
    if !q.code {
        scanned.store(commits.len(), Ordering::Relaxed);
        total.store(commits.len(), Ordering::Relaxed);
        return Ok(());
    }

    // changes: chunks of commits, one git per core
    total.store(commits.len(), Ordering::Relaxed);
    let chunks: Arc<Mutex<std::vec::IntoIter<Vec<String>>>> =
        Arc::new(Mutex::new(commits.chunks(CHUNK).map(|c| c.to_vec()).collect::<Vec<_>>().into_iter()));
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 12);
    let errors: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let handles: Vec<_> = (0..workers)
        .map(|_| {
            let (chunks, dir, pattern, paths, order, tx, cancel, scanned, errors, line_re, repaint) = (
                chunks.clone(),
                dir.clone(),
                pattern.clone(),
                paths.clone(),
                order.clone(),
                tx.clone(),
                cancel.clone(),
                scanned.clone(),
                errors.clone(),
                line_re.clone(),
                repaint.clone(),
            );
            std::thread::spawn(move || {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let Some(chunk) = chunks.lock().unwrap().next() else { return };
                    let mut cmd = Command::new("git");
                    cmd.current_dir(&dir).args([
                        "log",
                        "--no-walk=unsorted",
                        "--stdin",
                        "--format=%x1e%H%x1f%an%x1f%at%x1f%s",
                        "-p",
                        "--unified=0",
                        "--no-color",
                        "--no-ext-diff",
                        "--no-textconv",
                    ]);
                    if ignore_case {
                        cmd.arg("-i");
                    }
                    cmd.arg(format!("-G{pattern}")).arg("--").args(&paths);
                    let child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
                    let mut child = match child {
                        Ok(c) => c,
                        Err(e) => {
                            *errors.lock().unwrap() = Some(format!("running git: {e}"));
                            return;
                        }
                    };
                    let mut stdin = child.stdin.take().unwrap();
                    let n = chunk.len();
                    let writer = std::thread::spawn(move || {
                        let _ = stdin.write_all((chunk.join("\n") + "\n").as_bytes());
                    });
                    let result = parse_log(child, &order, false, line_re.as_ref(), &tx, &cancel, &*repaint);
                    let _ = writer.join();
                    if let Err(e) = result {
                        *errors.lock().unwrap() = Some(e);
                        cancel.store(true, Ordering::Relaxed);
                        return;
                    }
                    scanned.fetch_add(n, Ordering::Relaxed);
                    repaint();
                }
            })
        })
        .collect();
    for h in handles {
        let _ = h.join();
    }
    match errors.lock().unwrap().take() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Reads `git log` output (header records, then the patch when there is
/// one) and sends each commit found.
fn parse_log(
    mut child: Child,
    order: &HashMap<String, usize>,
    in_message: bool,
    line_re: Option<&regex::Regex>,
    tx: &Sender<Msg>,
    cancel: &AtomicBool,
    repaint: &dyn Fn(),
) -> Result<(), String> {
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut current: Option<Found> = None;
    let mut file: Option<FileHits> = None;
    let (mut old_line, mut new_line) = (0usize, 0usize);
    // between "diff --git" and the first hunk: header lines, not code
    let mut in_header = false;
    let mut buf = Vec::new();
    let send = |f: Option<Found>, file: Option<FileHits>| {
        if let Some(mut f) = f {
            if let Some(fh) = file.filter(|fh| !fh.hits.is_empty()) {
                f.files.push(fh);
            }
            let _ = tx.send(Msg::Found(f));
            repaint();
        }
    };
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(());
        }
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => return Err(e.to_string()),
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end_matches(['\n', '\r']);
        if let Some(rec) = line.strip_prefix('\u{1e}') {
            if let Some(f) = current.as_mut()
                && let Some(fh) = file.take().filter(|fh| !fh.hits.is_empty())
            {
                f.files.push(fh);
            }
            send(current.take(), None);
            let mut parts = rec.split('\u{1f}');
            let (Some(id), Some(author), Some(time), summary) = (parts.next(), parts.next(), parts.next(), parts.next().unwrap_or("")) else { continue };
            let (Ok(oid), Some(&ord)) = (git2::Oid::from_str(id), order.get(id)) else { continue };
            current = Some(Found {
                order: ord,
                id: oid,
                author: author.to_string(),
                time: time.parse().unwrap_or(0),
                summary: summary.to_string(),
                in_message,
                files: Vec::new(),
            });
            continue;
        }
        let Some(f) = current.as_mut() else { continue };
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(fh) = file.take().filter(|fh| !fh.hits.is_empty()) {
                f.files.push(fh);
            }
            // "a/x b/y": the new path (quoted paths keep their quotes)
            let path = rest.rsplit_once(" b/").map_or(rest, |x| x.1).to_string();
            file = Some(FileHits { path, hits: Vec::new(), more: 0 });
            in_header = true;
            continue;
        }
        if in_header && !line.starts_with("@@ ") {
            if let (Some(fh), Some(p)) = (file.as_mut(), line.strip_prefix("+++ b/")) {
                fh.path = p.to_string();
            }
            continue;
        }
        if let Some(h) = line.strip_prefix("@@ ") {
            in_header = false;
            // @@ -a[,b] +c[,d] @@
            let mut it = h.split(' ');
            let num = |s: Option<&str>| s.and_then(|s| s[1..].split(',').next().and_then(|n| n.parse::<usize>().ok())).unwrap_or(1);
            old_line = num(it.next());
            new_line = num(it.next());
            continue;
        }
        let Some(fh) = file.as_mut() else { continue };
        let (added, text) = match line.as_bytes().first() {
            Some(b'+') => (true, &line[1..]),
            Some(b'-') => (false, &line[1..]),
            _ => continue,
        };
        let at = if added { &mut new_line } else { &mut old_line };
        let n = *at;
        *at += 1;
        if line_re.is_none_or(|re| re.is_match(text)) {
            if fh.hits.len() < MAX_HITS_PER_FILE {
                fh.hits.push(Hit { added, line: n.saturating_sub(1), text: text.chars().take(400).collect() });
            } else {
                fh.more += 1;
            }
        }
    }
    if let Some(f) = current.as_mut()
        && let Some(fh) = file.take().filter(|fh| !fh.hits.is_empty())
    {
        f.files.push(fh);
    }
    send(current.take(), None);
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { "git log failed".into() } else { err });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GRAPHITE_SEARCH_REPO=<repo> GRAPHITE_SEARCH_FOR=<text> cargo test --release search_speed -- --ignored --nocapture
    #[test]
    #[ignore]
    fn search_speed() {
        let (Ok(repo), Ok(text)) = (std::env::var("GRAPHITE_SEARCH_REPO"), std::env::var("GRAPHITE_SEARCH_FOR")) else { return };
        let q = Query { pattern: text, code: true, messages: true, all: true, ..Default::default() };
        let mut s = Search::start(repo.into(), q, || {});
        while !s.done {
            std::thread::sleep(std::time::Duration::from_millis(50));
            s.poll();
        }
        let lines: usize = s.results.iter().flat_map(|r| &r.files).map(|f| f.hits.len()).sum();
        println!("{} commits, {lines} lines, {:?}, error {:?}", s.results.len(), s.elapsed(), s.error);
        for r in s.results.iter().take(5) {
            println!("{} {} {:?}", &r.id.to_string()[..10], r.summary, r.files.iter().map(|f| (&f.path, f.hits.len())).collect::<Vec<_>>());
        }
    }

    #[test]
    fn literal_text_is_escaped_for_git() {
        let q = Query { pattern: "a.b(c)*".into(), ..Default::default() };
        assert_eq!(git_pattern(&q), "a\\.b\\(c\\)\\*");
        assert!(matcher(&q).unwrap().is_match("xx A.B(C)* yy"));
        let q = Query { pattern: "foo\\w+".into(), regex: true, match_case: true, ..Default::default() };
        assert!(matcher(&q).unwrap().is_match("foobar"));
        assert!(!matcher(&q).unwrap().is_match("FOObar"));
    }
}
