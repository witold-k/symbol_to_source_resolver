// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Optional Cargo project discovery and macro expansion.
use super::*;
use fsscanner::fsscanner_base::collect_files_fast;
use std::process::Command;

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

impl SymbolResolver for CargoRustResolver {
    fn resolve(&self, symbol: &str) -> String {
        self.resolve_files(symbol)
            .map(|files| files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }
}
