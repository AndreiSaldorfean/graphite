//! The merge editor: a 3-way merge of a conflicted file (base, current =
//! ours, incoming = theirs), shown like VS Code's merge editor.

pub mod editor;
mod refactorings;

use std::ops::Range;

use similar::{Algorithm, DiffOp, capture_diff_slices};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkKind {
    /// the same in all three
    Stable,
    /// changed on the current side only
    Current,
    /// changed on the incoming side only
    Incoming,
    /// changed the same way on both sides
    Same,
    /// changed differently on both sides
    Conflict,
}

/// A stretch of the file: the matching line ranges in base, current and
/// incoming.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub kind: ChunkKind,
    pub base: Range<usize>,
    pub current: Range<usize>,
    pub incoming: Range<usize>,
}

/// A changed stretch of one side against base.
struct Hunk {
    base: Range<usize>,
    side: Range<usize>,
}

fn hunks(base: &[String], side: &[String]) -> Vec<Hunk> {
    let mut out: Vec<Hunk> = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, base, side) {
        if let DiffOp::Equal { .. } = op {
            continue;
        }
        let (b, s) = (op.old_range(), op.new_range());
        match out.last_mut() {
            Some(h) if h.base.end == b.start && h.side.end == s.start => {
                h.base.end = b.end;
                h.side.end = s.end;
            }
            _ => out.push(Hunk { base: b, side: s }),
        }
    }
    out
}

/// diff3: splits the file into stable stretches and changes, marking where
/// both sides changed the same lines differently.
pub fn diff3(base: &[String], current: &[String], incoming: &[String]) -> Vec<Chunk> {
    let (hc, hi) = (hunks(base, current), hunks(base, incoming));
    let (mut ic, mut ii) = (0, 0);
    // outside of hunks, a side's line = base line + delta
    let (mut dc, mut di) = (0isize, 0isize);
    let at = |b: usize, d: isize| (b as isize + d) as usize;
    let mut out = Vec::new();
    let mut pos = 0;
    while ic < hc.len() || ii < hi.len() {
        let start = hc.get(ic).map(|h| h.base.start).into_iter().chain(hi.get(ii).map(|h| h.base.start)).min().unwrap_or(pos);
        if pos < start {
            out.push(Chunk { kind: ChunkKind::Stable, base: pos..start, current: at(pos, dc)..at(start, dc), incoming: at(pos, di)..at(start, di) });
        }
        // the group: hunks of either side overlapping or touching it
        let mut end = start;
        let (c0, i0, dc0, di0) = (ic, ii, dc, di);
        loop {
            let mut grew = false;
            while let Some(h) = hc.get(ic).filter(|h| h.base.start <= end) {
                end = end.max(h.base.end);
                dc += h.side.len() as isize - h.base.len() as isize;
                ic += 1;
                grew = true;
            }
            while let Some(h) = hi.get(ii).filter(|h| h.base.start <= end) {
                end = end.max(h.base.end);
                di += h.side.len() as isize - h.base.len() as isize;
                ii += 1;
                grew = true;
            }
            if !grew {
                break;
            }
        }
        let cr = at(start, dc0)..at(end, dc);
        let ir = at(start, di0)..at(end, di);
        let kind = match (ic > c0, ii > i0) {
            (true, false) => ChunkKind::Current,
            (false, true) => ChunkKind::Incoming,
            _ if current[cr.clone()] == incoming[ir.clone()] => ChunkKind::Same,
            _ => ChunkKind::Conflict,
        };
        out.push(Chunk { kind, base: start..end, current: cr, incoming: ir });
        pos = end;
    }
    if pos < base.len() {
        out.push(Chunk { kind: ChunkKind::Stable, base: pos..base.len(), current: at(pos, dc)..current.len(), incoming: at(pos, di)..incoming.len() });
    }
    out
}

/// A conflict as git writes it into the file:
/// `<<<<<<< ours`, current lines, [`||||||| base`, base lines],
/// `=======`, incoming lines, `>>>>>>> theirs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    /// from the `<<<<<<<` line to after the `>>>>>>>` line
    pub lines: Range<usize>,
    pub current: Range<usize>,
    pub base: Option<Range<usize>>,
    pub incoming: Range<usize>,
}

fn marker(line: &str, c: char) -> bool {
    let n = line.chars().take_while(|&x| x == c).count();
    n == 7 && line[7..].chars().next().is_none_or(|x| x == ' ' || x == '\t' || x == '\r')
}

/// The conflict regions in a file's lines (incomplete ones are skipped).
pub fn regions(lines: &[String]) -> Vec<Region> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if !marker(&lines[i], '<') {
            i += 1;
            continue;
        }
        let start = i;
        let (mut base_at, mut mid, mut end) = (None, None, None);
        let mut j = i + 1;
        while j < lines.len() {
            let l = &lines[j];
            if marker(l, '<') {
                break; // a new conflict starts: this one is broken
            } else if mid.is_none() && base_at.is_none() && marker(l, '|') {
                base_at = Some(j);
            } else if mid.is_none() && marker(l, '=') {
                mid = Some(j);
            } else if mid.is_some() && marker(l, '>') {
                end = Some(j);
                break;
            }
            j += 1;
        }
        match (mid, end) {
            (Some(m), Some(e)) => {
                out.push(Region {
                    lines: start..e + 1,
                    current: start + 1..base_at.unwrap_or(m),
                    base: base_at.map(|b| b + 1..m),
                    incoming: m + 1..e,
                });
                i = e + 1;
            }
            _ => i = j.max(start + 1),
        }
    }
    out
}

/// How to resolve a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Take {
    Current,
    Incoming,
    /// current, then incoming
    Both,
    /// incoming, then current
    BothIncomingFirst,
    Base,
}

/// The lines a region becomes.
pub fn resolve(lines: &[String], r: &Region, take: Take) -> Vec<String> {
    let part = |range: &Range<usize>| lines[range.clone()].to_vec();
    match take {
        Take::Current => part(&r.current),
        Take::Incoming => part(&r.incoming),
        Take::Both => [part(&r.current), part(&r.incoming)].concat(),
        Take::BothIncomingFirst => [part(&r.incoming), part(&r.current)].concat(),
        Take::Base => r.base.as_ref().map(part).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(s: &str) -> Vec<String> {
        s.split_terminator('\n').map(String::from).collect()
    }

    #[test]
    fn diff3_chunks() {
        let base = l("a\nb\nc\nd\ne\nf\n");
        let cur = l("a\nB1\nc\nd\ne\nF\n");
        let inc = l("a\nB2\nc\nD\ne\nf\n");
        let kinds: Vec<_> = diff3(&base, &cur, &inc).iter().map(|c| (c.kind, c.base.clone(), c.current.clone(), c.incoming.clone())).collect();
        assert_eq!(
            kinds,
            [
                (ChunkKind::Stable, 0..1, 0..1, 0..1),
                (ChunkKind::Conflict, 1..2, 1..2, 1..2),
                (ChunkKind::Stable, 2..3, 2..3, 2..3),
                (ChunkKind::Incoming, 3..4, 3..4, 3..4),
                (ChunkKind::Stable, 4..5, 4..5, 4..5),
                (ChunkKind::Current, 5..6, 5..6, 5..6),
            ]
        );
        // changes on adjacent lines conflict, as in git
        let adj = diff3(&base, &l("a\nb\nc\nd\nE\nf\n"), &l("a\nb\nc\nD\ne\nf\n"));
        assert_eq!(adj[1].kind, ChunkKind::Conflict);
        // same change on both sides; insertions shift later lines
        let cur = l("a\nX\nY\nb\nc\nd\ne\n");
        let inc = l("a\nX\nY\nb\nc\ne\n");
        let ch = diff3(&base, &cur, &inc);
        assert_eq!(ch[1].kind, ChunkKind::Same);
        assert_eq!(ch[1].current, 1..3);
        let last = ch.iter().find(|c| c.kind == ChunkKind::Incoming).unwrap();
        assert_eq!((last.base.clone(), last.current.clone(), last.incoming.clone()), (3..4, 5..6, 5..5));
    }

    #[test]
    fn markers() {
        let f = l("x\n<<<<<<< HEAD\nours\n||||||| base\nold\n=======\ntheirs\nmore\n>>>>>>> feature\ny\n<<<<<<< HEAD\nonly\n=======\n>>>>>>> b\n");
        let r = regions(&f);
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].lines.clone(), r[0].current.clone(), r[0].base.clone(), r[0].incoming.clone()), (1..9, 2..3, Some(4..5), 6..8));
        assert_eq!(resolve(&f, &r[0], Take::Both), l("ours\ntheirs\nmore\n"));
        assert_eq!(resolve(&f, &r[0], Take::Base), l("old\n"));
        assert_eq!(resolve(&f, &r[1], Take::Incoming), Vec::<String>::new());
        // not markers: wrong length, or text glued on
        assert!(regions(&l("<<<<<<<< x\n=======\n>>>>>>>\n")).is_empty());
        assert!(regions(&l("<<<<<<<x\n=======\n>>>>>>>\n")).is_empty());
    }
}
