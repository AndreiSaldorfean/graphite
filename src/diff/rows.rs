//! Display rows for a tree-diff `FileView`: aligned blocks expanded into one
//! row per screen line, the shorter side padded with filler.

use tree_diff::view::FileView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Eq,
    Ws,
    Chg,
    Fmt,
    Mov,
}

impl Kind {
    fn parse(k: &str) -> Kind {
        match k {
            "ws" => Kind::Ws,
            "chg" => Kind::Chg,
            "fmt" => Kind::Fmt,
            "mov" => Kind::Mov,
            _ => Kind::Eq,
        }
    }

    pub fn changed(self) -> bool {
        matches!(self, Kind::Chg | Kind::Fmt | Kind::Mov)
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
    /// rows of code moved to or from another file: index into `view.peers`
    /// (the other end shows in a popup, not in these rows)
    pub peer: Option<usize>,
}

pub fn build(view: &FileView) -> Vec<Row> {
    let mut rows = Vec::new();
    for (i, b) in view.blocks.iter().enumerate() {
        let k = Kind::parse(b.k);
        let peer = b.peer.filter(|&p| k == Kind::Mov && p < view.peers.len());
        let len = |r: Option<[usize; 2]>| r.map_or(0, |r| r[1] - r[0]);
        let line = |r: Option<[usize; 2]>, j: usize| r.filter(|r| j < r[1] - r[0]).map(|r| r[0] + j);
        for j in 0..len(b.o).max(len(b.n)) {
            rows.push(Row { o: line(b.o, j), n: line(b.n, j), k, block: i, change: b.change, peer });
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
            // adjacent change blocks (e.g. mov right after chg) are one stop
            let contiguous = i > 0 && matches!(rows[i - 1].k, Kind::Chg | Kind::Mov | Kind::Fmt);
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
    use std::fs;
    use tree_diff::engine::{Options, analyze};
    use tree_diff::source::load_paths;
    use tree_diff::view::build_views;

    /// Views of `old` -> `new` (file name, content) via tree-diff.
    fn views(name: &str, old: &[(&str, &str)], new: &[(&str, &str)]) -> Vec<FileView> {
        let dir = std::env::temp_dir().join(format!("graphite-rows-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (side, files) in [("old", old), ("new", new)] {
            fs::create_dir_all(dir.join(side)).unwrap();
            for (f, text) in files {
                fs::write(dir.join(side).join(f), text).unwrap();
            }
        }
        let input = load_paths(&dir.join("old"), &dir.join("new")).unwrap();
        let a = analyze(input, &Options::default());
        let v = build_views(&a, &[]);
        fs::remove_dir_all(&dir).unwrap();
        v
    }

    /// Every line of both sides shows exactly once, and every line of every
    /// cross-file move's peer shows next to the move.
    fn check(v: &FileView) {
        let rows = build(v);
        let dump = || rows.iter().map(|r| format!("{:?}", (r.o, r.n, r.k, r.peer))).collect::<Vec<_>>().join("\n");
        for (side, len) in [(0, v.old_lines.len()), (1, v.new_lines.len())] {
            for l in 0..len {
                let n = rows.iter().filter(|r| (if side == 0 { r.o } else { r.n }) == Some(l)).count();
                assert_eq!(n, 1, "{:?}/{:?}: line {l} of side {side} shown {n} times\n{}", v.old_path, v.new_path, dump());
            }
        }
        for (pi, p) in v.peers.iter().enumerate() {
            assert!(rows.iter().any(|r| r.peer == Some(pi)), "{:?}: move to {} has no rows\n{}", v.new_path, p.file, dump());
            // the popup's rows: every line of both ends once, in order
            let peer_len = p.end + 3;
            let pr = super::super::moved::align(p, peer_len);
            let ls: Vec<usize> = pr.iter().filter_map(|r| r.0).collect();
            let ps: Vec<usize> = pr.iter().filter_map(|r| r.1).collect();
            assert_eq!(ps, (0..peer_len).collect::<Vec<_>>(), "peer lines of the move to {}", p.file);
            let want: Vec<usize> = p.rows.iter().filter_map(|r| r[0]).collect();
            assert_eq!(ls, want, "local lines of the move to {}", p.file);
        }
    }

    const A_OLD: &str = "fn keep() {\n    println!(\"keep\");\n}\n\nfn moved(x: i32) -> i32 {\n    let y = x + 1;\n    let z = y * 2;\n    z - 3\n}\n\nfn other() {\n    println!(\"other\");\n}\n";
    const A_NEW: &str = "fn keep() {\n    println!(\"keep\");\n}\n\nfn other() {\n    println!(\"other\");\n}\n";

    #[test]
    fn moved_to_other_file() {
        let b_old = "fn b() {\n    println!(\"b\");\n}\n";
        let b_new = "fn b() {\n    println!(\"b\");\n}\n\nfn moved(x: i32) -> i32 {\n    let y = x + 1;\n    let z = y * 2;\n    z - 3\n}\n";
        let vs = views("plain", &[("a.rs", A_OLD), ("b.rs", b_old)], &[("a.rs", A_NEW), ("b.rs", b_new)]);
        assert!(vs.iter().any(|v| !v.peers.is_empty()), "no cross-file move found");
        for v in vs {
            check(&v);
        }
    }

    #[test]
    fn moved_and_modified() {
        let b_old = "fn b() {\n    println!(\"b\");\n}\n";
        // a line added in the middle and one at the end of the moved function
        let b_new = "fn b() {\n    println!(\"b\");\n}\n\nfn moved(x: i32) -> i32 {\n    let y = x + 1;\n    log(y);\n    let z = y * 2;\n    z - 3\n}\n";
        let vs = views("modified", &[("a.rs", A_OLD), ("b.rs", b_old)], &[("a.rs", A_NEW), ("b.rs", b_new)]);
        assert!(vs.iter().any(|v| !v.peers.is_empty()), "no cross-file move found");
        for v in vs {
            check(&v);
        }
    }

    #[test]
    fn moved_into_impl() {
        let b_old = "struct S;\n\nimpl S {\n    fn b(&self) {\n        println!(\"b\");\n    }\n}\n";
        let b_new = "struct S;\n\nimpl S {\n    fn b(&self) {\n        println!(\"b\");\n    }\n\n    fn moved(x: i32) -> i32 {\n        let y = x + 1;\n        let z = y * 2;\n        z - 3\n    }\n}\n";
        let vs = views("impl", &[("a.rs", A_OLD), ("b.rs", b_old)], &[("a.rs", A_NEW), ("b.rs", b_new)]);
        assert!(vs.iter().any(|v| !v.peers.is_empty()), "no cross-file move found");
        for v in vs {
            check(&v);
        }
    }

    #[test]
    fn two_moved_to_new_file() {
        let a_old = "fn one() {\n    let a = 1;\n    let b = 2;\n    a + b\n}\n\nfn keep() {\n    println!(\"keep\");\n}\n\nfn two() {\n    let c = 3;\n    let d = 4;\n    c * d\n}\n";
        let a_new = "fn keep() {\n    println!(\"keep\");\n}\n";
        let c_new = "fn two() {\n    let c = 3;\n    let d = 4;\n    c * d\n}\n\nfn one() {\n    let a = 1;\n    let b = 2;\n    a + b\n}\n";
        let vs = views("two", &[("a.rs", a_old)], &[("a.rs", a_new), ("c.rs", c_new)]);
        assert!(vs.iter().any(|v| !v.peers.is_empty()), "no cross-file move found");
        for v in vs {
            check(&v);
        }
    }

    #[test]
    fn moved_with_rewritten_lines() {
        let b_old = "fn b() {\n    println!(\"b\");\n}\n";
        // lines rewritten in the middle, and the end changed
        let b_new = "fn b() {\n    println!(\"b\");\n}\n\nfn moved(x: i32) -> i32 {\n    let y = x + 1;\n    let w = compute(y, 7);\n    let q = w.pow(2);\n    let z = y * 2;\n    z - 3 + q\n}\n";
        let vs = views("rewritten", &[("a.rs", A_OLD), ("b.rs", b_old)], &[("a.rs", A_NEW), ("b.rs", b_new)]);
        assert!(vs.iter().any(|v| !v.peers.is_empty()), "no cross-file move found");
        for v in vs {
            check(&v);
        }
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
            let Ok(input) = tree_diff::source::load_commit(&repo, &id.to_string(), &[]) else { continue };
            let a = tree_diff::engine::analyze(input, &tree_diff::engine::Options::default());
            for v in tree_diff::view::build_views(&a, &[]) {
                let rows = super::build(&v);
                let mut problems = Vec::new();
                for (side, len) in [(0, v.old_lines.len()), (1, v.new_lines.len())] {
                    for l in 0..len {
                        let n = rows.iter().filter(|r| (if side == 0 { r.o } else { r.n }) == Some(l)).count();
                        if n != 1 {
                            problems.push(format!("side {side} line {l} x{n}"));
                        }
                    }
                }
                for (pi, p) in v.peers.iter().enumerate() {
                    if !rows.iter().any(|r| r.peer == Some(pi)) {
                        problems.push(format!("move to {} has no rows", p.file));
                    }
                    let pr = crate::diff::moved::align(p, p.end);
                    let ps: Vec<usize> = pr.iter().filter_map(|r| r.1).collect();
                    if ps != (0..p.end).collect::<Vec<_>>() {
                        problems.push(format!("popup for the move to {} misses or repeats lines", p.file));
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
