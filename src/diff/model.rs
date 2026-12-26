//! A side-by-side view of one file pair, as the diff pane draws it.
//!
//! All line numbers are 0-based; ranges are half-open `[start, end)`.

/// A piece of a line: (text, diff class, syntax class). The diff class is
/// one of eq | del | ins | mov; the text has no line break.
pub type Seg = (String, &'static str, &'static str);

pub struct FileView {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    /// added | deleted | renamed | modified
    pub status: &'static str,
    /// the language its syntax colours come from, if any
    pub language: Option<&'static str>,
    pub old_lines: Vec<Vec<Seg>>,
    pub new_lines: Vec<Vec<Seg>>,
    /// Consecutive aligned blocks covering both files top to bottom.
    pub blocks: Vec<Block>,
    pub annotations: Vec<Annotation>,
    /// Git's no-final-newline marker on each side.
    pub no_lf: [bool; 2],
    /// Each side's lines that end in a carriage return (CRLF), by line.
    pub cr: [Vec<bool>; 2],
}

/// One aligned block.
///
/// * `eq`  – identical lines, `o` and `n` have the same length
/// * `ws`  – lines identical except for whitespace
/// * `chg` – changed lines; `o`/`n` may differ in length or be absent
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub k: &'static str,
    pub o: Option<[usize; 2]>,
    pub n: Option<[usize; 2]>,
    pub change: Option<usize>,
}

/// A label at the end of a line.
pub struct Annotation {
    /// old | new
    pub side: &'static str,
    pub line: usize,
    pub text: String,
}
