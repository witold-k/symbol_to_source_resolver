// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2027 Witold Kaminski

//! Yosys Verilog/SystemVerilog frontend and synthesis diagnostics.
use super::enrichment::Inventories;
use super::text::{RawLocation, clean, reported_location, unprefix};
use super::{Diagnostic, DiagnosticFrame, DiagnosticFrameKind, DiagnosticLanguage, DiagnosticNote};
use crate::source_inventory::is_verilog_source;
use std::collections::BTreeSet;
use std::path::Path;

fn executable(name: &str) -> bool {
    matches!(
        Path::new(name).file_name().and_then(|name| name.to_str()),
        Some("yosys" | "yosys.exe")
    )
}

fn yosys_context(program: &str, args: &[String], stdout: &str, stderr: &str) -> bool {
    executable(program)
        || (matches!(
            Path::new(program)
                .file_name()
                .and_then(|name| name.to_str()),
            Some("pixi" | "docker" | "podman")
        ) && args.iter().any(|arg| executable(arg)))
        || stdout.lines().chain(stderr.lines()).any(|line| {
            let line = clean(line);
            let line = unprefix(&line);
            line.strip_prefix("Yosys ")
                .is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()))
                || line.contains("Executing Verilog-2005 frontend:")
                || line.contains("Parsing SystemVerilog input from ")
                || line.split_whitespace().next().is_some_and(executable)
        })
}

fn source_location<'a>(text: &'a str, known: bool) -> Option<RawLocation<'a>> {
    let raw = reported_location(text)?;
    (is_verilog_source(Path::new(raw.path)) || (known && raw.path == "<stdin>")).then_some(raw)
}

fn severity(tag: &str) -> Option<&'static str> {
    match tag {
        "ERROR" | "Error" | "error" | "fatal error" => Some("error"),
        "Warning" | "WARNING" | "warning" | "Lexer warning" => Some("warning"),
        "Note" | "NOTE" | "note" => Some("note"),
        _ => None,
    }
}

/// Native Yosys warnings sometimes embed a location rather than prefixing it:
/// "Warning: ... at file.sv:2." or "Lexer warning: ... (at file.sv:2) ...".
fn embedded_location(message: &str, known: bool) -> Option<RawLocation<'_>> {
    let (_, location) = message
        .rsplit_once(" at ")
        .or_else(|| message.rsplit_once("(at "))?;
    let location = location
        .split_once(')')
        .map_or(location, |(position, _)| position);
    source_location(location.trim_end_matches('.'), known)
}

struct Header<'a> {
    location: Option<RawLocation<'a>>,
    severity: &'static str,
    message: &'a str,
}

fn header(line: &str, known: bool) -> Option<Header<'_>> {
    let line = unprefix(line);
    let (prefix, rest) = line.split_once(": ")?;
    if let Some(location) = source_location(prefix, known) {
        let (tag, message) = rest.split_once(": ")?;
        return Some(Header {
            location: Some(location),
            severity: severity(tag)?,
            message,
        });
    }
    // A generic build-tool ERROR or Warning is not enough to identify Yosys.
    // Accept its native severity headings if there is executable/log evidence
    // or an explicit HDL location. Lowercase unlocated errors are ambiguous.
    if !matches!(
        prefix,
        "ERROR" | "Error" | "Warning" | "WARNING" | "Lexer warning" | "Note" | "NOTE"
    ) {
        return None;
    }
    let location = embedded_location(rest, known);
    if !known && location.is_none() {
        return None;
    }
    Some(Header {
        location,
        severity: severity(prefix)?,
        message: rest,
    })
}

fn source_excerpt(line: &str) -> bool {
    let line = line.trim();
    line.is_empty()
        || line.starts_with(['|', '^', '~'])
        || line
            .split_once('|')
            .is_some_and(|(number, _)| number.trim().parse::<usize>().is_ok())
}

pub(super) fn parse(
    program: &str,
    args: &[String],
    inventories: &Inventories,
    stdout: &str,
    stderr: &str,
) -> Vec<Diagnostic> {
    let known = yosys_context(program, args, stdout, stderr);
    let mut result: Vec<Diagnostic> = Vec::new();
    for stream in [stdout, stderr] {
        let mut previous: Option<usize> = None;
        let mut lines = stream.lines().map(clean).peekable();
        while let Some(line) = lines.next() {
            let Some(header) = header(&line, known) else {
                if !source_excerpt(&line)
                    && !lines
                        .peek()
                        .is_some_and(|next| next.trim_start().starts_with(['^', '~']))
                {
                    previous = None;
                }
                continue;
            };
            let mut diagnostic = Diagnostic::new(
                DiagnosticLanguage::SystemVerilog,
                "yosys",
                header.severity,
                header.message,
            );
            if let Some(raw) = header.location {
                let inventory = inventories.native();
                diagnostic.file = inventory.resolve(raw.path);
                diagnostic.line = (raw.line > 0).then_some(raw.line);
                diagnostic.column = raw.column.filter(|&column| column > 0);
                diagnostic
                    .locations
                    .push(raw.resolved(diagnostic.file.clone(), true));
                diagnostic.enrichment_truncated = inventory.discovery_truncated();
            }
            if header.severity == "note"
                && let Some(index) = previous
            {
                let prior = &mut result[index];
                let frame = diagnostic.locations.first().map_or_else(
                    || {
                        DiagnosticFrame::unlocated(
                            DiagnosticFrameKind::RelatedLocation,
                            header.message,
                        )
                    },
                    |location| {
                        DiagnosticFrame::from_location(
                            DiagnosticFrameKind::RelatedLocation,
                            header.message,
                            location,
                        )
                    },
                );
                prior.backtrace.push(frame);
                for location in &mut diagnostic.locations {
                    location.primary = false;
                }
                prior.children.push(DiagnosticNote {
                    severity: diagnostic.severity,
                    message: diagnostic.message,
                    locations: diagnostic.locations,
                    children: Vec::new(),
                });
                prior.enrichment_truncated |= diagnostic.enrichment_truncated;
                continue;
            }
            previous = Some(result.len());
            diagnostic.rendered = Some(line);
            result.push(diagnostic);
        }
    }
    let mut seen = BTreeSet::new();
    result.retain(|d| {
        seen.insert((
            d.locations
                .first()
                .map(|location| location.reported_file.clone()),
            d.line,
            d.column,
            d.severity.clone(),
            d.message.clone(),
            d.backtrace.clone(),
        ))
    });
    result
}
