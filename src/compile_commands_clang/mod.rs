// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Error-tolerant C/C++ source discovery from compile_commands.json.
//! Does not execute the compiler or require a successful build.

use crate::SymbolResolver;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum CompileCommandsClangError {
    Io(std::io::Error),
    Json(serde_json::Error),
    InvalidDatabase,
}
impl std::fmt::Display for CompileCommandsClangError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Json(e) => write!(f, "{e}"),
            Self::InvalidDatabase => write!(f, "invalid compile_commands.json: expected an array"),
        }
    }
}
impl std::error::Error for CompileCommandsClangError {}
impl From<std::io::Error> for CompileCommandsClangError {
    fn from(e: std::io::Error) -> Self { Self::Io(e) }
}
impl From<serde_json::Error> for CompileCommandsClangError {
    fn from(e: serde_json::Error) -> Self { Self::Json(e) }
}

pub struct CompileCommandsClangResolver {
    sources: BTreeSet<PathBuf>,
}
impl CompileCommandsClangResolver {
    pub fn new(project_dir: impl AsRef<Path>) -> Result<Self, CompileCommandsClangError> {
        let root = project_dir.as_ref();
        let db = if root.is_file() { root.to_path_buf() } else { root.join("compile_commands.json") };
        let entries = crate::source_inventory::compilation_database::entries(&db, &std::fs::read(&db)?)?;
        let mut sources = BTreeSet::new();
        for entry in entries {
            if let Some(file) = entry.file
                && let Ok(path) = entry.directory.join(file).canonicalize()
            { sources.insert(path); }
        }
        // Headers are absent from most compilation databases. Discover project-local
        // headers independently, without preprocessing or invoking the compiler.
        let project_root = if root.is_file() {
            root.parent().unwrap_or(Path::new("."))
        } else { root };
        collect_headers(project_root, &mut sources);
        Ok(Self { sources })
    }

    /// Initialize from an explicit inventory supplied by a caller that
    /// already discovered its source files (e.g. Make, BitBake or Meson).
    /// No compilation database, recursive scan or subprocess is required.
    /// Missing and non-C/C++ files are ignored; paths are canonicalized.
    pub fn from_sources<I, P>(sources: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let sources = sources.into_iter().filter_map(|path| {
            let path = path.as_ref();
            crate::source_inventory::cpp_language(path)?;
            let path = path.canonicalize().ok()?;
            path.is_file().then_some(path)
        }).collect();
        Self { sources }
    }

    /// Returns sorted source files containing matching named declarations.
    /// Matching is syntactic; compiler name lookup is not performed.
    pub fn resolve_files(&self, symbol: &str) -> Vec<PathBuf> {
        self.resolve_files_many([symbol]).remove(symbol).unwrap_or_default()
    }

    /// Resolve a batch of symbol queries while reading and parsing each
    /// source file only once. Each key gets sorted, deduplicated candidates;
    /// absent or invalid queries have an empty result.
    pub fn resolve_files_many<'a>(
        &self,
        symbols: impl IntoIterator<Item = &'a str>,
    ) -> BTreeMap<String, Vec<PathBuf>> {
        let mut results: BTreeMap<String, Vec<PathBuf>> = symbols.into_iter()
            .map(|symbol| (symbol.to_owned(), Vec::new())).collect();
        if results.is_empty() { return results; }
        let mut c = tree_sitter::Parser::new();
        let mut cpp = tree_sitter::Parser::new();
        let c_ready = c.set_language(&tree_sitter_c::LANGUAGE.into()).is_ok();
        let cpp_ready = cpp.set_language(&tree_sitter_cpp::LANGUAGE.into()).is_ok();
        for file in &self.sources {
            let Ok(source) = std::fs::read_to_string(file) else { continue };
            let parser = if matches!(file.extension().and_then(|s| s.to_str()), Some("c" | "i")) {
                if !c_ready { continue; }
                &mut c
            } else {
                if !cpp_ready { continue; }
                &mut cpp
            };
            let Some(tree) = parser.parse(&source, None) else { continue };
            let definitions = declarations(tree.root_node(), source.as_bytes());
            for (symbol, matches) in &mut results {
                let query: Vec<&str> = symbol.split("::").collect();
                if !query.iter().any(|s| s.is_empty())
                    && definitions.iter().any(|name| suffix_matches(name, &query))
                {
                    matches.push(file.clone());
                }
            }
        }
        results
    }

}
fn collect_headers(root: &Path, sources: &mut BTreeSet<PathBuf>) {
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() { continue; }
            if kind.is_dir() {
                let excluded = path.file_name().and_then(|s| s.to_str())
                    .is_some_and(|name| matches!(name, ".git" | "target" | "build" | "out" | ".cache"));
                if !excluded { pending.push(path); }
            } else if kind.is_file()
                && matches!(path.extension().and_then(|s| s.to_str()), Some("h" | "hpp" | "hh" | "hxx" | "h++"))
                && let Ok(path) = path.canonicalize()
            {
                sources.insert(path);
            }
        }
    }
}

fn declarations(root: tree_sitter::Node<'_>, source: &[u8]) -> BTreeSet<Vec<String>> {
    let mut names = BTreeSet::new();
    let mut stack = vec![(root, Vec::<String>::new())];
    while let Some((node, scope)) = stack.pop() {
    let kind = node.kind();
    let mut nested = scope.to_vec();
    if matches!(kind, "namespace_definition" | "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier")
        && let Some(name) = node.child_by_field_name("name")
        && let Ok(name) = name.utf8_text(source)
    {
        let parts: Vec<String> = name.split("::").map(str::to_owned).collect();
        nested.extend(parts);
        names.insert(nested.clone());
    }
    if matches!(kind, "function_definition" | "declaration" | "field_declaration" | "type_definition" | "alias_declaration" | "enumerator") {
        let mut cursor = node.walk();
        let declarators = node.children_by_field_name("declarator", &mut cursor)
            .chain(node.child_by_field_name("name"));
        for declarator in declarators {
            if let Some(name) = declarator_name(declarator, source) {
                let mut full = scope.to_vec();
                full.extend(name.split("::").map(str::to_owned));
                names.insert(full);
            }
        }
    }
        let child_scope = if matches!(kind, "namespace_definition" | "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier") { &nested } else { &scope };
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push((child, child_scope.clone()));
        }
    }
    names
}
fn declarator_name(node: tree_sitter::Node<'_>, source: &[u8]) -> Option<String> {
    if matches!(node.kind(), "identifier" | "field_identifier" | "type_identifier" | "qualified_identifier" | "scoped_identifier") {
        return node.utf8_text(source).ok().map(str::to_owned);
    }
    if let Some(inner) = node.child_by_field_name("declarator").or_else(|| node.child_by_field_name("name")) {
        return declarator_name(inner, source);
    }
    None
}
fn suffix_matches(path: &[String], query: &[&str]) -> bool {
    path.len() >= query.len() && path[path.len()-query.len()..].iter().map(String::as_str).eq(query.iter().copied())
}
impl SymbolResolver for CompileCommandsClangResolver {
    fn resolve(&self, symbol: &str) -> String {
        self.resolve_files(symbol).iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n")
    }
}
