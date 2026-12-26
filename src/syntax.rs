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
    /// node kinds that are named definitions (functions, types…)
    entities: &'static [&'static str],
}

const JS_ATOMIC: &[&str] = &["string", "template_string", "regex"];
const JS_ENTITIES: &[&str] = &[
    "function_declaration",
    "generator_function_declaration",
    "class_declaration",
    "abstract_class_declaration",
    "method_definition",
    "variable_declarator",
    "interface_declaration",
    "type_alias_declaration",
    "enum_declaration",
    "internal_module",
];

static LANGS: &[Lang] = &[
    Lang {
        name: "rust",
        exts: &["rs"],
        language: || tree_sitter_rust::LANGUAGE.into(),
        atomic: &["string_literal", "raw_string_literal", "char_literal"],
        highlights: &[tree_sitter_rust::HIGHLIGHTS_QUERY], entities: &["function_item", "function_signature_item", "struct_item", "enum_item", "union_item", "trait_item", "impl_item", "mod_item", "macro_definition", "const_item", "static_item", "type_item"] },
    Lang { name: "python", exts: &["py", "pyi"], language: || tree_sitter_python::LANGUAGE.into(), atomic: &["string"], highlights: &[tree_sitter_python::HIGHLIGHTS_QUERY], entities: &["function_definition", "class_definition"] },
    Lang {
        name: "javascript",
        exts: &["js", "mjs", "cjs", "jsx"],
        language: || tree_sitter_javascript::LANGUAGE.into(),
        atomic: JS_ATOMIC,
        highlights: &[tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_javascript::JSX_HIGHLIGHT_QUERY], entities: JS_ENTITIES },
    Lang {
        name: "typescript",
        exts: &["ts", "mts", "cts"],
        language: || tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        atomic: JS_ATOMIC,
        highlights: &[tree_sitter_typescript::HIGHLIGHTS_QUERY, tree_sitter_javascript::HIGHLIGHT_QUERY], entities: JS_ENTITIES },
    Lang {
        name: "tsx",
        exts: &["tsx"],
        language: || tree_sitter_typescript::LANGUAGE_TSX.into(),
        atomic: JS_ATOMIC,
        highlights: &[tree_sitter_typescript::HIGHLIGHTS_QUERY, tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_javascript::JSX_HIGHLIGHT_QUERY], entities: JS_ENTITIES },
    Lang {
        name: "go",
        exts: &["go"],
        language: || tree_sitter_go::LANGUAGE.into(),
        atomic: &["interpreted_string_literal", "raw_string_literal", "rune_literal"],
        highlights: &[tree_sitter_go::HIGHLIGHTS_QUERY], entities: &["function_declaration", "method_declaration", "type_spec"] },
    Lang { name: "c", exts: &["c", "h"], language: || tree_sitter_c::LANGUAGE.into(), atomic: &["string_literal", "char_literal", "system_lib_string"], highlights: &[tree_sitter_c::HIGHLIGHT_QUERY], entities: &["function_definition", "struct_specifier", "enum_specifier", "union_specifier", "type_definition"] },
    Lang { name: "java", exts: &["java"], language: || tree_sitter_java::LANGUAGE.into(), atomic: &["string_literal", "character_literal"], highlights: &[tree_sitter_java::HIGHLIGHTS_QUERY], entities: &["class_declaration", "interface_declaration", "enum_declaration", "record_declaration", "method_declaration", "constructor_declaration"] },
];

fn lang_for(path: &str) -> Option<&'static Lang> {
    let ext = Path::new(path).extension()?.to_str()?;
    LANGS.iter().find(|l| l.exts.contains(&ext))
}

/// The name of the language highlighted for `path`, if there's one.
pub fn language(path: &str) -> Option<&'static str> {
    lang_for(path).map(|l| l.name)
}

pub(crate) fn grammar(path: &str) -> Option<tree_sitter::Language> {
    Some((lang_for(path)?.language)())
}

/// The names of the outermost definitions (functions, types…) in `text`,
/// parsed on its own (a fragment of a file will do), in order.
pub fn entities(path: &str, text: &str) -> Vec<String> {
    let Some(l) = lang_for(path) else { return Vec::new() };
    let mut parser = Parser::new();
    if parser.set_language(&(l.language)()).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else { return Vec::new() };
    let src = text.as_bytes();
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if l.entities.contains(&node.kind())
            && let Some(name) = entity_name(l.name, node, src)
        {
            out.push((node.start_byte(), name));
            continue;
        }
        let mut c = node.walk();
        let children: Vec<_> = node.named_children(&mut c).collect();
        stack.extend(children.into_iter().rev());
    }
    out.sort_by_key(|e| e.0);
    out.into_iter().map(|e| e.1).collect()
}

/// A definition's name, or None if it isn't one worth naming (an anonymous
/// struct, a variable that holds no function).
fn entity_name(lang: &str, node: tree_sitter::Node, src: &[u8]) -> Option<String> {
    let text = |n: tree_sitter::Node| n.utf8_text(src).ok().map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "));
    fn find<'a>(node: tree_sitter::Node<'a>, kind: &str) -> Option<tree_sitter::Node<'a>> {
        if node.kind() == kind {
            return Some(node);
        }
        let mut c = node.walk();
        let children: Vec<_> = node.named_children(&mut c).collect();
        children.into_iter().find_map(|ch| find(ch, kind))
    }
    match (lang, node.kind()) {
        ("rust", "impl_item") => {
            let ty = text(node.child_by_field_name("type")?)?;
            Some(match node.child_by_field_name("trait").and_then(text) {
                Some(tr) => format!("{tr} for {ty}"),
                None => ty,
            })
        }
        ("c", kind) => {
            if matches!(kind, "struct_specifier" | "enum_specifier" | "union_specifier") && node.child_by_field_name("body").is_none() {
                return None;
            }
            let mut n = match node.child_by_field_name("name") {
                Some(n) => n,
                None => node.child_by_field_name("declarator")?,
            };
            for _ in 0..16 {
                if matches!(n.kind(), "identifier" | "field_identifier" | "type_identifier") {
                    return text(n);
                }
                n = n.child_by_field_name("declarator").or_else(|| find(n, "identifier"))?;
            }
            None
        }
        ("go", "method_declaration") => {
            let name = text(node.child_by_field_name("name")?)?;
            Some(match node.child_by_field_name("receiver").and_then(|r| find(r, "type_identifier")).and_then(text) {
                Some(recv) => format!("{recv}.{name}"),
                None => name,
            })
        }
        (_, "variable_declarator") => {
            let value = node.child_by_field_name("value")?;
            if !matches!(value.kind(), "arrow_function" | "function_expression" | "function" | "generator_function") {
                return None;
            }
            text(node.child_by_field_name("name")?)
        }
        _ => text(node.child_by_field_name("name")?),
    }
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
    fn outermost_definitions_by_name() {
        let c = "static int crc(int x)\n{\n    return x;\n}\n\nstruct link {\n    int port;\n};\nstruct fwd;\n";
        assert_eq!(entities("a.c", c), ["crc", "link"]);
        let rs = "impl Display for Foo {\n    fn fmt(&self) {}\n}\nfn main() {}\n";
        assert_eq!(entities("a.rs", rs), ["Display for Foo", "main"]);
        // a fragment: what's whole is named
        assert_eq!(entities("a.c", "    }\n}\n\nint b(int x)\n{\n    return x;\n}\n"), ["b"]);
        assert!(entities("notes.txt", "fn x() {}").is_empty());
    }

    #[test]
    fn unknown_languages_are_plain() {
        assert_eq!(highlight("notes.txt", "a\nb\n"), [vec![("a".to_string(), "")], vec![("b".to_string(), "")]]);
    }
}
