//! Syntax colours, from tree-sitter, for the code that changed. Only a
//! hunk's own lines are parsed, never a whole file: unchanged lines stay
//! plain. Tree-sitter copes with a fragment (an `if` without its
//! function, half a struct): what it can't place it leaves uncoloured.
//! What changed and what moved is found on lines (see `analysis`).

use super::model::{FileView, Seg};

/// Colours the changed lines of a file's diff: each run of changed lines
/// on each side is parsed on its own, and its colours laid under the diff
/// marks the lines already carry.
pub fn hunks(v: &mut FileView) {
    for side in [0, 1] {
        let Some(path) = (if side == 0 { v.old_path.clone() } else { v.new_path.clone() }) else { continue };
        if language(&path).is_none() {
            continue;
        }
        let runs = changed_runs(v, side);
        let lines = if side == 0 { &mut v.old_lines } else { &mut v.new_lines };
        for [from, to] in runs {
            let to = to.min(lines.len());
            if from >= to {
                continue;
            }
            let text: String = lines[from..to].iter().map(|l| l.iter().map(|s| s.0.as_str()).collect::<String>()).collect::<Vec<_>>().join("\n");
            for (line, colours) in lines[from..to].iter_mut().zip(self::lines(&path, &text)) {
                *line = under(line, &colours);
            }
        }
    }
}

/// The runs of changed lines of a side (0 old, 1 new) of a file's diff:
/// its hunks, as that side has them (0-based, end exclusive).
pub fn changed_runs(v: &FileView, side: usize) -> Vec<[usize; 2]> {
    let mut runs: Vec<[usize; 2]> = Vec::new();
    for b in v.blocks.iter().filter(|b| b.k != "eq") {
        if let Some(r) = if side == 0 { b.o } else { b.n } {
            match runs.last_mut() {
                Some(last) if last[1] == r[0] => last[1] = r[1],
                _ => runs.push(r),
            }
        }
    }
    runs
}

/// `marked`'s segments with the syntax classes of `colours` (the same
/// text) under them; `marked` as it is if the texts differ.
fn under(marked: &[Seg], colours: &[Seg]) -> Vec<Seg> {
    let text = |l: &[Seg]| l.iter().map(|s| s.0.as_str()).collect::<String>();
    if text(marked) != text(colours) {
        return marked.to_vec();
    }
    // byte offsets where either side starts a segment
    let full = text(marked);
    let mut cuts: Vec<usize> = vec![full.len()];
    for l in [marked, colours] {
        let mut at = 0;
        for s in l {
            cuts.push(at);
            at += s.0.len();
        }
    }
    cuts.sort_unstable();
    cuts.dedup();
    let class_at = |l: &[Seg], pos: usize, pick: fn(&Seg) -> &'static str| {
        let mut start = 0;
        for s in l {
            if pos < start + s.0.len() {
                return pick(s);
            }
            start += s.0.len();
        }
        ""
    };
    let mut out: Vec<Seg> = Vec::new();
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if a == b {
            continue;
        }
        let (diff, syn) = (class_at(marked, a, |s| s.1), class_at(colours, a, |s| s.2));
        match out.last_mut() {
            Some(last) if last.1 == diff && last.2 == syn => last.0.push_str(&full[a..b]),
            _ => out.push((full[a..b].to_string(), diff, syn)),
        }
    }
    out
}

/// The highlighted lines of `text` (its language from `path`), one entry
/// per line, every segment unchanged ("eq"); no line terminators.
pub fn lines(path: &str, text: &str) -> Vec<Vec<Seg>> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Vec<Seg>> = crate::syntax::highlight(path, text).into_iter().map(|l| l.into_iter().map(|(t, syn)| (t, "eq", syn)).collect()).collect();
    // a text that ends in a line break: its last (empty) line too, as the
    // split that counts lines has it
    let count = text.split('\n').count() - usize::from(text.ends_with('\n'));
    out.resize_with(count, Vec::new);
    out
}

/// The language tree-sitter highlights `path` as, if any.
pub fn language(path: &str) -> Option<&'static str> {
    crate::syntax::language(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(l: &[Seg]) -> String {
        l.iter().map(|s| s.0.as_str()).collect()
    }

    #[test]
    fn one_entry_per_line_with_colours() {
        let src = "int f(void)\n{\n\n    return 1;\r\n}\n";
        let l = lines("a.c", src);
        assert_eq!(l.iter().map(|l| text(l)).collect::<Vec<_>>(), ["int f(void)", "{", "", "    return 1;", "}"]);
        assert!(l.iter().flatten().all(|s| s.1 == "eq"));
        assert!(l[0].iter().any(|s| !s.2.is_empty()), "C is highlighted: {:?}", l[0]);
        // unknown languages: plain text, same lines
        assert_eq!(lines("notes.zzz", "a\nb").len(), 2);
    }
}
