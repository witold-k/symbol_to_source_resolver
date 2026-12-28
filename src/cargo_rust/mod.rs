// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Cargo-based Rust source discovery (syntactic, not compiler name resolution).

use crate::SymbolResolver;
use fsscanner::fsscanner_base::collect_files_fast;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use syn::{Item, Type, UseTree};
use std::process::Command;

#[derive(Default)]
struct ScanContext {
    source_files: BTreeSet<PathBuf>,
    visited: BTreeSet<(PathBuf, Vec<String>)>,
    visited_files: BTreeSet<PathBuf>,
    definitions: BTreeMap<Vec<String>, BTreeSet<PathBuf>>,
    implementations: Vec<(Vec<String>, PathBuf)>,
    aliases: BTreeMap<Vec<String>, Vec<String>>,
}

pub struct CargoRustResolver {
    project_dir: PathBuf,
    expand_macros: bool,
}

impl CargoRustResolver {
    pub fn new(project_dir: impl AsRef<Path>) -> Result<Self, cargo_metadata::Error> {
        let project_dir = project_dir.as_ref().to_path_buf();
        cargo_metadata::MetadataCommand::new().current_dir(&project_dir).no_deps().exec()?;
        Ok(Self { project_dir, expand_macros: false })
    }

    /// Enables optional macro expansion. Disabled by default to avoid launching
    /// additional builds for ordinary symbol misses.
    pub fn with_macro_expansion(mut self, enabled: bool) -> Self {
        self.expand_macros = enabled;
        self
    }

    /// Returns sorted, unique source files defining or implementing the requested symbol.
    /// Qualified queries are matched by suffix (e.g. `mod::Thing`).
    pub fn resolve_files(&self, symbol: &str) -> Result<Vec<PathBuf>, cargo_metadata::Error> {
        let metadata = cargo_metadata::MetadataCommand::new()
            .current_dir(&self.project_dir).no_deps().exec()?;
        let query: Vec<&str> = symbol.split("::").collect();
        if query.iter().any(|part| part.is_empty()) {
            return Ok(Vec::new());
        }
        let mut context = ScanContext::default();
        for package in &metadata.packages {
            if !metadata.workspace_members.contains(&package.id) { continue; }
            for target in &package.targets {
                let root = target.src_path.as_std_path();
                // Discover Rust sources through fsscanner; module traversal below
                // determines which discovered files belong to each module.
                let mut discovered = Vec::new();
                if let Some(parent) = root.parent() {
                    collect_files_fast(parent, "rs", &mut discovered);
                }
                context.source_files.extend(discovered.into_iter().filter_map(|path| path.canonicalize().ok()));
                let crate_name = target.name.replace('-', "_");
                let prefix = vec![crate_name];
                scan_file(root, &prefix, &mut context);
            }
        }

        expand_aliases(&mut context);
        let mut selected = select_files(&context, &query);
        // cargo-expand can expose macro-generated declarations, but its output
        // does not preserve reliable source locations. Use the target root as a
        // conservative candidate only when no source match was found.
        if self.expand_macros && selected.is_empty() {
            for package in &metadata.packages {
                if !metadata.workspace_members.contains(&package.id) { continue; }
                for target in &package.targets {
                    let output = Command::new("cargo")
                        .arg("expand").arg("--lib")
                        .current_dir(package.manifest_path.as_std_path().parent().unwrap_or(Path::new(".")))
                        .output();
                    if let Ok(output) = output
                        && output.status.success()
                        && let Ok(expanded) = syn::parse_file(&String::from_utf8_lossy(&output.stdout)) {
                                let mut expanded_context = ScanContext::default();
                                scan_items(&expanded.items, target.src_path.as_std_path(), Path::new("."),
                                    &[target.name.replace('-', "_")], &mut expanded_context);
                                if expanded_context.definitions.keys().any(|p| suffix_matches(p, &query))
                                    || expanded_context.implementations.iter().any(|(p, _)| suffix_matches(p, &query)) {
                                    selected.insert(target.src_path.as_std_path().to_path_buf());
                                }
                        }
                }
            }
        }
        Ok(selected.into_iter().collect())
    }
}

/// A compiler-provided crate root and crate name. Optional, but lets the
/// source-only resolver preserve real qualified module paths.
#[derive(Clone, Debug)]
pub struct RustSourceRoot {
    pub path: PathBuf,
    pub crate_name: String,
}

/// Pure source resolver for build diagnostics. Unlike CargoRustResolver,
/// this never calls cargo metadata, cargo-expand, rustc or any subprocess.
pub struct RustSourceResolver {
    sources: BTreeSet<PathBuf>,
    roots: Vec<RustSourceRoot>,
}

impl RustSourceResolver {
    pub fn from_sources<I, P>(sources: I) -> Self
    where I: IntoIterator<Item = P>, P: AsRef<Path>,
    {
        let sources = sources.into_iter().filter_map(|path| {
            let path = path.as_ref();
            if path.extension()?.to_str()? != "rs" { return None; }
            let path = path.canonicalize().ok()?;
            path.is_file().then_some(path)
        }).collect();
        Self { sources, roots: Vec::new() }
    }

    pub fn with_roots(mut self, roots: impl IntoIterator<Item = RustSourceRoot>) -> Self {
        self.roots = roots.into_iter().collect();
        self
    }

    pub fn resolve_files(&self, symbol: &str) -> Vec<PathBuf> {
        self.resolve_files_many([symbol]).remove(symbol).unwrap_or_default()
    }

    /// Index the supplied files once, then answer all symbol queries.
    /// Orphan files use a conventional module suffix, without inventing a
    /// crate identity. All results remain syntactic file candidates.
    pub fn resolve_files_many<'a>(&self, symbols: impl IntoIterator<Item = &'a str>)
        -> BTreeMap<String, Vec<PathBuf>>
    {
        let symbols: BTreeSet<_> = symbols.into_iter().collect();
        if symbols.is_empty() { return BTreeMap::new(); }
        let mut context = ScanContext { source_files: self.sources.clone(), ..Default::default() };
        for root in &self.roots {
            scan_file(&root.path, &[root.crate_name.replace('-', "_")], &mut context);
        }
        // Prefer shallower paths and conventional module roots. Any module
        // reached from a root is not independently indexed a second time.
        let mut files: Vec<_> = self.sources.iter().collect();
        files.sort_by_key(|file| (file.components().count(), !matches!(file.file_stem().and_then(|stem| stem.to_str()), Some("lib" | "main" | "mod"))));
        for file in files {
            if context.visited_files.contains(file) { continue; }
            let module = inferred_module(file);
            scan_file(file, &module, &mut context);
        }
        expand_aliases(&mut context);
        symbols.into_iter().map(|symbol| {
            let query: Vec<_> = symbol.split("::").collect();
            let files = if query.iter().any(|part| part.is_empty()) {
                Vec::new()
            } else {
                select_files(&context, &query).into_iter().collect()
            };
            (symbol.to_owned(), files)
        }).collect()
    }
}

impl SymbolResolver for RustSourceResolver {
    fn resolve(&self, symbol: &str) -> String {
        self.resolve_files(symbol).iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join("\n")
    }
}

fn inferred_module(file: &Path) -> Vec<String> {
    let mut module = vec!["<unknown-crate>".to_owned()];
    let base = file.ancestors().find(|ancestor| ancestor.file_name().is_some_and(|name| name == "src"));
    if let Some(relative) = base.and_then(|base| file.strip_prefix(base).ok())
        && let Some(parent) = relative.parent()
    {
        module.extend(parent.components().map(|part| part.as_os_str().to_string_lossy().into_owned()));
    }
    if let Some(stem) = file.file_stem().and_then(|stem| stem.to_str())
        && !matches!(stem, "lib" | "main" | "mod")
    {
        module.push(stem.to_owned());
    }
    module
}

fn expand_aliases(context: &mut ScanContext) {
    for _ in 0..context.aliases.len().saturating_add(1) {
        let mut changed = false;
        for (alias, target) in &context.aliases {
            if let Some(files) = context.definitions.get(target).cloned() {
                let entry = context.definitions.entry(alias.clone()).or_default();
                let before = entry.len();
                entry.extend(files);
                changed |= entry.len() != before;
            }
        }
        if !changed { break; }
    }
}

fn select_files(context: &ScanContext, query: &[&str]) -> BTreeSet<PathBuf> {
    let mut selected = BTreeSet::new();
    let matching_types: BTreeSet<Vec<String>> = context.definitions.keys()
        .filter(|name| suffix_matches(name, query))
        .cloned().collect();
    for name in &matching_types {
        if let Some(files) = context.definitions.get(name) {
            selected.extend(files.iter().cloned());
        }
    }
    for (name, path) in &context.implementations {
        if matching_types.contains(name) || (matching_types.is_empty() && suffix_matches(name, query)) || context.aliases.iter().any(|(alias, target)| matching_types.contains(alias) && target == name) {
            selected.insert(path.clone());
        }
    }
    selected
}

fn suffix_matches(path: &[String], query: &[&str]) -> bool {
    path.len() >= query.len()
        && path[path.len() - query.len()..].iter().zip(query).all(|(a, b)| a == b)
}

fn scan_file(file: &Path, module: &[String], context: &mut ScanContext) {
    let Ok(file) = file.canonicalize() else { return };
    if !context.source_files.contains(&file) { return; }
    if !context.visited.insert((file.clone(), module.to_vec())) { return; }
    context.visited_files.insert(file.clone());
    let Ok(source) = std::fs::read_to_string(&file) else { return };
    let ast = syn::parse_file(&source);
    // Rust's module lookup base differs between lib.rs/mod.rs and foo.rs.
    let parent = file.parent().unwrap_or(Path::new("."));
    let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let child_dir = if matches!(stem, "lib" | "main" | "mod") {
        parent.to_path_buf()
    } else {
        parent.join(stem)
    };
    match ast {
        Ok(ast) => scan_items(&ast.items, &file, &child_dir, module, context),
        Err(_) => scan_tolerant(&source, &file, &child_dir, module, context),
    }
}

fn scan_items(items: &[Item], file: &Path, child_dir: &Path, module: &[String], context: &mut ScanContext) {
    for item in items {
        match item {
            Item::Use(u) => collect_use(&u.tree, module, &[], &mut context.aliases),
            Item::Struct(s) => add_def(module, &s.ident.to_string(), file, &mut context.definitions),
            Item::Enum(s) => add_def(module, &s.ident.to_string(), file, &mut context.definitions),
            Item::Union(s) => add_def(module, &s.ident.to_string(), file, &mut context.definitions),
            Item::Trait(s) => add_def(module, &s.ident.to_string(), file, &mut context.definitions),
            Item::Fn(s) => add_def(module, &s.sig.ident.to_string(), file, &mut context.definitions),
            Item::Type(s) => add_def(module, &s.ident.to_string(), file, &mut context.definitions),
            Item::Const(s) => add_def(module, &s.ident.to_string(), file, &mut context.definitions),
            Item::Static(s) => add_def(module, &s.ident.to_string(), file, &mut context.definitions),
            Item::Mod(m) => {
                let mut nested = module.to_vec();
                nested.push(m.ident.to_string());
                if let Some((_, items)) = &m.content {
                    scan_items(items, file, &child_dir.join(m.ident.to_string()), &nested, context);
                } else {
                    let explicit = m.attrs.iter().find_map(|a| {
                        if a.path().is_ident("path") {
                            match &a.meta {
                                syn::Meta::NameValue(v) => {
                                    if let syn::Expr::Lit(e) = &v.value
                                        && let syn::Lit::Str(s) = &e.lit { return Some(s.value()); }
                                    None
                                }
                                _ => None,
                            }
                        } else { None }
                    });
                    let candidate = if let Some(path) = explicit {
                        file.parent().unwrap_or(Path::new(".")).join(path)
                    } else {
                        let a = child_dir.join(format!("{}.rs", m.ident));
                        if a.exists() { a } else { child_dir.join(m.ident.to_string()).join("mod.rs") }
                    };
                    scan_file(&candidate, &nested, context);
                }
            }
            Item::Impl(imp) => {
                if let Type::Path(ty) = imp.self_ty.as_ref()
                    && ty.qself.is_none() {
                        let parts: Vec<String> = ty.path.segments.iter().map(|s| s.ident.to_string()).collect();
                        let resolved = if parts.first().is_some_and(|s| s == "crate") {
                            [module[..1].to_vec(), parts[1..].to_vec()].concat()
                        } else if parts.first().is_some_and(|s| s == "self") {
                            [module.to_vec(), parts[1..].to_vec()].concat()
                        } else if parts.first().is_some_and(|s| s == "super") {
                            [module[..module.len().saturating_sub(1)].to_vec(), parts[1..].to_vec()].concat()
                        } else {
                            [module.to_vec(), parts].concat()
                        };
                        let resolved = context.aliases.get(&resolved).cloned().unwrap_or(resolved);
                        for item in &imp.items {
                            let name = match item {
                                syn::ImplItem::Fn(item) => Some(item.sig.ident.to_string()),
                                syn::ImplItem::Const(item) => Some(item.ident.to_string()),
                                syn::ImplItem::Type(item) => Some(item.ident.to_string()),
                                _ => None,
                            };
                            if let Some(name) = name {
                                add_def(&resolved, &name, file, &mut context.definitions);
                            }
                        }
                        context.implementations.push((resolved, file.to_path_buf()));
                }
            }
            _ => {}
        }
    }
}

fn collect_use(
    tree: &UseTree, module: &[String], prefix: &[String],
    aliases: &mut BTreeMap<Vec<String>, Vec<String>>,
) {
    match tree {
        UseTree::Path(p) => {
            let mut next = prefix.to_vec();
            next.push(p.ident.to_string());
            collect_use(&p.tree, module, &next, aliases);
        }
        UseTree::Name(n) => {
            let mut path = prefix.to_vec();
            path.push(n.ident.to_string());
            register_alias(module, &path, &n.ident.to_string(), aliases);
        }
        UseTree::Rename(r) => {
            let mut path = prefix.to_vec();
            path.push(r.ident.to_string());
            register_alias(module, &path, &r.rename.to_string(), aliases);
        }
        UseTree::Group(g) => for item in &g.items { collect_use(item, module, prefix, aliases); },
        UseTree::Glob(_) => {}
    }
}

fn register_alias(
    module: &[String], path: &[String], name: &str,
    aliases: &mut BTreeMap<Vec<String>, Vec<String>>,
) {
    let mut target = module.to_vec();
    if path.first().is_some_and(|p| p == "crate") {
        target = module[..1].to_vec();
        target.extend_from_slice(&path[1..]);
    } else if path.first().is_some_and(|p| p == "self") {
        target.extend_from_slice(&path[1..]);
    } else if path.first().is_some_and(|p| p == "super") {
        target.pop();
        target.extend_from_slice(&path[1..]);
    } else {
        target.extend_from_slice(path);
    }
    let mut alias = module.to_vec();
    alias.push(name.to_owned());
    aliases.insert(alias, target);
}

fn add_def(module: &[String], name: &str, file: &Path, defs: &mut BTreeMap<Vec<String>, BTreeSet<PathBuf>>) {
    let mut full = module.to_vec();
    full.push(name.to_owned());
    defs.entry(full).or_default().insert(file.to_path_buf());
}

impl SymbolResolver for CargoRustResolver {
    fn resolve(&self, symbol: &str) -> String {
        self.resolve_files(symbol)
            .map(|files| files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }
}

/// Recover declarations and external modules from syntactically incomplete files.
/// Normal, fully parseable files continue through syn for precise impl/alias handling.
fn scan_tolerant(source: &str, file: &Path, child_dir: &Path, module: &[String], context: &mut ScanContext) {
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&tree_sitter_rust::LANGUAGE.into()).is_err() { return; }
    let Some(tree) = parser.parse(source, None) else { return };
    scan_tolerant_node(tree.root_node(), source.as_bytes(), file, child_dir, module, context);
}

fn scan_tolerant_node(
    node: tree_sitter::Node<'_>, source: &[u8], file: &Path, child_dir: &Path,
    module: &[String], context: &mut ScanContext,
) {
    let kind = node.kind();
    let definition = matches!(kind, "struct_item" | "enum_item" | "union_item" | "trait_item" | "function_item" | "type_item" | "const_item" | "static_item");
    if definition
        && let Some(name) = node.child_by_field_name("name")
        && let Ok(name) = name.utf8_text(source)
    {
        add_def(module, name, file, &mut context.definitions);
    }
    if kind == "use_declaration" {
        // Recover syntactically valid use trees even when the surrounding file is broken.
        if let Ok(text) = node.utf8_text(source)
            && let Ok(item) = syn::parse_str::<syn::ItemUse>(text)
        {
            collect_use(&item.tree, module, &[], &mut context.aliases);
        }
    }
    if kind == "impl_item" {
        // Parsing an isolated impl with syn preserves generic types and path rules
        // without relying on the surrounding file being valid.
        if let Ok(text) = node.utf8_text(source)
            && let Ok(item) = syn::parse_str::<syn::ItemImpl>(text)
        {
            let item = Item::Impl(item);
            scan_items(&[item], file, child_dir, module, context);
        }
    }
    if kind == "mod_item"
        && let Some(name) = node.child_by_field_name("name")
        && let Ok(name) = name.utf8_text(source)
    {
        let mut nested = module.to_vec();
        nested.push(name.to_owned());
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for child in body.named_children(&mut cursor) {
                scan_tolerant_node(child, source, file, &child_dir.join(name), &nested, context);
            }
        } else {
            let candidate = child_dir.join(format!("{name}.rs"));
            let candidate = if candidate.exists() { candidate } else { child_dir.join(name).join("mod.rs") };
            scan_file(&candidate, &nested, context);
        }
        return;
    }
    // Only descend through containers. A nested function's local declarations
    // must not accidentally be indexed as module-level items.
    if matches!(kind, "source_file" | "declaration_list") {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            scan_tolerant_node(child, source, file, child_dir, module, context);
        }
    }
}
