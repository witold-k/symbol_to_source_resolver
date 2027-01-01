// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Cargo-based Rust source discovery (syntactic, not compiler name resolution).

use crate::SymbolResolver;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use syn::{Item, Type, UseTree};
use std::rc::Rc;

// Bound qualified module expansion independently of physical file count.
// A noncyclic graph can still have exponentially many qualified paths.
const MAX_MODULE_DEPTH: usize = 64;
const MAX_MODULE_VISITS: usize = 16_384;
const MAX_INDEX_WORK: usize = 262_144;
const MAX_PARSE_CACHE_BYTES: usize = 4 * 1024 * 1024;
const MAX_PARSE_BYTES: usize = 64 * 1024 * 1024;

enum ParsedFile {
    Syn(syn::File),
    Tolerant { source: String, tree: tree_sitter::Tree },
}

#[derive(Default)]
struct ScanContext {
    source_files: BTreeSet<PathBuf>,
    visited: BTreeSet<(PathBuf, Vec<String>)>,
    active_files: BTreeSet<PathBuf>,
    visited_files: BTreeSet<PathBuf>,
    definitions: BTreeMap<Vec<String>, BTreeSet<PathBuf>>,
    implementations: Vec<(Vec<String>, PathBuf)>,
    aliases: BTreeMap<Vec<String>, Vec<String>>,
    parsed: BTreeMap<PathBuf, Rc<ParsedFile>>,
    cached_bytes: usize,
    parsed_bytes: usize,
    work: usize,
    truncated: bool,
}

impl ScanContext {
    fn index_step(&mut self, module: &[String]) -> bool {
        if module.len() > MAX_MODULE_DEPTH || self.work >= MAX_INDEX_WORK {
            self.truncated = true;
            return false;
        }
        self.work += 1;
        true
    }

    fn expansion_exhausted(&mut self) -> bool {
        if self.visited.len() >= MAX_MODULE_VISITS || self.work >= MAX_INDEX_WORK {
            self.truncated = true;
            true
        } else {
            false
        }
    }

    fn parse(&mut self, file: &Path) -> Option<Rc<ParsedFile>> {
        if let Some(parsed) = self.parsed.get(file) {
            return Some(Rc::clone(parsed));
        }
        use std::io::Read;
        let remaining = MAX_PARSE_BYTES - self.parsed_bytes;
        let input = std::fs::File::open(file).ok()?;
        if input.metadata().ok()?.len() > remaining as u64 {
            self.truncated = true;
            return None;
        }
        let mut source = String::new();
        input.take(remaining as u64 + 1).read_to_string(&mut source).ok()?;
        let size = source.len();
        if size > remaining {
            self.truncated = true;
            return None;
        }
        self.parsed_bytes += size;
        let parsed = Rc::new(match syn::parse_file(&source) {
            Ok(ast) => ParsedFile::Syn(ast),
            Err(_) => {
                let mut parser = tree_sitter::Parser::new();
                parser.set_language(&tree_sitter_rust::LANGUAGE.into()).ok()?;
                let tree = parser.parse(&source, None)?;
                ParsedFile::Tolerant { source, tree }
            }
        });
        if self.parsed.len() < 2048 && size <= MAX_PARSE_CACHE_BYTES - self.cached_bytes {
            self.cached_bytes += size;
            self.parsed.insert(file.to_owned(), Rc::clone(&parsed));
        }
        Some(parsed)
    }
}

#[cfg(feature = "project-discovery")]
mod project;
#[cfg(feature = "project-discovery")]
pub use project::CargoRustResolver;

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
        self.resolve_files_many_with_status(symbols).0
    }

    /// As above, also report whether an indexing bound omitted work.
    pub fn resolve_files_many_with_status<'a>(&self, symbols: impl IntoIterator<Item = &'a str>)
        -> (BTreeMap<String, Vec<PathBuf>>, bool)
    {
        let symbols: BTreeSet<_> = symbols.into_iter().collect();
        if symbols.is_empty() { return (BTreeMap::new(), false); }
        let mut context = ScanContext { source_files: self.sources.clone(), ..Default::default() };
        for root in &self.roots {
            if context.expansion_exhausted() { break; }
            scan_file(&root.path, &[root.crate_name.replace('-', "_")], &mut context);
        }
        // Prefer shallower paths and conventional module roots. Any module
        // reached from a root is not independently indexed a second time.
        let mut files: Vec<_> = self.sources.iter().collect();
        files.sort_by_key(|file| (file.components().count(), !matches!(file.file_stem().and_then(|stem| stem.to_str()), Some("lib" | "main" | "mod"))));
        for file in files {
            if context.visited_files.contains(file) { continue; }
            if context.expansion_exhausted() { break; }
            let module = inferred_module(file);
            scan_file(file, &module, &mut context);
        }
        expand_aliases(&mut context);
        let matches = symbols.into_iter().map(|symbol| {
            let query: Vec<_> = symbol.split("::").collect();
            let files = if query.iter().any(|part| part.is_empty()) {
                Vec::new()
            } else {
                select_files(&context, &query).into_iter().collect()
            };
            (symbol.to_owned(), files)
        }).collect();
        (matches, context.truncated)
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
    'passes: for _ in 0..context.aliases.len().saturating_add(1) {
        let mut changed = false;
        for (alias, target) in &context.aliases {
            if context.work >= MAX_INDEX_WORK {
                context.truncated = true;
                break 'passes;
            }
            context.work += 1;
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
    let alias_targets: BTreeSet<_> = context.aliases.iter()
        .filter(|(alias, _)| matching_types.contains(*alias))
        .map(|(_, target)| target).collect();
    for (name, path) in &context.implementations {
        if matching_types.contains(name) || (matching_types.is_empty() && suffix_matches(name, query)) || alias_targets.contains(name) {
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
    // Module names grow on recursive #[path] references; only the active
    // physical-file chain detects cycles without dropping valid sibling aliases.
    if context.active_files.contains(&file) || !context.source_files.contains(&file) { return; }
    if module.len() > MAX_MODULE_DEPTH {
        context.truncated = true;
        return;
    }
    if context.expansion_exhausted() { return; }
    if !context.visited.insert((file.clone(), module.to_vec())) { return; }
    context.visited_files.insert(file.clone());
    let Some(parsed) = context.parse(&file) else { return };
    context.active_files.insert(file.clone());
    // Rust's module lookup base differs between lib.rs/mod.rs and foo.rs.
    let parent = file.parent().unwrap_or(Path::new("."));
    let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let child_dir = if matches!(stem, "lib" | "main" | "mod") {
        parent.to_path_buf()
    } else {
        parent.join(stem)
    };
    match parsed.as_ref() {
        ParsedFile::Syn(ast) => scan_items(&ast.items, &file, &child_dir, module, context),
        ParsedFile::Tolerant { source, tree } =>
            scan_tolerant_node(tree.root_node(), source.as_bytes(), &file, &child_dir, module, context),
    }
    context.active_files.remove(&file);
}

fn scan_items(items: &[Item], file: &Path, child_dir: &Path, module: &[String], context: &mut ScanContext) {
    for item in items {
        if !context.index_step(module) { break; }
        match item {
            Item::Use(u) => collect_use(&u.tree, module, &[], context),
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
                            if !context.index_step(module) { break; }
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
    context: &mut ScanContext,
) {
    if !context.index_step(module) { return; }
    match tree {
        UseTree::Path(p) => {
            let mut next = prefix.to_vec();
            next.push(p.ident.to_string());
            collect_use(&p.tree, module, &next, context);
        }
        UseTree::Name(n) => {
            let mut path = prefix.to_vec();
            path.push(n.ident.to_string());
            register_alias(module, &path, &n.ident.to_string(), &mut context.aliases);
        }
        UseTree::Rename(r) => {
            let mut path = prefix.to_vec();
            path.push(r.ident.to_string());
            register_alias(module, &path, &r.rename.to_string(), &mut context.aliases);
        }
        UseTree::Group(g) => for item in &g.items { collect_use(item, module, prefix, context); },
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

// Recover module-level declarations from syntactically incomplete files.
fn scan_tolerant_node(
    node: tree_sitter::Node<'_>, source: &[u8], file: &Path, child_dir: &Path,
    module: &[String], context: &mut ScanContext,
) {
    if !context.index_step(module) { return; }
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
            collect_use(&item.tree, module, &[], context);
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
