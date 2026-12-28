// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Error-tolerant Java source discovery; does not invoke Maven or javac.
use crate::SymbolResolver;
use fsscanner::fsscanner_base::collect_files_fast;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

#[derive(Debug)]
pub enum MavenJavaError {
    Io(std::io::Error),
    ParserLanguage(tree_sitter::LanguageError),
    ParserUnavailable,
}
impl std::fmt::Display for MavenJavaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::ParserLanguage(error) => write!(f, "{error}"),
            Self::ParserUnavailable => write!(f, "Java parser failed to produce a syntax tree"),
        }
    }
}
impl std::error::Error for MavenJavaError {}
impl From<std::io::Error> for MavenJavaError {
    fn from(error: std::io::Error) -> Self { Self::Io(error) }
}
impl From<tree_sitter::LanguageError> for MavenJavaError {
    fn from(error: tree_sitter::LanguageError) -> Self { Self::ParserLanguage(error) }
}

pub struct MavenJavaResolver {
    project_dir: Option<PathBuf>,
    sources: BTreeSet<PathBuf>,
}
impl MavenJavaResolver {
    /// A pom.xml is optional: source lookup works with incomplete Maven projects.
    pub fn new(project_dir: impl AsRef<Path>) -> Result<Self, MavenJavaError> {
        let project_dir = project_dir.as_ref().to_path_buf();
        if !project_dir.is_dir() {
            return Err(MavenJavaError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound, format!("project directory missing: {}", project_dir.display())
            )));
        }
        Ok(Self { project_dir: Some(project_dir.canonicalize()?), sources: BTreeSet::new() })
    }

    /// Use a caller's explicit source inventory, including nonstandard
    /// Maven roots, Meson/Javac projects, and generated Java sources.
    /// No filesystem discovery, Maven or javac invocation is performed.
    pub fn from_sources<I, P>(sources: I) -> Self
    where I: IntoIterator<Item = P>, P: AsRef<Path>,
    {
        let sources = sources.into_iter().filter_map(|path| {
            let path = path.as_ref();
            if path.extension()?.to_str()? != "java" { return None; }
            let path = path.canonicalize().ok()?;
            path.is_file().then_some(path)
        }).collect();
        Self { project_dir: None, sources }
    }

    /// Find syntactic type/member declarations, even in broken files.
    pub fn resolve_files(&self, symbol: &str) -> Result<Vec<PathBuf>, MavenJavaError> {
        Ok(self.resolve_files_many([symbol])?.remove(symbol).unwrap_or_default())
    }

    /// Parse each source once for a batch of symbol lookups.
    pub fn resolve_files_many<'a>(&self, symbols: impl IntoIterator<Item = &'a str>)
        -> Result<BTreeMap<String, Vec<PathBuf>>, MavenJavaError>
    {
        let mut results: BTreeMap<String, Vec<PathBuf>> = symbols.into_iter()
            .map(|symbol| (symbol.to_owned(), Vec::new())).collect();
        if results.is_empty() { return Ok(results); }
        let paths = if let Some(root) = &self.project_dir {
            let mut discovered = Vec::new();
            collect_files_fast(root, "java", &mut discovered);
            discovered.into_iter().filter(|path| is_source_path(root, path))
                .filter_map(|path| path.canonicalize().ok()).collect::<BTreeSet<_>>()
        } else {
            self.sources.clone()
        };
        let mut parser = Parser::new();
        parser.set_language(&tree_sitter_java::LANGUAGE.into())?;
        for path in paths {
            let Ok(source) = std::fs::read(&path) else { continue };
            let Some(tree) = parser.parse(&source, None) else { continue };
            let root = tree.root_node();
            let package = package_name(root, &source);
            for (symbol, matches) in &mut results {
                let query: Vec<&str> = symbol.split('.').collect();
                if query.iter().all(|part| is_identifier(part))
                    && has_symbol(root, &source, &package, &query)
                {
                    matches.push(path.clone());
                }
            }
        }
        Ok(results)
    }

}
fn is_source_path(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else { return false };
    let parts: Vec<String> = relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
    !parts.iter().any(|part| matches!(part.as_str(), "target" | ".git"))
        && parts.windows(3).any(|window| window == ["src", "main", "java"] || window == ["src", "test", "java"])
}
fn is_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|ch| ch.is_alphabetic() || ch == '_' || ch == '$')
        && chars.all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '$')
}
fn package_name(root: Node<'_>, source: &[u8]) -> Vec<String> {
    let mut cursor = root.walk();
    for node in root.named_children(&mut cursor) {
        if node.kind() == "package_declaration" {
            let text = String::from_utf8_lossy(&source[node.byte_range()]);
            return text.trim_start_matches("package").trim().trim_end_matches(';')
                .split('.').map(|part| part.trim().to_string()).collect();
        }
    }
    Vec::new()
}
fn has_symbol(root: Node<'_>, source: &[u8], package: &[String], query: &[&str]) -> bool {
    let mut stack = vec![(root, Vec::<String>::new())];
    while let Some((node, enclosing)) = stack.pop() {
        let declaration = matches!(node.kind(),
            "class_declaration" | "interface_declaration" | "enum_declaration" |
            "record_declaration" | "annotation_type_declaration");
        let mut nested = enclosing;
        if declaration
            && let Some(name_node) = node.child_by_field_name("name")
            && let Ok(name) = name_node.utf8_text(source)
        {
            nested.push(name.to_owned());
            let qualified: Vec<&str> = package.iter().map(String::as_str)
                .chain(nested.iter().map(String::as_str)).collect();
            if qualified.ends_with(query) { return true; }
        }
        // A severely incomplete declaration can be represented as an
        // ERROR node instead of class_declaration. Retain only explicit
        // declaration keyword + identifier pairs from its immediate tokens.
        if node.is_error() {
            let mut cursor = node.walk();
            let children: Vec<_> = node.children(&mut cursor).collect();
            for pair in children.windows(2) {
                if matches!(pair[0].kind(), "class" | "interface" | "enum" | "record" | "@interface")
                    && matches!(pair[1].kind(), "identifier" | "type_identifier")
                    && let Ok(name) = pair[1].utf8_text(source)
                    && package.iter().map(String::as_str).chain(nested.iter().map(String::as_str))
                        .chain(std::iter::once(name)).collect::<Vec<_>>().ends_with(query)
                {
                    return true;
                }
            }
        }
        let member = matches!(node.kind(), "method_declaration" | "constructor_declaration" | "enum_constant" | "annotation_type_element_declaration");
        if member
            && let Some(name) = node.child_by_field_name("name")
            && let Ok(name) = name.utf8_text(source)
            && package.iter().map(String::as_str).chain(nested.iter().map(String::as_str))
                .chain(std::iter::once(name)).collect::<Vec<_>>().ends_with(query)
        {
            return true;
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if matches!(node.kind(), "field_declaration" | "constant_declaration")
                && child.kind() == "variable_declarator"
                && let Some(name) = child.child_by_field_name("name")
                && let Ok(name) = name.utf8_text(source)
                && package.iter().map(String::as_str).chain(nested.iter().map(String::as_str))
                    .chain(std::iter::once(name)).collect::<Vec<_>>().ends_with(query)
            {
                return true;
            }
            stack.push((child, nested.clone()));
        }
    }
    false
}
impl SymbolResolver for MavenJavaResolver {
    fn resolve(&self, symbol: &str) -> String {
        self.resolve_files(symbol)
            .map(|paths| paths.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }
}
