use crate::workspace::text_file;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{ops::Range, path::Path};
use tree_sitter::{Node, Parser, Tree};

fn language(path: &str) -> Option<tree_sitter::Language> {
    Some(match Path::new(path).extension()?.to_str()? {
        "rs" => tree_sitter_rust::LANGUAGE.into(),
        "zig" => tree_sitter_zig::LANGUAGE.into(),
        "py" => tree_sitter_python::LANGUAGE.into(),
        "js" | "jsx" | "mjs" | "cjs" => tree_sitter_javascript::LANGUAGE.into(),
        "ts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "json" => tree_sitter_json::LANGUAGE.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        "c" => tree_sitter_c::LANGUAGE.into(),
        "h" | "hpp" | "cc" | "cpp" | "cxx" => tree_sitter_cpp::LANGUAGE.into(),
        "java" => tree_sitter_java::LANGUAGE.into(),
        _ => return None,
    })
}

fn parse(path: &str, bytes: &[u8]) -> Result<Tree> {
    let language = language(path).context("no syntax grammar for this file type")?;
    let mut parser = Parser::new();
    parser.set_language(&language)?;
    parser
        .parse(bytes, None)
        .context("syntax parsing interrupted")
}

struct Symbol {
    path: String,
    kind: String,
    line: usize,
    end_line: usize,
    range: Range<usize>,
}

fn symbol_name<'a>(node: Node<'a>, source: &[u8]) -> Option<Node<'a>> {
    if !matches!(
        node.kind(),
        "function_item"
            | "function_declaration"
            | "function_definition"
            | "function_signature_item"
            | "method_declaration"
            | "method_definition"
            | "constructor_declaration"
            | "struct_item"
            | "enum_item"
            | "trait_item"
            | "impl_item"
            | "mod_item"
            | "type_item"
            | "class_definition"
            | "class_declaration"
            | "interface_declaration"
            | "type_spec"
            | "type_alias_declaration"
            | "struct_specifier"
            | "enum_specifier"
            | "class_specifier"
            | "union_specifier"
            | "FunctionDecl"
            | "VarDecl"
            | "test_declaration"
    ) {
        return None;
    }
    if let Some(name) = node.child_by_field_name("name") {
        return Some(name);
    }
    if let Some(kind) = node
        .child_by_field_name("type")
        .filter(|_| node.kind() == "impl_item")
    {
        return Some(kind);
    }
    if let Some(mut declarator) = node.child_by_field_name("declarator") {
        while let Some(child) = declarator.child_by_field_name("declarator") {
            declarator = child;
        }
        return Some(declarator);
    }
    let mut cursor = node.walk();
    node.named_children(&mut cursor).find(|child| {
        child.kind().eq_ignore_ascii_case("identifier") && child.utf8_text(source).is_ok()
    })
}

fn scan(
    node: Node<'_>,
    bytes: &[u8],
    qualifiers: &mut Vec<String>,
    found: &mut Vec<Symbol>,
    depth: usize,
) {
    if depth > 160 || found.len() >= 25_000 {
        return;
    }
    let name = symbol_name(node, bytes).and_then(|name| name.utf8_text(bytes).ok());
    if let Some(name) = name {
        qualifiers.push(name.into());
        found.push(Symbol {
            path: qualifiers.join("::"),
            kind: node.kind().into(),
            line: node.start_position().row + 1,
            end_line: node.end_position().row + usize::from(node.end_position().column > 0),
            range: node.byte_range(),
        });
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        scan(child, bytes, qualifiers, found, depth + 1);
    }
    if name.is_some() {
        qualifiers.pop();
    }
}

fn symbols(path: &str, bytes: &[u8]) -> Result<Vec<Symbol>> {
    text_file(bytes)?;
    let tree = parse(path, bytes)?;
    let mut found = Vec::new();
    scan(tree.root_node(), bytes, &mut Vec::new(), &mut found, 0);
    Ok(found)
}

fn unique(found: &[Symbol], query: &str) -> Result<Range<usize>> {
    let mut matches = found.iter().filter(|symbol| {
        symbol.path == query
            || (!query.contains("::") && symbol.path.rsplit("::").next() == Some(query))
    });
    let first = matches.next().context("symbol not found")?;
    ensure!(
        matches.next().is_none(),
        "symbol is ambiguous; use a qualified name"
    );
    Ok(first.range.clone())
}

pub fn describe(path: &str, bytes: &[u8], query: &str) -> Result<Value> {
    let found = symbols(path, bytes)?;
    let lower = query.to_lowercase();
    Ok(json!({
        "path":path,
        "symbols":found.into_iter().filter(|s|s.path.to_lowercase().contains(&lower))
            .take(120).map(|s|json!({"symbol":s.path,"kind":s.kind,"line":s.line,"end":s.end_line})).collect::<Vec<_>>()
    }))
}

pub fn range(path: &str, bytes: &[u8], query: &str) -> Result<(usize, usize)> {
    let found = symbols(path, bytes)?;
    let range = unique(&found, query)?;
    let symbol = found
        .iter()
        .find(|s| s.range == range)
        .context("symbol not found")?;
    Ok((symbol.line, symbol.end_line.saturating_sub(symbol.line) + 1))
}

pub fn replace(path: &str, bytes: &[u8], query: &str, text: &str) -> Result<Vec<u8>> {
    ensure!(!text.contains('\0'), "NUL is not valid in an edit");
    let range = unique(&symbols(path, bytes)?, query)?;
    let mut result = Vec::with_capacity(bytes.len() + text.len());
    result.extend_from_slice(&bytes[..range.start]);
    let text = if bytes.windows(2).any(|window| window == b"\r\n") {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text.to_owned()
    };
    result.extend_from_slice(text.as_bytes());
    result.extend_from_slice(&bytes[range.end..]);
    ensure!(
        result.len() as u64 <= crate::workspace::MAX_FILE,
        "file size limit exceeded"
    );
    ensure!(
        !parse(path, &result)?.root_node().has_error(),
        "replacement introduces or preserves syntax errors"
    );
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_rust_methods_and_validates_replacements() {
        let bytes = b"struct Player;\nimpl Player {\n fn heal(&self) {}\n}\n";
        assert_eq!(range("a.rs", bytes, "Player::heal").unwrap(), (3, 1));
        let output = replace("a.rs", bytes, "Player::heal", "fn heal(&self) -> i32 { 1 }").unwrap();
        assert!(std::str::from_utf8(&output).unwrap().contains("-> i32"));
        assert!(replace("a.rs", bytes, "Player::heal", "fn {").is_err());
    }
}
