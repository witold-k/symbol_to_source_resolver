// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Conservative Java source dependency evidence from explicit imports.
//! This is not a javac name resolver: wildcard, generated, external and
//! implicit type dependencies may be missing.
use super::{DependencyScope, FileDependencies};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use crate::maven_java::analysis::JavaAnalysis;

/// Build an exact qualified-type index and a direct import graph in one
/// bounded source pass. Do not select ambiguous definitions or infer a
/// dependency from matching only a file name or unqualified symbol.
pub(super) fn dependencies(analysis: &mut JavaAnalysis, sources: &[PathBuf], requested: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, FileDependencies> {
    let mut types = BTreeMap::<String, BTreeSet<PathBuf>>::new();
    let mut references = BTreeMap::<PathBuf, BTreeSet<String>>::new();
    for path in sources {
        let Some(facts) = analysis.file(path) else { continue };
        for name in &facts.types {
            types.entry(name.clone()).or_default().insert(path.clone());
        }
        references.insert(path.clone(), facts.imports.clone());
    }
    let graph: BTreeMap<_, BTreeSet<_>> = references.into_iter().map(|(path, imports)| {
        let edges = imports.iter().filter_map(|name| types.get(name))
            .filter(|files| files.len() == 1).flatten().filter(|file| *file != &path).cloned().collect();
        (path, edges)
    }).collect();
    requested.iter().filter_map(|file| {
        let direct = graph.get(file)?;
        // An empty import result is not proof of no dependencies.
        if direct.is_empty() { return None; }
        let mut visited = BTreeSet::from([file.clone()]);
        let mut queue: VecDeque<_> = direct.iter().cloned().collect();
        while let Some(path) = queue.pop_front() {
            if visited.insert(path.clone()) && let Some(edges) = graph.get(&path) {
                queue.extend(edges.iter().filter(|edge| !visited.contains(*edge)).cloned());
            }
        }
        visited.remove(file);
        let evidence = std::iter::once(file.clone()).chain(visited.iter().cloned()).collect();
        Some((file.clone(), FileDependencies {
            scope: DependencyScope::File, complete: false,
            direct: direct.iter().cloned().collect(),
            transitive: visited.into_iter().collect(), compilation_unit: None, evidence,
        }))
    }).collect()
}
