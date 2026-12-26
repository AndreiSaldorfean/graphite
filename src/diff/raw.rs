//! The plain `git diff` between two commits, as text: what `git diff A B`
//! prints in a terminal, read on a background thread.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use git2::Oid;

use super::git::Git;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `diff --git`: a file starts
    File,
    /// the lines under it, up to the first hunk
    Meta,
    /// `@@ … @@`
    Hunk,
    Context,
    Added,
    Deleted,
}

/// A patch, split into lines.
#[derive(Default)]
pub struct Patch {
    pub text: String,
    /// each line's place in `text` (without its line ending), and what it is
    pub lines: Vec<(Range<usize>, Kind)>,
    pub added: usize,
    pub deleted: usize,
    /// the longest line, in characters
    pub width: usize,
}

impl Patch {
    fn parse(text: String) -> Self {
        let mut out = Self::default();
        // lines the open hunk still has: (old side, new side). Counted, as a
        // deleted "-- x" looks like a header otherwise
        let mut left = (0usize, 0usize);
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            let start = at;
            at += line.len();
            let shown = line.trim_end_matches(['\n', '\r']);
            let kind = match line.as_bytes()[0] {
                b'+' if left.1 > 0 => {
                    left.1 -= 1;
                    out.added += 1;
                    Kind::Added
                }
                b'-' if left.0 > 0 => {
                    left.0 -= 1;
                    out.deleted += 1;
                    Kind::Deleted
                }
                b' ' if left.0 > 0 && left.1 > 0 => {
                    left = (left.0 - 1, left.1 - 1);
                    Kind::Context
                }
                b'@' => {
                    left = hunk_size(shown).unwrap_or_default();
                    Kind::Hunk
                }
                _ if line.starts_with("diff --git ") => Kind::File,
                _ => Kind::Meta,
            };
            out.width = out.width.max(shown.chars().count());
            out.lines.push((start..start + shown.len(), kind));
        }
        out.text = text;
        out
    }
}

/// The lines each side has in `@@ -1,4 +1,6 @@`.
fn hunk_size(header: &str) -> Option<(usize, usize)> {
    let mut parts = header.split(' ').skip(1);
    let mut count = |sign: char| -> Option<usize> { parts.next()?.strip_prefix(sign)?.split_once(',').map_or(Some(1), |(_, n)| n.parse().ok()) };
    Some((count('-')?, count('+')?))
}

/// The patch from one commit to another, once it's there.
pub struct RawDiff {
    pub raid: super::raid_ui::Panel,
    /// (old, new)
    pub of: (Oid, Oid),
    rx: Receiver<Result<Patch, String>>,
    done: Option<Result<Patch, String>>,
}

impl RawDiff {
    pub fn start(dir: PathBuf, old: Oid, new: Oid, repaint: impl Fn() + Send + 'static) -> Self {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            // the algorithm and renames the other diffs use
            let args = ["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--find-renames", "--diff-algorithm=histogram", "--src-prefix=a/", "--dst-prefix=b/", "--submodule=short"];
            let (old, new) = (old.to_string(), new.to_string());
            let out = Git::new(dir).run(&[&args[..], &[&old, &new]].concat(), None, None);
            let _ = tx.send(out.map(|b| Patch::parse(String::from_utf8_lossy(&b).into_owned())).map_err(|e| format!("{e:#}")));
            repaint();
        });
        Self { raid: Default::default(), of: (old, new), rx, done: None }
    }

    /// The patch, or why there's none. None: git is still at it.
    pub fn get(&mut self) -> Option<&Result<Patch, String>> {
        if self.done.is_none() {
            self.done = match self.rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("reading git's output failed".into())),
            };
        }
        self.done.as_ref()
    }

    pub fn busy(&self) -> bool {
        self.done.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_lines_that_look_like_headers() {
        let text = "diff --git a/q.sql b/q.sql\nindex 1..2 100644\n--- a/q.sql\n+++ b/q.sql\n@@ -1,3 +1,2 @@ fn\n keep\n--- a comment\n-gone\n+++ more\r\n\\ No newline at end of file\n";
        let p = Patch::parse(text.into());
        use Kind::*;
        assert_eq!(p.lines.iter().map(|l| l.1).collect::<Vec<_>>(), [File, Meta, Meta, Meta, Hunk, Context, Deleted, Deleted, Added, Meta]);
        assert_eq!((p.added, p.deleted), (1, 2));
        assert_eq!(&p.text[p.lines[8].0.clone()], "+++ more");
        assert_eq!(hunk_size("@@ -3 +4,0 @@"), Some((1, 0)));
    }
}
