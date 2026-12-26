//! Native refactoring-aware diff layer. Inspired by Brito and Valente's
//! RAID (see docs/review-research.md). Keep Git's coordinates immutable:
//! operations may span files or overlap, while staging uses original rows.
use super::{analysis::Views, model::FileView};
use crate::review::overview::{self, Location};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug)]
pub struct Change {
    pub title: String,
    pub pair: [Location; 2],
    /// For extraction/inlining, the third site is the new/old helper.
    pub companion: Option<Location>,
    pub mechanical: bool,
}
impl Change {
    pub fn pair(title: String, old: &Location, new: &Location, mechanical: bool) -> Self {
        Self {
            title,
            pair: [old.clone(), new.clone()],
            companion: None,
            mechanical,
        }
    }
    pub fn sites(&self) -> impl Iterator<Item = &Location> {
        self.pair.iter().chain(&self.companion)
    }
}

#[derive(Default)]
pub struct Index {
    pub changes: Vec<Change>,
    pub skipped: usize,
    // Side is part of the key: a file may be renamed while its old path
    // becomes another file's new path.
    pub files: [HashMap<String, usize>; 2],
    pub markers: Vec<[BTreeMap<usize, usize>; 2]>,
}

pub(crate) fn snapshot(f: &FileView, side: usize, limit: usize) -> Option<String> {
    let lines = [&f.old_lines, &f.new_lines][side];
    if lines.len() > limit {
        return None;
    }
    let mut text = String::new();
    for (i, line) in lines.iter().enumerate() {
        for (part, _, _) in line {
            if part.len() > limit.saturating_sub(text.len()) || part.contains(['\u{fffd}', '\0']) {
                return None;
            }
            text.push_str(part);
        }
        if f.cr[side].get(i) == Some(&true) {
            text.push('\r');
        }
        if i + 1 < lines.len() || !f.no_lf[side] {
            text.push('\n');
        }
    }
    (text.len() <= limit).then_some(text)
}

impl Index {
    pub fn build(views: &Views) -> Self {
        let mut files: [HashMap<String, usize>; 2] = Default::default();
        for (fi, f) in views.files.iter().enumerate() {
            for (side, path) in [&f.old_path, &f.new_path].into_iter().enumerate() {
                if let Some(path) = path {
                    files[side].insert(path.clone(), fi);
                }
            }
        }
        let (mut changes, skipped) = overview::raid(views);
        // Keep a move for unsupported syntax and for blocks inside functions.
        // Prefer a structural comparison when it already covers both ends.
        let mut by_path: HashMap<&str, Vec<usize>> = HashMap::new();
        for (id, c) in changes.iter().enumerate() {
            for loc in c.sites().filter(|l| l.side == 0) {
                by_path.entry(&loc.path).or_default().push(id);
            }
        }
        let mut moves = Vec::new();
        for m in &views.map.changes {
            let covers = |l: &Location, s: &super::map::Span| l.path == s.file && l.start <= s.start && l.end >= s.end;
            if by_path.get(m.old.file.as_str()).is_some_and(|ids| {
                ids.iter().any(|&i| {
                    let c = &changes[i];
                    (covers(&c.pair[0], &m.old)
                        || c.companion.as_ref().is_some_and(|l| l.side == 0 && covers(l, &m.old)))
                        && (covers(&c.pair[1], &m.new)
                            || c.companion.as_ref().is_some_and(|l| l.side == 1 && covers(l, &m.new)))
                })
            }) {
                continue;
            }
            let site = |s: &super::map::Span, side| Location {
                path: s.file.clone(),
                side,
                start: s.start,
                end: s.end,
            };
            let kind = match m.identical {
                Some(true) => "Move",
                Some(false) => "Move with edits",
                None => "Move · verify encoding",
            };
            let name = m.what.as_ref().unwrap_or(&m.new.name);
            moves.push(Change::pair(
                format!("{kind} · {name}"),
                &site(&m.old, 0),
                &site(&m.new, 1),
                m.identical == Some(true),
            ));
        }
        changes.extend(moves);
        for f in &views.files {
            if f.status == "renamed"
                && let (Some(a), Some(b)) = (&f.old_path, &f.new_path)
            {
                let site = |p: &String, side, end| Location {
                    path: p.clone(),
                    side,
                    start: 0,
                    end,
                };
                changes.push(Change::pair(
                    format!("Rename file · {a} → {b}"),
                    &site(a, 0, f.old_lines.len()),
                    &site(b, 1, f.new_lines.len()),
                    false,
                ));
            }
        }
        changes.sort_by(|a, b| {
            (&a.pair[0].path, a.pair[0].start, &a.title).cmp(&(&b.pair[0].path, b.pair[0].start, &b.title))
        });
        let mut markers: Vec<[BTreeMap<usize, usize>; 2]> =
            (0..views.files.len()).map(|_| Default::default()).collect();
        // Avoid scanning every block again for each refactoring in a file.
        let ranges: Vec<[Vec<[usize; 2]>; 2]> = views
            .files
            .iter()
            .map(|f| {
                [0, 1].map(|s| {
                    f.blocks
                        .iter()
                        .filter(|b| b.k != "eq")
                        .filter_map(|b| [b.o, b.n][s])
                        .collect()
                })
            })
            .collect();
        for (id, c) in changes.iter().enumerate() {
            for loc in c.sites() {
                let Some(&fi) = files[loc.side].get(&loc.path) else {
                    continue;
                };
                let marks = &mut markers[fi][loc.side];
                if loc.start >= loc.end {
                    continue;
                }
                if c.companion.is_some() {
                    marks.insert(loc.start, id);
                } else {
                    marks.entry(loc.start).or_insert(id);
                }
                // Also mark changed ranges below an unchanged signature.
                // A whole-file rename must not claim unrelated hunks.
                if c.title.starts_with("Rename file ·") {
                    continue;
                }
                let blocks = &ranges[fi][loc.side];
                let first = blocks.partition_point(|r| r[1] <= loc.start);
                for &[start, _] in blocks[first..].iter().take_while(|r| r[0] < loc.end) {
                    marks.entry(start.max(loc.start)).or_insert(id);
                }
            }
        }
        Self {
            changes,
            skipped,
            files,
            markers,
        }
    }

    /// Highlight only the changed lines inside a paired range. A marker
    /// above the range must never color an adjacent, unrelated edit.
    pub fn mechanical(&self, file: usize, side: usize, line: usize) -> bool {
        let Some((_, &id)) = self.markers[file][side].range(..=line).next_back() else {
            return false;
        };
        let c = &self.changes[id];
        c.mechanical
            && c.sites().any(|s| {
                s.side == side && self.files[side].get(&s.path) == Some(&file) && (s.start..s.end).contains(&line)
            })
    }

    pub fn jump(&self, views: &Views, loc: &Location) -> Option<Jump> {
        let file = &views.files[*self.files[loc.side].get(&loc.path)?];
        let path = file.new_path.as_ref().or(file.old_path.as_ref())?.clone();
        Some(Jump {
            path,
            side: loc.side,
            line: loc.start,
        })
    }
}
pub struct Jump {
    pub path: String,
    pub side: usize,
    pub line: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::analysis::tests::views_of;

    #[test]
    fn structural_rename_uses_the_registered_grammars() {
        for (path, text) in [
            ("a.go", "package main\nfunc oldName() int { return 5 }\n"),
            ("a.java", "class A {\n    int oldName() { return 5; }\n}\n"),
            ("a.js", "function oldName() { return 5; }\n"),
            ("a.ts", "function oldName(): number { return 5; }\n"),
            ("a.tsx", "function oldName() { return <span/>; }\n"),
            ("a.py", "def oldName():\n    return 5\n"),
            ("a.c", "int oldName(void) { return 5; }\n"),
            ("a.rs", "fn oldName()->i32 { 5 }\n"),
        ] {
            let v = views_of(&[(path, text)], &[(path, &text.replace("oldName", "newName"))]);
            assert!(
                v.raid
                    .changes
                    .iter()
                    .any(|c| c.title.contains("Rename") && c.mechanical),
                "{path}: {:?}",
                v.raid.changes
            );
        }
    }

    #[test]
    fn signature_movement_and_third_site_are_navigable() {
        let body = "    let scaled = value * 10;\n    let checksum = scaled + value;\n    consume(checksum);\n";
        let a = format!("fn send(value:i32) {{\n{body}    flush();\n}}\n");
        let b = "fn send(value:i64) {\n    write_value(value);\n    flush();\n}\n";
        let helper = format!("fn write_value(value:i64) {{\n{body}}}\n");
        for (old, new, side) in [
            (
                vec![("a.rs", a.as_str())],
                vec![("a.rs", b), ("b.rs", helper.as_str())],
                1,
            ),
            (
                vec![("a.rs", b), ("b.rs", helper.as_str())],
                vec![("a.rs", a.as_str())],
                0,
            ),
        ] {
            let v = views_of(&old, &new);
            assert!(v.raid.changes.iter().any(|c| c.title.contains("Change signature")));
            let c = v.raid.changes.iter().find(|c| c.companion.is_some()).unwrap();
            assert_eq!(c.pair[0].path, "a.rs");
            assert_eq!(c.pair[1].path, "a.rs");
            let jump = v.raid.jump(&v, c.companion.as_ref().unwrap()).unwrap();
            assert_eq!((jump.path.as_str(), jump.side, jump.line), ("b.rs", side, 0));
        }
    }

    #[test]
    fn lossless_snapshots_and_syntax_fallback() {
        let old = "fn one() {\r\n    call();\r\n}";
        let new = "fn two() {\r\n    call();\r\n}\r\n";
        let v = views_of(&[("a.rs", old)], &[("a.rs", new)]);
        for (side, source) in [old, new].into_iter().enumerate() {
            assert_eq!(snapshot(&v.files[0], side, 1024).as_deref(), Some(source));
            assert!(snapshot(&v.files[0], side, 2).is_none());
        }
        assert!(!v.raid.changes.iter().any(|c| c.mechanical));
        let v = views_of(&[("bad.rs", "fn oops(\n")], &[("bad.rs", "fn oops(a:\n")]);
        assert_eq!(v.raid.skipped, 2);
        assert!(v.raid.changes.is_empty());
        assert_eq!(v.files[0].new_lines.len(), 1);
    }

    #[test]
    fn distinguishes_pull_up_and_push_down_from_renames() {
        for (path, method) in [
            ("A.java", "    int f() { return 1; }"),
            ("a.js", "    f() { return 1; }"),
        ] {
            let old = format!("class A {{\n}}\nclass B extends A {{\n{method}\n}}\n");
            let new = format!("class A {{\n{method}\n}}\nclass B extends A {{\n}}\n");
            for (a, b, kind) in [(&old, &new, "pull up"), (&new, &old, "push down")] {
                let v = views_of(&[(path, a)], &[(path, b)]);
                assert!(
                    v.raid.changes.iter().any(|op| op.title.contains(kind)),
                    "{path} {kind}: {:?}",
                    v.raid.changes
                );
            }
        }
    }

    #[test]
    fn solitary_rename_with_edit_is_never_mechanical() {
        let v = views_of(
            &[("a.rs", "fn old(x:i32)->i32 { let scale = 2; scale * x + 1 }\n")],
            &[("a.rs", "fn new(x:i32)->i32 { let scale = 2; scale * x + 3 }\n")],
        );
        assert!(
            v.raid
                .changes
                .iter()
                .any(|op| !op.mechanical && op.title.contains("with edits"))
        );
    }
}
