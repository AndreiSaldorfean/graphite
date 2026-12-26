//! The changeset's moved code: blocks of lines that left one place and came
//! back in another (same file or another one), as `git diff --color-moved`
//! finds them (see `git`), for any language and without parsing. The data
//! behind Code movement and its move view.

use super::git::Moved;
use super::model::FileView;

#[derive(Clone, Debug)]
pub struct MapFile {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    /// added | deleted | renamed | modified
    pub status: &'static str,
    /// the moves that leave this file (old side) / reach it (new side), in
    /// line order
    pub old_rows: Vec<MapRow>,
    pub new_rows: Vec<MapRow>,
}

/// One end of a move, as a card of the map lists it.
#[derive(Clone, Debug)]
pub struct MapRow {
    /// the move's id (`MapChange::id`)
    pub change: usize,
    /// the block's first telling line, trimmed
    pub name: String,
    /// 1-based
    pub line: usize,
    /// how many lines the block has at this end
    pub lines: usize,
}

/// What happened to the code between its two ends. All but `Move` come from
/// parsing the files (see `refactorings`), so they are likely, not certain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// the same lines somewhere else
    Move,
    /// a function under another name
    Rename,
    /// a parameter or local under another name
    Variable,
    /// other parameters or another return type
    Signature,
    /// lines of a function that became a function of their own
    Extract,
    /// a function whose lines went into its caller
    Inline,
    /// a method now in the parent class, or in a child class
    PullUp,
    PushDown,
    /// a function gone and a similar one in its place
    Rewrite,
}

impl Kind {
    /// The pill beside its name. None for a plain move.
    pub fn pill(self) -> Option<&'static str> {
        Some(match self {
            Kind::Move => return None,
            Kind::Rename => "renamed",
            Kind::Variable => "variable renamed",
            Kind::Signature => "signature",
            Kind::Extract => "extracted",
            Kind::Inline => "inlined",
            Kind::PullUp => "pulled up",
            Kind::PushDown => "pushed down",
            Kind::Rewrite => "rewritten",
        })
    }

    pub fn title(self) -> &'static str {
        match self {
            Kind::Move => "Moved",
            Kind::Rename => "Renamed",
            Kind::Variable => "Variable renamed",
            Kind::Signature => "Signature changed",
            Kind::Extract => "Possibly extracted",
            Kind::Inline => "Possibly inlined",
            Kind::PullUp => "Possibly pulled up",
            Kind::PushDown => "Possibly pushed down",
            Kind::Rewrite => "Possibly rewritten",
        }
    }
}

/// A moved block, or a refactoring in place.
#[derive(Clone, Debug)]
pub struct MapChange {
    pub id: usize,
    pub kind: Kind,
    pub old: Span,
    pub new: Span,
    /// Nothing changed but the place (or, renamed, the name). None when decoding the patch could have lost bytes.
    pub identical: Option<bool>,
    /// the functions, types… the block holds, by tree-sitter on the
    /// block's own lines ("link_send, link_stats"); None if it found none
    /// (a few lines out of a function, a language it doesn't know)
    pub what: Option<String>,
    /// the same at the old end: other names if it was renamed on the way
    pub old_what: Option<String>,
}

/// Where a block is: 0-based lines, end exclusive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub file: String,
    /// its first telling line
    pub name: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, Default)]
pub struct FileMap {
    /// the changeset's files, in its order, with the moves at each end
    pub files: Vec<MapFile>,
    /// every move, filtered out or not (a move's id is its place here)
    pub changes: Vec<MapChange>,
    /// how many of them git found: they come first, refactorings after
    pub from_git: usize,
    /// their ids in file order (old file, then line)
    pub order: Vec<usize>,
    /// files too large or not parsed: no refactorings looked for in them
    pub skipped: usize,
    /// moves the filters leave out: no rows, not in `moves()`
    pub hidden: std::collections::HashSet<usize>,
}

/// Which moves Code movement shows.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Filters {
    /// leave out code relocated inside its own file
    pub other_files_only: bool,
    /// only moves whose code changed on the way
    pub edited_only: bool,
    /// leave out what only parsing found: renames, signatures…
    pub moves_only: bool,
    /// leave out blocks shorter than this many lines (0 or 1: none)
    pub min_lines: usize,
    /// only moves whose files or block names contain this (any case)
    pub text: String,
}

impl Filters {
    /// How many filters are on.
    pub fn active(&self) -> usize {
        [self.other_files_only, self.edited_only, self.moves_only, self.min_lines > 1, !self.text.trim().is_empty()].into_iter().filter(|&b| b).count()
    }

    /// Whether the move `c` passes (`edited`: its code changed on the way).
    pub fn keeps(&self, c: &MapChange, edited: bool) -> bool {
        let lines = (c.old.end - c.old.start).max(c.new.end - c.new.start);
        let text = self.text.trim().to_lowercase();
        let has = |s: &str| s.to_lowercase().contains(&text);
        !(self.other_files_only && c.old.file == c.new.file)
            && (!self.edited_only || edited)
            && (!self.moves_only || c.kind == Kind::Move)
            && lines >= self.min_lines
            && (text.is_empty() || has(&c.old.file) || has(&c.new.file) || has(&c.old.name) || has(&c.new.name) || c.what.as_deref().is_some_and(has) || c.old_what.as_deref().is_some_and(has))
    }
}

/// The longest name a block gets (characters).
const NAME_MAX: usize = 60;

/// The first line of `lines[from..to]` that says what the block is ("int
/// crc16(int x)", "case CMD_PING:"): enough letters or digits, and not a
/// comment or an attribute (`#[test]`, `@Override`) if there's better;
/// trimmed.
fn name_of(text: &[&str], from: usize, to: usize) -> String {
    let telling = |l: &str| l.chars().filter(|c| c.is_alphanumeric()).count() >= 4;
    let aside = |l: &str| {
        let t = l.trim_start();
        ["//", "/*", "*", "#[", "#!", "# ", "@", "--", ";", "<!--"].iter().any(|p| t.starts_with(p))
    };
    let block = &text[from.min(text.len())..to.min(text.len())];
    let line = block.iter().find(|l| telling(l) && !aside(l)).or_else(|| block.iter().find(|l| telling(l))).or(block.first()).map_or("", |l| l.trim());
    if line.chars().count() > NAME_MAX { format!("{}…", line.chars().take(NAME_MAX - 1).collect::<String>()) } else { line.to_string() }
}

/// What a block of code holds, by name: tree-sitter parses the block's
/// lines alone (not the file around them) and lists its outermost
/// entities.
fn what_of(path: &str, text: &[&str], from: usize, to: usize) -> Option<String> {
    crate::syntax::language(path)?;
    let block = text[from.min(text.len())..to.min(text.len())].join("\n");
    let names: Vec<String> = crate::syntax::entities(path, &block).into_iter().filter(|n| !n.is_empty()).collect();
    match names.len() {
        0 => None,
        1..=3 => Some(names.join(", ")),
        n => Some(format!("{} +{}", names[..2].join(", "), n - 2)),
    }
}

impl MapChange {
    /// Its row on a card: named by the functions in it, else its first
    /// telling line, each end by its own (a renamed function shows its old
    /// name at the old end).
    fn row(&self, old: bool) -> MapRow {
        let (s, what) = if old { (&self.old, self.old_what.as_ref().or(self.what.as_ref())) } else { (&self.new, self.what.as_ref()) };
        MapRow { change: self.id, name: what.cloned().unwrap_or_else(|| s.name.clone()), line: s.start + 1, lines: s.end - s.start }
    }
}

/// A refactoring found by parsing, to add to the map.
#[derive(Clone, Debug)]
pub struct Refactoring {
    pub kind: Kind,
    /// what it's called before and after
    pub names: [String; 2],
    pub old: Span,
    pub new: Span,
    /// nothing changed but the name or the place
    pub clean: bool,
    /// git's move of the same lines, if that's what it is about
    pub movement: Option<usize>,
}

impl FileMap {
    /// The moves of a changeset: its files (each side's text) and the
    /// blocks git found moved between them.
    pub fn of(files: &[FileView], moves: &[Moved]) -> Self {
        let text = |lines: &[Vec<super::model::Seg>]| -> Vec<String> { lines.iter().map(|l| l.iter().map(|s| s.0.as_str()).collect()).collect() };
        let old: Vec<Vec<String>> = files.iter().map(|f| text(&f.old_lines)).collect();
        let new: Vec<Vec<String>> = files.iter().map(|f| text(&f.new_lines)).collect();
        let mut found: Vec<Moved> = moves.to_vec();
        // blank lines that went along are no part of the block
        for m in &mut found {
            let (o, n) = (&old[m.old_file], &new[m.new_file]);
            let blank = |t: &[String], l: usize| t.get(l).is_none_or(|l| l.trim().is_empty());
            while m.old[1] - m.old[0] > 1 && m.new[1] - m.new[0] > 1 && blank(o, m.old[0]) && blank(n, m.new[0]) {
                m.old[0] += 1;
                m.new[0] += 1;
            }
            while m.old[1] - m.old[0] > 1 && m.new[1] - m.new[0] > 1 && blank(o, m.old[1] - 1) && blank(n, m.new[1] - 1) {
                m.old[1] -= 1;
                m.new[1] -= 1;
            }
        }
        // in file order (the changeset's), then line
        found.sort_by_key(|m| (m.old_file, m.old[0], m.new_file, m.new[0]));
        let path = |f: &FileView, old: bool| if old { f.old_path.clone() } else { f.new_path.clone() }.unwrap_or_default();
        let changes: Vec<MapChange> = found
            .iter()
            .enumerate()
            .map(|(id, m)| {
                let (of, nf) = (&files[m.old_file], &files[m.new_file]);
                let (ot, nt): (Vec<&str>, Vec<&str>) = (old[m.old_file].iter().map(String::as_str).collect(), new[m.new_file].iter().map(String::as_str).collect());
                let new_path = path(nf, false);
                MapChange {
                    id,
                    kind: Kind::Move,
                    old: Span { file: path(of, true), name: name_of(&ot, m.old[0], m.old[1]), start: m.old[0], end: m.old[1] },
                    new: Span { file: new_path.clone(), name: name_of(&nt, m.new[0], m.new[1]), start: m.new[0], end: m.new[1] },
                    identical: {
                        let a = &ot[m.old[0]..m.old[1]];
                        let b = &nt[m.new[0]..m.new[1]];
                        let reliable = !a.iter().chain(b).any(|s| s.contains(['\u{fffd}', '\x1b']));
                        let same_end = (of.no_lf[0] && m.old[1] == ot.len()) == (nf.no_lf[1] && m.new[1] == nt.len());
                        reliable.then(|| a == b && same_end
                            && of.cr[0][m.old[0]..m.old[1]] == nf.cr[1][m.new[0]..m.new[1]])
                    },
                    what: what_of(&new_path, &nt, m.new[0], m.new[1]),
                    old_what: what_of(&path(of, true), &ot, m.old[0], m.old[1]),
                }
            })
            .collect();
        let files = files
            .iter()
            .enumerate()
            .map(|(fi, f)| {
                let mut old_rows: Vec<MapRow> = changes.iter().zip(&found).filter(|(_, m)| m.old_file == fi).map(|(c, _)| c.row(true)).collect();
                let mut new_rows: Vec<MapRow> = changes.iter().zip(&found).filter(|(_, m)| m.new_file == fi).map(|(c, _)| c.row(false)).collect();
                old_rows.sort_by_key(|r| r.line);
                new_rows.sort_by_key(|r| r.line);
                MapFile { old_path: f.old_path.clone(), new_path: f.new_path.clone(), status: f.status, old_rows, new_rows }
            })
            .collect();
        let n = changes.len();
        Self { files, changes, from_git: n, order: (0..n).collect(), skipped: 0, hidden: Default::default() }
    }

    /// Adds what `refactorings` found: a refactoring that git sees as a
    /// move names that move, any other is an entry of its own.
    pub fn add(&mut self, found: Vec<Refactoring>) {
        let len = |s: &Span| s.end - s.start;
        let meet = |a: &Span, b: &Span| a.file == b.file && a.start < b.end && b.start < a.end;
        for f in found {
            let same = f.movement.or_else(|| {
                let m = self.changes[..self.from_git].iter().filter(|m| meet(&m.old, &f.old) && meet(&m.new, &f.new)).max_by_key(|m| len(&m.old))?;
                // a few lines moved inside a long function aren't that
                // function, nor is a function the whole block it moved with
                let (a, b) = (len(&m.old), len(&f.old));
                (f.kind == Kind::Move || a.max(b) <= 2 * a.min(b)).then_some(m.id)
            });
            if let Some(id) = same {
                let c = &mut self.changes[id];
                if c.kind == Kind::Move && f.kind != Kind::Move {
                    c.kind = f.kind;
                    match f.kind {
                        // one end is a function, the other lines of one
                        Kind::Extract => c.what = Some(f.names[1].clone()),
                        Kind::Inline => c.old_what = Some(f.names[0].clone()),
                        _ => {}
                    }
                }
                continue;
            }
            let id = self.changes.len();
            let [old_what, what] = f.names.map(Some);
            self.changes.push(MapChange { id, kind: f.kind, old: f.old, new: f.new, identical: Some(f.clean), what, old_what });
        }
        for f in &mut self.files {
            for (old, path, rows) in [(true, &f.old_path, &mut f.old_rows), (false, &f.new_path, &mut f.new_rows)] {
                *rows = self.changes.iter().filter(|c| path.as_ref() == Some(if old { &c.old.file } else { &c.new.file })).map(|c| c.row(old)).collect();
                rows.sort_by_key(|r| (r.line, r.change));
            }
        }
        let place: std::collections::HashMap<&str, usize> = self.files.iter().enumerate().filter_map(|(i, f)| Some((f.old_path.as_deref()?, i))).collect();
        self.order = (0..self.changes.len()).collect();
        self.order.sort_by_key(|&i| {
            let c = &self.changes[i];
            (place.get(c.old.file.as_str()).copied(), c.old.start, i)
        });
    }

    /// "13 moves, 2 refactorings"
    pub fn summary(&self) -> String {
        let refactorings = self.changes.iter().filter(|c| c.kind != Kind::Move).count();
        let count = |n: usize, what: &str| (n > 0).then(|| format!("{n} {what}{}", if n == 1 { "" } else { "s" }));
        [count(self.changes.len() - refactorings, "move"), count(refactorings, "refactoring")].into_iter().flatten().collect::<Vec<_>>().join(", ")
    }

    /// This map with only the moves `filters` keep: the others lose their
    /// rows and leave `moves()`, but keep their ids.
    pub fn filtered(&self, filters: &Filters) -> FileMap {
        let hidden: std::collections::HashSet<usize> = self.changes.iter().filter(|c| !filters.keeps(c, self.is_edited(c.id))).map(|c| c.id).collect();
        let mut files = self.files.clone();
        for f in &mut files {
            f.old_rows.retain(|r| !hidden.contains(&r.change));
            f.new_rows.retain(|r| !hidden.contains(&r.change));
        }
        FileMap { files, hidden, ..self.clone() }
    }

    /// The move with this id.
    pub fn change(&self, id: usize) -> Option<&MapChange> {
        self.changes.get(id)
    }

    /// The moves' ids, in file order (old file, then line).
    pub fn moves(&self) -> Vec<usize> {
        self.order.iter().copied().filter(|i| !self.hidden.contains(i)).collect()
    }

    /// The code changed on the way (not only its place).
    pub fn is_edited(&self, id: usize) -> bool {
        self.change(id).is_some_and(|c| c.identical != Some(true))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// (big enough on both sides of its fourth line for git to see it move
    /// with that line edited: 20 letters and digits make a moved block)
    pub(crate) const B: &str = "int b(int value)\n{\n    int scaled = value * 2;\n    scaled += 0x1021;\n    return scaled + checksum(value);\n}\n";
    pub(crate) const KEEP: &str = "int keep(int v)\n{\n    return v - 1;\n}\n";

    /// The moves of `old` -> `new` (path, text), from git.
    pub(crate) fn map(old: &[(&str, &str)], new: &[(&str, &str)]) -> FileMap {
        crate::diff::analysis::tests::views_of(old, new).map.clone()
    }

    #[test]
    fn one_edit_in_a_thousand_lines_is_still_an_edit() {
        let block: String = (0..1000).map(|i| format!("    send_message(buffer, {i});\n")).collect();
        let other = block.replace("buffer, 500", "buffer, 9999");
        let v = crate::diff::analysis::tests::views_of(&[("a.c", &block)], &[("a.c", &other)]);
        let m = Moved { old_file: 0, new_file: 0, old: [0,1000], new: [0,1000], similarity: 0.999 };
        let map = FileMap::of(&v.files, &[m]);
        assert!(map.is_edited(0));
    }

    #[test]
    fn filters_leave_moves_out_but_keep_their_ids() {
        let f = "int f(int a)\n{\n    int f_scaled = a * 3;\n    return f_scaled + checksum(a);\n}\n";
        let c = "int c(void)\n{\n    return 3;\n}\n";
        let edited = B.replace("0x1021", "POLY");
        // f() goes down a.c; b() leaves a.c for b.c, edited on the way
        let m = map(&[("a.c", &format!("{f}\n{KEEP}\n{B}")), ("b.c", c)], &[("a.c", &format!("{KEEP}\n{f}")), ("b.c", &format!("{c}\n{edited}"))]);
        let same = |c: &MapChange| c.old.file == c.new.file;
        assert!(m.changes.iter().any(same) && m.changes.iter().any(|c| !same(c)), "{:?}", m.changes);
        let all = m.moves().len();
        let other = m.filtered(&Filters { other_files_only: true, ..Default::default() });
        assert!(other.moves().iter().all(|&id| !same(other.change(id).unwrap())));
        assert_eq!(other.moves().len() + other.hidden.len(), all);
        assert!(other.files.iter().flat_map(|f| f.old_rows.iter().chain(&f.new_rows)).all(|r| !other.hidden.contains(&r.change)), "no rows for hidden moves");
        let b_move = m.changes.iter().find(|c| c.new.file == "b.c").unwrap().id;
        assert_eq!(other.change(b_move).unwrap().new.file, "b.c", "ids still find their move");
        assert_eq!(m.filtered(&Filters { edited_only: true, ..Default::default() }).moves(), [b_move]);
        assert_eq!(m.filtered(&Filters { text: "B.C".into(), ..Default::default() }).moves(), [b_move], "any case");
        assert!(m.filtered(&Filters { min_lines: 50, ..Default::default() }).moves().is_empty());
        assert_eq!(Filters { other_files_only: true, min_lines: 1, text: " ".into(), ..Default::default() }.active(), 1);
    }

    #[test]
    fn a_moved_and_edited_function_is_one_move_on_both_sides() {
        let c = "int c(void)\n{\n    return 3;\n}\n";
        let edited = B.replace("0x1021", "POLY");
        let m = map(&[("a.c", &format!("{KEEP}\n{B}")), ("b.c", c)], &[("a.c", KEEP), ("b.c", &format!("{c}\n{edited}"))]);
        assert_eq!(m.moves(), vec![0]);
        let ch = m.change(0).unwrap();
        assert!(m.is_edited(0));
        assert_eq!((ch.old.file.as_str(), ch.old.start, ch.old.end), ("a.c", 5, 11));
        assert_eq!((ch.new.file.as_str(), ch.new.start, ch.new.end), ("b.c", 5, 11));
        assert_eq!(ch.new.name, "int b(int value)");
        assert_eq!(ch.what.as_deref(), Some("b"), "tree-sitter names it from the block alone");
    }

    #[test]
    fn a_function_renamed_on_the_way_moves_whole_and_keeps_both_names() {
        let c = "int c(void)\n{\n    return 3;\n}\n";
        let renamed = B.replace("int b(", "int checksum(");
        let m = map(&[("a.c", &format!("{KEEP}\n{B}")), ("b.c", c)], &[("a.c", KEEP), ("b.c", &format!("{c}\n{renamed}"))]);
        assert_eq!(m.moves(), vec![0]);
        let ch = m.change(0).unwrap();
        assert_eq!((ch.old.start, ch.new.start), (5, 5), "its header moved with it");
        assert_eq!((ch.old.name.as_str(), ch.new.name.as_str()), ("int b(int value)", "int checksum(int value)"));
        assert_eq!((ch.old_what.as_deref(), ch.what.as_deref()), (Some("b"), Some("checksum")));
        let names = |old: bool| m.files.iter().flat_map(|f| if old { &f.old_rows } else { &f.new_rows }).map(|r| r.name.clone()).collect::<Vec<_>>();
        assert_eq!((names(true), names(false)), (vec!["b".to_string()], vec!["checksum".to_string()]), "each card by its own name");
    }

    #[test]
    fn code_that_only_shifts_or_is_edited_in_place_is_no_move() {
        let extra = "int added(void)\n{\n    return 7;\n}\n";
        assert!(map(&[("a.c", &format!("{KEEP}\n{B}"))], &[("a.c", &format!("{extra}\n{KEEP}\n{B}"))]).moves().is_empty());
        assert!(map(&[("a.c", B)], &[("a.c", &B.replace("0x1021", "POLY"))]).moves().is_empty());
    }

    #[test]
    fn moves_are_found_in_any_language_and_without_functions() {
        // a reordered list of settings: no parser would call these entities
        let a = "alpha_timeout = 30\nalpha_retries = 5\n\nbeta_path = /var/lib/beta\nbeta_owner = service\n\ngamma = on\n";
        let b = "gamma = on\n\nbeta_path = /var/lib/beta\nbeta_owner = service\n\nalpha_timeout = 30\nalpha_retries = 5\n";
        let m = map(&[("conf.ini", a)], &[("conf.ini", b)]);
        assert!(!m.moves().is_empty());
        assert!(m.changes.iter().all(|c| c.old.file == c.new.file && !m.is_edited(c.id)));
        assert!(m.changes.iter().all(|c| c.what.is_none()), "no language: no names");
    }

    #[test]
    fn identical_code_elsewhere_is_no_move() {
        // the bodies are the same lines: the diff matches them in place and
        // only the names change (no line-based finder can tell more)
        let f = |n: &str| format!("int {n}(int a)\n{{\n    int x = a * 3;\n    return x + 1;\n}}\n\n");
        let old: String = ["one", "two", "three"].iter().map(|n| f(n)).collect();
        let new: String = ["three", "two", "one"].iter().map(|n| f(n)).collect();
        assert!(map(&[("a.c", &old)], &[("a.c", &new)]).moves().is_empty());
    }

    #[test]
    fn long_first_lines_are_cut() {
        let long = format!("int {}(void)", "x".repeat(100));
        assert_eq!(name_of(&["{", &long], 0, 2).chars().count(), NAME_MAX);
        assert_eq!(name_of(&["", "  }", "  case CMD_PING:"], 0, 3), "case CMD_PING:");
        assert_eq!(name_of(&["/// Sums them.", "#[inline]", "fn sum(a: &[u32]) -> u32 {"], 0, 3), "fn sum(a: &[u32]) -> u32 {");
        assert_eq!(name_of(&["#define POLY 0x1021", "#define SEED 0xffff"], 0, 2), "#define POLY 0x1021");
        assert_eq!(name_of(&["// only a comment here"], 0, 1), "// only a comment here");
    }
}
