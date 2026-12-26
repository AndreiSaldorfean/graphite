//! Display rows for a file's line diff (`analysis::plain_diff`): aligned
//! blocks expanded into one row per screen line, the shorter side padded
//! with filler. Moved code is a change like any other here.

use super::model::FileView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Eq,
    Ws,
    Chg,
    Fmt,
}

impl Kind {
    fn parse(k: &str) -> Kind {
        match k {
            "ws" => Kind::Ws,
            "chg" => Kind::Chg,
            "fmt" => Kind::Fmt,
            "mov" => Kind::Chg,
            _ => Kind::Eq,
        }
    }

    pub fn changed(self) -> bool {
        matches!(self, Kind::Chg | Kind::Fmt)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// line on the old / new side (None: filler)
    pub o: Option<usize>,
    pub n: Option<usize>,
    pub k: Kind,
    pub block: usize,
    pub change: Option<usize>,
}

pub fn build(view: &FileView) -> Vec<Row> {
    let mut rows = Vec::new();
    for (i, b) in view.blocks.iter().enumerate() {
        let k = Kind::parse(b.k);
        let len = |r: Option<[usize; 2]>| r.map_or(0, |r| r[1] - r[0]);
        let line = |r: Option<[usize; 2]>, j: usize| r.filter(|r| j < r[1] - r[0]).map(|r| r[0] + j);
        for j in 0..len(b.o).max(len(b.n)) {
            rows.push(Row { o: line(b.o, j), n: line(b.n, j), k, block: i, change: b.change });
        }
    }
    rows
}

/// Row indices where a run of changes starts (for `]c` / `[c`).
pub fn change_starts(rows: &[Row]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut prev_block = usize::MAX;
    for (i, r) in rows.iter().enumerate() {
        if r.k.changed() && r.block != prev_block {
            // adjacent change blocks (e.g. a moved block right after a
            // change) are one stop
            let contiguous = i > 0 && matches!(rows[i - 1].k, Kind::Chg | Kind::Fmt);
            if !contiguous {
                out.push(i);
            }
        }
        prev_block = r.block;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::diff::analysis::Views;

    /// The diffs and moves of `old` -> `new` (file name, content).
    fn views(old: &[(&str, &str)], new: &[(&str, &str)]) -> Views {
        crate::diff::analysis::tests::views_of(old, new)
    }

    /// Some code moved to another file, and every diff shows each line once.
    fn check_cross_file(vs: &Views) {
        assert!(vs.map.changes.iter().any(|c| c.old.file != c.new.file), "no cross-file move found");
        vs.files.iter().for_each(check);
    }

    /// The diff of `v` (without moves) shows every line of both sides
    /// exactly once.
    fn check(v: &FileView) {
        let rows = build(v);
        let dump = || rows.iter().map(|r| format!("{:?}", (r.o, r.n, r.k))).collect::<Vec<_>>().join("\n");
        for (side, len) in [(0, v.old_lines.len()), (1, v.new_lines.len())] {
            for l in 0..len {
                let n = rows.iter().filter(|r| (if side == 0 { r.o } else { r.n }) == Some(l)).count();
                assert_eq!(n, 1, "{:?}/{:?}: line {l} of side {side} shown {n} times\n{}", v.old_path, v.new_path, dump());
            }
        }
    }

    const A_OLD: &str = "fn keep() {\n    println!(\"keep\");\n}\n\nfn moved(x: i32) -> i32 {\n    let y = x + 1;\n    let z = y * 2;\n    z - 3\n}\n\nfn other() {\n    println!(\"other\");\n}\n";
    const A_NEW: &str = "fn keep() {\n    println!(\"keep\");\n}\n\nfn other() {\n    println!(\"other\");\n}\n";

    #[test]
    fn moved_to_other_file() {
        let b_old = "fn b() {\n    println!(\"b\");\n}\n";
        let b_new = "fn b() {\n    println!(\"b\");\n}\n\nfn moved(x: i32) -> i32 {\n    let y = x + 1;\n    let z = y * 2;\n    z - 3\n}\n";
        let vs = views(&[("a.rs", A_OLD), ("b.rs", b_old)], &[("a.rs", A_NEW), ("b.rs", b_new)]);
        check_cross_file(&vs);
    }

    #[test]
    fn moved_and_modified() {
        let b_old = "fn b() {\n    println!(\"b\");\n}\n";
        // a line added in the middle and one at the end of the moved function
        let b_new = "fn b() {\n    println!(\"b\");\n}\n\nfn moved(x: i32) -> i32 {\n    let y = x + 1;\n    log(y);\n    let z = y * 2;\n    z - 3\n}\n";
        let vs = views(&[("a.rs", A_OLD), ("b.rs", b_old)], &[("a.rs", A_NEW), ("b.rs", b_new)]);
        check_cross_file(&vs);
    }

    #[test]
    fn moved_into_impl() {
        let b_old = "struct S;\n\nimpl S {\n    fn b(&self) {\n        println!(\"b\");\n    }\n}\n";
        let b_new = "struct S;\n\nimpl S {\n    fn b(&self) {\n        println!(\"b\");\n    }\n\n    fn moved(x: i32) -> i32 {\n        let y = x + 1;\n        let z = y * 2;\n        z - 3\n    }\n}\n";
        let vs = views(&[("a.rs", A_OLD), ("b.rs", b_old)], &[("a.rs", A_NEW), ("b.rs", b_new)]);
        check_cross_file(&vs);
    }

    #[test]
    fn two_moved_to_new_file() {
        let one = "fn one() {\n    let width = 1;\n    let height = 2;\n    width + height\n}\n";
        let two = "fn two() {\n    let count = 3;\n    let total = 4;\n    count * total\n}\n";
        let keep = "fn keep() {\n    println!(\"keep\");\n}\n";
        let a_old = format!("{one}\n{keep}\n{two}");
        let c_new = format!("{two}\n{one}");
        let vs = views(&[("a.rs", &a_old)], &[("a.rs", keep), ("c.rs", &c_new)]);
        assert_eq!(vs.map.changes.len(), 2, "both functions");
        check_cross_file(&vs);
    }

    #[test]
    fn moved_with_rewritten_lines() {
        let b_old = "fn b() {\n    println!(\"b\");\n}\n";
        // lines rewritten in the middle, and the end changed
        let b_new = "fn b() {\n    println!(\"b\");\n}\n\nfn moved(x: i32) -> i32 {\n    let y = x + 1;\n    let w = compute(y, 7);\n    let q = w.pow(2);\n    let z = y * 2;\n    z - 3 + q\n}\n";
        let vs = views(&[("a.rs", A_OLD), ("b.rs", b_old)], &[("a.rs", A_NEW), ("b.rs", b_new)]);
        check_cross_file(&vs);
    }

    /// Lines of `path` that moved: (out of it, into it).
    fn moved_lines(vs: &Views, path: &str) -> (Vec<usize>, Vec<usize>) {
        let (mut o, mut n) = (Vec::new(), Vec::new());
        for c in &vs.map.changes {
            if c.old.file == path {
                o.extend(c.old.start..c.old.end);
            }
            if c.new.file == path {
                n.extend(c.new.start..c.new.end);
            }
        }
        (o, n)
    }

    #[test]
    fn c_declarations_moved_to_a_header() {
        let decls: String = (0..12).map(|i| format!("EXTERN const char e_error_{i}[] INIT(= N_(\"E{i}: something went wrong\"));\n")).collect();
        let globals_old = format!("#pragma once\n\nEXTERN int global_busy INIT(= 0);\n\n{decls}\nEXTERN int other INIT(= 1);\n");
        let globals_new = "#pragma once\n\nEXTERN int global_busy INIT(= 0);\n\nEXTERN int other INIT(= 1);\n".to_string();
        let errors_new = format!("#pragma once\n\n#include \"nvim/macros_defs.h\"\n\n{decls}");
        let vs = views(&[("globals.h", &globals_old)], &[("globals.h", &globals_new), ("errors.h", &errors_new)]);
        assert_eq!(moved_lines(&vs, "errors.h").1, (4..16).collect::<Vec<_>>(), "the declarations show as moved in");
        assert_eq!(vs.map.changes.len(), 1);
        assert_eq!(moved_lines(&vs, "globals.h").0, (4..16).collect::<Vec<_>>(), "and as moved out");
        vs.files.iter().for_each(check);
    }

    #[test]
    fn c_block_moved_within_a_function() {
        let old = "int f(struct state *s, int n)\n{\n  int total = 0;\n  if (s->ready) {\n    s->count += n;\n    total = compute_total(s, n);\n  }\n  log_state(s, \"after compute\");\n  release_buffers(s->buffers, s->nbuffers);\n  return total;\n}\n";
        // the if block moved below the two calls
        let new = "int f(struct state *s, int n)\n{\n  int total = 0;\n  log_state(s, \"after compute\");\n  release_buffers(s->buffers, s->nbuffers);\n  if (s->ready) {\n    s->count += n;\n    total = compute_total(s, n);\n  }\n  return total;\n}\n";
        let vs = views(&[("f.c", old)], &[("f.c", new)]);
        let (o, n) = moved_lines(&vs, "f.c");
        assert!(!o.is_empty() && !n.is_empty(), "the move shows at both ends: {:?}", vs.map.changes);
        assert!(vs.files[0].annotations.is_empty(), "no move labels in the diff");
        check(&vs.files[0]);
    }

    #[test]
    fn c_new_macro_fakes_no_moves() {
        let funcs: String = (0..6).map(|i| format!("void func_{i}(int a)\n{{\n  int x = a * {i};\n  call_something_{i}(x, a);\n  if (x > {i}) {{\n    report_{i}(x);\n  }}\n}}\n\n")).collect();
        let mac = "#define ADJUST(pp) \\\n  { \\\n    pos_T *posp = pp; \\\n    if (posp->lnum >= line1) { \\\n      posp->lnum += amount; \\\n    } \\\n  }\n\n";
        let old = format!("#include \"x.h\"\n\n{funcs}");
        let new = format!("#include \"x.h\"\n\n{mac}{funcs}");
        let vs = views(&[("m.c", &old)], &[("m.c", &new)]);
        assert_eq!(moved_lines(&vs, "m.c"), (vec![], vec![]), "nothing moved");
        check(&vs.files[0]);
    }
}

#[cfg(test)]
mod history {
    /// GRAPHITE_FUZZ=<repo> cargo test history -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_commits() {
        let Ok(path) = std::env::var("GRAPHITE_FUZZ") else { return };
        let repo = git2::Repository::open(&path).unwrap();
        let mut walk = repo.revwalk().unwrap();
        walk.push_head().unwrap();
        let mut bad = 0;
        for id in walk.take(300) {
            let id = id.unwrap();
            let Ok(c) = repo.find_commit(id) else { continue };
            let Ok(parent) = c.parent_id(0) else { continue };
            let git = crate::diff::git::Git::new(&path);
            let Ok(cs) = crate::diff::git::changeset(&git, &[&parent.to_string(), &id.to_string()], None, &crate::diff::git::NewSide::Rev(id.to_string())) else { continue };
            for v in crate::diff::analysis::build(String::new(), String::new(), cs).files {
                let rows = super::build(&v);
                let mut problems = Vec::new();
                for (side, len) in [(0, v.old_lines.len()), (1, v.new_lines.len())] {
                    let mut shown = vec![0; len];
                    for l in rows.iter().filter_map(|r| if side == 0 { r.o } else { r.n }) {
                        if let Some(n) = shown.get_mut(l) {
                            *n += 1;
                        }
                    }
                    for (l, n) in shown.into_iter().enumerate().filter(|&(_, n)| n != 1) {
                        problems.push(format!("side {side} line {l} x{n}"));
                    }
                }
                if !problems.is_empty() {
                    bad += 1;
                    println!("{} {:?}: {} problems, e.g. {:?}", &id.to_string()[..8], v.new_path.as_ref().or(v.old_path.as_ref()), problems.len(), &problems[..problems.len().min(4)]);
                }
            }
        }
        println!("files with problems: {bad}");
    }
}
