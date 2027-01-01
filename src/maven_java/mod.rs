// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Error-tolerant Java source discovery; does not invoke Maven or javac.
use crate::SymbolResolver;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
pub(crate) mod analysis;
use analysis::JavaAnalysis;
#[cfg(feature = "project-discovery")]
mod project;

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
    #[cfg(feature = "project-discovery")]
    project_dir: Option<PathBuf>,
    sources: BTreeSet<PathBuf>,
}
impl MavenJavaResolver {
    /// A pom.xml is optional: source lookup works with incomplete Maven projects.
    #[cfg(feature = "project-discovery")]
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
        Self { #[cfg(feature = "project-discovery")] project_dir: None, sources }
    }

    /// Find syntactic type/member declarations, even in broken files.
    pub fn resolve_files(&self, symbol: &str) -> Result<Vec<PathBuf>, MavenJavaError> {
        Ok(self.resolve_files_many([symbol])?.remove(symbol).unwrap_or_default())
    }

    /// Parse each source once for a batch of symbol lookups.
    pub fn resolve_files_many<'a>(&self, symbols: impl IntoIterator<Item = &'a str>)
        -> Result<BTreeMap<String, Vec<PathBuf>>, MavenJavaError>
    {
        let symbols: BTreeSet<String> = symbols.into_iter().map(str::to_owned).collect();
        if symbols.is_empty() { return Ok(BTreeMap::new()); }
        #[cfg(feature = "project-discovery")]
        let discovered;
        #[cfg(feature = "project-discovery")]
        let paths = if let Some(root) = &self.project_dir {
            discovered = project::discover(root);
            &discovered
        } else { &self.sources };
        #[cfg(not(feature = "project-discovery"))]
        let paths = &self.sources;
        Ok(JavaAnalysis::new()?.resolve(paths.iter(), &symbols))
    }
}

impl SymbolResolver for MavenJavaResolver {
    fn resolve(&self, symbol: &str) -> String {
        self.resolve_files(symbol)
            .map(|paths| paths.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }
}
