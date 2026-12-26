//! How two versions of some lines differ: which lines pair up (by how
//! alike they are) and which words changed. Used by the line diff.

use super::model::Seg;

/// The line's syntax highlighting without its diff classes.
pub(crate) fn plain(segs: &[Seg]) -> Vec<Seg> {
    segs.iter().map(|s| (s.0.clone(), "eq", s.2)).collect()
}

/// Text without whitespace (moved code is often re-indented).
pub(crate) fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Code tokens: identifier / number runs, whitespace runs, single other chars.
pub(crate) fn tokens(s: &str) -> Vec<&str> {
    split_tokens(s, false)
}

/// [`tokens`], each whitespace character its own token with `fine`.
fn split_tokens(s: &str, fine: bool) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let class = |c: char| if c.is_alphanumeric() || c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 };
    let mut prev: Option<u8> = None;
    for (i, c) in s.char_indices() {
        let k = class(c);
        if prev.is_some_and(|p| p != k || k == 2 || (k == 1 && fine)) {
            out.push(&s[start..i]);
            start = i;
        }
        prev = Some(k);
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// How a run of words changed between two versions of a line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Word {
    /// only in the old line
    Del,
    /// only in the new line
    Ins,
    /// in both, different: replaced (marked on both sides)
    Rep,
}

/// Char range `[from, to)` of a line, and how it changed.
pub type WordRange = (usize, usize, Word);

/// Char ranges of `a` and `b` that differ, token by token, each with its
/// kind: a token run that has a
/// counterpart on the other side is `Rep` (on both sides); one that doesn't
/// is `Del` (old side) or `Ins` (new side). Whitespace-only runs are
/// ignored, and ranges don't start or end on whitespace.
#[cfg(test)]
pub fn word_ops(a: &str, b: &str) -> (Vec<WordRange>, Vec<WordRange>) {
    word_ops_with(a, b, false)
}

/// [`word_ops`] where whitespace counts too (the Diff tab, as VS Code
/// marks it): a space or tab added, removed or swapped is marked like a
/// word, one character at a time, so re-indented lines show what changed.
pub fn word_ops_exact(a: &str, b: &str) -> (Vec<WordRange>, Vec<WordRange>) {
    word_ops_with(a, b, true)
}

/// The parts of a name: `MACRO_NAME_V1` is MACRO _ NAME _ V1, `getHTTPPort`
/// is get HTTP Port.
fn name_parts(s: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut out = Vec::new();
    let mut start = 0;
    for i in 1..chars.len() {
        let (prev, (at, c)) = (chars[i - 1].1, chars[i]);
        let next_lower = chars.get(i + 1).is_some_and(|n| n.1.is_lowercase());
        if (prev == '_') != (c == '_') || (c.is_uppercase() && (prev.is_lowercase() || (prev.is_uppercase() && next_lower))) {
            out.push(&s[start..at]);
            start = at;
        }
    }
    out.push(&s[start..]);
    out
}

/// How many characters two names have in common at their start and at their
/// end, in whole parts (`_` alone doesn't count). Numbers have no parts.
fn shared_parts(a: &str, b: &str) -> (usize, usize) {
    if [a, b].iter().any(|s| s.starts_with(|c: char| c.is_ascii_digit())) {
        return (0, 0);
    }
    let (pa, pb) = (name_parts(a), name_parts(b));
    let count = |parts: &[&str]| if parts.iter().all(|p| p.starts_with('_')) { 0 } else { parts.iter().map(|p| p.chars().count()).sum() };
    let head = pa.iter().zip(&pb).take_while(|(x, y)| x == y).count();
    let left = pa.len().min(pb.len()) - head;
    let tail = pa.iter().rev().zip(pb.iter().rev()).take(left).take_while(|(x, y)| x == y).count();
    (count(&pa[..head]), count(&pa[pa.len() - tail..]))
}

fn word_ops_with(a: &str, b: &str, exact: bool) -> (Vec<WordRange>, Vec<WordRange>) {
    use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};
    let (ta, tb) = (split_tokens(a, exact), split_tokens(b, exact));
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(20);
    // ops as (tag, old tokens, new tokens), a delete right before an insert
    // at the same spot merged into a replace
    let mut ops: Vec<(DiffTag, std::ops::Range<usize>, std::ops::Range<usize>)> = Vec::new();
    for op in capture_diff_slices_deadline(Algorithm::Myers, &ta, &tb, Some(deadline)) {
        let (tag, oa, ob) = op.as_tag_tuple();
        match (ops.last_mut(), tag) {
            (Some(last), DiffTag::Insert) if last.0 == DiffTag::Delete && last.2.end == ob.start => {
                last.0 = DiffTag::Replace;
                last.2 = last.2.start..ob.end;
            }
            _ => ops.push((tag, oa, ob)),
        }
    }
    let chars = |t: &[&str]| t.iter().map(|x| x.chars().count()).sum::<usize>();
    // the run's char range without the whitespace at its ends; None if blank
    // (exact: the whole run, whitespace too)
    let range = |t: &[&str], r: &std::ops::Range<usize>| -> Option<(usize, usize)> {
        let run = &t[r.clone()];
        if exact {
            let from = chars(&t[..r.start]);
            return (!run.is_empty()).then(|| (from, from + chars(run)));
        }
        let first = run.iter().position(|x| !x.trim().is_empty())?;
        let last = run.iter().rposition(|x| !x.trim().is_empty())?;
        let from = chars(&t[..r.start + first]);
        Some((from, from + chars(&run[first..=last])))
    };
    let (mut ra, mut rb) = (Vec::new(), Vec::new());
    for (tag, oa, ob) in ops {
        let (wa, wb) = (range(&ta, &oa), range(&tb, &ob));
        match tag {
            DiffTag::Equal => {}
            DiffTag::Delete => ra.extend(wa.map(|(x, y)| (x, y, Word::Del))),
            DiffTag::Insert => rb.extend(wb.map(|(x, y)| (x, y, Word::Ins))),
            // a replace whose other side is only whitespace is a plain
            // removal or addition
            DiffTag::Replace => match (wa, wb) {
                (Some((x, y)), Some((u, v))) => {
                    // one name for another: only the parts of it that differ
                    let (head, tail) = if oa.len() == 1 && ob.len() == 1 { shared_parts(ta[oa.start], tb[ob.start]) } else { (0, 0) };
                    let (x, y, u, v) = (x + head, y - tail, u + head, v - tail);
                    match (x < y, u < v) {
                        (true, true) => {
                            ra.push((x, y, Word::Rep));
                            rb.push((u, v, Word::Rep));
                        }
                        (true, false) => ra.push((x, y, Word::Del)),
                        (false, _) => rb.push((u, v, Word::Ins)),
                    }
                }
                (Some((x, y)), None) => ra.push((x, y, Word::Del)),
                (None, Some((u, v))) => rb.push((u, v, Word::Ins)),
                (None, None) => {}
            },
        }
    }
    (ra, rb)
}

/// Splits segments so the chars of each range get its word class ("del",
/// "ins" or "rep"); the rest keep "eq". Syntax classes are kept.
pub fn tag_words(segs: &[Seg], ranges: &[WordRange]) -> Vec<Seg> {
    let class_at = |i: usize| {
        ranges.iter().find(|&&(a, b, _)| i >= a && i < b).map_or("eq", |r| match r.2 {
            Word::Del => "del",
            Word::Ins => "ins",
            Word::Rep => "rep",
        })
    };
    let mut out: Vec<Seg> = Vec::new();
    let mut i = 0;
    for (text, _, syn) in segs {
        for ch in text.chars() {
            let c = class_at(i);
            match out.last_mut() {
                Some(last) if last.1 == c && last.2 == *syn => last.0.push(ch),
                _ => out.push((ch.to_string(), c, syn)),
            }
            i += 1;
        }
    }
    out
}

/// Pairs the lines of two blocks by their text without whitespace: equal
/// runs pair up, a replaced run pairs line by line (the longer side's
/// leftovers alone).
pub fn pair_lines(old: &[String], new: &[String]) -> Vec<(Option<usize>, Option<usize>)> {
    use similar::{Algorithm, DiffTag, capture_diff_slices};
    let (a, b): (Vec<String>, Vec<String>) = (old.iter().map(|s| squash(s)).collect(), new.iter().map(|s| squash(s)).collect());
    let mut out = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, &a, &b) {
        let (tag, ra, rb) = op.as_tag_tuple();
        match tag {
            DiffTag::Equal | DiffTag::Replace => {
                let n = ra.len().max(rb.len());
                for i in 0..n {
                    let (x, y) = (ra.start + i, rb.start + i);
                    out.push(((x < ra.end).then_some(x), (y < rb.end).then_some(y)));
                }
            }
            DiffTag::Delete => out.extend(ra.map(|x| (Some(x), None))),
            DiffTag::Insert => out.extend(rb.map(|y| (None, Some(y)))),
        }
    }
    out
}

/// How alike two lines are, 0 to 1, ignoring whitespace: by characters
/// or by code tokens, whichever is higher (one replaced name in a short
/// line leaves few characters but most tokens alike).
pub(crate) fn likeness(a: &str, b: &str) -> f32 {
    let (sa, sb) = (squash(a), squash(b));
    if sa.is_empty() || sb.is_empty() {
        return 0.0;
    }
    let t = std::time::Duration::from_millis(5);
    let chars = similar::TextDiff::configure().timeout(t).diff_chars(&sa, &sb).ratio();
    let words = |s: &str| tokens(s).into_iter().filter(|x| !x.trim().is_empty()).map(str::to_string).collect::<Vec<_>>();
    let (ta, tb) = (words(a), words(b));
    let ops = similar::capture_diff_slices(similar::Algorithm::Myers, &ta, &tb);
    let same: usize = ops.iter().filter(|o| o.tag() == similar::DiffTag::Equal).map(|o| o.old_range().len()).sum();
    let tokens = 2.0 * same as f32 / (ta.len() + tb.len()) as f32;
    chars.max(tokens)
}

/// Lines alike enough to show as one line changed (else: one removed, one
/// added).
pub(crate) const ALIKE: f32 = 0.5;

/// Re-pairs runs of changed lines by how alike they are, keeping order:
/// `uint32_t limit = …; while (… < limit)` against `while (… < l->timeout)`
/// pairs the two `while` lines, not the first ones. Lines whose text is the
/// same (whitespace aside) are anchors and stay paired.
pub fn refine(rows: Vec<(Option<usize>, Option<usize>)>, old: &dyn Fn(usize) -> String, new: &dyn Fn(usize) -> String) -> Vec<(Option<usize>, Option<usize>)> {
    let same = |r: &(Option<usize>, Option<usize>)| matches!(r, (Some(a), Some(b)) if squash(&old(*a)) == squash(&new(*b)));
    let mut out = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        if same(&rows[i]) {
            out.push(rows[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < rows.len() && !same(&rows[i]) {
            i += 1;
        }
        let run = &rows[start..i];
        let a: Vec<usize> = run.iter().filter_map(|r| r.0).collect();
        let b: Vec<usize> = run.iter().filter_map(|r| r.1).collect();
        // one line each, or too big to compare every pair: keep git's pairing
        if a.is_empty() || b.is_empty() || (a.len() == 1 && b.len() == 1) || a.len() * b.len() > 2500 {
            out.extend_from_slice(run);
            continue;
        }
        let (ta, tb): (Vec<String>, Vec<String>) = (a.iter().map(|&x| old(x)).collect(), b.iter().map(|&y| new(y)).collect());
        let sim: Vec<Vec<f32>> = ta.iter().map(|x| tb.iter().map(|y| likeness(x, y)).collect()).collect();
        // best ordered matching of alike lines
        let (n, m) = (a.len(), b.len());
        let mut best = vec![vec![0.0f32; m + 1]; n + 1];
        for x in 1..=n {
            for y in 1..=m {
                let pair = if sim[x - 1][y - 1] >= ALIKE { best[x - 1][y - 1] + sim[x - 1][y - 1] } else { f32::MIN };
                best[x][y] = best[x - 1][y].max(best[x][y - 1]).max(pair);
            }
        }
        let mut picked = Vec::new();
        let (mut x, mut y) = (n, m);
        while x > 0 && y > 0 {
            if sim[x - 1][y - 1] >= ALIKE && best[x][y] == best[x - 1][y - 1] + sim[x - 1][y - 1] {
                picked.push((x - 1, y - 1));
                x -= 1;
                y -= 1;
            } else if best[x][y] == best[x - 1][y] {
                x -= 1;
            } else {
                y -= 1;
            }
        }
        picked.reverse();
        // lines between matches: alone, the old one first
        let (mut x, mut y) = (0, 0);
        for (px, py) in picked.into_iter().chain([(n, m)]) {
            out.extend((x..px).map(|k| (Some(a[k]), None)));
            out.extend((y..py).map(|k| (None, Some(b[k]))));
            if px < n && py < m {
                out.push((Some(a[px]), Some(b[py])));
            }
            (x, y) = (px + 1, py + 1);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_ops_tell_replaced_from_removed_and_added() {
        let w = |a: &str, b: &str| word_ops(a, b);
        assert_eq!(w("x ^ 0x1021u;", "x ^ CRC16_POLY;"), (vec![(4, 11, Word::Rep)], vec![(4, 14, Word::Rep)]));
        assert_eq!(w("static int f()", "int f()"), (vec![(0, 6, Word::Del)], vec![]));
        assert_eq!(w("function f()", "export function f()"), (vec![], vec![(0, 6, Word::Ins)]));
        assert_eq!(w("    return x;", "\treturn  x;"), (vec![], vec![]), "whitespace only: nothing");
        assert_eq!(w("a", "a"), (vec![], vec![]));
    }

    #[test]
    fn a_changed_name_marks_only_the_part_that_differs() {
        let part = |a: &str, b: &str| {
            let (old, new) = word_ops_exact(a, b);
            let cut = |s: &str, r: &[WordRange]| r.iter().map(|&(f, t, w)| (s.chars().skip(f).take(t - f).collect::<String>(), w)).collect::<Vec<_>>();
            (cut(a, &old), cut(b, &new))
        };
        let rep = |a: &str, b: &str| (vec![(a.to_string(), Word::Rep)], vec![(b.to_string(), Word::Rep)]);
        assert_eq!(part("if(MACRO_NAME_V1 == var)", "if(MACRO_NAME_V2 == var)"), rep("V1", "V2"));
        assert_eq!(part("old_port;", "new_port;"), rep("old", "new"));
        assert_eq!(part("getOldPort()", "getNewPort()"), rep("Old", "New"));
        assert_eq!(part("getHTTPPort()", "getUDPPort()"), rep("HTTP", "UDP"));
        assert_eq!(part("ENOSPC", "EOVERFLOW"), rep("ENOSPC", "EOVERFLOW"));
        assert_eq!(part("a_b", "c_d"), rep("a_b", "c_d"));
        assert_eq!(part("0x1021", "0x1022"), rep("0x1021", "0x1022"));
        assert_eq!(part("naïve_é1", "naïve_é2"), rep("é1", "é2"));
        // a part added or removed has no other form: green / red
        assert_eq!(part("count(p)", "count_all(p)"), (vec![], vec![("_all".into(), Word::Ins)]));
        assert_eq!(part("a_a", "a_a_a").0, vec![]);
    }

    #[test]
    fn exact_word_ops_mark_changed_whitespace() {
        let w = word_ops_exact;
        // re-indented: the four spaces added, nothing else
        let (old, new) = w("    int c;", "        int c;");
        assert!(old.is_empty());
        assert!(matches!(new[..], [(s, e, Word::Ins)] if e - s == 4 && e <= 8), "{new:?}");
        // a tab for four spaces: the tab replaced by the spaces
        assert_eq!(w("\tr->mem = mem;", "    r->mem = mem;"), (vec![(0, 1, Word::Rep)], vec![(0, 4, Word::Rep)]));
        let (_, new) = w("a = b", "a  = b");
        assert!(matches!(new[..], [(s, e, Word::Ins)] if e - s == 1 && (1..=3).contains(&s)), "{new:?}");
        // words still as before
        assert_eq!(w("x ^ 0x1021u;", "x ^ CRC16_POLY;"), (vec![(4, 11, Word::Rep)], vec![(4, 14, Word::Rep)]));
    }

    #[test]
    fn tag_words_keeps_syntax_classes() {
        let segs: Vec<Seg> = vec![("x ^ ".into(), "mov", "var"), ("0x1021u".into(), "mov", "num"), (";".into(), "mov", "")];
        let t = tag_words(&segs, &[(4, 11, Word::Rep)]);
        assert_eq!(t.iter().map(|s| (s.0.as_str(), s.1, s.2)).collect::<Vec<_>>(), [("x ^ ", "eq", "var"), ("0x1021u", "rep", "num"), (";", "eq", "")]);
    }
}
