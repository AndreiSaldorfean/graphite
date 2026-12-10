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
    /// header band above a cross-file move
    PeerHead,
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
        matches!(self, Kind::Chg | Kind::Fmt | Kind::Mov | Kind::PeerHead)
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
    /// rows of a cross-file move: index into `view.peers`
    pub peer: Option<usize>,
    /// line of the peer file drawn on the side the move left empty
    pub pl: Option<usize>,
}

pub fn build(view: &FileView) -> Vec<Row> {
    // A move can be cut into several blocks (other changes inside it). Each
    // of its aligned rows belongs to the block holding its local line; rows
    // with no local line of their own (peer-only lines) go with the line
    // before them, so every peer line shows exactly once.
    let owners: Vec<Vec<Option<usize>>> = view
        .peers
        .iter()
        .enumerate()
        .map(|(pi, p)| {
            let covered = |l: usize| view.blocks.iter().any(|b| b.peer == Some(pi) && b.o.or(b.n).is_some_and(|r| r[0] <= l && l < r[1]));
            let mut owner = p.rows.iter().filter_map(|r| r[0]).find(|&l| covered(l));
            p.rows
                .iter()
                .map(|r| {
                    if let Some(l) = r[0].filter(|&l| covered(l)) {
                        owner = Some(l);
                    }
                    owner
                })
                .collect()
        })
        .collect();
    let mut headed = vec![false; view.peers.len()];
    let mut rows = Vec::new();
    for (i, b) in view.blocks.iter().enumerate() {
        let k = Kind::parse(b.k);
        if let (Kind::Mov, Some(pi)) = (k, b.peer)
            && let Some(p) = view.peers.get(pi)
            && let Some(local) = b.o.or(b.n)
        {
            let local_is_old = b.o.is_some();
            let here = |l: usize| l >= local[0] && l < local[1];
            // one header per move, above its first piece
            if !std::mem::replace(&mut headed[pi], true) {
                rows.push(Row { o: None, n: None, k: Kind::PeerHead, block: i, change: b.change, peer: Some(pi), pl: None });
            }
            for (j, &[l, pl]) in p.rows.iter().enumerate() {
                if !owners[pi][j].is_some_and(here) {
                    continue;
                }
                // a local line outside this move's blocks shows elsewhere
                let l = l.filter(|&l| here(l));
                if l.is_none() && pl.is_none() {
                    continue;
                }
                let (o, n) = if local_is_old { (l, None) } else { (None, l) };
                rows.push(Row { o, n, k, block: i, change: b.change, peer: Some(pi), pl });
            }
            continue;
        }
        let len = |r: Option<[usize; 2]>| r.map_or(0, |r| r[1] - r[0]);
        let line = |r: Option<[usize; 2]>, j: usize| r.filter(|r| j < r[1] - r[0]).map(|r| r[0] + j);
        for j in 0..len(b.o).max(len(b.n)) {
            rows.push(Row { o: line(b.o, j), n: line(b.n, j), k, block: i, change: b.change, peer: None, pl: None });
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
            let contiguous = i > 0 && r.k != Kind::PeerHead && matches!(rows[i - 1].k, Kind::Chg | Kind::Mov | Kind::Fmt);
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
        let dump = || rows.iter().map(|r| format!("{:?}", (r.o, r.n, r.k, r.peer, r.pl))).collect::<Vec<_>>().join("\n");
        for (side, len) in [(0, v.old_lines.len()), (1, v.new_lines.len())] {
            for l in 0..len {
                let n = rows.iter().filter(|r| (if side == 0 { r.o } else { r.n }) == Some(l)).count();
                assert_eq!(n, 1, "{:?}/{:?}: line {l} of side {side} shown {n} times\n{}", v.old_path, v.new_path, dump());
            }
        }
        for (pi, p) in v.peers.iter().enumerate() {
            for pl in p.start..p.end {
                let n = rows.iter().filter(|r| r.peer == Some(pi) && r.pl == Some(pl)).count();
                assert_eq!(n, 1, "{:?}: peer {} line {pl} shown {n} times\n{}", v.new_path, p.file, dump());
            }
        }
    }

    const A_OLD: &str = "fn keep() {\n    println!(\"keep\");\n}\n\nfn moved(x: i32) -> i32 {\n    let y = x + 1;\n    let z = y * 2;\n    z - 3\n}\n\nfn other() {\n    println!(\"other\");\n}\n";
    const A_NEW: &str = "fn keep() {\n    println!(\"keep\");\n}\n\nfn other() {\n    println!(\"other\");\n}\n";

    #[test]
    fn moved_to_other_file() {
        let b_old = "fn b() {\n    println!(\"b\");\n}\n";
        let b_new = "fn b() {\n    println!(\"b\");\n}\n\nfn moved(x: i32) -> i32 {\n    let y = x + 1;\n    let z = y * 2;\n    z - 3\n}\n";
        for v in views("plain", &[("a.rs", A_OLD), ("b.rs", b_old)], &[("a.rs", A_NEW), ("b.rs", b_new)]) {
            check(&v);
        }
    }

    #[test]
    fn moved_and_modified() {
        let b_old = "fn b() {\n    println!(\"b\");\n}\n";
        // a line added in the middle and one at the end of the moved function
        let b_new = "fn b() {\n    println!(\"b\");\n}\n\nfn moved(x: i32) -> i32 {\n    let y = x + 1;\n    log(y);\n    let z = y * 2;\n    z - 3\n}\n";
        for v in views("modified", &[("a.rs", A_OLD), ("b.rs", b_old)], &[("a.rs", A_NEW), ("b.rs", b_new)]) {
            check(&v);
        }
    }

    #[test]
    fn moved_into_impl() {
        let b_old = "struct S;\n\nimpl S {\n    fn b(&self) {\n        println!(\"b\");\n    }\n}\n";
        let b_new = "struct S;\n\nimpl S {\n    fn b(&self) {\n        println!(\"b\");\n    }\n\n    fn moved(x: i32) -> i32 {\n        let y = x + 1;\n        let z = y * 2;\n        z - 3\n    }\n}\n";
        for v in views("impl", &[("a.rs", A_OLD), ("b.rs", b_old)], &[("a.rs", A_NEW), ("b.rs", b_new)]) {
            check(&v);
        }
    }

    #[test]
    fn two_moved_to_new_file() {
        let a_old = "fn one() {\n    let a = 1;\n    let b = 2;\n    a + b\n}\n\nfn keep() {\n    println!(\"keep\");\n}\n\nfn two() {\n    let c = 3;\n    let d = 4;\n    c * d\n}\n";
        let a_new = "fn keep() {\n    println!(\"keep\");\n}\n";
        let c_new = "fn two() {\n    let c = 3;\n    let d = 4;\n    c * d\n}\n\nfn one() {\n    let a = 1;\n    let b = 2;\n    a + b\n}\n";
        for v in views("two", &[("a.rs", a_old)], &[("a.rs", a_new), ("c.rs", c_new)]) {
            check(&v);
        }
    }

    #[test]
    fn moved_with_rewritten_lines() {
        let b_old = "fn b() {\n    println!(\"b\");\n}\n";
        // lines rewritten in the middle, and the end changed
        let b_new = "fn b() {\n    println!(\"b\");\n}\n\nfn moved(x: i32) -> i32 {\n    let y = x + 1;\n    let w = compute(y, 7);\n    let q = w.pow(2);\n    let z = y * 2;\n    z - 3 + q\n}\n";
        for v in views("rewritten", &[("a.rs", A_OLD), ("b.rs", b_old)], &[("a.rs", A_NEW), ("b.rs", b_new)]) {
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
                    for pl in p.start..p.end {
                        let n = rows.iter().filter(|r| r.peer == Some(pi) && r.pl == Some(pl)).count();
                        if n != 1 {
                            problems.push(format!("peer {pi} ({}) line {pl} x{n}", p.file));
                        }
                    }
                    let heads = rows.iter().filter(|r| r.peer == Some(pi) && r.k == super::Kind::PeerHead).count();
                    if heads != 1 {
                        problems.push(format!("peer {pi} ({}) {heads} headers", p.file));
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
