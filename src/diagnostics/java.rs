// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Maven and plain javac diagnostics, independent of the forwarding backend.
use super::text::{clean, unprefix, RawLocation};
use super::enrichment::{self, Inventories};
use crate::source_inventory::SourceInventory;
use super::{Diagnostic, DiagnosticFrame, DiagnosticFrameKind as Kind, DiagnosticLanguage, DiagnosticNote, DiagnosticSymbol};
use std::collections::BTreeMap;
use std::path::Path;

fn is_java(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "java")
}

struct Raw<'a> {
    path: &'a str,
    line: usize,
    column: Option<usize>,
    severity: &'a str,
    message: &'a str,
}

fn diagnostic_line(line: &str) -> Option<Raw<'_>> {
    let line = line.trim_start();
    let line = line.strip_prefix("| ").unwrap_or(line).trim_start();
    let severity = if line.starts_with("[WARNING]") { "warning" } else { "error" };
    let text = unprefix(line);
    // Maven compiler plugin: /absolute/Main.java:[line,column] message
    if let Some((path, tail)) = text.rsplit_once(":[")
        && is_java(Path::new(path))
        && let Some((position, message)) = tail.split_once(']')
        && let Some((row, column)) = position.split_once(',')
    {
        return Some(Raw { path, line: row.trim().parse().ok()?, column: Some(column.trim().parse().ok()?), severity, message: message.trim_start() });
    }
    // javac (also forwarded by Ninja, Make, Gradle and custom commands).
    for (severity, marker) in [("error", ": error: "), ("warning", ": warning: "), ("note", ": note: ")] {
        if let Some((prefix, message)) = text.split_once(marker)
            && let Some((path, row)) = prefix.rsplit_once(':')
            && is_java(Path::new(path))
        {
            return Some(Raw { path, line: row.parse().ok()?, column: None, severity, message });
        }
    }
    None
}

fn symbol_name(detail: &str) -> Option<String> {
    let text = detail.strip_prefix("symbol:")?.trim_start();
    let (_, name) = text.split_once(char::is_whitespace)?;
    let name = name.trim().split('(').next()?.trim();
    if name.len() > 256 || !name.split('.').all(|part| {
        let mut chars = part.chars();
        chars.next().is_some_and(|ch| ch.is_alphabetic() || ch == '_' || ch == '$')
            && chars.all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '$')
    }) { return None; }
    Some(name.into())
}

fn compiler_banner(text: &str) -> bool {
    text.starts_with("An exception has occurred in the compiler")
        || text.starts_with("An annotation processor threw an uncaught exception")
        || text.contains("Fatal error compiling")
}

fn compiler_stack_line(text: &str) -> bool {
    text.starts_with("at jdk.compiler/") || text.starts_with("at com.sun.tools.javac.")
}

fn exception_header(text: &str) -> bool {
    let text = text.strip_prefix("Caused by: ").unwrap_or(text);
    let name = text.split([':', ' ']).next().unwrap_or("");
    name.contains('.') && (name.ends_with("Exception") || name.ends_with("Error")
        || name.ends_with("Throwable"))
}

fn stack_frame(text: &str, inventory: &SourceInventory) -> Option<DiagnosticFrame> {
    let body = text.strip_prefix("at ")?;
    let (method, source) = body.rsplit_once('(')?;
    let source = source.strip_suffix(')')?;
    if method.is_empty() || method.contains(char::is_whitespace) { return None; }
    let mut frame = DiagnosticFrame::unlocated(Kind::StackFrame, text);
    if matches!(source, "Unknown Source" | "Native Method") {
        return Some(frame);
    }
    let (file, line) = source.rsplit_once(':')
        .and_then(|(file, line)| Some((file, Some(line.parse::<usize>().ok()?))))
        .unwrap_or((source, None));
    if file.is_empty() { return None; }
    frame.reported_file = Some(file.into());
    frame.line = line.filter(|line| *line > 0);
    // A JVM frame commonly supplies only a basename. Do not bind a JDK
    // Main.java to an unrelated local Main.java merely because it exists.
    let path = Path::new(file);
    if path.is_absolute() || path.components().count() > 1 {
        frame.file = inventory.resolve(file);
    } else {
        let class = method.rsplit('/').next()?.rsplit_once('.')?.0;
        if let Some((package, _)) = class.rsplit_once('.') {
            let qualified = format!("{}/{}", package.replace('.', "/"), file);
            frame.file = inventory.resolve(&qualified);
        } else {
            frame.file = inventory.resolve(file);
        }
    }
    Some(frame)
}

/// Capture javac/annotation-processor crashes as independent diagnostics.
/// Runtime application/test exceptions are not compiler failures.
fn compiler_traces(stream: &str, inventory: &SourceInventory) -> Vec<Diagnostic> {
    let mut result = Vec::new();
    let mut lines = stream.lines().map(clean).peekable();
    while let Some(line) = lines.next() {
        let header = unprefix(&line);
        let mut compiler = compiler_banner(header);
        if !compiler && !exception_header(header) { continue; }
        let mut frames = Vec::new();
        let mut rendered = line.clone();
        let mut has_stack = false;
        while let Some(next) = lines.peek() {
            let detail = unprefix(next);
            if let Some(frame) = stack_frame(detail, inventory) {
                compiler |= compiler_stack_line(detail);
                has_stack = true;
                frames.push(frame);
            } else if detail.starts_with("Caused by: ") || detail.starts_with("Suppressed: ")
                || (detail.starts_with("... ") && detail.ends_with(" more"))
                || (compiler && !has_stack && (exception_header(detail)
                    || detail.starts_with("Consult the following stack trace")))
            {
                frames.push(DiagnosticFrame::unlocated(Kind::CompilerContext, detail));
            } else if detail.is_empty() && !has_stack {
                // javac may print a blank line after its crash banner.
            } else {
                break;
            }
            rendered.push('\n');
            rendered.push_str(&lines.next().unwrap());
        }
        if !compiler || !has_stack { continue; }
        result.push(Diagnostic {
            backtrace: frames, rendered: Some(rendered),
            ..Diagnostic::new(DiagnosticLanguage::Java, "javac", "error", header)
        });
    }
    result
}

pub(super) fn parse(inventories: &Inventories, stdout: &str, stderr: &str) -> Vec<Diagnostic> {
    if !stdout.lines().chain(stderr.lines()).any(|line| {
        let line = clean(line);
        diagnostic_line(&line).is_some() || compiler_banner(unprefix(&line)) || compiler_stack_line(unprefix(&line))
    }) {
        return Vec::new();
    }
    let inventory = inventories.native();
    let mut result = Vec::<Diagnostic>::new();
    let mut seen = BTreeMap::<_, Vec<usize>>::new();
    let mut finish = |diagnostic: Diagnostic| {
        let key = (diagnostic.file.clone(), diagnostic.locations[0].reported_file.clone(),
            diagnostic.line, diagnostic.column, diagnostic.severity.clone(), diagnostic.message.clone());
        let indices = seen.entry(key).or_default();
        for &index in indices.iter() {
            let previous = &result[index];
            if previous.backtrace == diagnostic.backtrace { return; }
            // Maven repeats compiler messages in its failure summary, often
            // omitting trailing location notes. Retain the richer record only
            // for a clearly identical symbol and prefix of its context.
            // Never combine distinct symbol names or conflicting notes.
            let maven = |d: &Diagnostic| d.rendered.as_ref().is_some_and(|line| line.contains(".java:["));
            if maven(previous) && maven(&diagnostic) && !diagnostic.symbols.is_empty()
                && previous.symbols.iter().map(|s| &s.name).eq(diagnostic.symbols.iter().map(|s| &s.name))
            {
                if previous.backtrace.starts_with(&diagnostic.backtrace) { return; }
                if diagnostic.backtrace.starts_with(&previous.backtrace) {
                    result[index] = diagnostic;
                    return;
                }
            }
        }
        indices.push(result.len());
        result.push(diagnostic);
    };
    for stream in [stdout, stderr] {
        let mut current: Option<Diagnostic> = None;
        let mut lines = stream.lines().map(clean).peekable();
        while let Some(text) = lines.next() {
            if let Some(raw) = diagnostic_line(&text) {
                if let Some(previous) = current.take() { finish(previous); }
                let file = inventory.resolve(raw.path);
                current = Some(Diagnostic {
                    file: file.clone(), line: Some(raw.line), column: raw.column,
                    locations: vec![RawLocation { path: raw.path, line: raw.line, column: raw.column }.resolved(file, true)],
                    rendered: Some(text.clone()),
                    ..Diagnostic::new(DiagnosticLanguage::Java, "javac", raw.severity, raw.message)
                });
                continue;
            }
            let Some(diagnostic) = current.as_mut() else { continue };
            let detail = unprefix(&text).trim();
            let log = text.trim_start().strip_prefix("| ").unwrap_or(text.trim_start()).trim_start();
            if log.starts_with("[INFO]") || log.starts_with("[DEBUG]") {
                if let Some(previous) = current.take() { finish(previous); }
                continue;
            }
            if detail.starts_with("symbol:") || detail.starts_with("location:") {
                if let Some(name) = symbol_name(detail)
                    && !diagnostic.symbols.iter().any(|symbol| symbol.name == name)
                {
                    diagnostic.symbols.push(DiagnosticSymbol { name, candidate_files: Vec::new() });
                }
                if !diagnostic.children.iter().any(|note| note.message == detail) {
                    diagnostic.backtrace.push(DiagnosticFrame::unlocated(Kind::CompilerContext, detail));
                    diagnostic.children.push(DiagnosticNote {
                        severity: "note".into(), message: detail.into(), locations: Vec::new(), children: Vec::new(),
                    });
                }
            } else if detail.starts_with('^') {
                if diagnostic.column.is_none() {
                    // Plain javac's caret is often the only column indicator.
                    let original = text.trim_start_matches("| ");
                    if !original.contains('\t') {
                        let column = original.chars().take_while(|ch| *ch != '^').count() + 1;
                        diagnostic.column = Some(column);
                        diagnostic.locations[0].column = column;
                        diagnostic.locations[0].column_end = column;
                    }
                }
            } else if !detail.is_empty() && !log.starts_with('[')
                && lines.peek().is_some_and(|next| unprefix(next).starts_with('^'))
            {
                // javac prints its source excerpt immediately before the caret.
            } else if let Some(previous) = current.take() {
                finish(previous);
            }
        }
        if let Some(previous) = current { finish(previous); }
    }
    for stream in [stdout, stderr] {
        for trace in compiler_traces(stream, inventory) {
            if !result.iter().any(|d| d.message == trace.message && d.backtrace == trace.backtrace) {
                result.push(trace);
            }
        }
    }
    let files: Vec<_> = result.iter().map(|d| d.file.clone()).collect();
    let names = result.iter().flat_map(|d| d.symbols.iter().map(|s| s.name.clone())).collect();
    let (dependencies, matches, truncated) = inventory.java_enrichment(&files.iter().flatten().cloned().collect(), &names);
    enrichment::assign_dependencies(&mut result, files, &dependencies, truncated);
    for symbol in result.iter_mut().flat_map(|d| &mut d.symbols) {
        symbol.candidate_files = matches.get(&symbol.name).cloned().unwrap_or_default();
    }
    result
}
