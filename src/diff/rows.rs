//! Display rows for a `FileView`: aligned blocks expanded into one
//! row per screen line, the shorter side padded with filler.

use std::collections::HashSet;

use super::model::FileView;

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
        // lines of a move that its other end hasn't (added or removed on
        // the way) show as changes, still part of the move
        let alone: HashSet<usize> = peer.map(|p| view.peers[p].rows.iter().filter(|r| r[1].is_none()).filter_map(|r| r[0]).collect()).unwrap_or_default();
        for j in 0..len(b.o).max(len(b.n)) {
            let (o, n) = (line(b.o, j), line(b.n, j));
            let k = if o.or(n).is_some_and(|l| alone.contains(&l)) { Kind::Chg } else { k };
            rows.push(Row { o, n, k, block: i, change: b.change, peer });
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

    /// Commits `files` (path, text) as the whole tree; returns the commit.
    fn commit(dir: &std::path::Path, files: &[(&str, &str)]) -> String {
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["rm", "-rq", "--cached", "--ignore-unmatch", "."]);
        for e in fs::read_dir(dir).unwrap().flatten().filter(|e| e.file_name() != ".git") {
            fs::remove_file(e.path()).unwrap();
        }
        for (f, text) in files {
            fs::write(dir.join(f), text).unwrap();
        }
        git(&["add", "-A"]);
        git(&["commit", "-qm", "c", "--allow-empty"]);
        git(&["rev-parse", "HEAD"])
    }

    /// Views of `old` -> `new` (file name, content), from git.
    fn views(name: &str, old: &[(&str, &str)], new: &[(&str, &str)]) -> Vec<FileView> {
        let dir = std::env::temp_dir().join(format!("graphite-rows-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::process::Command::new("git").arg("init").arg("-q").arg(&dir).status().unwrap();
        let (a, b) = (commit(&dir, old), commit(&dir, new));
        let git = super::super::git::Git::new(&dir);
        let v = super::super::git::views(&git, &[&a, &b], None, &super::super::git::NewSide::Rev(b.clone())).unwrap();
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
        // (git counts a block as moved from 20 letters and digits on)
        let a_old = "fn one() {\n    let alpha = first_value(1);\n    let beta = second_value(2);\n    alpha + beta\n}\n\nfn keep() {\n    println!(\"keep\");\n}\n\nfn two() {\n    let gamma = third_value(3);\n    let delta = fourth_value(4);\n    gamma * delta\n}\n";
        let a_new = "fn keep() {\n    println!(\"keep\");\n}\n";
        let c_new = "fn two() {\n    let gamma = third_value(3);\n    let delta = fourth_value(4);\n    gamma * delta\n}\n\nfn one() {\n    let alpha = first_value(1);\n    let beta = second_value(2);\n    alpha + beta\n}\n";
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

    /// Lines of mov blocks on each side: (old, new).
    fn moved_lines(v: &FileView) -> (Vec<usize>, Vec<usize>) {
        let (mut o, mut n) = (Vec::new(), Vec::new());
        for b in v.blocks.iter().filter(|b| b.k == "mov") {
            o.extend(b.o.map_or(0..0, |r| r[0]..r[1]));
            n.extend(b.n.map_or(0..0, |r| r[0]..r[1]));
        }
        (o, n)
    }

    #[test]
    fn c_declarations_moved_to_a_header() {
        let decls: String = (0..12).map(|i| format!("EXTERN const char e_error_{i}[] INIT(= N_(\"E{i}: something went wrong\"));\n")).collect();
        let globals_old = format!("#pragma once\n\nEXTERN int global_busy INIT(= 0);\n\n{decls}\nEXTERN int other INIT(= 1);\n");
        let globals_new = "#pragma once\n\nEXTERN int global_busy INIT(= 0);\n\nEXTERN int other INIT(= 1);\n".to_string();
        let errors_new = format!("#pragma once\n\n#include \"nvim/macros_defs.h\"\n\n{decls}");
        let vs = views("decls", &[("globals.h", &globals_old)], &[("globals.h", &globals_new), ("errors.h", &errors_new)]);
        let errors = vs.iter().find(|v| v.new_path.as_deref() == Some("errors.h")).unwrap();
        assert_eq!(moved_lines(errors).1, (4..16).collect::<Vec<_>>(), "the declarations show as moved in");
        assert_eq!(errors.peers.len(), 1);
        let globals = vs.iter().find(|v| v.new_path.as_deref() == Some("globals.h")).unwrap();
        assert_eq!(moved_lines(globals).0, (4..16).collect::<Vec<_>>(), "and as moved out");
        for v in &vs {
            check(v);
        }
    }

    #[test]
    fn c_block_moved_within_a_function() {
        let old = "int f(struct state *s, int n)\n{\n  int total = 0;\n  if (s->ready) {\n    s->count += n;\n    total = compute_total(s, n);\n  }\n  log_state(s, \"after compute\");\n  release_buffers(s->buffers, s->nbuffers);\n  return total;\n}\n";
        // the if block moved below the two calls
        let new = "int f(struct state *s, int n)\n{\n  int total = 0;\n  log_state(s, \"after compute\");\n  release_buffers(s->buffers, s->nbuffers);\n  if (s->ready) {\n    s->count += n;\n    total = compute_total(s, n);\n  }\n  return total;\n}\n";
        let vs = views("within", &[("f.c", old)], &[("f.c", new)]);
        let v = &vs[0];
        let (o, n) = moved_lines(v);
        assert!(!o.is_empty() && !n.is_empty(), "the move shows at both ends: {:?}", v.blocks);
        assert_eq!(v.peers.len(), 2, "each end of a move within the file peeks at the other");
        for (pi, p) in v.peers.iter().enumerate() {
            let rows: Vec<Row> = build(v).into_iter().filter(|r| r.peer == Some(pi)).collect();
            assert!(!rows.is_empty());
            // the peer shows on the side its rows leave empty
            assert!(rows.iter().all(|r| if p.side == "new" { r.n.is_none() && r.o.is_some() } else { r.o.is_none() && r.n.is_some() }), "peer on {}: {rows:?}", p.side);
        }
        assert!(v.annotations.iter().any(|a| a.text.contains("moved to")), "labelled: {:?}", v.annotations.iter().map(|a| &a.text).collect::<Vec<_>>());
        check(v);
    }

    #[test]
    fn c_new_macro_fakes_no_moves() {
        let funcs: String = (0..6).map(|i| format!("void func_{i}(int a)\n{{\n  int x = a * {i};\n  call_something_{i}(x, a);\n  if (x > {i}) {{\n    report_{i}(x);\n  }}\n}}\n\n")).collect();
        let mac = "#define ADJUST(pp) \\\n  { \\\n    pos_T *posp = pp; \\\n    if (posp->lnum >= line1) { \\\n      posp->lnum += amount; \\\n    } \\\n  }\n\n";
        let old = format!("#include \"x.h\"\n\n{funcs}");
        let new = format!("#include \"x.h\"\n\n{mac}{funcs}");
        let vs = views("macro", &[("m.c", &old)], &[("m.c", &new)]);
        assert_eq!(moved_lines(&vs[0]), (vec![], vec![]), "nothing moved");
        check(&vs[0]);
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
            let Ok(views) = crate::diff::git::views(&git, &[&parent.to_string(), &id.to_string()], None, &crate::diff::git::NewSide::Rev(id.to_string())) else { continue };
            for v in views {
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
