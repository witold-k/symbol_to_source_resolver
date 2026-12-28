// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::{DependencyScope, FileDependencies, SourceLanguage, ninja_deps};
use crate::{cargo_rust::{RustSourceResolver, RustSourceRoot}, compile_commands_clang::CompileCommandsClangResolver, maven_java::MavenJavaResolver};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};

fn is_rust(path: &Path) -> bool { path.extension().is_some_and(|ext| ext == "rs") }
fn is_java(path: &Path) -> bool { path.extension().is_some_and(|ext| ext == "java") }

const MAX_FILES: usize = 16_384;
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

fn add_base(bases: &mut Vec<PathBuf>, cwd: &Path, path: &Path) {
    if bases.len() >= 256 {
        return;
    }
    let path = absolute(cwd, path);
    if path.is_dir() && !bases.contains(&path) {
        bases.push(path);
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

pub struct SourceInventory {
    bases: Vec<PathBuf>,
    artifacts: Vec<PathBuf>,
    sources: BTreeSet<PathBuf>,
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
        let mut bases = Vec::new();
        add_base(&mut bases, &cwd, &cwd);
        for pair in args.windows(2) {
            if matches!(pair[0].as_str(), "--build" | "--output-folder" | "-C" | "-B" | "--test-dir" | "--target-dir") {
                add_base(&mut bases, &cwd, Path::new(&pair[1]));
            }
        }
        for arg in args {
            if let Some(path) = arg.strip_prefix("--output-folder=") {
                add_base(&mut bases, &cwd, Path::new(path));
            }
        }
        for line in stdout.lines().chain(stderr.lines()) {
            if let Some(path) = directory(line) {
                add_base(&mut bases, &cwd, Path::new(path));
            }
        }
        for name in ["build", "target", "out"] {
            add_base(&mut bases, &cwd, Path::new(name));
        }
        for root in roots {
            add_base(&mut bases, &cwd, root);
        }
        let mut queue: VecDeque<_> = bases.iter().rev().map(|path| (path.clone(), 0)).collect();
        let mut visited = BTreeSet::new();
        let mut artifacts = Vec::new();
        let mut sources = BTreeSet::new();
        let mut count = 0;
        while let Some((dir, depth)) = queue.pop_front() {
            if !visited.insert(dir.clone()) || depth > 12 || count >= MAX_FILES {
                continue;
            }
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                count += 1;
                if count > MAX_FILES { break; }
                let path = entry.path();
                let Ok(kind) = entry.file_type() else { continue };
                if kind.is_dir() {
                    if !matches!(entry.file_name().to_str(), Some(".git" | ".pixi" | ".build-wrapper-cache" | "node_modules" | ".svn" | ".hg" | "downloads" | "sstate-cache")) {
                        queue.push_back((path, depth + 1));
                    }
                } else if kind.is_file() {
                    let name = entry.file_name();
                    if cpp_language(&path).is_some() || path.extension().is_some_and(|ext| ext == "rs" || ext == "java") {
                        sources.insert(path.clone());
                    }
                    if name == "compile_commands.json" {
                        // Only the recorded compiler working directories, not
                        // command strings (which are never executed).
                        if let Some(bytes) = read(&path)
                            && let Ok(entries) = serde_json::from_slice::<Vec<serde_json::Value>>(&bytes)
                        {
                            for entry in entries {
                                if let Some(dir) = entry.get("directory").and_then(|v| v.as_str())
                                    && Path::new(dir).is_absolute()
                                {
                                    add_base(&mut bases, &cwd, Path::new(dir));
                                    if let Some(file) = entry.get("file").and_then(|v| v.as_str()) {
                                        let file = absolute(Path::new(dir), Path::new(file));
                                        if cpp_language(&file).is_some() {
                                            sources.insert(file);
                                        }
                                    }
                                }
                            }
                        }
                    } else if name == ".ninja_deps" || path.extension().is_some_and(|ext| ext == "d") {
                        artifacts.push(path);
                        if name == ".ninja_deps" {
                            add_base(&mut bases, &cwd, &dir);
                        }
                    }
                    if matches!(name.to_str(), Some("build.ninja" | "Makefile" | "CMakeCache.txt")) {
                        add_base(&mut bases, &cwd, &dir);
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
        Self { bases, artifacts, sources }
    }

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
    fn symbol_sources(&self, preferred: BTreeSet<PathBuf>, accepts: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
        let mut budget = 32 * 1024 * 1024;
        let mut selected = BTreeSet::new();
        for path in preferred.iter().chain(&self.sources) {
            if selected.contains(path) || !accepts(path) {
                continue;
            }
            let Ok(metadata) = fs::metadata(path) else { continue };
            let size = metadata.len();
            if metadata.is_file() && size <= 2 * 1024 * 1024 && size <= budget {
                selected.insert(path.clone());
                budget -= size;
            }
        }
        selected.into_iter().collect()
    }

    pub fn cpp_dependencies(&self, units: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, FileDependencies> {
        self.dependencies_matching(units, is_cpp_unit)
    }

    /// Existing Cargo dep-info, only when the absolute crate root identifies it.
    pub fn rust_dependencies(&self, units: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, FileDependencies> {
        self.dependencies_matching(units, |path| path.is_absolute() && is_rust(path))
    }

    /// Syntactic Java dependency evidence, independent of Maven/javac.
    pub fn java_dependencies(&self, files: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, FileDependencies> {
        if files.is_empty() { return BTreeMap::new(); }
        super::java_dependencies::dependencies(&self.symbol_sources(files.clone(), is_java), files)
    }

    /// Resolve a batch within the bounded inventory, preferring diagnostic
    /// locations and observed dependencies. No backend command is executed.
    pub fn resolve_symbols(&self, language: SourceLanguage, preferred: BTreeSet<PathBuf>, queries: &BTreeSet<String>, rust_roots: Vec<RustSourceRoot>) -> BTreeMap<String, Vec<PathBuf>> {
        if queries.is_empty() { return BTreeMap::new(); }
        let symbols = queries.iter().map(String::as_str);
        match language {
            SourceLanguage::C | SourceLanguage::Cpp | SourceLanguage::COrCpp => {
                CompileCommandsClangResolver::from_sources(self.symbol_sources(preferred, |path| cpp_language(path).is_some())).resolve_files_many(symbols)
            }
            SourceLanguage::Rust => RustSourceResolver::from_sources(self.symbol_sources(preferred, is_rust))
                .with_roots(rust_roots).resolve_files_many(symbols),
            SourceLanguage::Java => MavenJavaResolver::from_sources(self.symbol_sources(preferred, is_java))
                .resolve_files_many(symbols).unwrap_or_default(),
        }
    }

    fn dependencies_matching(&self, units: &BTreeSet<PathBuf>, is_source: impl Fn(&Path) -> bool) -> BTreeMap<PathBuf, FileDependencies> {
        // Read each artefact at most once per stage. Records are flat and may
        // be from an earlier build. Conflicting configurations are ambiguous.
        if units.is_empty() {
            return BTreeMap::new();
        }
        type Candidates = (BTreeSet<BTreeSet<PathBuf>>, BTreeSet<PathBuf>);
        let mut matches = BTreeMap::<PathBuf, Candidates>::new();
        let names: BTreeSet<_> = units.iter().filter_map(|path| path.file_name()).collect();
        let mut budget = 64 * 1024 * 1024;
        for artifact in &self.artifacts {
            let Ok(metadata) = fs::metadata(artifact) else { continue };
            if metadata.len() > budget {
                // Incomplete search: do not claim a unique configuration.
                return BTreeMap::new();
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
                let bases: Vec<&Path> = if ninja {
                    artifact.parent().into_iter().collect()
                } else {
                    self.bases.iter().map(PathBuf::as_path).collect()
                };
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
        matches.into_iter().filter_map(|(unit, (candidates, evidence))| {
            if candidates.len() != 1 { return None; }
            Some((unit.clone(), FileDependencies {
                scope: DependencyScope::CompilationUnit,
                complete: false,
                direct: Vec::new(),
                transitive: candidates.into_iter().next()?.into_iter().collect(),
                compilation_unit: Some(unit),
                evidence: evidence.into_iter().collect(),
            }))
        }).collect()
    }
}

/// Parse the dependency side of Make rules, preserving escaped spaces,
/// hashes, dollar signs and line continuations. Empty -MP rules contribute
/// no dependencies. No shell evaluation or make expansion.
fn depfile_records(input: &str) -> Vec<Vec<String>> {
    let joined = input.replace("\\\r\n", " ").replace("\\\n", " ");
    let mut records = Vec::new();
    for line in joined.lines() {
        let mut escaped = false;
        let mut separator = None;
        for (i, ch) in line.char_indices() {
            if escaped { escaped = false; continue; }
            if ch == '\\' { escaped = true; continue; }
            if ch == ':' && line[i + 1..].chars().next().is_none_or(char::is_whitespace) {
                separator = Some(i + 1);
                break;
            }
        }
        let Some(start) = separator else { continue };
        let mut words = Vec::new();
        let mut word = String::new();
        let mut chars = line[start..].chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '#' => break,
                '\\' if chars.peek().is_some_and(|c| c.is_whitespace() || matches!(c, '#' | '\\' | ':')) => {
                    word.push(chars.next().unwrap());
                }
                '$' if chars.peek() == Some(&'$') => { chars.next(); word.push('$'); }
                c if c.is_whitespace() => {
                    if !word.is_empty() { words.push(std::mem::take(&mut word)); }
                }
                c => word.push(c),
            }
        }
        if !word.is_empty() { words.push(word); }
        if !words.is_empty() { records.push(words); }
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escaped_depfiles_and_phony_rules() {
        let data = "obj.o: src/main.c include/a\\ b.h \\\n include/hash\\#x.h include/$$x.h\na\\ b.h:\n";
        assert_eq!(depfile_records(data), vec![vec!["src/main.c", "include/a b.h", "include/hash#x.h", "include/$x.h"]]);
    }
}
