// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Read directory and file evidence only; never execute command strings.
use crate::compile_commands_clang::CompileCommandsClangError;
use std::path::{Path, PathBuf};

pub(crate) struct Entry {
    pub(crate) directory: PathBuf,
    pub(crate) file: Option<PathBuf>,
}

pub(crate) fn entries(db: &Path, bytes: &[u8]) -> Result<Vec<Entry>, CompileCommandsClangError> {
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    let entries = value.as_array().ok_or(CompileCommandsClangError::InvalidDatabase)?;
    Ok(entries.iter().filter_map(|entry| {
        let directory = Path::new(entry.get("directory")?.as_str()?);
        let directory = if directory.is_absolute() { directory.to_owned() }
            else { db.parent().unwrap_or(Path::new(".")).join(directory) };
        let file = entry.get("file").and_then(|v| v.as_str()).map(PathBuf::from);
        Some(Entry { directory, file })
    }).collect())
}
