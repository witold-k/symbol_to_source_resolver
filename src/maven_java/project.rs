// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Optional Maven-layout source discovery.
use super::*;
use fsscanner::fsscanner_base::collect_files_fast;

pub(super) fn discover(root: &Path) -> BTreeSet<PathBuf> {
    let mut discovered = Vec::new();
    collect_files_fast(root, "java", &mut discovered);
    discovered.into_iter().filter(|path| is_source_path(root, path))
        .filter_map(|path| path.canonicalize().ok()).collect()
}

fn is_source_path(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else { return false };
    let parts: Vec<String> = relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
    !parts.iter().any(|part| matches!(part.as_str(), "target" | ".git"))
        && parts.windows(3).any(|window| window == ["src", "main", "java"] || window == ["src", "test", "java"])
}
