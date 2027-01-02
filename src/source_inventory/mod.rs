// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceLanguage {
    Rust,
    C,
    Cpp,
    /// A C-compatible header whose compilation language is not known.
    COrCpp,
    Java,
    /// Verilog-family HDL diagnostics, including SystemVerilog.
    SystemVerilog,
}

pub(crate) fn is_verilog_source(path: &std::path::Path) -> bool {
    matches!(path.extension().and_then(|ext| ext.to_str()), Some("v" | "vh" | "sv" | "svh"))
}

/// The granularity of dependency evidence, not the diagnostic location.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyScope {
    #[default]
    Unavailable,
    File,
    CompilationUnit,
}

/// All entries are absolute paths. Empty and incomplete does not mean that
/// the source has no dependencies.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileDependencies {
    pub scope: DependencyScope,
    pub complete: bool,
    pub direct: Vec<PathBuf>,
    pub transitive: Vec<PathBuf>,
    /// Translation unit represented by a flat compiler dependency record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compilation_unit: Option<PathBuf>,
    /// Source or dependency artefacts supporting the result; build artefacts may be stale.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<PathBuf>,
}

pub(crate) mod compilation_database;
mod depfile;
mod inventory;
mod java_dependencies;
mod ninja_deps;
mod paths;

pub use inventory::{SourceInventory, cpp_language, is_cpp_unit};
pub use paths::{resolve_cargo_path, resolve_cargo_target};
