//! Refactorings git can't see, found by parsing both versions of a file:
//! renames, changed signatures, extracted and inlined functions. They join
//! the moves in Code movement's map, so there is one list of them and one
//! place to compare them. Based on the ideas of Brito and Valente's RAID
//! (see docs/code-movement-and-overview.md).
use super::{analysis::Views, map::Kind, model::FileView};
use std::collections::BTreeMap;

/// Per file and side: a line, and the refactoring that starts on it (its id
/// in the map). The diff marks these lines.
pub type Marks = Vec<[BTreeMap<usize, usize>; 2]>;

/// A side of a file as it was, or None if it's too long or can't be told.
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

/// Adds the refactorings to the map of `views`, and marks their lines.
pub fn find(views: &mut Views) {
    let (found, skipped) = crate::review::overview::refactorings(views);
    views.map.skipped = skipped;
    views.map.add(found);
    views.marks = views
        .files
        .iter()
        .map(|f| {
            let mut marks: [BTreeMap<usize, usize>; 2] = Default::default();
            for c in views.map.changes.iter().filter(|c| c.kind != Kind::Move) {
                for (side, (path, span)) in [(&f.old_path, &c.old), (&f.new_path, &c.new)].into_iter().enumerate() {
                    if path.as_ref() == Some(&span.file) {
                        marks[side].entry(span.start).or_insert(c.id);
                    }
                }
            }
            marks
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::analysis::tests::views_of;

    fn kinds(v: &Views) -> Vec<Kind> {
        v.map.changes.iter().map(|c| c.kind).collect()
    }

    #[test]
    fn renames_are_found_in_every_language() {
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
            let c = v.map.changes.iter().find(|c| c.kind == Kind::Rename);
            let c = c.unwrap_or_else(|| panic!("{path}: {:?}", v.map.changes));
            assert!(!v.map.is_edited(c.id), "{path}: only the name changed");
            assert!(c.old_what.as_deref().unwrap().ends_with("oldName") && c.what.as_deref().unwrap().ends_with("newName"));
        }
    }

    #[test]
    fn a_rename_with_an_edit_says_so() {
        let v = views_of(
            &[("a.rs", "fn old(x:i32)->i32 { let scale = 2; scale * x + 1 }\n")],
            &[("a.rs", "fn new(x:i32)->i32 { let scale = 2; scale * x + 3 }\n")],
        );
        assert_eq!(kinds(&v), [Kind::Rewrite]);
        assert!(v.map.is_edited(0));
    }

    #[test]
    fn a_refactoring_git_sees_as_a_move_is_listed_once() {
        let body = "    let scaled = value * 10;\n    let checksum = scaled + value;\n    consume(checksum);\n";
        let whole = format!("fn send(value:i32) {{\n{body}    flush();\n}}\n");
        let caller = "fn send(value:i64) {\n    write_value(value);\n    flush();\n}\n";
        let helper = format!("fn write_value(value:i64) {{\n{body}}}\n");
        let one = vec![("a.rs", whole.as_str())];
        let two = vec![("a.rs", caller), ("b.rs", helper.as_str())];
        for (old, new, kind) in [(&one, &two, Kind::Extract), (&two, &one, Kind::Inline)] {
            let v = views_of(old, new);
            assert_eq!(v.map.from_git, 1);
            assert_eq!(kinds(&v), [kind, Kind::Signature], "the move itself is named, only the signature is added");
            let c = &v.map.changes[0];
            let function = if kind == Kind::Extract { &c.what } else { &c.old_what };
            assert_eq!(function.as_deref(), Some("write_value"));
            assert_eq!(v.map.summary(), "2 refactorings");
            assert_eq!(v.map.moves().len(), 2);
        }
        // a function that only moved is git's move, nothing more
        let v = views_of(&[("a.rs", &helper), ("b.rs", "fn b() {}\n")], &[("a.rs", "fn a() {}\n"), ("b.rs", &format!("fn b() {{}}\n{helper}"))]);
        assert_eq!(kinds(&v), [Kind::Move]);
        assert!(v.marks.iter().flatten().all(BTreeMap::is_empty), "moves aren't marked in the diff");
    }

    #[test]
    fn entries_are_in_file_order_and_can_be_left_out() {
        use crate::diff::map::{Filters, tests::B};
        let sig = "int first(int a)\n{\n    return a;\n}\n";
        let other = "int other(int count)\n{\n    int doubled = count + 20;\n    log_message(doubled);\n    return doubled - count;\n}\n";
        let v = views_of(&[("a.c", &format!("{sig}\n{B}\n{other}"))], &[("a.c", &format!("{}\n{other}\n{B}", sig.replace("int a", "long a")))]);
        assert_eq!(kinds(&v), [Kind::Move, Kind::Signature]);
        assert_eq!(v.map.moves(), [1, 0], "the signature is higher up");
        assert_eq!(v.map.summary(), "1 move, 1 refactoring");
        assert_eq!(v.map.filtered(&Filters { moves_only: true, ..Default::default() }).moves(), [0]);
        assert_eq!(v.map.files[0].old_rows.len(), 2);
    }

    #[test]
    fn a_renamed_file_is_no_refactoring() {
        let text = "first line\nsecond line\nthird line\n";
        let v = views_of(&[("before.txt", text)], &[("after.txt", text)]);
        assert!(v.map.changes.is_empty(), "the list of files shows it");
    }

    #[test]
    fn lossless_snapshots_and_files_that_dont_parse() {
        let old = "fn one() {\r\n    call();\r\n}";
        let new = "fn two() {\r\n    call();\r\n}\r\n";
        let v = views_of(&[("a.rs", old)], &[("a.rs", new)]);
        for (side, source) in [old, new].into_iter().enumerate() {
            assert_eq!(snapshot(&v.files[0], side, 1024).as_deref(), Some(source));
            assert!(snapshot(&v.files[0], side, 2).is_none());
        }
        assert!(v.map.changes.iter().all(|c| v.map.is_edited(c.id)));
        let v = views_of(&[("bad.rs", "fn oops(\n")], &[("bad.rs", "fn oops(a:\n")]);
        assert_eq!(v.map.skipped, 2);
        assert!(v.map.changes.is_empty());
        assert_eq!(v.files[0].new_lines.len(), 1);
    }

    #[test]
    fn methods_pulled_up_and_pushed_down() {
        for (path, method) in [("A.java", "    int f() { return 1; }"), ("a.js", "    f() { return 1; }")] {
            let old = format!("class A {{\n}}\nclass B extends A {{\n{method}\n}}\n");
            let new = format!("class A {{\n{method}\n}}\nclass B extends A {{\n}}\n");
            for (a, b, kind) in [(&old, &new, Kind::PullUp), (&new, &old, Kind::PushDown)] {
                let v = views_of(&[(path, a)], &[(path, b)]);
                assert!(kinds(&v).contains(&kind), "{path} {kind:?}: {:?}", v.map.changes);
            }
        }
    }
}
