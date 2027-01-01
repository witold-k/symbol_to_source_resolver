// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Shared Java declaration/import facts. Strict dependency edges and tolerant
//! symbol candidates intentionally use different matching policies.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

pub(crate) struct JavaFacts {
    pub(crate) types: BTreeSet<String>,
    pub(crate) imports: BTreeSet<String>,
    symbols: BTreeSet<Vec<String>>,
}

/// Per-analysis memo, never persisted across captures or source edits.
pub(crate) struct JavaAnalysis {
    parser: Parser,
    files: BTreeMap<PathBuf, Option<JavaFacts>>,
}
impl JavaAnalysis {
    pub(crate) fn new() -> Result<Self, tree_sitter::LanguageError> {
        let mut parser = Parser::new();
        parser.set_language(&tree_sitter_java::LANGUAGE.into())?;
        Ok(Self { parser, files: BTreeMap::new() })
    }

    pub(crate) fn file(&mut self, path: &Path) -> Option<&JavaFacts> {
        let path = path.canonicalize().ok()?;
        self.files.entry(path.clone()).or_insert_with(|| {
            let source = std::fs::read(path).ok()?;
            let tree = self.parser.parse(&source, None)?;
            let root = tree.root_node();
            let (package, imports) = imports(root, &source);
            let (types, symbols) = declarations(root, &source, &package);
            Some(JavaFacts { types, imports, symbols })
        }).as_ref()
    }

    pub(crate) fn resolve<'a>(&mut self, paths: impl IntoIterator<Item = &'a PathBuf>,
        queries: &BTreeSet<String>) -> BTreeMap<String, Vec<PathBuf>> {
        let mut results: BTreeMap<_, Vec<_>> = queries.iter().map(|name| (name.clone(), Vec::new())).collect();
        let paths: BTreeSet<_> = paths.into_iter().filter_map(|path| path.canonicalize().ok()).collect();
        for path in paths {
            let Some(facts) = self.file(&path) else { continue };
            for (name, matches) in &mut results {
                let query: Vec<String> = name.split('.').map(str::to_owned).collect();
                if query.iter().all(|part| is_identifier(part)) && facts.symbols.iter().any(|name| name.ends_with(&query)) {
                    matches.push(path.clone());
                }
            }
        }
        results
    }
}

fn is_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|ch| ch.is_alphabetic() || ch == '_' || ch == '$')
        && chars.all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '$')
}
fn qualified_name(node: Node<'_>, source: &[u8]) -> Option<String> {
    if node.has_error() { return None; }
    match node.kind() {
        "identifier" | "type_identifier" => Some(node.utf8_text(source).ok()?.to_owned()),
        "scoped_identifier" | "scoped_type_identifier" => {
            let mut cursor = node.walk();
            let parts: Option<Vec<_>> = node.named_children(&mut cursor)
                .filter(|child| !child.is_extra()).map(|child| qualified_name(child, source)).collect();
            let parts = parts?;
            (!parts.is_empty()).then(|| parts.join("."))
        }
        _ => None,
    }
}

fn is_type(node: Node<'_>) -> bool {
    matches!(node.kind(), "class_declaration" | "interface_declaration" | "enum_declaration"
        | "record_declaration" | "annotation_type_declaration")
}

fn imports(root: Node<'_>, source: &[u8]) -> (String, BTreeSet<String>) {
    let mut package = String::new();
    let mut imports = BTreeSet::new();
    let mut cursor = root.walk();
    for node in root.named_children(&mut cursor) {
        if node.has_error() { continue; }
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        let name = children.iter().find_map(|child| qualified_name(*child, source));
        if node.kind() == "package_declaration" {
            if let Some(name) = name { package = name; }
        } else if node.kind() == "import_declaration" {
            let Some(name) = name else { continue };
            let static_import = children.iter().any(|child| child.kind() == "static");
            let wildcard = children.iter().any(|child| matches!(child.kind(), "*" | "asterisk"));
            if static_import {
                if wildcard { imports.insert(name); }
                else if let Some((owner, _)) = name.rsplit_once('.') { imports.insert(owner.to_owned()); }
            } else if !wildcard {
                imports.insert(name);
            }
        }
    }
    (package, imports)
}

// One declaration walk. Exact dependency types must be top-level types or
// direct member types of such types; local/error-recovered declarations are
// still useful tolerant symbol candidates but not import targets.
fn declarations(root: Node<'_>, source: &[u8], package: &str)
    -> (BTreeSet<String>, BTreeSet<Vec<String>>)
{
    let prefix = if package.is_empty() { Vec::new() } else { package.split('.').map(str::to_owned).collect() };
    let mut names = BTreeSet::new();
    let mut types = BTreeSet::new();
    // A strict container admits a direct type declaration: root or the
    // body of a strict type. Other descendants only contribute candidates.
    let mut stack = vec![(root, prefix, true, false)];
    while let Some((node, mut nested, strict_container, strict_type)) = stack.pop() {
        let mut strict_body = None;
        if is_type(node) && let Some(name_node) = node.child_by_field_name("name")
            && let Ok(name) = name_node.utf8_text(source)
        {
            nested.push(name.to_owned());
            names.insert(nested.clone());
            if strict_type && qualified_name(name_node, source).is_some() {
                types.insert(nested.join("."));
                strict_body = node.child_by_field_name("body");
            }
        }
        let mut add = |name: &str| {
            let mut qualified = nested.clone();
            qualified.push(name.to_owned());
            names.insert(qualified);
        };
        if node.is_error() {
            let mut cursor = node.walk();
            let children: Vec<_> = node.children(&mut cursor).filter(|child| !child.is_extra()).collect();
            for pair in children.windows(2) {
                if matches!(pair[0].kind(), "class" | "interface" | "enum" | "record" | "@interface")
                    && matches!(pair[1].kind(), "identifier" | "type_identifier")
                    && let Ok(name) = pair[1].utf8_text(source)
                { add(name); }
            }
        }
        if matches!(node.kind(), "method_declaration" | "constructor_declaration" | "enum_constant" | "annotation_type_element_declaration")
            && let Some(name) = node.child_by_field_name("name")
            && let Ok(name) = name.utf8_text(source)
        { add(name); }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if matches!(node.kind(), "field_declaration" | "constant_declaration")
                && child.kind() == "variable_declarator"
                && let Some(name) = child.child_by_field_name("name")
                && let Ok(name) = name.utf8_text(source)
            { add(name); }
            stack.push((child, nested.clone(), Some(child) == strict_body, strict_container && is_type(child)));
        }
    }
    (types, names)
}
