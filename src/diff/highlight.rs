//! Syntax colours, from tree-sitter, for whole files: a line's colours can
//! depend on code far above it (a comment's start, a struct's name), so
//! each side is parsed in one piece. What it can't place it leaves
//! uncoloured. What changed and what moved is found on lines (see
//! `analysis`).

use super::model::{FileView, Seg};

/// Longer files (generated code, mostly) stay plain: colouring them would
/// hold the diff up.
const MAX_BYTES: usize = 4 * 1024 * 1024;

/// Colours both sides of a file's diff, under the diff marks its lines
/// already carry.
pub fn file(v: &mut FileView) {
    for (path, lines) in [(&v.old_path, &mut v.old_lines), (&v.new_path, &mut v.new_lines)] {
        let Some(path) = path.as_deref().filter(|p| language(p).is_some()) else { continue };
        if lines.iter().flatten().map(|s| s.0.len()).sum::<usize>() > MAX_BYTES {
            continue;
        }
        let text = lines.iter().map(|l| l.iter().map(|s| s.0.as_str()).collect::<String>()).collect::<Vec<_>>().join("\n");
        for (line, colours) in lines.iter_mut().zip(self::lines(path, &text)) {
            *line = under(line, &colours);
        }
    }
}

/// `marked`'s segments with the syntax classes of `colours` (the same
/// text) under them; `marked` as it is if the texts differ.
fn under(marked: &[Seg], colours: &[Seg]) -> Vec<Seg> {
    if !marked.iter().flat_map(|s| s.0.bytes()).eq(colours.iter().flat_map(|s| s.0.bytes())) {
        return marked.to_vec();
    }
    let mut out: Vec<Seg> = Vec::new();
    let mut syntax = colours.iter().filter(|s| !s.0.is_empty());
    // what's left of the colour segment being laid down
    let (mut left, mut class) = (0, "");
    for (text, diff, _) in marked {
        let mut rest = text.as_str();
        while !rest.is_empty() {
            if left == 0 {
                let Some(s) = syntax.next() else { break };
                (left, class) = (s.0.len(), s.2);
            }
            let (piece, after) = rest.split_at(left.min(rest.len()));
            match out.last_mut() {
                Some(last) if last.1 == *diff && last.2 == class => last.0.push_str(piece),
                _ => out.push((piece.to_string(), diff, class)),
            }
            left -= piece.len();
            rest = after;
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
    fn colours_go_under_the_diff_marks() {
        let s = |t: &str, d: &'static str, c: &'static str| (t.to_string(), d, c);
        let marked = [s("if (é", "eq", ""), s("_V1", "rep", ""), s(")", "eq", "")];
        let colours = [s("if", "eq", "ctl"), s(" (", "eq", ""), s("é_V1", "eq", "var"), s(")", "eq", "")];
        assert_eq!(under(&marked, &colours), [s("if", "eq", "ctl"), s(" (", "eq", ""), s("é", "eq", "var"), s("_V1", "rep", "var"), s(")", "eq", "")]);
        assert_eq!(under(&marked, &[s("other", "eq", "var")]), marked);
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
