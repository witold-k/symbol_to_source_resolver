// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::{DependencyScope, FileDependencies, SourceLanguage, ninja_deps, depfile::depfile_records, compilation_database};
use crate::maven_java::analysis::JavaAnalysis;
use crate::{cargo_rust::{RustSourceResolver, RustSourceRoot}, compile_commands_clang::CompileCommandsClangResolver, maven_java::MavenJavaResolver};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};

fn is_rust(path: &Path) -> bool { path.extension().is_some_and(|ext| ext == "rs") }
fn is_java(path: &Path) -> bool { path.extension().is_some_and(|ext| ext == "java") }
fn conventional_output(name: &std::ffi::OsStr) -> bool {
    matches!(name.to_str(), Some("build" | "target" | "out"))
}

const MAX_FILES: usize = 16_384;
type SymbolMatches = BTreeMap<String, Vec<PathBuf>>;
type DependencyMatches = BTreeMap<PathBuf, FileDependencies>;

const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

pub fn cpp_language(path: &Path) -> Option<SourceLanguage> {
    match path.extension()?.to_str()? {
        "c" | "i" => Some(SourceLanguage::C),
        "C" | "cc" | "cp" | "cpp" | "cxx" | "c++" | "ii" | "hpp" | "hxx" | "hh"
        | "h++" | "ipp" | "tpp" | "tcc" | "ixx" | "cppm" => Some(SourceLanguage::Cpp),
        "h" | "H" | "inc" | "inl" => Some(SourceLanguage::COrCpp),
        _ => None,
    }
}

pub fn is_cpp_unit(path: &Path) -> bool {
    matches!(path.extension().and_then(|ext| ext.to_str()),
        Some("c" | "i" | "C" | "cc" | "cp" | "cpp" | "cxx" | "c++" | "ii" | "ixx" | "cppm"))
}

/// Prefer real canonical paths; absent files in an older dependency record
/// retain their absolute lexical paths (never reinterpret them as current).
fn absolute(base: &Path, path: &Path) -> PathBuf {
    let path = base.join(path);
    if let Ok(file) = path.canonicalize() {
        return file;
    }
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if result.file_name().is_some() => { result.pop(); }
            Component::ParentDir => {}
            other => result.push(other.as_os_str()),
        }
    }
    result
}

fn read(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let file = fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_FILE_BYTES).then_some(bytes)
}

fn add_base(bases: &mut Vec<PathBuf>, cwd: &Path, path: &Path, truncated: &mut bool) {
    let path = absolute(cwd, path);
    if path.is_dir() && !bases.contains(&path) {
        if bases.len() >= 256 { *truncated = true; }
        else { bases.push(path); }
    }
}

/// Directory messages from Ninja and recursive make (including Conan).
/// Only absolute directory notices are accepted as independent anchors.
pub(super) fn directory(line: &str) -> Option<&str> {
    let (_, text) = line.split_once("Entering directory ")?;
    let text = text.trim();
    let text = text.strip_prefix(['\'', '`', '"'])?.strip_suffix(['\'', '"'])?;
    Path::new(text).is_absolute().then_some(text)
}

/// Absolute records are independent of all observed working directories.
fn dependency_bases<'a>(bases: &'a [PathBuf], artifact: &'a Path, ninja: bool, record: &[String]) -> Vec<&'a Path> {
    if ninja {
        artifact.parent().into_iter().collect()
    } else if record.iter().all(|path| Path::new(path).is_absolute()) {
        vec![Path::new("")]
    } else {
        bases.iter().map(PathBuf::as_path).collect()
    }
}

pub struct SourceInventory {
    bases: Vec<PathBuf>,
    artifacts: Vec<PathBuf>,
    sources: BTreeSet<PathBuf>,
    generated_sources: BTreeSet<PathBuf>,
    truncated: bool,
}

impl SourceInventory {
    /// This is deliberately created only when actual diagnostic lines exist.
    /// No subprocesses, no symlink directory traversal, bounded read-only
    /// search of the project and explicitly selected build directories.
    pub fn discover(cwd: &Path, args: &[String], stdout: &str, stderr: &str) -> Self {
        Self::discover_with_roots(cwd, args, stdout, stderr, &[])
    }

    /// Include directories of Cargo's reported crate roots without metadata queries.
    pub fn discover_with_rust_roots(cwd: &Path, args: &[String], stdout: &str, stderr: &str, roots: &[RustSourceRoot]) -> Self {
        let dirs: Vec<_> = roots.iter().filter_map(|root| root.path.parent().map(Path::to_owned)).collect();
        Self::discover_with_roots(cwd, args, stdout, stderr, &dirs)
    }

    pub fn discover_with_roots(cwd: &Path, args: &[String], stdout: &str, stderr: &str, roots: &[PathBuf]) -> Self {
        let cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_owned());
        let mut truncated = false;
        let mut bases = Vec::new();
        add_base(&mut bases, &cwd, &cwd, &mut truncated);
        // Compiler-reported source roots have the same priority as the cwd.
        for root in roots {
            add_base(&mut bases, &cwd, root, &mut truncated);
        }
        let source_root_count = bases.len();
        // A path anchor is evidence for resolving relative filenames, not
        // evidence that the directory contains generated output. In particular,
        // recursive make can enter a normal source directory.
        let mut output_roots = BTreeSet::new();
        const OUTPUT_OPTIONS: &[&str] = &["--build", "--output-folder", "-B", "--test-dir", "--target-dir"];
        for (flag, path) in args.windows(2).map(|pair| (pair[0].as_str(), pair[1].as_str()))
            .chain(args.iter().filter_map(|arg| arg.split_once('=')))
        {
            if flag == "-C" || OUTPUT_OPTIONS.contains(&flag) {
                let path = absolute(&cwd, Path::new(path));
                add_base(&mut bases, &cwd, &path, &mut truncated);
                if flag != "-C" && bases[source_root_count..].contains(&path) {
                    output_roots.insert(path);
                }
            }
        }
        for line in stdout.lines().chain(stderr.lines()) {
            if let Some(path) = directory(line) {
                add_base(&mut bases, &cwd, Path::new(path), &mut truncated);
            }
        }
        for name in ["build", "target", "out"] {
            add_base(&mut bases, &cwd, Path::new(name), &mut truncated);
        }
        // Meson uses -C just like recursive make, but its setup marker
        // identifies a configured output directory independently of its name.
        // Classify all accepted anchors before assigning nested ones.
        output_roots.extend(bases[source_root_count..].iter()
            .filter(|path| path.join("meson-private/coredata.dat").is_file())
            .cloned());
        let source_roots = &bases[..source_root_count];
        let mut primary: VecDeque<_> = source_roots.iter().map(|path| (path.clone(), 0)).collect();
        let mut secondary_roots = BTreeSet::new();
        for path in &bases[source_root_count..] {
            // Anchors inside a source tree retain source priority unless the
            // relative path crosses a conventional or explicitly selected
            // output root. External anchors keep their separate budget.
            let in_source_tree = source_roots.iter().any(|root| {
                path.strip_prefix(root).is_ok_and(|relative| {
                    !relative.components().any(|part| conventional_output(part.as_os_str()))
                        && !output_roots.iter().any(|output| output.starts_with(root) && path.starts_with(output))
                })
            });
            if in_source_tree {
                primary.push_back((path.clone(), 0));
            } else {
                secondary_roots.insert(path.clone());
            }
        }
        let mut secondary: VecDeque<_> = secondary_roots.iter().map(|path| (path.clone(), 0)).collect();
        let mut visited = BTreeSet::new();
        let mut artifacts = Vec::new();
        let mut sources = BTreeSet::new();
        let mut generated_sources = BTreeSet::new();
        // Generated outputs cannot consume the source traversal budget.
        // Both queues have their own bounded, deterministic entry allowance.
        let mut primary_count = 0;
        let mut secondary_count = 0;
        loop {
            let (entry, count, generated) = if let Some(entry) = primary.pop_front() {
                (entry, &mut primary_count, false)
            } else if let Some(entry) = secondary.pop_front() {
                (entry, &mut secondary_count, true)
            } else {
                break;
            };
            let (dir, depth) = entry;
            if !visited.insert(dir.clone()) { continue; }
            if depth > 12 || *count >= MAX_FILES {
                truncated = true;
                continue;
            }
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            // Do not select an arbitrary subset based on filesystem iteration
            // order. If a directory cannot fit, omit it and record truncation.
            let mut entries: Vec<_> = entries.take(MAX_FILES - *count + 1).collect();
            if entries.len() > MAX_FILES - *count {
                truncated = true;
                *count = MAX_FILES;
                continue;
            }
            *count += entries.len();
            entries.sort_by_key(|entry| entry.as_ref().ok().map(|entry| entry.file_name()));
            for entry in entries.into_iter().flatten() {
                let path = entry.path();
                let Ok(kind) = entry.file_type() else { continue };
                if kind.is_dir() {
                    if !matches!(entry.file_name().to_str(), Some(".git" | ".pixi" | ".build-wrapper-cache" | "node_modules" | ".svn" | ".hg" | "downloads" | "sstate-cache")) {
                        if generated || secondary_roots.contains(&path)
                            || conventional_output(&entry.file_name())
                        {
                            secondary.push_back((path, depth + 1));
                        } else {
                            primary.push_back((path, depth + 1));
                        }
                    }
                } else if kind.is_file() {
                    let name = entry.file_name();
                    if cpp_language(&path).is_some() || path.extension().is_some_and(|ext| ext == "rs" || ext == "java") {
                        if generated {
                            generated_sources.insert(path.clone());
                        } else {
                            sources.insert(path.clone());
                        }
                    }
                    if name == "compile_commands.json" {
                        // Only the recorded compiler working directories, not
                        // command strings (which are never executed).
                        if entry.metadata().is_ok_and(|metadata| metadata.len() > MAX_FILE_BYTES) {
                            truncated = true;
                        }
                        if let Some(bytes) = read(&path)
                            && let Ok(entries) = compilation_database::entries(&path, &bytes)
                        {
                            for entry in entries {
                                add_base(&mut bases, &cwd, &entry.directory, &mut truncated);
                                if let Some(file) = entry.file {
                                    let file = absolute(&entry.directory, &file);
                                    if cpp_language(&file).is_some() { sources.insert(file); }
                                }
                            }
                        }
                    } else if name == ".ninja_deps" || path.extension().is_some_and(|ext| ext == "d") {
                        artifacts.push(path);
                        if name == ".ninja_deps" {
                            add_base(&mut bases, &cwd, &dir, &mut truncated);
                        }
                    }
                    if matches!(name.to_str(), Some("build.ninja" | "Makefile" | "CMakeCache.txt")) {
                        add_base(&mut bases, &cwd, &dir, &mut truncated);
                    }
                }
            }
        }
        // An explicitly named depfile need not have the standard extension.
        for pair in args.windows(2) {
            if pair[0] == "-MF" {
                let path = absolute(&cwd, Path::new(&pair[1]));
                if path.is_file() && !artifacts.contains(&path) {
                    artifacts.push(path);
                }
            }
        }
        artifacts.sort();
        artifacts.dedup();
        Self { bases, artifacts, sources, generated_sources, truncated }
    }

    /// Whether an anchor, directory-entry or depth bound stopped discovery.
    /// Even a non-truncated inventory is not an exhaustive compiler index.
    pub fn discovery_truncated(&self) -> bool { self.truncated }

    pub fn resolve(&self, reported: &str) -> Option<PathBuf> {
        if reported.is_empty() || reported.starts_with('<') { return None; }
        let path = Path::new(reported);
        if path.is_absolute() {
            return Some(absolute(Path::new(""), path));
        }
        let candidates: BTreeSet<_> = self.bases.iter()
            .filter_map(|base| base.join(path).canonicalize().ok())
            .filter(|file| file.is_file()).collect();
        (candidates.len() == 1).then(|| candidates.into_iter().next()).flatten()
    }

    /// Reuse discovery; no separate project scan. Prefer the actual compiler
    /// locations and observed dependency files, then other source candidates.
    /// The budget limits tolerant symbol parsing on large projects.
    fn symbol_sources(&self, preferred: BTreeSet<PathBuf>, accepts: impl Fn(&Path) -> bool) -> (Vec<PathBuf>, bool) {
        let mut truncated = false;
        let mut budget = 32 * 1024 * 1024;
        let mut selected = BTreeSet::new();
        for path in preferred.iter().chain(&self.sources).chain(&self.generated_sources) {
            if selected.contains(path) || !accepts(path) {
                continue;
            }
            let Ok(metadata) = fs::metadata(path) else { continue };
            let size = metadata.len();
            if metadata.is_file() && size <= 2 * 1024 * 1024 && size <= budget {
                selected.insert(path.clone());
                budget -= size;
            } else if metadata.is_file() {
                truncated = true;
            }
        }
        (selected.into_iter().collect(), truncated)
    }

    pub fn cpp_dependencies(&self, units: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, FileDependencies> {
        self.cpp_dependencies_with_status(units).0
    }

    pub(crate) fn cpp_dependencies_with_status(&self, units: &BTreeSet<PathBuf>) -> (DependencyMatches, bool) {
        self.dependencies_matching(units, is_cpp_unit)
    }

    /// Existing Cargo dep-info, only when the absolute crate root identifies it.
    pub fn rust_dependencies(&self, units: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, FileDependencies> {
        self.rust_dependencies_with_status(units).0
    }

    pub(crate) fn rust_dependencies_with_status(&self, units: &BTreeSet<PathBuf>) -> (DependencyMatches, bool) {
        self.dependencies_matching(units, |path| path.is_absolute() && is_rust(path))
    }

    /// Syntactic Java dependency evidence, independent of Maven/javac.
    pub fn java_dependencies(&self, files: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, FileDependencies> {
        if files.is_empty() { return BTreeMap::new(); }
        let Ok(mut analysis) = JavaAnalysis::new() else { return BTreeMap::new(); };
        super::java_dependencies::dependencies(&mut analysis, &self.symbol_sources(files.clone(), is_java).0, files)
    }

    /// Reuse parsed Java facts across dependency and symbol enrichment while
    /// retaining the original independent source selection budgets.
    pub(crate) fn java_enrichment(&self, files: &BTreeSet<PathBuf>, queries: &BTreeSet<String>)
        -> (DependencyMatches, SymbolMatches, bool)
    {
        let Ok(mut analysis) = JavaAnalysis::new() else { return Default::default(); };
        let mut truncated = self.truncated;
        let dependencies = if files.is_empty() { BTreeMap::new() } else {
            let (sources, limited) = self.symbol_sources(files.clone(), is_java);
            truncated |= limited;
            super::java_dependencies::dependencies(&mut analysis, &sources, files)
        };
        let symbols = if queries.is_empty() { BTreeMap::new() } else {
            let preferred = files.iter().cloned().chain(dependencies.values().flat_map(|d| d.transitive.iter().cloned())).collect();
            let (sources, limited) = self.symbol_sources(preferred, is_java);
            truncated |= limited;
            analysis.resolve(sources.iter(), queries)
        };
        (dependencies, symbols, truncated)
    }

    /// Resolve a batch within the bounded inventory, preferring diagnostic
    /// locations and observed dependencies. No backend command is executed.
    pub fn resolve_symbols(&self, language: SourceLanguage, preferred: BTreeSet<PathBuf>, queries: &BTreeSet<String>, rust_roots: Vec<RustSourceRoot>) -> SymbolMatches {
        self.resolve_symbols_with_status(language, preferred, queries, rust_roots).0
    }

    /// As above, including whether discovery or indexing limits omitted work.
    pub fn resolve_symbols_with_status(&self, language: SourceLanguage, preferred: BTreeSet<PathBuf>, queries: &BTreeSet<String>, rust_roots: Vec<RustSourceRoot>) -> (SymbolMatches, bool) {
        if queries.is_empty() { return (BTreeMap::new(), self.truncated); }
        let symbols = queries.iter().map(String::as_str);
        let accepts: fn(&Path) -> bool = match language {
            SourceLanguage::C | SourceLanguage::Cpp | SourceLanguage::COrCpp => |path| cpp_language(path).is_some(),
            SourceLanguage::Rust => is_rust,
            SourceLanguage::Java => is_java,
            // HDL diagnostics currently retain only compiler-reported evidence.
            SourceLanguage::SystemVerilog => |_| false,
        };
        let (sources, limited) = self.symbol_sources(preferred, accepts);
        let (matches, indexing_limited) = match language {
            SourceLanguage::C | SourceLanguage::Cpp | SourceLanguage::COrCpp => {
                (CompileCommandsClangResolver::from_sources(sources).resolve_files_many(symbols), false)
            }
            SourceLanguage::Rust => RustSourceResolver::from_sources(sources)
                .with_roots(rust_roots).resolve_files_many_with_status(symbols),
            SourceLanguage::Java => (MavenJavaResolver::from_sources(sources)
                .resolve_files_many(symbols).unwrap_or_default(), false),
            SourceLanguage::SystemVerilog => (queries.iter().map(|name| (name.clone(), Vec::new())).collect(), false),
        };
        (matches, self.truncated || limited || indexing_limited)
    }

    fn dependencies_matching(&self, units: &BTreeSet<PathBuf>, is_source: impl Fn(&Path) -> bool) -> (DependencyMatches, bool) {
        // Read each artefact at most once per stage. Records are flat and may
        // be from an earlier build. Conflicting configurations are ambiguous.
        if units.is_empty() {
            return (BTreeMap::new(), self.truncated);
        }
        let mut truncated = self.truncated;
        type Candidates = (BTreeSet<BTreeSet<PathBuf>>, BTreeSet<PathBuf>);
        let mut matches = BTreeMap::<PathBuf, Candidates>::new();
        let names: BTreeSet<_> = units.iter().filter_map(|path| path.file_name()).collect();
        let mut budget = 64 * 1024 * 1024;
        for artifact in &self.artifacts {
            let Ok(metadata) = fs::metadata(artifact) else { continue };
            if metadata.len() > budget {
                // Incomplete search: do not claim a unique configuration.
                return (BTreeMap::new(), true);
            }
            if metadata.len() > MAX_FILE_BYTES {
                truncated = true;
                continue;
            }
            let Some(bytes) = read(artifact) else { continue };
            budget = budget.saturating_sub(bytes.len() as u64);
            let ninja = artifact.file_name().is_some_and(|name| name == ".ninja_deps");
            let records = if ninja {
                ninja_deps::records(&bytes).unwrap_or_default()
            } else {
                std::str::from_utf8(&bytes).map(depfile_records).unwrap_or_default()
            };
            for record in records {
                // GCC/Clang dependency lists put the input translation unit
                // first. Never infer a header's dependencies from unrelated
                // objects merely because that header occurs in their lists.
                let Some(source) = record.first().map(Path::new).filter(|path| is_source(path)) else { continue };
                if !source.file_name().is_some_and(|name| names.contains(name)) {
                    continue;
                }
                let bases = dependency_bases(&self.bases, artifact, ninja, &record);
                for base in bases {
                    let unit = absolute(base, source);
                    if !units.contains(&unit) { continue; }
                    let paths: BTreeSet<_> = record.iter().skip(1)
                        .map(|path| absolute(base, Path::new(path)))
                        .filter(|path| path != &unit).collect();
                    // An absolute source is not proof of the working directory
                    // for relative header paths in a standalone depfile.
                    if !ninja && record.iter().skip(1).any(|p| !Path::new(p).is_absolute())
                        && paths.iter().any(|path| !path.is_file())
                    {
                        continue;
                    }
                    let (candidates, evidence) = matches.entry(unit).or_default();
                    candidates.insert(paths);
                    evidence.insert(artifact.clone());
                }
            }
        }
        let dependencies = matches.into_iter().filter_map(|(unit, (candidates, evidence))| {
            if candidates.len() != 1 { return None; }
            Some((unit.clone(), FileDependencies {
                scope: DependencyScope::CompilationUnit,
                complete: false,
                direct: Vec::new(),
                transitive: candidates.into_iter().next()?.into_iter().collect(),
                compilation_unit: Some(unit),
                evidence: evidence.into_iter().collect(),
            }))
        }).collect();
        (dependencies, truncated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_relative_depfiles_need_all_directory_anchors() {
        let cwd = std::env::current_dir().unwrap();
        let bases: Vec<_> = (0..201).map(|i| cwd.join(format!("anchor{i}"))).collect();
        let artifact = cwd.join("build/main.d");
        let absolute = vec![cwd.join("src/main.cpp").to_string_lossy().into_owned(), cwd.join("include/header.h").to_string_lossy().into_owned()];
        assert_eq!(dependency_bases(&bases, &artifact, false, &absolute), [Path::new("")]);
        let mut mixed = absolute;
        mixed[1] = "include/header.h".into();
        assert_eq!(dependency_bases(&bases, &artifact, false, &mixed).len(), bases.len());
        assert_eq!(dependency_bases(&bases, &artifact, true, &mixed), [artifact.parent().unwrap()]);
    }
}
