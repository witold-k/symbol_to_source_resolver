// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Optional project-selection facade; source-only APIs need no adapter.
use crate::{Backend, SymbolResolver};
use crate::cargo_rust::CargoRustResolver;
use crate::compile_commands_clang::{CompileCommandsClangError, CompileCommandsClangResolver};
use crate::maven_java::{MavenJavaError, MavenJavaResolver};
use std::path::Path;

/// Initialization errors for the selected backend.
#[derive(Debug)]
pub enum ResolverError {
    Cargo(cargo_metadata::Error),
    Maven(MavenJavaError),
    Clang(CompileCommandsClangError),
}
impl std::fmt::Display for ResolverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cargo(error) => write!(f, "{error}"),
            Self::Maven(error) => write!(f, "{error}"),
            Self::Clang(error) => write!(f, "{error}"),
        }
    }
}
impl std::error::Error for ResolverError {}
impl From<cargo_metadata::Error> for ResolverError {
    fn from(error: cargo_metadata::Error) -> Self { Self::Cargo(error) }
}
impl From<MavenJavaError> for ResolverError {
    fn from(error: MavenJavaError) -> Self { Self::Maven(error) }
}

impl From<CompileCommandsClangError> for ResolverError {
    fn from(error: CompileCommandsClangError) -> Self { Self::Clang(error) }
}

/// A symbol resolver configured for a particular backend.
pub struct Resolver {
    implementation: ResolverImpl,
}

enum ResolverImpl {
    CargoRust(CargoRustResolver),
    MavenJava(MavenJavaResolver),
    CompileCommandsClang(CompileCommandsClangResolver),
}

impl Resolver {
    /// Creates a resolver for the current working directory.
    ///
    /// Use `with_project_dir` to select a different Cargo project.
    pub fn new(backend: Backend) -> Self {
        Self::with_project_dir(backend, ".")
            .expect("failed to initialize resolver")
    }

    /// Creates a resolver for a specified project directory.
    pub fn with_project_dir(
        backend: Backend,
        project_dir: impl AsRef<Path>,
    ) -> Result<Self, ResolverError> {
        let implementation = match backend {
            Backend::CargoRust => ResolverImpl::CargoRust(CargoRustResolver::new(project_dir)?),
            Backend::MavenJava => ResolverImpl::MavenJava(MavenJavaResolver::new(project_dir)?),
            Backend::CompileCommandsClang => {
                ResolverImpl::CompileCommandsClang(CompileCommandsClangResolver::new(project_dir)?)
            }
        };
        Ok(Self { implementation })
    }

    pub fn resolve(&self, symbol: &str) -> String {
        match &self.implementation {
            ResolverImpl::CargoRust(resolver) => resolver.resolve(symbol),
            ResolverImpl::MavenJava(resolver) => resolver.resolve(symbol),
            ResolverImpl::CompileCommandsClang(resolver) => resolver.resolve(symbol),
        }
    }
}
