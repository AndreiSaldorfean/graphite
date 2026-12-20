//! Syntax highlighting with tree-sitter: each line of a file as spans of
//! text and a short syntax class ("kw", "fn", "str", ... or "" for plain).
//! Languages without a grammar here come out plain.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use streaming_iterator::StreamingIterator;
use tree_sitter::{Language, Parser, Query, QueryCursor};

struct Lang {
    name: &'static str,
    exts: &'static [&'static str],
    language: fn() -> Language,
    /// node kinds highlighted as one token (string literals etc.)
    atomic: &'static [&'static str],
    /// highlight queries, most specific first (concatenated)
    highlights: &'static [&'static str],
}

const JS_ATOMIC: &[&str] = &["string", "template_string", "regex"];

static LANGS: &[Lang] = &[
    Lang {
        name: "rust",
        exts: &["rs"],
        language: || tree_sitter_rust::LANGUAGE.into(),
        atomic: &["string_literal", "raw_string_literal", "char_literal"],
        highlights: &[tree_sitter_rust::HIGHLIGHTS_QUERY],
    },
    Lang { name: "python", exts: &["py", "pyi"], language: || tree_sitter_python::LANGUAGE.into(), atomic: &["string"], highlights: &[tree_sitter_python::HIGHLIGHTS_QUERY] },
    Lang {
        name: "javascript",
        exts: &["js", "mjs", "cjs", "jsx"],
        language: || tree_sitter_javascript::LANGUAGE.into(),
        atomic: JS_ATOMIC,
        highlights: &[tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_javascript::JSX_HIGHLIGHT_QUERY],
    },
    Lang {
        name: "typescript",
        exts: &["ts", "mts", "cts"],
        language: || tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        atomic: JS_ATOMIC,
        highlights: &[tree_sitter_typescript::HIGHLIGHTS_QUERY, tree_sitter_javascript::HIGHLIGHT_QUERY],
    },
    Lang {
        name: "tsx",
        exts: &["tsx"],
        language: || tree_sitter_typescript::LANGUAGE_TSX.into(),
        atomic: JS_ATOMIC,
        highlights: &[tree_sitter_typescript::HIGHLIGHTS_QUERY, tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_javascript::JSX_HIGHLIGHT_QUERY],
    },
    Lang {
        name: "go",
        exts: &["go"],
        language: || tree_sitter_go::LANGUAGE.into(),
        atomic: &["interpreted_string_literal", "raw_string_literal", "rune_literal"],
        highlights: &[tree_sitter_go::HIGHLIGHTS_QUERY],
    },
    Lang { name: "c", exts: &["c", "h"], language: || tree_sitter_c::LANGUAGE.into(), atomic: &["string_literal", "char_literal", "system_lib_string"], highlights: &[tree_sitter_c::HIGHLIGHT_QUERY] },
    Lang { name: "java", exts: &["java"], language: || tree_sitter_java::LANGUAGE.into(), atomic: &["string_literal", "character_literal"], highlights: &[tree_sitter_java::HIGHLIGHTS_QUERY] },
];

fn lang_for(path: &str) -> Option<&'static Lang> {
    let ext = Path::new(path).extension()?.to_str()?;
    LANGS.iter().find(|l| l.exts.contains(&ext))
}

/// One line: (text, syntax class) spans, without the line break.
pub type Line = Vec<(String, &'static str)>;

/// The lines of `text` (split on '\n', a trailing '\r' dropped), highlighted
/// for `path`'s language.
pub fn highlight(path: &str, text: &str) -> Vec<Line> {
    let tokens = lang_for(path).and_then(|l| tokens(l, text)).unwrap_or_default();
    let mut out = Vec::new();
    let mut t = 0;
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let end = pos + line.len();
        let body = pos + line.trim_end_matches(['\n', '\r']).len();
        let mut spans: Line = Vec::new();
        let mut at = pos;
        let mut push = |s: usize, e: usize, class: &'static str| {
            if s < e {
                match spans.last_mut() {
                    Some(last) if last.1 == class => last.0.push_str(&text[s..e]),
                    _ => spans.push((text[s..e].to_string(), class)),
                }
            }
        };
        while t < tokens.len() && tokens[t].0 < body {
            let (s, e, class) = tokens[t];
            let (s, e) = (s.max(at), e.min(body));
            push(at, s, "");
            push(s, e, class);
            at = at.max(e);
            if tokens[t].1 > body {
                break; // continues on the next line
            }
            t += 1;
        }
        push(at, body, "");
        out.push(spans);
        pos = end;
    }
    out
}

/// Leaf tokens `(start, end, class)` of `text`, in order.
fn tokens(l: &'static Lang, text: &str) -> Option<Vec<(usize, usize, &'static str)>> {
    let mut parser = Parser::new();
    parser.set_language(&(l.language)()).ok()?;
    let tree = parser.parse(text, None)?;
    let mut toks: Vec<(usize, usize, &'static str)> = Vec::new();
    let mut cursor = tree.walk();
    'walk: loop {
        let node = cursor.node();
        let kind = node.kind();
        let leaf = node.child_count() == 0 || kind.contains("comment") || l.atomic.contains(&kind);
        if leaf && node.end_byte() > node.start_byte() {
            toks.push((node.start_byte(), node.end_byte(), kind_class(kind)));
        }
        if !leaf && cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    let Some(hl) = highlighter(l) else { return Some(toks) };
    // like tree-sitter-highlight: the innermost captured node wins, then the
    // specific class over the generic one, then the pattern order
    let names = hl.query.capture_names();
    let mut best = vec![(usize::MAX, u8::MAX, usize::MAX); toks.len()];
    let mut qc = QueryCursor::new();
    let mut matches = qc.matches(&hl.query, tree.root_node(), text.as_bytes());
    while let Some(m) = matches.next() {
        for cap in m.captures {
            let (s, e) = (cap.node.start_byte(), cap.node.end_byte());
            let word = &text[s..e];
            let mut class = syntax_class(names[cap.index as usize], word);
            if class.is_empty() {
                continue;
            }
            if matches!(class, "bi" | "const") && word.starts_with(|c: char| c.is_ascii_digit()) {
                class = "num";
            }
            if class == "var" && matches!(word, "self" | "this" | "cls" | "super") {
                class = "bi";
            }
            let order = if hl.last_wins { usize::MAX - m.pattern_index } else { m.pattern_index };
            let generic = match class {
                "var" => 2,
                "prop" => 1,
                _ => 0,
            };
            let key = (e - s, generic, order);
            let mut i = toks.partition_point(|t| t.0 < s);
            while i < toks.len() && toks[i].1 <= e {
                if key < best[i] {
                    best[i] = key;
                    toks[i].2 = class;
                }
                i += 1;
            }
        }
    }
    Some(toks)
}

struct Highlighter {
    query: Query,
    /// the query opens with a catch-all `(identifier) @variable`: it was
    /// written for "later patterns override earlier ones"
    last_wins: bool,
}

/// Compiled queries by language (None: the query doesn't compile).
type Cache = Mutex<HashMap<&'static str, Option<Arc<Highlighter>>>>;

fn highlighter(l: &'static Lang) -> Option<Arc<Highlighter>> {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    cache
        .entry(l.name)
        .or_insert_with(|| {
            let lang = (l.language)();
            let full = l.highlights.concat();
            let (query, used) = match Query::new(&lang, &full) {
                Ok(q) => (q, full),
                Err(_) => {
                    let first = l.highlights.first()?.to_string();
                    (Query::new(&lang, &first).ok()?, first)
                }
            };
            let n = query.pattern_count();
            let last_wins = (0..n.min(6)).any(|i| {
                let a = query.start_byte_for_pattern(i);
                let b = if i + 1 < n { query.start_byte_for_pattern(i + 1) } else { used.len() };
                let text = &used[a..b];
                text.matches('@').count() == 1 && text.contains("@variable") && !text.contains('#')
            });
            Some(Arc::new(Highlighter { query, last_wins }))
        })
        .clone()
}

/// A highlight capture name (and the token's text) as a short class, split
/// the way VS Code themes split scopes.
fn syntax_class(capture: &str, text: &str) -> &'static str {
    const CONTROL: &[&str] = &[
        "if", "else", "elif", "for", "while", "loop", "do", "return", "break", "continue", "match", "switch", "case", "default", "yield", "await", "try", "catch", "except", "finally", "throw", "raise", "goto", "with", "in",
        "select", "defer", "go", "fallthrough", "pass", "import", "from", "export", "use", "#include", "#define", "#if", "#ifdef", "#ifndef", "#else", "#elif", "#endif", "#pragma", "#undef",
    ];
    let is = |p: &str| capture == p || (capture.starts_with(p) && capture.as_bytes().get(p.len()) == Some(&b'.'));
    if is("comment") {
        "com"
    } else if is("string.escape") || is("escape") {
        "esc"
    } else if is("string") || is("character") {
        "str"
    } else if is("number") || is("float") || is("constant.numeric") {
        "num"
    } else if is("constant.builtin") || is("boolean") || is("variable.builtin") {
        "bi"
    } else if is("constant") {
        "const"
    } else if is("function.macro") || is("macro") {
        "mac"
    } else if is("function") || is("method") {
        "fn"
    } else if is("type") || is("constructor") || is("class") || is("interface") || is("module") || is("namespace") {
        "ty"
    } else if is("variable.parameter") || is("parameter") {
        "par"
    } else if is("variable.member") || is("property") || is("field") {
        "prop"
    } else if is("variable") {
        "var"
    } else if is("keyword") || is("conditional") || is("repeat") || is("exception") || is("include") {
        if CONTROL.contains(&text) || is("conditional") || is("repeat") || is("exception") { "ctl" } else { "kw" }
    } else if is("storage") || is("tag") {
        "kw"
    } else if is("operator") {
        "op"
    } else if is("punctuation") || is("delimiter") {
        "punc"
    } else if is("attribute") || is("decorator") {
        "attr"
    } else if is("label") {
        "lbl"
    } else {
        ""
    }
}

/// The class of a token no query pattern captured, from its node kind.
fn kind_class(kind: &str) -> &'static str {
    match kind {
        "identifier" => "var",
        "field_identifier" | "property_identifier" | "shorthand_property_identifier" => "prop",
        "type_identifier" | "primitive_type" | "predefined_type" | "builtin_type" | "sized_type_specifier" => "ty",
        "true" | "false" | "null" | "nil" | "None" | "True" | "False" | "undefined" | "self" | "this" => "bi",
        k if k.contains("comment") => "com",
        k if k.contains("string") || k.contains("char_literal") || k.contains("rune") => "str",
        k if k.contains("integer") || k.contains("float") || k.contains("number") || k == "int_literal" => "num",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_keep_their_text() {
        let text = "fn main() {\n    /* a\n  b */ let s = \"x\";\r\n}";
        let lines = highlight("m.rs", text);
        let joined: Vec<String> = lines.iter().map(|l| l.iter().map(|s| s.0.as_str()).collect()).collect();
        assert_eq!(joined, ["fn main() {", "    /* a", "  b */ let s = \"x\";", "}"]);
        assert!(lines[0].iter().any(|s| s.0 == "fn" && s.1 == "kw"), "{:?}", lines[0]);
        assert!(lines[2].iter().any(|s| s.1 == "com"), "the comment's second line: {:?}", lines[2]);
        assert!(lines[2].iter().any(|s| s.0 == "\"x\"" && s.1 == "str"), "{:?}", lines[2]);
    }

    #[test]
    fn unknown_languages_are_plain() {
        assert_eq!(highlight("notes.txt", "a\nb\n"), [vec![("a".to_string(), "")], vec![("b".to_string(), "")]]);
    }
}
