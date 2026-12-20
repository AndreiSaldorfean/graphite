//! A side-by-side view of one file pair, as the diff pane draws it.
//!
//! All line numbers are 0-based; ranges are half-open `[start, end)`.

/// A piece of a line: (text, diff class, syntax class). The diff class is
/// one of eq | del | ins | mov; the text has no line break.
pub type Seg = (String, &'static str, &'static str);

pub struct FileView {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub old_lines: Vec<Vec<Seg>>,
    pub new_lines: Vec<Vec<Seg>>,
    /// Consecutive aligned blocks covering both files top to bottom.
    pub blocks: Vec<Block>,
    pub annotations: Vec<Annotation>,
    /// The other ends of the moves in this file, shown next to `mov` blocks.
    pub peers: Vec<Peer>,
}

/// One aligned block.
///
/// * `eq`  – identical lines, `o` and `n` have the same length
/// * `ws`  – lines identical except for whitespace
/// * `chg` – changed lines; `o`/`n` may differ in length or be absent
/// * `mov` – lines git saw move (`--color-moved`); only one side is present
///   and `change` names the move, whose other end may be in another file
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub k: &'static str,
    pub o: Option<[usize; 2]>,
    pub n: Option<[usize; 2]>,
    pub change: Option<usize>,
    /// `mov` blocks: index into `FileView::peers`
    pub peer: Option<usize>,
}

/// The other end of a move, in this file or another one.
pub struct Peer {
    pub change: usize,
    /// The side of the view the peer is drawn on (the side the local `mov`
    /// block leaves empty): old for code moved in, new for code moved out.
    pub side: &'static str,
    pub file: String,
    /// The peer's line range in its own file.
    pub start: usize,
    pub end: usize,
    /// The peer's lines `start..end`.
    pub lines: Vec<Vec<Seg>>,
    /// Aligned rows `[local line, peer line]`.
    pub rows: Vec<[Option<usize>; 2]>,
    /// Lines of the local file covered by the move.
    pub local: [usize; 2],
    pub similarity: Option<f64>,
    /// the lines changed on the way (re-indented)
    pub modified: bool,
}

/// A label at the end of a line ("⇄ moved to cli.rs:3").
pub struct Annotation {
    /// old | new
    pub side: &'static str,
    pub line: usize,
    pub text: String,
}

/// Code tokens: identifier / number runs, whitespace runs, single other chars.
fn tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let class = |c: char| if c.is_alphanumeric() || c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 };
    let mut prev: Option<u8> = None;
    for (i, c) in s.char_indices() {
        let k = class(c);
        if prev.is_some_and(|p| p != k || k == 2) {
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

/// Char ranges `[from, to)` of a line.
pub type Spans = Vec<(usize, usize)>;

/// Char ranges of `a` and `b` that differ, token by token.
pub fn word_diff(a: &str, b: &str) -> (Spans, Spans) {
    use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};
    let (ta, tb) = (tokens(a), tokens(b));
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(20);
    let chars = |t: &[&str]| t.iter().map(|x| x.chars().count()).sum::<usize>();
    let (mut ra, mut rb) = (Vec::new(), Vec::new());
    for op in capture_diff_slices_deadline(Algorithm::Myers, &ta, &tb, Some(deadline)) {
        let (tag, oa, ob) = op.as_tag_tuple();
        if tag != DiffTag::Equal {
            let blank = |t: &[&str]| t.iter().all(|x| x.trim().is_empty());
            let (sa, sb) = (&ta[oa.clone()], &tb[ob.clone()]);
            if !blank(sa) {
                let from = chars(&ta[..oa.start]);
                ra.push((from, from + chars(sa)));
            }
            if !blank(sb) {
                let from = chars(&tb[..ob.start]);
                rb.push((from, from + chars(sb)));
            }
        }
    }
    (ra, rb)
}

/// Splits segments so the chars in `ranges` get `class` (the rest "eq").
pub fn tag(segs: &[Seg], ranges: &[(usize, usize)], class: &'static str) -> Vec<Seg> {
    let inside = |i: usize| ranges.iter().any(|&(a, b)| i >= a && i < b);
    let mut out: Vec<Seg> = Vec::new();
    let mut i = 0;
    for (text, _, syn) in segs {
        for ch in text.chars() {
            let c = if inside(i) { class } else { "eq" };
            match out.last_mut() {
                Some(last) if last.1 == c && last.2 == *syn => last.0.push(ch),
                _ => out.push((ch.to_string(), c, syn)),
            }
            i += 1;
        }
    }
    out
}
