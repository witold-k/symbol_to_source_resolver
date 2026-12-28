// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Conservative Java source dependency evidence from explicit imports.
//! This is not a javac name resolver: wildcard, generated, external and
//! implicit type dependencies may be missing.
use super::{DependencyScope, FileDependencies};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use tree_sitter::{Node, Parser};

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

fn declarations(root: Node<'_>, source: &[u8], package: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut cursor = root.walk();
    let mut stack: Vec<_> = root.named_children(&mut cursor).filter(|node| is_type(*node))
        .map(|node| (node, package.to_owned())).collect();
    while let Some((node, prefix)) = stack.pop() {
        let Some(name) = node.child_by_field_name("name").and_then(|name| qualified_name(name, source)) else { continue };
        let full = if prefix.is_empty() { name } else { format!("{prefix}.{name}") };
        names.insert(full.clone());
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            stack.extend(body.named_children(&mut cursor).filter(|node| is_type(*node))
                .map(|node| (node, full.clone())));
        }
    }
    names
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

/// Build an exact qualified-type index and a direct import graph in one
/// bounded source pass. Do not select ambiguous definitions or infer a
/// dependency from matching only a file name or unqualified symbol.
pub(super) fn dependencies(sources: &[PathBuf], requested: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, FileDependencies> {
    let mut parser = Parser::new();
    if parser.set_language(&tree_sitter_java::LANGUAGE.into()).is_err() { return BTreeMap::new(); }
    let mut types = BTreeMap::<String, BTreeSet<PathBuf>>::new();
    let mut references = BTreeMap::<PathBuf, BTreeSet<String>>::new();
    for path in sources {
        let Ok(source) = std::fs::read(path) else { continue };
        let Some(tree) = parser.parse(&source, None) else { continue };
        let root = tree.root_node();
        let (package, names) = imports(root, &source);
        for name in declarations(root, &source, &package) {
            types.entry(name).or_default().insert(path.clone());
        }
        references.insert(path.clone(), names);
    }
    let graph: BTreeMap<_, BTreeSet<_>> = references.into_iter().map(|(path, imports)| {
        let edges = imports.iter().filter_map(|name| types.get(name))
            .filter(|files| files.len() == 1).flatten().filter(|file| *file != &path).cloned().collect();
        (path, edges)
    }).collect();
    requested.iter().filter_map(|file| {
        let direct = graph.get(file)?;
        // An empty import result is not proof of no dependencies.
        if direct.is_empty() { return None; }
        let mut visited = BTreeSet::from([file.clone()]);
        let mut queue: VecDeque<_> = direct.iter().cloned().collect();
        while let Some(path) = queue.pop_front() {
            if visited.insert(path.clone()) && let Some(edges) = graph.get(&path) {
                queue.extend(edges.iter().filter(|edge| !visited.contains(*edge)).cloned());
            }
        }
        visited.remove(file);
        let evidence = std::iter::once(file.clone()).chain(visited.iter().cloned()).collect();
        Some((file.clone(), FileDependencies {
            scope: DependencyScope::File, complete: false,
            direct: direct.iter().cloned().collect(),
            transitive: visited.into_iter().collect(), compilation_unit: None, evidence,
        }))
    }).collect()
}
