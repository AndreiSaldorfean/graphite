//! Syntax evidence only. A matching call name is not proof of dispatch.
use tree_sitter::{Node, Parser};

#[derive(Debug)]
pub struct Function {
    pub name: String,
    pub qualified: String,
    pub signature: String,
    pub start: usize,
    pub end: usize,
    pub test: bool,
    pub calls: Vec<(String, usize)>,
}

pub fn supported(path: &str) -> bool {
    matches!(crate::syntax::language(path), Some("rust" | "c"))
}

fn field<'a>(node: Node<'a>, name: &str, src: &'a [u8]) -> Option<&'a str> {
    node.child_by_field_name(name)?.utf8_text(src).ok()
}

fn definition(node: Node<'_>, src: &[u8]) -> Option<Function> {
    let name = match node.kind() {
        "function_item" => field(node, "name", src)?,
        "function_definition" => {
            let mut d = node.child_by_field_name("declarator")?;
            while let Some(inner) = d.child_by_field_name("declarator") {
                d = inner;
            }
            if d.kind() != "identifier" {
                return None;
            }
            d.utf8_text(src).ok()?
        }
        _ => return None,
    };
    let body = node.child_by_field_name("body")?;
    let mut names = vec![name];
    let mut parent = node.parent();
    while let Some(p) = parent {
        let scope = match p.kind() {
            "mod_item" | "trait_item" | "function_item" => field(p, "name", src),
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
        signature: std::str::from_utf8(&src[node.start_byte()..body.start_byte()])
            .ok()?
            .trim()
            .into(),
        start: node.start_position().row,
        end: node.end_position().row + 1,
        test,
        calls: vec![],
    })
}

pub fn parse(path: &str, src: &[u8]) -> Option<Vec<Function>> {
    let lang = match crate::syntax::language(path)? {
        "rust" => tree_sitter_rust::LANGUAGE.into(),
        "c" => tree_sitter_c::LANGUAGE.into(),
        _ => return None,
    };
    std::str::from_utf8(src).ok()?;
    let mut parser = Parser::new();
    parser.set_language(&lang).ok()?;
    let tree = parser.parse(src, None)?;
    if tree.root_node().has_error() {
        return None;
    }
    let mut functions = Vec::new();
    let mut stack = vec![(tree.root_node(), None)];
    while let Some((node, mut owner)) = stack.pop() {
        if let Some(f) = definition(node, src) {
            owner = Some(functions.len());
            functions.push(f);
        } else if node.kind() == "call_expression"
            && let Some(i) = owner
            && let Some(callee) = node.child_by_field_name("function")
        {
            let name = match callee.kind() {
                "identifier" => callee.utf8_text(src).ok(),
                "scoped_identifier" => callee.utf8_text(src).ok(),
                "field_expression" => field(callee, "field", src),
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
    }
    functions.sort_by_key(|f| f.start);
    Some(functions)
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
}
