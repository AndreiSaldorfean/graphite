//! An editable text buffer: lines, Vim-style undo groups, and a log of
//! changed line ranges so the diff view can patch its alignment immediately
//! (tree-diff re-runs a moment later).

use crate::vim::Text;

/// File text as lines, remembering how to write it back.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lines {
    pub lines: Vec<String>,
    pub crlf: bool,
    /// the text ends with a newline
    pub final_newline: bool,
}

impl Lines {
    pub fn split(text: &str) -> Self {
        let crlf = text.contains("\r\n");
        let final_newline = text.ends_with('\n') || text.is_empty();
        let body = text.strip_suffix("\r\n").or_else(|| text.strip_suffix('\n')).unwrap_or(text);
        let lines = if text.is_empty() { Vec::new() } else { body.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).to_string()).collect() };
        Self { lines, crlf, final_newline }
    }

    pub fn join(&self) -> String {
        if self.lines.is_empty() {
            return String::new();
        }
        let eol = if self.crlf { "\r\n" } else { "\n" };
        let mut s = self.lines.join(eol);
        if self.final_newline {
            s.push_str(eol);
        }
        s
    }

    /// Lines `[a, b)` replaced by `with`.
    pub fn splice(&self, a: usize, b: usize, with: &[String]) -> Self {
        let mut out = self.clone();
        let (a, b) = (a.min(out.lines.len()), b.min(out.lines.len()));
        let at_end = b >= out.lines.len();
        out.lines.splice(a..b, with.iter().cloned());
        out.final_newline |= at_end && !with.is_empty();
        out
    }
}

/// Lines `start..start + removed` became `inserted` lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub start: usize,
    pub removed: usize,
    pub inserted: usize,
}

#[derive(Clone, Debug)]
struct Edit {
    start: usize,
    old: Vec<String>,
    new: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct Group {
    edits: Vec<Edit>,
    /// cursor before the group, restored by undo
    cursor: (usize, usize),
}

pub struct Buffer {
    pub lines: Vec<String>,
    pub readonly: bool,
    crlf: bool,
    final_newline: bool,
    saved: Vec<String>,
    dirty: bool,
    undo: Vec<Group>,
    redo: Vec<Group>,
    open: Option<Group>,
    changes: Vec<Change>,
    /// bumped on every change (to match analyses to the text they saw)
    pub version: u64,
}

impl Text for Buffer {
    fn line_count(&self) -> usize {
        self.lines.len()
    }
    fn line(&self, i: usize) -> &str {
        &self.lines[i]
    }
}

impl Buffer {
    pub fn new(text: Lines, readonly: bool) -> Self {
        Self {
            saved: text.lines.clone(),
            lines: text.lines,
            readonly,
            crlf: text.crlf,
            final_newline: text.final_newline,
            dirty: false,
            undo: Vec::new(),
            redo: Vec::new(),
            open: None,
            changes: Vec::new(),
            version: 0,
        }
    }

    pub fn read_only(lines: Vec<String>) -> Self {
        Self::new(Lines { lines, crlf: false, final_newline: true }, true)
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn text(&self) -> String {
        Lines { lines: self.lines.clone(), crlf: self.crlf, final_newline: self.final_newline }.join()
    }

    pub fn mark_saved(&mut self) {
        self.saved = self.lines.clone();
        self.dirty = false;
    }

    /// Starts an undo group (a Vim command, or an insert session).
    pub fn begin(&mut self, cursor: (usize, usize)) {
        if self.open.is_none() {
            self.open = Some(Group { edits: Vec::new(), cursor });
        }
    }

    pub fn commit(&mut self) {
        if let Some(g) = self.open.take()
            && !g.edits.is_empty()
        {
            self.undo.push(g);
            self.redo.clear();
        }
    }

    /// Replaces lines `[start, end)` with `new`.
    pub fn replace(&mut self, start: usize, end: usize, new: Vec<String>) {
        if self.readonly {
            return;
        }
        let end = end.min(self.lines.len());
        let start = start.min(end);
        let old: Vec<String> = self.lines.splice(start..end, new.iter().cloned()).collect();
        if old == new {
            return;
        }
        self.changes.push(Change { start, removed: old.len(), inserted: new.len() });
        let edit = Edit { start, old, new };
        match &mut self.open {
            Some(g) => g.edits.push(edit),
            None => {
                self.undo.push(Group { edits: vec![edit], cursor: (start, 0) });
                self.redo.clear();
            }
        }
        self.touched();
    }

    pub fn set_line(&mut self, l: usize, text: String) {
        self.replace(l, l + 1, vec![text]);
    }

    pub fn undo(&mut self) -> Option<(usize, usize)> {
        self.commit();
        let g = self.undo.pop()?;
        for e in g.edits.iter().rev() {
            self.lines.splice(e.start..e.start + e.new.len(), e.old.iter().cloned());
            self.changes.push(Change { start: e.start, removed: e.new.len(), inserted: e.old.len() });
        }
        let cursor = g.cursor;
        self.redo.push(g);
        self.touched();
        Some(cursor)
    }

    pub fn redo(&mut self) -> Option<(usize, usize)> {
        self.commit();
        let g = self.redo.pop()?;
        for e in &g.edits {
            self.lines.splice(e.start..e.start + e.old.len(), e.new.iter().cloned());
            self.changes.push(Change { start: e.start, removed: e.old.len(), inserted: e.new.len() });
        }
        let cursor = g.edits.first().map_or(g.cursor, |e| (e.start, 0));
        self.undo.push(g);
        self.touched();
        Some(cursor)
    }

    /// Line ranges changed since the last call.
    pub fn take_changes(&mut self) -> Vec<Change> {
        std::mem::take(&mut self.changes)
    }

    fn touched(&mut self) {
        self.version += 1;
        self.dirty = self.lines != self.saved;
    }

    /// One indentation unit, guessed from the file.
    pub fn indent_unit(&self) -> &'static str {
        if self.lines.iter().any(|l| l.starts_with('\t')) { "\t" } else { "    " }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_and_join_round_trip() {
        for t in ["a\nb\n", "a\nb", "a\r\nb\r\n", "", "\n"] {
            assert_eq!(Lines::split(t).join(), t, "{t:?}");
        }
    }

    #[test]
    fn undo_redo_groups() {
        let mut b = Buffer::new(Lines::split("one\ntwo\n"), false);
        b.begin((0, 0));
        b.set_line(0, "ONE".into());
        b.replace(1, 1, vec!["new".into()]);
        b.commit();
        assert_eq!(b.lines, ["ONE", "new", "two"]);
        assert!(b.dirty());
        assert_eq!(b.undo(), Some((0, 0)));
        assert_eq!(b.lines, ["one", "two"]);
        assert!(!b.dirty());
        b.redo();
        assert_eq!(b.lines, ["ONE", "new", "two"]);
        let changes = b.take_changes();
        assert_eq!(changes.len(), 6);
    }
}
