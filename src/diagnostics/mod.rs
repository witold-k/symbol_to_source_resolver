// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Parse previously captured compiler output, resolve source locations and
//! enrich diagnostics using existing local evidence. No compiler, build tool
//! or metadata subprocess is launched by this API.

mod cargo;
mod cpp;
mod enrichment;
mod java;
mod model;
mod text;
mod yosys;

pub use model::{
    DependencyScope, Diagnostic, DiagnosticDependencies, DiagnosticFrame, DiagnosticFrameKind,
    DiagnosticLanguage, DiagnosticLocation, DiagnosticNote, DiagnosticSymbol,
};
use std::path::Path;

/// Observed execution context. The caller owns execution and output capture.
pub struct DiagnosticInput<'a> {
    /// Effective working directory of the captured command.
    pub cwd: &'a Path,
    /// Observed executable (possibly a forwarding build tool).
    pub program: &'a str,
    /// Observed arguments, used as source-inventory evidence.
    pub args: &'a [String],
    pub stdout: &'a str,
    pub stderr: &'a str,
}

/// Select which formats to parse. The default recognizes all supported formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseOptions {
    /// Read Cargo compiler-message JSON events from stdout.
    pub cargo_json: bool,
    /// Read native C/C++, Java and Yosys HDL messages and textual compiler panic stacks.
    pub text: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            cargo_json: true,
            text: true,
        }
    }
}

/// Parse and enrich with one lazily discovered native inventory per capture.
/// Cargo may require separate crate-root/stream evidence. Preserve order:
/// Cargo JSON, Rust compiler panics, C/C++, Java, then Yosys. Unrecognized or
/// malformed messages do not prevent parsing other diagnostics.
pub fn parse(input: DiagnosticInput<'_>, options: ParseOptions) -> Vec<Diagnostic> {
    if !options.cargo_json && !options.text {
        return Vec::new();
    }
    let DiagnosticInput {
        cwd,
        program,
        args,
        stdout,
        stderr,
    } = input;
    let inventories = enrichment::Inventories::new(cwd, args, stdout, stderr);
    let mut diagnostics = if options.cargo_json {
        cargo::parse(&inventories, stdout, cwd)
    } else {
        Vec::new()
    };
    if options.text {
        diagnostics.extend(cargo::compiler_panics(cwd, stdout, stderr));
        diagnostics.extend(cpp::parse(program, &inventories, stdout, stderr));
        diagnostics.extend(java::parse(&inventories, stdout, stderr));
        diagnostics.extend(yosys::parse(program, args, &inventories, stdout, stderr));
    }
    diagnostics
}
