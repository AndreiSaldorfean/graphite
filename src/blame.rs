//! Line blame (who last changed each line), from `git blame --porcelain`
//! on background threads, kept per revision and file.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// The commit a line was last changed in.
#[derive(Debug, PartialEq)]
pub struct Origin {
    /// full hash; all zeros for a line not committed yet
    pub id: String,
    pub author: String,
    pub email: String,
    /// author time, seconds since the epoch
    pub time: i64,
    pub summary: String,
}

impl Origin {
    pub fn uncommitted(&self) -> bool {
        self.id.bytes().all(|b| b == b'0')
    }
}

/// Blame of one file: an origin per line (None past the end of what was blamed).
pub type FileBlame = Arc<Vec<Arc<Origin>>>;

/// Which version of a file to blame.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Rev {
    /// as of this commit
    Commit(String),
    /// these contents on top of HEAD (the index, or the working tree with
    /// unsaved edits), told apart by their hash
    Text { hash: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub rev: Rev,
    pub path: String,
}

enum State {
    Running,
    Ready(FileBlame),
    Failed,
}

pub struct Blames {
    workdir: PathBuf,
    cache: HashMap<Key, State>,
    tx: Sender<(Key, Option<FileBlame>)>,
    rx: Receiver<(Key, Option<FileBlame>)>,
}

impl Blames {
    pub fn new(workdir: PathBuf) -> Self {
        let (tx, rx) = channel();
        Self { workdir, cache: HashMap::new(), tx, rx }
    }

    /// The blame of `key`, starting it if it isn't known yet; `text` is the
    /// content to blame for [`Rev::Text`].
    pub fn get(&mut self, key: &Key, text: impl FnOnce() -> String, repaint: impl Fn() + Send + 'static) -> Option<FileBlame> {
        while let Ok((k, result)) = self.rx.try_recv() {
            self.cache.insert(k, result.map_or(State::Failed, State::Ready));
        }
        match self.cache.get(key) {
            Some(State::Ready(b)) => return Some(b.clone()),
            Some(_) => return None,
            None => {}
        }
        // keep only the latest text version of a file
        if let Rev::Text { .. } = key.rev {
            self.cache.retain(|k, _| !(matches!(k.rev, Rev::Text { .. }) && k.path == key.path));
        }
        self.cache.insert(key.clone(), State::Running);
        let (tx, dir, key) = (self.tx.clone(), self.workdir.clone(), key.clone());
        let contents = matches!(key.rev, Rev::Text { .. }).then(text);
        std::thread::spawn(move || {
            let result = run(&dir, &key, contents).map(Arc::new);
            let _ = tx.send((key, result));
            repaint();
        });
        None
    }

    /// Forgets everything (commits were rewritten, files changed on disk).
    pub fn clear(&mut self) {
        self.cache.clear();
    }
}

fn run(dir: &PathBuf, key: &Key, contents: Option<String>) -> Option<Vec<Arc<Origin>>> {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir).args(["blame", "--porcelain"]);
    match &key.rev {
        Rev::Commit(id) => {
            cmd.arg(id);
        }
        Rev::Text { .. } => {
            cmd.args(["--contents", "-"]);
        }
    }
    let lines = contents.as_ref().map(|t| t.lines().count());
    cmd.arg("--").arg(&key.path);
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    // write on another thread: git may fill its output pipe before reading all input
    let writer = std::thread::spawn(move || {
        if let Some(text) = contents {
            let _ = stdin.write_all(text.as_bytes());
        }
    });
    let out = child.wait_with_output().ok()?;
    let _ = writer.join();
    if !out.status.success() {
        // a file git doesn't know yet: all of it is the user's own
        let mine = Arc::new(Origin { id: "0".repeat(40), author: String::new(), email: String::new(), time: 0, summary: String::new() });
        return lines.map(|n| vec![mine; n]);
    }
    Some(parse(&String::from_utf8_lossy(&out.stdout)))
}

/// Parses `git blame --porcelain`: a header per line group, commit details
/// the first time a commit shows up, then the line itself after a tab.
pub fn parse(text: &str) -> Vec<Arc<Origin>> {
    #[derive(Default)]
    struct Partial {
        author: String,
        email: String,
        time: i64,
        summary: String,
    }
    let mut details: HashMap<String, Partial> = HashMap::new();
    let mut origins: HashMap<String, Arc<Origin>> = HashMap::new();
    let mut lines: Vec<(usize, String)> = Vec::new(); // (final line, commit)
    let mut current: Option<String> = None;
    for line in text.lines() {
        if line.starts_with('\t') {
            continue;
        }
        let mut words = line.split(' ');
        let first = words.next().unwrap_or("");
        if first.len() == 40 && first.bytes().all(|b| b.is_ascii_hexdigit()) {
            let _orig = words.next();
            let Some(fin) = words.next().and_then(|w| w.parse::<usize>().ok()) else { continue };
            lines.push((fin, first.to_string()));
            details.entry(first.to_string()).or_default();
            current = Some(first.to_string());
            continue;
        }
        let Some(d) = current.as_ref().and_then(|c| details.get_mut(c)) else { continue };
        let rest = line.split_once(' ').map_or("", |x| x.1);
        match first {
            "author" => d.author = rest.to_string(),
            "author-mail" => d.email = rest.trim_matches(['<', '>']).to_string(),
            "author-time" => d.time = rest.parse().unwrap_or(0),
            "summary" => d.summary = rest.to_string(),
            _ => {}
        }
    }
    let count = lines.iter().map(|l| l.0).max().unwrap_or(0);
    let unknown = Arc::new(Origin { id: "0".repeat(40), author: String::new(), email: String::new(), time: 0, summary: String::new() });
    let mut out = vec![unknown; count];
    for (fin, id) in lines {
        let o = origins
            .entry(id.clone())
            .or_insert_with(|| {
                let d = details.remove(&id).unwrap_or_default();
                Arc::new(Origin { id: id.clone(), author: d.author, email: d.email, time: d.time, summary: d.summary })
            })
            .clone();
        if fin >= 1 {
            out[fin - 1] = o;
        }
    }
    out
}

pub fn hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// "Jane Doe, 3 days ago • Fix the thing" (GitLens' current-line format).
pub fn inline(o: &Origin, now: i64) -> String {
    if o.uncommitted() {
        return "You, Uncommitted changes".into();
    }
    format!("{}, {} • {}", o.author, crate::ui::widgets::format_time(o.time, now), o.summary)
}

/// The hover text: commit, author, absolute and relative date, summary.
pub fn details(o: &Origin, now: i64) -> String {
    if o.uncommitted() {
        return "Not committed yet".into();
    }
    format!(
        "{}  {} <{}>\n{} ({})\n\n{}",
        &o.id[..10],
        o.author,
        o.email,
        crate::ui::widgets::format_date(o.time),
        crate::ui::widgets::format_time(o.time, now),
        o.summary
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let text = format!(
            "{a} 1 1 2\nauthor Ann\nauthor-mail <ann@x>\nauthor-time 100\nsummary First\nfilename f\n\tone\n{a} 2 2\n\ttwo\n{b} 5 3 1\nauthor Bob\nauthor-mail <bob@x>\nauthor-time 200\nsummary Second\nfilename f\n\tthree\n"
        );
        let v = parse(&text);
        assert_eq!(v.len(), 3);
        assert_eq!((v[0].author.as_str(), v[1].summary.as_str(), v[2].author.as_str(), v[2].time), ("Ann", "First", "Bob", 200));
        assert!(Arc::ptr_eq(&v[0], &v[1]));
    }
}
