//! Diffs from plain `git diff`, with the moves `--color-moved` finds.
//!
//! git is asked for the whole of every changed file (context as long as the
//! file), coloured with `--color-moved=zebra`: moved lines get their own
//! colours, alternating between neighbouring blocks (with the histogram
//! algorithm, whatever `diff.algorithm` says), and
//! `--color-moved-ws=allow-indentation-change` lets re-indented code count
//! as moved. The colours are pinned with `-c`, so whatever the user's config
//! says, each line's first escape code tells what it is. git only marks
//! lines as moved; which deleted block went where is matched up here, by
//! content, the way git matched them.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use super::model::{Block, FileView, Seg};

/// Config that pins what git prints, whatever the user's config says.
const CONFIG: &[&str] = &[
    "color.diff.old=red",
    "color.diff.new=green",
    "color.diff.oldMoved=magenta",
    "color.diff.oldMovedAlternative=blue",
    "color.diff.newMoved=yellow",
    "color.diff.newMovedAlternative=cyan",
    "color.diff.context=normal",
    "color.diff.meta=normal",
    "color.diff.frag=normal",
    "color.diff.func=normal",
    "color.diff.whitespace=normal",
    "diff.noprefix=false",
    "diff.mnemonicPrefix=false",
    "diff.suppressBlankEmpty=false",
    "diff.relative=false",
    "core.quotePath=false",
];

/// The options of every diff run here.
const DIFF: &[&str] = &[
    "--color=always",
    "--color-moved=zebra",
    "--color-moved-ws=allow-indentation-change",
    "--ws-error-highlight=none",
    "--no-ext-diff",
    "--no-textconv",
    "--find-renames",
    // pinned, whatever diff.algorithm says, so every diff comes out the same;
    // histogram keeps reordered code in place the way editors do
    "--diff-algorithm=histogram",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--submodule=short",
];

/// Context long enough to take in the whole of any file.
const WHOLE: &str = "--unified=100000000";

/// Runs git in one repository.
pub struct Git {
    /// where git runs (the working tree, or the git dir of a bare repository)
    pub dir: PathBuf,
}

impl Git {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// `git <args>`'s output; `index` stands in for the repository's index.
    pub fn run(&self, args: &[&str], index: Option<&Path>, stdin: Option<&[u8]>) -> Result<Vec<u8>> {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(&self.dir).arg("--no-pager");
        for c in CONFIG {
            cmd.args(["-c", c]);
        }
        cmd.args(args).env("GIT_OPTIONAL_LOCKS", "0").env("LC_ALL", "C").stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(index) = index {
            cmd.env("GIT_INDEX_FILE", index);
        }
        let mut child = cmd.spawn().context("running git")?;
        if let Some(input) = stdin {
            let mut pipe = child.stdin.take().unwrap();
            let input = input.to_vec();
            // written from another thread, so a big input can't deadlock
            // against git's output
            std::thread::spawn(move || {
                let _ = pipe.write_all(&input);
            });
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            bail!("git {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(out.stdout)
    }

}

/// Where the new side of a diff is, to read files whose whole text git's
/// patch leaves out (renamed or re-moded but unchanged).
pub enum NewSide {
    /// a commit or tree
    Rev(String),
    Index,
    Worktree,
}

/// What a changeset changed: each file's line diff, and the code that
/// moved (within files and across them).
pub struct Changeset {
    /// git's line diff of each file (moved lines are plain changes here),
    /// lines without colours
    pub files: Vec<FileView>,
    pub moves: Vec<Moved>,
}

/// A block of code that moved, with indices into `Changeset::files`.
#[derive(Clone, Debug, PartialEq)]
pub struct Moved {
    pub old_file: usize,
    pub new_file: usize,
    /// lines it left and lines it came back as (0-based, end exclusive)
    pub old: [usize; 2],
    pub new: [usize; 2],
    /// share of its lines that are the same at both ends
    pub similarity: f64,
}

/// The files `git diff <args>` changes and the code it moved.
pub fn changeset(git: &Git, args: &[&str], index: Option<&Path>, new_side: &NewSide) -> Result<Changeset> {
    let mut full: Vec<&str> = vec!["diff"];
    full.extend(DIFF);
    full.push(WHOLE);
    full.extend(args);
    let out = git.run(&full, index, None)?;
    let mut files = parse(&String::from_utf8_lossy(&out));
    for f in &mut files {
        // nothing changed in the text: git printed none of it
        if f.lines.is_empty() && !f.binary && f.new_path.is_some() {
            let path = f.new_path.as_deref().unwrap();
            let text = read_new(git, new_side, path, index).unwrap_or_default();
            f.lines = lines_of(&text).into_iter().enumerate().map(|(i, (t, cr))| Line { tag: b' ', moved: None, old: Some(i), new: Some(i), text: t, cr }).collect();
        }
    }
    let moves = grow(&files, pair(&files))
        .into_iter()
        .map(|m| {
            let same = m.rows.iter().filter(|r| matches!(*r, [Some(o), Some(n)] if key(&text_at(&files[m.old_file], true, *o)) == key(&text_at(&files[m.new_file], false, *n)))).count();
            let len = (m.old[1] - m.old[0]).max(m.new[1] - m.new[0]).max(1);
            Moved { old_file: m.old_file, new_file: m.new_file, old: m.old, new: m.new, similarity: same as f64 / len as f64 }
        })
        .collect();
    Ok(Changeset { files: files.iter().map(plain_view).collect(), moves })
}

/// A line of a file's old or new side.
fn text_at(f: &Patch, old: bool, line: usize) -> String {
    f.lines.iter().find(|l| if old { l.old == Some(line) } else { l.new == Some(line) }).map(|l| l.text.clone()).unwrap_or_default()
}

/// A file's line diff as git has it: unchanged runs (`eq`) and the changes
/// between them (`chg`), lines plain.
fn plain_view(f: &Patch) -> FileView {
    let side = |old: bool| -> Vec<Vec<Seg>> {
        let present = if old { f.old_path.is_some() } else { f.new_path.is_some() };
        if !present {
            return Vec::new();
        }
        f.lines.iter().filter(|l| if old { l.old.is_some() } else { l.new.is_some() }).map(|l| if l.text.is_empty() { Vec::new() } else { vec![(l.text.clone(), "eq", "")] }).collect()
    };
    let mut blocks: Vec<Block> = Vec::new();
    for l in &f.lines {
        let eq = l.tag == b' ';
        let k = if eq { "eq" } else { "chg" };
        let grow_range = |r: &mut Option<[usize; 2]>, line: Option<usize>| {
            if let Some(line) = line {
                match r {
                    Some(r) => r[1] = line + 1,
                    None => *r = Some([line, line + 1]),
                }
            }
        };
        match blocks.last_mut() {
            Some(b) if b.k == k => {
                grow_range(&mut b.o, l.old);
                grow_range(&mut b.n, l.new);
            }
            _ => {
                let mut b = Block { k, o: None, n: None, change: None };
                grow_range(&mut b.o, l.old);
                grow_range(&mut b.n, l.new);
                blocks.push(b);
            }
        }
    }
    let path = f.new_path.as_deref().or(f.old_path.as_deref()).unwrap_or_default();
    FileView {
        old_path: f.old_path.clone(),
        new_path: f.new_path.clone(),
        status: f.status,
        language: crate::syntax::language(path),
        old_lines: side(true),
        new_lines: side(false),
        blocks,
        annotations: Vec::new(),
        no_lf: f.no_lf,
        cr: [true, false].map(|old| f.lines.iter().filter(|l| if old { l.old.is_some() } else { l.new.is_some() }).map(|l| l.cr).collect()),
    }
}

/// The moves of `git diff <old> <new>`: (blocks, lines at the old end, some
/// across files). `None` if the diff touches more than `max_files` files.
pub fn count_moves(git: &Git, old: &str, new: &str, max_files: usize) -> Result<Option<(u32, u32, bool)>> {
    let mut args: Vec<&str> = vec!["diff"];
    args.extend(DIFF);
    args.extend(["--unified=0", old, new]);
    let out = git.run(&args, None, None)?;
    let files = parse(&String::from_utf8_lossy(&out));
    if files.len() > max_files {
        return Ok(None);
    }
    let moves = grow(&files, pair(&files));
    let lines = moves.iter().map(|m| (m.old[1] - m.old[0]) as u32).sum();
    Ok(Some((moves.len() as u32, lines, moves.iter().any(|m| m.old_file != m.new_file))))
}

fn read_new(git: &Git, side: &NewSide, path: &str, index: Option<&Path>) -> Option<String> {
    let spec = match side {
        NewSide::Rev(r) => format!("{r}:{path}"),
        NewSide::Index => format!(":{path}"),
        NewSide::Worktree => return std::fs::read(git.dir.join(path)).ok().map(|b| String::from_utf8_lossy(&b).into_owned()),
    };
    git.run(&["cat-file", "blob", &spec], index, None).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// The lines of a file's text, without their line breaks, and whether
/// each ended in a carriage return.
fn lines_of(text: &str) -> Vec<(String, bool)> {
    text.split_inclusive('\n')
        .map(|l| {
            let l = l.strip_suffix('\n').unwrap_or(l);
            (l.strip_suffix('\r').unwrap_or(l).to_string(), l.ends_with('\r'))
        })
        .collect()
}

/// One line of a patch.
struct Line {
    /// b' ', b'-' or b'+'
    tag: u8,
    /// moved, and in the alternative colour (zebra)
    moved: Option<bool>,
    old: Option<usize>,
    new: Option<usize>,
    text: String,
    /// it ended in a carriage return (CRLF)
    cr: bool,
}

#[derive(Default)]
struct Patch {
    old_path: Option<String>,
    new_path: Option<String>,
    status: &'static str,
    binary: bool,
    no_lf: [bool; 2],
    lines: Vec<Line>,
}

/// The files of a coloured patch.
fn parse(out: &str) -> Vec<Patch> {
    let mut files: Vec<Patch> = Vec::new();
    // inside a file's header, a hunk, or something not understood (combined diffs)
    #[derive(PartialEq)]
    enum At {
        Header,
        Hunk,
        Skip,
    }
    let mut at = At::Skip;
    let (mut o, mut n) = (0, 0);
    for raw in out.split('\n') {
        let (color, line) = uncolor(raw);
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let (a, b) = header_paths(rest);
            files.push(Patch { old_path: Some(a), new_path: Some(b), status: "modified", ..Default::default() });
            at = At::Header;
            continue;
        }
        if line.starts_with("diff --cc ") || line.starts_with("diff --combined ") {
            at = At::Skip;
            continue;
        }
        let Some(f) = files.last_mut() else { continue };
        if let Some(h) = line.strip_prefix("@@ ").filter(|_| at != At::Skip) {
            // @@ -o[,len] +n[,len] @@
            let mut w = h.split(' ');
            let start = |s: Option<&str>| s.and_then(|s| s[1..].split(',').next()?.parse::<usize>().ok()).unwrap_or(1);
            let (os, ns) = (start(w.next()), start(w.next()));
            // a range of length 0 names the line before it
            let len = |s: &str| s.split(',').nth(1).map_or(1, |l| l.parse::<usize>().unwrap_or(1));
            let mut w = h.split(' ');
            let (ol, nl) = (w.next().map_or(1, len), w.next().map_or(1, len));
            o = if ol == 0 { os } else { os.saturating_sub(1) };
            n = if nl == 0 { ns } else { ns.saturating_sub(1) };
            at = At::Hunk;
            continue;
        }
        match at {
            At::Skip => {}
            At::Header => {
                if line.starts_with("new file mode") {
                    f.status = "added";
                } else if line.starts_with("deleted file mode") {
                    f.status = "deleted";
                } else if let Some(p) = line.strip_prefix("rename from ") {
                    f.old_path = Some(unquote(p));
                    f.status = "renamed";
                } else if let Some(p) = line.strip_prefix("rename to ") {
                    f.new_path = Some(unquote(p));
                } else if let Some(p) = line.strip_prefix("--- ") {
                    f.old_path = side_path(p);
                } else if let Some(p) = line.strip_prefix("+++ ") {
                    f.new_path = side_path(p);
                } else if line.starts_with("Binary files ") {
                    f.binary = true;
                }
            }
            // (blank context lines are " ": diff.suppressBlankEmpty is off)
            At::Hunk if line.is_empty() => {}
            At::Hunk => {
                let tag = line.as_bytes()[0];
                // a CRLF line: git puts the \r after its colour reset
                let (raw_cr, body) = match line[1..].strip_suffix('\r') {
                    Some(b) => (true, b),
                    None => (false, &line[1..]),
                };
                let text = uncolor(body).1;
                let moved = match (tag, color) {
                    (b'-', Some(35)) | (b'+', Some(33)) => Some(false),
                    (b'-', Some(34)) | (b'+', Some(36)) => Some(true),
                    _ => None,
                };
                let cr = raw_cr || text.ends_with('\r');
                let text = text.strip_suffix('\r').unwrap_or(text).to_string();
                match tag {
                    b' ' => {
                        f.lines.push(Line { tag, moved, old: Some(o), new: Some(n), text, cr });
                        o += 1;
                        n += 1;
                    }
                    b'-' => {
                        f.lines.push(Line { tag, moved, old: Some(o), new: None, text, cr });
                        o += 1;
                    }
                    b'+' => {
                        f.lines.push(Line { tag, moved, old: None, new: Some(n), text, cr });
                        n += 1;
                    }
                    // "\ No newline at end of file"
                    b'\\' => {
                        if let Some(last) = f.lines.last() {
                            f.no_lf[0] |= last.old.is_some();
                            f.no_lf[1] |= last.new.is_some();
                        }
                    }
                    _ => at = At::Skip,
                }
            }
        }
    }
    for f in &mut files {
        match f.status {
            "added" => f.old_path = None,
            "deleted" => f.new_path = None,
            _ => {}
        }
    }
    files
}

/// The line without git's colours, and the first colour's code.
fn uncolor(raw: &str) -> (Option<u32>, &str) {
    let mut line = raw;
    let mut color = None;
    while let Some(rest) = line.strip_prefix("\x1b[") {
        let Some(end) = rest.find('m') else { break };
        let code = &rest[..end];
        if !code.bytes().all(|b| b.is_ascii_digit() || b == b';') {
            break;
        }
        if color.is_none() {
            color = code.split(';').filter_map(|c| c.parse::<u32>().ok()).find(|c| (30..38).contains(c));
        }
        line = &rest[end + 1..];
    }
    while let Some(rest) = line.strip_suffix("\x1b[m") {
        line = rest;
    }
    (color, line)
}

/// The paths of `diff --git a/x b/y` (for files whose patch has no ---/+++).
fn header_paths(rest: &str) -> (String, String) {
    if rest.starts_with('"') {
        let (a, tail) = split_quoted(rest);
        let b = tail.trim_start();
        let b = if b.starts_with('"') { split_quoted(b).0 } else { b.as_bytes().to_vec() };
        let strip = |p: Vec<u8>| unprefix(&String::from_utf8_lossy(&p)).to_string();
        return (strip(a), strip(b));
    }
    // "a/P b/P": the same path twice (a rename names its paths elsewhere)
    let half = rest.len().saturating_sub(1) / 2;
    let (a, b) = if rest.len() % 2 == 1 && rest.is_char_boundary(half) { (&rest[..half], &rest[half + 1..]) } else { rest.split_once(' ').unwrap_or((rest, rest)) };
    (unprefix(a).to_string(), unprefix(b).to_string())
}

/// A path without its a/ or b/ (`-R` swaps them).
fn unprefix(p: &str) -> &str {
    p.strip_prefix("a/").or_else(|| p.strip_prefix("b/")).unwrap_or(p)
}

/// `--- a/path` / `+++ b/path`: None for /dev/null.
fn side_path(p: &str) -> Option<String> {
    // git ends names that have a space with a tab, after the colour's end
    let p = p.strip_suffix('\t').unwrap_or(p);
    let p = p.strip_suffix("\x1b[m").unwrap_or(p);
    if p == "/dev/null" {
        return None;
    }
    Some(unprefix(&unquote(p)).to_string())
}

/// A path as git prints it: C-quoted if it has unusual characters.
fn unquote(p: &str) -> String {
    if p.starts_with('"') { String::from_utf8_lossy(&split_quoted(p).0).into_owned() } else { p.to_string() }
}

/// A C-quoted string at the start of `s`: its bytes, and what follows it.
fn split_quoted(s: &str) -> (Vec<u8>, &str) {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 1;
    while i < b.len() {
        match b[i] {
            b'"' => return (out, &s[i + 1..]),
            b'\\' if i + 1 < b.len() => {
                i += 1;
                match b[i] {
                    b'n' => out.push(b'\n'),
                    b't' => out.push(b'\t'),
                    b'r' => out.push(b'\r'),
                    b'a' => out.push(7),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'v' => out.push(11),
                    d @ b'0'..=b'7' => {
                        let mut v = (d - b'0') as u32;
                        for _ in 0..2 {
                            if let Some(&d @ b'0'..=b'7') = b.get(i + 1) {
                                v = v * 8 + (d - b'0') as u32;
                                i += 1;
                            }
                        }
                        out.push(v as u8);
                    }
                    c => out.push(c),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    (out, "")
}

/// One block of moved code: where it was and where it went.
#[derive(Clone, Debug, PartialEq)]
struct Move {
    old_file: usize,
    new_file: usize,
    old: [usize; 2],
    new: [usize; 2],
    /// line by line: (old line, new line); None where a line was added or
    /// removed on the way
    rows: Vec<[Option<usize>; 2]>,
}

impl Move {
    fn exact(old_file: usize, new_file: usize, o: usize, n: usize, len: usize) -> Self {
        Move { old_file, new_file, old: [o, o + len], new: [n, n + len], rows: (0..len).map(|j| [Some(o + j), Some(n + j)]).collect() }
    }
}

/// A run of moved lines on one side, in one colour.
struct Run<'a> {
    file: usize,
    start: usize,
    keys: Vec<&'a str>,
}

/// What git compares moved lines on (indentation may change).
fn key(s: &str) -> &str {
    s.trim()
}

/// The runs of moved lines of one side of the patches.
fn runs(files: &[Patch], old: bool) -> Vec<Run<'_>> {
    let mut out: Vec<Run> = Vec::new();
    for (fi, f) in files.iter().enumerate() {
        let mut last: Option<(usize, bool)> = None;
        for l in &f.lines {
            let (Some(alt), Some(no)) = (l.moved, if old { l.old.filter(|_| l.tag == b'-') } else { l.new.filter(|_| l.tag == b'+') }) else {
                if l.tag == b' ' || (l.tag == b'-') == old {
                    last = None;
                }
                continue;
            };
            match (last, out.last_mut()) {
                (Some((prev, a)), Some(r)) if a == alt && prev + 1 == no => r.keys.push(key(&l.text)),
                _ => out.push(Run { file: fi, start: no, keys: vec![key(&l.text)] }),
            }
            last = Some((no, alt));
        }
    }
    out
}

/// Matches each run of lines moved in with the lines they were moved out of.
fn pair(files: &[Patch]) -> Vec<Move> {
    let (olds, news) = (runs(files, true), runs(files, false));
    let mut at: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
    for (r, run) in olds.iter().enumerate() {
        for (i, k) in run.keys.iter().enumerate() {
            at.entry(k).or_default().push((r, i));
        }
    }
    let mut used: Vec<Vec<bool>> = olds.iter().map(|r| vec![false; r.keys.len()]).collect();
    let mut moves = Vec::new();
    for nr in &news {
        let mut i = 0;
        while i < nr.keys.len() {
            // the longest stretch from here that matches old moved lines not
            // taken yet (code copied twice moved only once)
            let mut best: Option<(usize, usize, usize)> = None;
            for &(r, off) in at.get(nr.keys[i]).map_or(&[][..], |v| v.as_slice()) {
                let ks = &olds[r].keys;
                let mut len = 0;
                while i + len < nr.keys.len() && off + len < ks.len() && !used[r][off + len] && ks[off + len] == nr.keys[i + len] {
                    len += 1;
                }
                if len > 0 && best.is_none_or(|b| len > b.0) {
                    best = Some((len, r, off));
                }
            }
            let Some((len, r, off)) = best else {
                i += 1;
                continue;
            };
            used[r][off..off + len].iter_mut().for_each(|u| *u = true);
            // blank lines alone aren't a move (git colours them as part of
            // the blocks around them): they stay plain changes
            if nr.keys[i..i + len].iter().all(|k| k.is_empty()) {
                i += len;
                continue;
            }
            let (o, n) = (olds[r].start + off, nr.start + i);
            moves.push(Move::exact(olds[r].file, nr.file, o, n, len));
            i += len;
        }
    }
    moves
}

/// The most lines a move takes in on each side to join up with the next
/// move, or at its ends, in one go.
const GAP: usize = 6;

/// Grows git's moves over the changes next to them. git only colours
/// blocks of 20 letters and digits or more as moved, and a line added or
/// changed on the way splits a block: so a function that moved and gained a
/// line comes out as a moved head and a tail of plain changes. Two moves of
/// the same files a few changed lines apart are joined into one, and a move
/// takes in the plain changes around it while they line up with the other
/// end; what's added or removed on the way stays marked in its rows.
fn grow(files: &[Patch], mut moves: Vec<Move>) -> Vec<Move> {
    // plain (not moved) deleted / added lines: file -> line -> key
    let plain = |old: bool| -> Vec<HashMap<usize, &str>> {
        files
            .iter()
            .map(|f| f.lines.iter().filter(|l| l.tag == if old { b'-' } else { b'+' }).filter_map(|l| Some((if old { l.old } else { l.new }?, key(&l.text)))).collect())
            .collect()
    };
    let (mut dels, mut adds) = (plain(true), plain(false));
    for m in &moves {
        for l in m.old[0]..m.old[1] {
            dels[m.old_file].remove(&l);
        }
        for l in m.new[0]..m.new[1] {
            adds[m.new_file].remove(&l);
        }
    }

    // join neighbours: same files, in order on both sides, only plain
    // changes between them
    moves.sort_by_key(|m| (m.old_file, m.new_file, m.old[0]));
    let mut joined: Vec<Move> = Vec::new();
    for m in moves {
        if let Some(a) = joined.last_mut()
            && a.old_file == m.old_file
            && a.new_file == m.new_file
            && m.old[0] >= a.old[1]
            && m.new[0] >= a.new[1]
            && m.old[0] - a.old[1] <= GAP
            && m.new[0] - a.new[1] <= GAP
            && (a.old[1]..m.old[0]).all(|l| dels[a.old_file].contains_key(&l))
            && (a.new[1]..m.new[0]).all(|l| adds[a.new_file].contains_key(&l))
        {
            let o: Vec<usize> = (a.old[1]..m.old[0]).collect();
            let n: Vec<usize> = (a.new[1]..m.new[0]).collect();
            a.rows.extend(align(&o, &n, &dels[a.old_file], &adds[a.new_file], true));
            a.rows.extend(m.rows);
            for l in &o {
                dels[a.old_file].remove(l);
            }
            for l in &n {
                adds[a.new_file].remove(l);
            }
            a.old[1] = m.old[1];
            a.new[1] = m.new[1];
            continue;
        }
        joined.push(m);
    }

    // take in the plain changes at each end while they line up: lines the
    // same at both ends, and a pair alike enough to be one line edited (a
    // function's header when it's renamed on the way)
    for m in &mut joined {
        for up in [false, true] {
            while take_equal(m, up, &mut dels, &mut adds) || take_alike(m, up, &mut dels, &mut adds) {}
        }
    }
    joined
}

/// The plain lines from `from` on, going up or down, at most GAP.
fn stretch(side: &HashMap<usize, &str>, from: usize, up: bool) -> Vec<usize> {
    let mut out = Vec::new();
    let mut l = from;
    while out.len() < GAP && side.contains_key(&l) {
        out.push(l);
        if up {
            let Some(p) = l.checked_sub(1) else { break };
            l = p;
        } else {
            l += 1;
        }
    }
    out
}

/// The next plain line past a move's end on one side, if there's one.
fn next_line(m: &Move, old: bool, up: bool) -> Option<usize> {
    let r = if old { m.old } else { m.new };
    if up { r[0].checked_sub(1) } else { Some(r[1]) }
}

/// Grows a move over the plain lines past one end that are the same at
/// both ends (with lines one end has alone between them). Whether it grew.
fn take_equal(m: &mut Move, up: bool, dels: &mut [HashMap<usize, &str>], adds: &mut [HashMap<usize, &str>]) -> bool {
    let (Some(o_from), Some(n_from)) = (next_line(m, true, up), next_line(m, false, up)) else { return false };
    let o = stretch(&dels[m.old_file], o_from, up);
    let n = stretch(&adds[m.new_file], n_from, up);
    if o.is_empty() && n.is_empty() {
        return false;
    }
    // nearest the move first: align outwards, keep up to the last line
    // that's the same at both ends
    let rows = align(&o, &n, &dels[m.old_file], &adds[m.new_file], false);
    let Some(last) = rows.iter().rposition(|r| r[0].is_some() && r[1].is_some()) else { return false };
    let mut rows: Vec<[Option<usize>; 2]> = rows[..=last].to_vec();
    for r in &rows {
        if let Some(l) = r[0] {
            dels[m.old_file].remove(&l);
        }
        if let Some(l) = r[1] {
            adds[m.new_file].remove(&l);
        }
    }
    let (no, nn) = (rows.iter().filter(|r| r[0].is_some()).count(), rows.iter().filter(|r| r[1].is_some()).count());
    if up {
        rows.reverse();
        m.old[0] -= no;
        m.new[0] -= nn;
        rows.append(&mut m.rows);
        m.rows = rows;
    } else {
        m.old[1] += no;
        m.new[1] += nn;
        m.rows.extend(rows);
    }
    true
}

/// Grows a move by the plain line just past one end on each side when the
/// two are alike: one line edited on the way. Whether it grew.
fn take_alike(m: &mut Move, up: bool, dels: &mut [HashMap<usize, &str>], adds: &mut [HashMap<usize, &str>]) -> bool {
    let (Some(o), Some(n)) = (next_line(m, true, up), next_line(m, false, up)) else { return false };
    let (Some(a), Some(b)) = (dels[m.old_file].get(&o), adds[m.new_file].get(&n)) else { return false };
    if a.is_empty() || b.is_empty() || super::moved::likeness(a, b) < super::moved::ALIKE {
        return false;
    }
    dels[m.old_file].remove(&o);
    adds[m.new_file].remove(&n);
    if up {
        m.old[0] -= 1;
        m.new[0] -= 1;
        m.rows.insert(0, [Some(o), Some(n)]);
    } else {
        m.old[1] += 1;
        m.new[1] += 1;
        m.rows.push([Some(o), Some(n)]);
    }
    true
}

/// Rows pairing old lines `o` with new lines `n` (each in order, nearest
/// the move first): equal lines side by side, and with `pair_changed`
/// changed lines too (lines that differ but sit between two that match);
/// otherwise a line one side has alone.
fn align(o: &[usize], n: &[usize], dels: &HashMap<usize, &str>, adds: &HashMap<usize, &str>, pair_changed: bool) -> Vec<[Option<usize>; 2]> {
    use similar::{Algorithm, DiffOp, capture_diff_slices};
    let ko: Vec<&str> = o.iter().map(|l| dels[l]).collect();
    let kn: Vec<&str> = n.iter().map(|l| adds[l]).collect();
    let mut rows = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, &ko, &kn) {
        match op {
            DiffOp::Equal { old_index, new_index, len } => rows.extend((0..len).map(|j| [Some(o[old_index + j]), Some(n[new_index + j])])),
            DiffOp::Delete { old_index, old_len, .. } => rows.extend((0..old_len).map(|j| [Some(o[old_index + j]), None])),
            DiffOp::Insert { new_index, new_len, .. } => rows.extend((0..new_len).map(|j| [None, Some(n[new_index + j])])),
            DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                for j in 0..old_len.max(new_len) {
                    let (a, b) = ((j < old_len).then(|| o[old_index + j]), (j < new_len).then(|| n[new_index + j]));
                    if pair_changed && a.is_some() && b.is_some() {
                        rows.push([a, b]);
                    } else {
                        rows.extend([[a, None], [None, b]].into_iter().filter(|r| r[0].is_some() || r[1].is_some()));
                    }
                }
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_and_paths() {
        assert_eq!(uncolor("\x1b[35m-fn x() {\x1b[m"), (Some(35), "-fn x() {"));
        assert_eq!(uncolor(" plain\x1b[m"), (None, " plain"));
        assert_eq!(uncolor("\x1b[1;36m+x\x1b[m"), (Some(36), "+x"));
        assert_eq!(header_paths("a/src/x y.rs b/src/x y.rs"), ("src/x y.rs".into(), "src/x y.rs".into()));
        assert_eq!(header_paths("\"a/t\\303\\244b\" \"b/t\\303\\244b\""), ("täb".into(), "täb".into()));
        assert_eq!(side_path("b/x y.rs\t"), Some("x y.rs".into()));
        assert_eq!(side_path("b/x y.rs\x1b[m\t"), Some("x y.rs".into()));
        assert_eq!(side_path("/dev/null"), None);
    }
}

#[cfg(test)]
mod algorithm {
    use super::*;

    const SEND: &str = "int link_send(struct link *l, const uint8_t *buf, size_t len)\n{\n    if (l->state != LINK_IDLE) {\n        return -EBUSY;\n    }\n    l->state = LINK_SENDING;\n    int written = uart_write(l->port, buf, len);\n    l->state = LINK_IDLE;\n    return written == (int)len ? 0 : -EIO;\n}\n";
    const STATS: &str = "void link_stats(const struct link *l, struct link_stats *out)\n{\n    out->errors = l->errors;\n    out->sent = l->sent_frames;\n    out->received = l->received_frames;\n    out->state = l->state;\n}\n";
    const INIT: &str = "void link_init(struct link *l, const struct link_config *cfg)\n{\n    memset(l, 0, sizeof(*l));\n    l->baud = cfg->baud;\n    l->timeout_ms = cfg->timeout_ms;\n    l->retries = cfg->retries ? cfg->retries : 3;\n    l->state = LINK_IDLE;\n}\n";
    const RESET: &str = "void link_reset(struct link *l)\n{\n    uart_flush(l->port);\n    l->state = LINK_IDLE;\n    l->errors = 0;\n}\n";
    const RECV: &str = "int link_recv(struct link *l, uint8_t *buf, size_t cap)\n{\n    size_t got = 0;\n    uint32_t start = clock_ms();\n    while (got < cap && clock_ms() - start < l->timeout_ms) {\n        int c = uart_getc(l->port);\n        if (c >= 0) {\n            buf[got++] = (uint8_t)c;\n        }\n    }\n    return (int)got;\n}\n";

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn file(fns: &[&str]) -> String {
        format!("#include <stdint.h>\n#include <string.h>\n#include \"proto.h\"\n\n{}", fns.join("\n"))
    }

    /// Functions sorted by name: whatever diff.algorithm says, histogram
    /// keeps link_send and link_stats in place and moves the other three up
    /// (Myers would keep link_init and link_recv, moving the rest down).
    #[test]
    fn histogram_whatever_the_config() {
        let dir = std::env::temp_dir().join(format!("graphite-algorithm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "diff.algorithm", "myers"]);
        let commit = |text: String| {
            std::fs::write(dir.join("link.c"), text).unwrap();
            git(&dir, &["add", "link.c"]);
            git(&dir, &["commit", "-qm", "c"]);
            git(&dir, &["rev-parse", "HEAD"])
        };
        let old = commit(file(&[SEND, STATS, INIT, RESET, RECV]));
        let new = commit(file(&[INIT, RECV, RESET, SEND, STATS]));
        let cs = changeset(&Git::new(&dir), &[&old, &new], None, &NewSide::Rev(new.clone())).unwrap();
        let f = &cs.files[0];
        let eq: Vec<_> = f.blocks.iter().filter(|b| b.k == "eq").map(|b| (b.o.unwrap(), b.n.unwrap())).collect();
        // the includes, then link_send + link_stats (old 4..22 at new 33..51)
        assert_eq!(eq, [([0, 4], [0, 4]), ([4, 22], [33, 51])], "{:?}", f.blocks);
        assert!(f.blocks.iter().all(|b| b.k == "eq" || b.k == "chg"), "no moves in the line diff");
        // link_init, link_recv and link_reset each moved up (link_reset
        // takes the blank line after it along)
        let mut moved: Vec<_> = cs.moves.iter().map(|m| (m.old, m.new)).collect();
        moved.sort_by_key(|m| m.1);
        assert_eq!(moved, [([23, 32], [4, 13]), ([39, 51], [13, 25]), ([32, 39], [26, 33])]);
        assert!(cs.moves.iter().all(|m| m.similarity == 1.0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A function moves to another file and gains a line on the way. git
    /// colours only its head as moved (the tail is too short to count): the
    /// move takes the tail in, the added line inside it.
    #[test]
    fn moved_and_gained_a_line() {
        let dir = std::env::temp_dir().join(format!("graphite-gained-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        let head = "#include <stdint.h>\n#include <string.h>\n#include \"proto.h\"\n\n";
        let gained = RECV.replace("(uint8_t)c;\n", "(uint8_t)c;\n            l->received_bytes++;\n");
        let commit = |link: String, rx: String| {
            std::fs::write(dir.join("link.c"), link).unwrap();
            std::fs::write(dir.join("rx.c"), rx).unwrap();
            git(&dir, &["add", "."]);
            git(&dir, &["commit", "-qm", "c"]);
            git(&dir, &["rev-parse", "HEAD"])
        };
        let old = commit(format!("{head}{INIT}\n{RECV}\n{SEND}"), format!("{head}{RESET}"));
        let new = commit(format!("{head}{INIT}\n{SEND}"), format!("{head}{RESET}\n{gained}"));
        let cs = changeset(&Git::new(&dir), &[&old, &new], None, &NewSide::Rev(new.clone())).unwrap();
        let file = |p: &str| cs.files.iter().position(|f| f.new_path.as_deref() == Some(p)).unwrap();
        // all of link_recv (12 lines, 13 after) is one move, from link.c to rx.c
        assert_eq!(cs.moves.len(), 1, "{:?}", cs.moves);
        let m = &cs.moves[0];
        assert_eq!((m.old_file, m.old, m.new_file, m.new), (file("link.c"), [13, 25], file("rx.c"), [11, 24]));
        assert!((m.similarity - 12.0 / 13.0).abs() < 1e-9, "{}", m.similarity);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod suite {
    /// The moves of each tree-diff-test-suite case, to compare runs:
    /// GRAPHITE_SUITE=<suite>/build/c cargo test suite_moves -- --ignored --nocapture
    #[test]
    #[ignore]
    fn suite_moves() {
        let Ok(dir) = std::env::var("GRAPHITE_SUITE") else { return };
        let mut cases: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect();
        cases.sort();
        for case in cases {
            let git = super::Git::new(&case);
            let Ok(c) = super::changeset(&git, &["HEAD^", "HEAD"], None, &super::NewSide::Rev("HEAD".into())) else { continue };
            let name = |i: usize, old: bool| {
                let f = &c.files[i];
                if old { f.old_path.clone() } else { f.new_path.clone() }.unwrap_or_default()
            };
            let mut moves: Vec<String> = c.moves.iter().map(|m| format!("move {}:{}-{} -> {}:{}-{}", name(m.old_file, true), m.old[0] + 1, m.old[1], name(m.new_file, false), m.new[0] + 1, m.new[1])).collect();
            moves.sort();
            println!("{} {}", case.file_name().unwrap().to_string_lossy(), if moves.is_empty() { "none".into() } else { moves.join(", ") });
        }
    }
}

#[cfg(test)]
mod timing {
    /// GRAPHITE_TIME=<repo> cargo test --release timing -- --ignored --nocapture
    #[test]
    #[ignore]
    fn views_per_commit() {
        let Ok(path) = std::env::var("GRAPHITE_TIME") else { return };
        let repo = git2::Repository::open(&path).unwrap();
        let mut walk = repo.revwalk().unwrap();
        walk.push_head().unwrap();
        let git = super::Git::new(&path);
        for id in walk.take(300).flatten() {
            let Ok(p) = repo.find_commit(id).and_then(|c| c.parent_id(0)) else { continue };
            let t = std::time::Instant::now();
            let v = super::changeset(&git, &[&p.to_string(), &id.to_string()], None, &super::NewSide::Rev(id.to_string())).unwrap().files;
            let lines: usize = v.iter().map(|f| f.old_lines.len() + f.new_lines.len()).sum();
            if t.elapsed().as_millis() > 300 {
                println!("{} {:?} files {} lines {lines}", &id.to_string()[..8], t.elapsed(), v.len());
            }
        }
    }
}
