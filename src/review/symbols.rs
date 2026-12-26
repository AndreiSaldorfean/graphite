//! Syntax evidence only. A matching call name is not proof of dispatch.
use tree_sitter::{Node, Parser};

#[derive(Debug)]
pub struct Function {
    pub name: String,
    pub qualified: String,
    pub superclass: Option<String>,
    pub signature: String,
    pub start: usize,
    pub end: usize,
    pub test: bool,
    /// Rust: takes self, so `x.name()` can be a call to it
    pub method: bool,
    /// what it calls, and where; `.name` for a call on a value (`x.name()`)
    pub calls: Vec<(String, usize)>,
    pub global: bool,
    pub accesses: Vec<(String, usize, bool)>,
    // Preserve punctuation, comments and literal bytes when checking whether
    // changing the declaration name is the only edit on these lines.
    pub declaration: Option<(String, String)>,
    pub body: String,
    locals: std::collections::HashSet<String>,
    offset: usize,
    identifiers: Vec<(std::ops::Range<usize>, bool)>,
}

pub fn supported(path: &str) -> bool {
    crate::syntax::language(path).is_some()
}

fn field<'a>(node: Node<'a>, name: &str, src: &'a [u8]) -> Option<&'a str> {
    node.child_by_field_name(name)?.utf8_text(src).ok()
}

fn definition(node: Node<'_>, src: &[u8]) -> Option<Function> {
    let name_node = match node.kind() {
        "function_item"
        | "const_item"
        | "static_item"
        | "method_declaration"
        | "method_definition"
        | "function_declaration"
        | "constructor_declaration"
        | "generator_function_declaration" => node.child_by_field_name("name")?,
        "function_definition" if node.child_by_field_name("name").is_some() => node.child_by_field_name("name")?,
        "variable_declarator"
            if matches!(
                node.child_by_field_name("value")?.kind(),
                "arrow_function" | "function_expression"
            ) =>
        {
            node.child_by_field_name("name")?
        }
        "declaration" if node.parent()?.kind() == "translation_unit" => {
            let mut cursor = node.walk();
            let mut ds = node.children_by_field_name("declarator", &mut cursor);
            let d = ds.next()?;
            if ds.next().is_some() {
                return None;
            }
            let d = d.child_by_field_name("declarator").unwrap_or(d);
            if d.kind() != "identifier" || node.child_by_field_name("declarator")?.kind() == "function_declarator" {
                return None;
            }
            d
        }
        "function_definition" => {
            let mut d = node.child_by_field_name("declarator")?;
            while let Some(inner) = d.child_by_field_name("declarator") {
                d = inner;
            }
            if d.kind() != "identifier" {
                return None;
            }
            d
        }
        _ => return None,
    };
    let name = name_node.utf8_text(src).ok()?;
    let global = matches!(node.kind(), "const_item" | "static_item" | "declaration");
    if global
        && !matches!(
            node.parent()?.kind(),
            "translation_unit" | "source_file" | "declaration_list"
        )
    {
        return None;
    }
    let body = if global {
        node
    } else if node.kind() == "variable_declarator" {
        node.child_by_field_name("value")?.child_by_field_name("body")?
    } else {
        node.child_by_field_name("body")?
    };
    let start = node.start_byte() - node.start_position().column;
    // Stop at the next non-whitespace byte on packed/minified lines.
    // Where the grammar lost its way, or bytes weren't UTF-8, texts that look
    // the same may not be: such a function never counts as only renamed.
    let exact = !node.has_error() && !node.utf8_text(src).ok()?.contains('\u{fffd}');
    let declaration = if exact && !global && src[start..node.start_byte()].iter().all(u8::is_ascii_whitespace) {
        let tail = &src[node.end_byte()..];
        let len = tail
            .iter()
            .take_while(|&&b| b != b'\n' && b.is_ascii_whitespace())
            .count();
        let end = node.end_byte() + len + usize::from(tail.get(len) == Some(&b'\n'));
        (len == tail.len() || tail[len] == b'\n').then(|| {
            (
                String::from_utf8_lossy(&src[start..name_node.start_byte()]).into_owned(),
                String::from_utf8_lossy(&src[name_node.end_byte()..end]).into_owned(),
            )
        })
    } else {
        None
    };
    // A macro call without its semicolon is taken for the start of the type
    // under it: the function begins after the last blank line instead.
    let head = &src[node.start_byte()..name_node.start_byte()];
    let glued = if exact { 0 } else { head.windows(2).rposition(|w| w == b"\n\n").map_or(0, |i| i + 2) };
    let first_row = node.start_position().row + head[..glued].iter().filter(|&&b| b == b'\n').count();
    let mut names = vec![name];
    if let Some(receiver) = field(node, "receiver", src)
        && let Some(ty) = receiver.trim_matches(['(', ')']).split_whitespace().next_back()
    {
        names.push(ty.trim_start_matches('*'));
    }
    let mut superclass = None;
    let mut parent = node.parent();
    while let Some(p) = parent {
        if p.kind() == "class_declaration" && names.len() == 1 {
            let mut cursor = p.walk();
            let extends = p
                .named_children(&mut cursor)
                .find(|n| matches!(n.kind(), "superclass" | "class_heritage"));
            superclass = extends
                .and_then(|n| n.utf8_text(src).ok())
                .and_then(|s| s.strip_prefix("extends "))
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().all(|c| c == '_' || c.is_alphanumeric()))
                .map(str::to_owned);
        }
        let scope = match p.kind() {
            "mod_item"
            | "trait_item"
            | "function_item"
            | "class_declaration"
            | "class_definition"
            | "interface_declaration"
            | "function_definition"
            | "function_declaration"
            | "record_declaration" => field(p, "name", src),
            "impl_item" => field(p, "type", src),
            _ => None,
        };
        names.extend(scope);
        parent = p.parent();
    }
    names.reverse();
    let mut prev = node.prev_named_sibling();
    let mut test = name.starts_with("test_");
    while let Some(attr) = prev.filter(|p| p.kind() == "attribute_item") {
        let text = attr.utf8_text(src).ok()?;
        test |= text == "#[test]" || text.contains("::test]");
        prev = attr.prev_named_sibling();
    }
    Some(Function {
        name: name.into(),
        qualified: names.join("::"),
        superclass,
        signature: std::str::from_utf8(&src[node.start_byte() + glued..body.start_byte()])
            .ok()?
            .trim()
            .into(),
        start: first_row,
        end: node.end_position().row + 1,
        test,
        method: node
            .child_by_field_name("parameters")
            .and_then(|p| p.named_child(0))
            .is_some_and(|p| p.kind() == "self_parameter"),
        calls: vec![],
        global,
        accesses: vec![],
        declaration,
        body: if global {
            String::new()
        } else {
            body.utf8_text(src).ok()?.into()
        },
        locals: Default::default(),
        offset: start,
        identifiers: vec![],
    })
}

impl Function {
    pub fn discard_pairing_data(&mut self) {
        self.identifiers = Vec::new();
        self.declaration = None;
        self.body = String::new();
    }

    /// Check identifier positions in the syntax tree as well as every byte
    /// between them. A literal or comment containing the same spelling is
    /// never erased by a textual substitution.
    pub fn binding_rename(&self, other: &Self) -> Option<String> {
        if self.qualified != other.qualified || self.identifiers.len() != other.identifiers.len() {
            return None;
        }
        let full = |f: &Self| {
            let (a, b) = f.declaration.as_ref()?;
            Some(format!("{a}{}{b}", f.name))
        };
        let (old, new) = (full(self)?, full(other)?);
        let mut ids = self.identifiers.iter().rev().zip(other.identifiers.iter().rev());
        let (mut i, mut j) = (0, 0);
        let mut pair = None;
        let mut unchanged = std::collections::HashSet::new();
        for ((a, decl), (b, decl2)) in &mut ids {
            if decl != decl2 || old.get(i..a.start)? != new.get(j..b.start)? {
                return None;
            }
            let (x, y) = (old.get(a.clone())?, new.get(b.clone())?);
            if x != y {
                match pair {
                    None if *decl => pair = Some((x, y)),
                    Some(p) if p == (x, y) && !decl => {}
                    _ => return None,
                }
            } else {
                unchanged.insert(x);
            }
            i = a.end;
            j = b.end;
        }
        let (x, y) = pair?;
        if old.get(i..)? != new.get(j..)? || unchanged.contains(x) || unchanged.contains(y) {
            return None;
        }
        Some(format!("{} ({x} → {y})", self.qualified))
    }
}

/// The functions and shared values of a file, or None if nothing could be
/// read from it.
pub fn parse(path: &str, src: &[u8]) -> Option<Vec<Function>> {
    let lang = crate::syntax::grammar(path)?;
    std::str::from_utf8(src).ok()?;
    let mut parser = Parser::new();
    parser.set_language(&lang).ok()?;
    let tree = parser.parse(src, None)?;
    // A grammar can't expand macros, so ordinary C has places it can't make
    // sense of. Skip those, not the whole file.
    let broken = tree.root_node().has_error();
    let mut functions = Vec::new();
    let mut stack = vec![(tree.root_node(), None)];
    while let Some((node, mut owner)) = stack.pop() {
        if let Some(f) = definition(node, src) {
            owner = Some(functions.len());
            functions.push(f);
        } else if node.kind() == "identifier"
            && let Some(i) = owner
            && let Some(parent) = node.parent()
        {
            let name = node.utf8_text(src).ok()?;
            let fun = &mut functions[i];
            let field_is = |key| parent.child_by_field_name(key) == Some(node);
            let binding = matches!(
                parent.kind(),
                "parameter" | "parameter_declaration" | "let_declaration" | "init_declarator" | "declaration"
            ) && (field_is("pattern") || field_is("declarator"));
            if fun.declaration.is_some() {
                fun.identifiers
                    .push((node.start_byte() - fun.offset..node.end_byte() - fun.offset, binding));
            }
            if binding {
                fun.locals.insert(name.to_owned());
            } else if !fun.global
                && !field_is("function")
                && !field_is("name")
                && !field_is("field")
                && !matches!(parent.kind(), "scoped_identifier" | "macro_invocation" | "attribute")
            {
                let write = (matches!(parent.kind(), "assignment_expression" | "compound_assignment_expr")
                    && field_is("left"))
                    || parent.kind() == "update_expression";
                fun.accesses.push((name.into(), node.start_position().row, write));
            }
        } else if node.kind() == "method_invocation"
            && let Some(i) = owner
            && let Some(callee) = node.child_by_field_name("name")
        {
            functions[i]
                .calls
                .push((callee.utf8_text(src).ok()?.into(), callee.start_position().row));
        } else if matches!(node.kind(), "call_expression" | "call")
            && let Some(i) = owner
            && let Some(callee) = node.child_by_field_name("function")
        {
            let name = match callee.kind() {
                "identifier" => callee.utf8_text(src).ok(),
                "scoped_identifier" => callee.utf8_text(src).ok(),
                "field_expression" | "selector_expression" => field(callee, "field", src),
                "member_expression" => field(callee, "property", src),
                "attribute" => field(callee, "attribute", src),
                _ => None,
            };
            if let Some(n) = name {
                // Retain the type on Type::method. In particular Default::default
                // and Foo::default must not become a call to Settings::default.
                let short = n
                    .rsplit_once("::")
                    .map(|(scope, _)| scope.rsplit("::").next().unwrap_or(scope));
                let receiver = field(callee, "value", src);
                let method = n.rsplit("::").next().unwrap_or(n);
                let key = if short == Some("Self") || receiver == Some("self") {
                    let owner = functions[i]
                        .qualified
                        .rsplit_once("::")
                        .map(|(path, _)| path.rsplit("::").next().unwrap_or(path));
                    owner.map_or_else(|| method.to_string(), |ty| format!("{ty}::{method}"))
                } else if let Some(scope) = short.filter(|s| s.chars().next().is_some_and(char::is_uppercase)) {
                    format!("{scope}::{method}")
                } else if callee.kind() == "field_expression" {
                    // in Rust and C never a call to the free function `name`
                    format!(".{method}")
                } else {
                    method.to_string()
                };
                functions[i].calls.push((key, callee.start_position().row));
            }
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor).map(|child| (child, owner)));
    }
    for f in &mut functions {
        f.calls.reverse();
        f.accesses.retain(|(n, _, _)| !f.locals.contains(n));
        f.locals = Default::default();
    }
    functions.sort_by_key(|f| f.start);
    (!broken || !functions.is_empty()).then_some(functions)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separates_scopes_and_ignores_comments() {
        let f = parse(
            "x.rs",
            b"mod a { impl Parser { fn run(&self){ /* ignore() */ self.step(); a::finish(); } } }",
        )
        .unwrap();
        assert_eq!(f[0].qualified, "a::Parser::run");
        assert_eq!(f[0].calls, [("Parser::step".into(), 0), ("finish".into(), 0)]);
        assert!(parse("x.rs", b"fn oops(").is_none());
        let c = parse("foo.c", b"static int *get(int x) { return find(x); }").unwrap();
        assert_eq!(c[0].name, "get");
        assert_eq!(c[0].calls[0].0, "find");
    }

    #[test]
    fn code_the_grammar_cannot_read_hides_only_itself() {
        let src = "MODULE_LICENSE(\"GPL\")\nDEFINE_MUTEX(lock)\n\nint first(int x)\n{\n\treturn x;\n}\n\n\
                   static int __init probe(struct dev *d)\n{\n\tlist_for_each_entry(p, &d->list, node)\n\t\tfirst(p);\n\treturn 0;\n}\n";
        let f = parse("dev.c", src.as_bytes()).unwrap();
        let found: Vec<_> = f.iter().filter(|f| !f.global).map(|f| (f.name.as_str(), f.start, f.end)).collect();
        assert_eq!(found, [("first", 3, 7), ("probe", 8, 14)]);
        assert!(f.iter().any(|f| f.name == "probe" && f.calls.iter().any(|c| c.0 == "first")));
        assert!(f.iter().all(|f| f.declaration.is_none()), "can't be told to be unchanged");
        assert_eq!(f.iter().find(|f| f.name == "first").unwrap().signature, "int first(int x)");
    }
}
