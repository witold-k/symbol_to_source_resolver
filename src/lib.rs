// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Resolve source-code symbols using a selectable language/build-system backend.

pub mod cargo_rust;
pub mod diagnostics;
pub mod compile_commands_clang;
pub mod maven_java;
pub mod source_inventory;

#[cfg(feature = "project-discovery")]
mod project;
#[cfg(feature = "project-discovery")]
pub use project::{Resolver, ResolverError};

/// Available symbol resolution backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Backend {
    CargoRust,
    MavenJava,
    CompileCommandsClang,
}

/// Common interface for resolving a symbol to source code.
pub trait SymbolResolver {
    fn resolve(&self, symbol: &str) -> String;
}
