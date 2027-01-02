// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Public resolver API regressions using captured compiler text only.
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use symbol_to_source_resolver::diagnostics::{
    Diagnostic, DiagnosticFrameKind as Kind, DiagnosticInput, DiagnosticLanguage, ParseOptions,
    parse,
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "resolver-diagnostics-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn file(&self, path: &str, content: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn output(&self, output: &str) -> Vec<Diagnostic> {
        self.parse("", output, ParseOptions::default())
    }

    fn parse(&self, stdout: &str, stderr: &str, options: ParseOptions) -> Vec<Diagnostic> {
        parse(
            DiagnosticInput {
                cwd: &self.0,
                program: "make",
                args: &[],
                stdout,
                stderr,
            },
            options,
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn clang_notes_and_gcc_macro_context_preserve_reported_locations() {
    let f = Fixture::new();
    f.file("main.cpp", "");
    f.file("macro.h", "");
    let diagnostics = f.output(
        "main.cpp:3:4: error: bad template\nmain.cpp:8:9: note: in instantiation of function template specialization requested here\nmacro.h:7:2: note: expanded from macro 'BAD'\n<scratch space>:1:2: note: expanded from here\nmain.cpp:10: warning: other\nmain.cpp:11: note: ordinary detail\n"
    );
    let d = &diagnostics;
    assert_eq!(d.len(), 2);
    assert_eq!(d[0].children.len(), 3);
    assert_eq!(d[0].backtrace[0].kind, Kind::TemplateInstantiation);
    assert_eq!(d[0].backtrace[0].line, Some(8));
    assert_eq!(d[0].backtrace[1].kind, Kind::MacroExpansion);
    assert_eq!(d[0].backtrace[1].file, Some(f.0.join("macro.h")));
    assert_eq!(
        d[0].backtrace[2].reported_file.as_deref(),
        Some("<scratch space>")
    );
    assert_eq!(d[0].backtrace[2].file, None);
    assert_eq!(d[1].backtrace[0].kind, Kind::RelatedLocation);
    assert_eq!(d[1].backtrace[0].column, None);
}

#[test]
fn compiler_stack_traces_are_not_application_panics_or_exceptions() {
    let f = Fixture::new();
    f.file("demo/Processor.java", "");
    f.file("Main.java", "");
    f.file("compiler.rs", "");
    let diagnostics = f.output(
        "[ERROR] An annotation processor threw an uncaught exception.\njava.lang.IllegalStateException: broken\n  at demo.Processor.run(Processor.java:11)\n  at jdk.compiler/com.sun.tools.javac.Main.main(Main.java:9)\n  at demo.Processor.nativeCall(Native Method)\nCaused by: java.lang.Exception: cause\n  at demo.Processor.other(Unknown Source)\n  ... 2 more\n\njava.lang.IllegalStateException: application failure\n  at app.Main.main(Main.java:100)\n\nthread 'rustc' panicked at compiler.rs:3:7:\ncompiler panic\nstack backtrace:\n   0: rustc_driver::run\n      at compiler.rs:10:3\n   1: rustc_driver::main\n\nthread 'app' panicked at src/main.rs:22:6:\nstack backtrace:\n  0: app::main\n"
    );
    let d = &diagnostics;
    assert_eq!(d.len(), 2, "{d:?}");
    let java = d
        .iter()
        .find(|d| d.language == DiagnosticLanguage::Java)
        .unwrap();
    let stack: Vec<_> = java
        .backtrace
        .iter()
        .filter(|x| x.kind == Kind::StackFrame)
        .collect();
    assert_eq!(stack.len(), 4);
    assert_eq!(stack[0].reported_file.as_deref(), Some("Processor.java"));
    assert_eq!(stack[0].file, Some(f.0.join("demo/Processor.java")));
    assert_eq!(stack[0].line, Some(11));
    assert_eq!(stack[0].column, None);
    assert_eq!(stack[1].reported_file.as_deref(), Some("Main.java"));
    assert_eq!(stack[1].file, None);
    assert_eq!(stack[2].reported_file, None);
    assert_eq!(stack[3].line, None);
    assert!(
        java.backtrace
            .iter()
            .any(|x| x.message.starts_with("Caused by:"))
    );
    let rust = d
        .iter()
        .find(|d| d.language == DiagnosticLanguage::Rust)
        .unwrap();
    assert_eq!(rust.file, Some(f.0.join("compiler.rs")));
    assert_eq!(rust.line, Some(3));
    assert_eq!(rust.column, Some(7));
    assert_eq!(rust.backtrace.len(), 2);
    assert_eq!(rust.backtrace[0].file, Some(f.0.join("compiler.rs")));
    assert_eq!(rust.backtrace[0].line, Some(10));
    assert_eq!(rust.backtrace[0].column, Some(3));
    assert_eq!(rust.backtrace[1].reported_file, None);
}

#[test]
fn same_cpp_error_with_distinct_traces_is_not_merged() {
    let f = Fixture::new();
    f.file("main.cpp", "");
    let diagnostics = f.output(
        "main.cpp:1:2: error: template error\nmain.cpp:3:4: note: in instantiation requested here\nmain.cpp:1:2: error: template error\nmain.cpp:5:6: note: in instantiation requested here\nmain.cpp:1:2: error: template error\nmain.cpp:3:4: note: in instantiation requested here\n"
    );
    let d = &diagnostics;
    assert_eq!(d.len(), 2);
    assert_eq!(d[0].backtrace[0].line, Some(3));
    assert_eq!(d[1].backtrace[0].line, Some(5));
}

#[test]
fn unrelated_output_resets_cpp_include_and_note_context() {
    let f = Fixture::new();
    f.file("old.cpp", "");
    f.file("old.hpp", "");
    f.file("other.hpp", "");
    f.file("old.d", "old.o: old.cpp old.hpp\n");
    let diagnostics = f.output(
        "In file included from old.cpp:1:\nunrelated output\nother.hpp:3:4: error: invalid\n\
         unrelated output\nold.hpp:5:6: note: independent detail\n\
         In file included from old.cpp:1:\nold.hpp:2:3: error: real include\n\
         2 | something\n  | ^\nold.hpp:8:9: note: related detail\n",
    );
    assert_eq!(diagnostics.len(), 3, "{diagnostics:?}");
    assert_eq!(diagnostics[0].file, Some(f.0.join("other.hpp")));
    assert_eq!(diagnostics[0].locations.len(), 1);
    assert!(diagnostics[0].backtrace.is_empty());
    assert!(diagnostics[0].children.is_empty());
    assert!(diagnostics[0].dependencies.compilation_unit.is_none());
    assert_eq!(diagnostics[1].severity, "note");
    assert_eq!(diagnostics[2].locations.len(), 2);
    assert_eq!(diagnostics[2].backtrace[0].kind, Kind::Include);
    assert_eq!(diagnostics[2].backtrace[0].file, Some(f.0.join("old.cpp")));
    assert_eq!(diagnostics[2].children.len(), 1);
    assert_eq!(
        diagnostics[2].dependencies.compilation_unit,
        Some(f.0.join("old.cpp"))
    );
}

#[test]
fn mixed_native_diagnostics_keep_language_specific_enrichment() {
    let f = Fixture::new();
    f.file("main.cpp", "");
    f.file("included.hpp", "void missing();\n");
    f.file("native.d", "main.o: main.cpp included.hpp\n");
    f.file(
        "demo/Main.java",
        "package demo; import demo.Helper; class Main {}\n",
    );
    f.file("demo/Helper.java", "package demo; class Helper {}\n");
    let diagnostics = f.output(
        "main.cpp:3:4: error: 'missing' was not declared in this scope\n\
         demo/Main.java:6: error: cannot find symbol\n  symbol: class Helper\n",
    );
    assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
    let cpp = &diagnostics[0];
    assert_eq!(cpp.language, DiagnosticLanguage::Cpp);
    assert_eq!(
        cpp.dependencies.compilation_unit,
        Some(f.0.join("main.cpp"))
    );
    assert_eq!(
        cpp.symbols[0].candidate_files,
        vec![f.0.join("included.hpp")]
    );
    let java = &diagnostics[1];
    assert_eq!(java.language, DiagnosticLanguage::Java);
    assert_eq!(
        java.symbols[0].candidate_files,
        vec![f.0.join("demo/Helper.java")]
    );
    assert!(
        java.dependencies
            .transitive
            .contains(&f.0.join("demo/Helper.java"))
    );
}

#[test]
fn legacy_cpp_source_excerpt_does_not_detach_related_note() {
    let f = Fixture::new();
    f.file("main.cpp", "");
    let diagnostics = f.output(
        "main.cpp:3:4: error: bad template\n    bad();\n    ^~~\nmain.cpp:8:9: note: in instantiation requested here\n"
    );
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].children.len(), 1);
    assert_eq!(
        diagnostics[0].backtrace[0].kind,
        Kind::TemplateInstantiation
    );
}

#[test]
fn format_selection_stage_free_schema_and_stream_order() {
    let f = Fixture::new();
    f.file("src/lib.rs", "");
    f.file("main.cpp", "");
    f.file("Main.java", "");
    let cargo = serde_json::json!({
        "reason":"compiler-message",
        "message":{
            "level":"error","message":"cannot find function `missing` in this scope",
            "code":{"code":"E0425"},
            "spans":[{"file_name":"src/lib.rs","line_start":2,"column_start":3,
                "line_end":2,"column_end":10,"is_primary":true}],
            "children":[{"level":"help","message":"declare the function"}]
        },
        "package_id":"fixture 0.1.0",
        "target":{"name":"fixture","src_path":f.0.join("src/lib.rs")},
    })
    .to_string();
    let stdout = format!("ordinary output\n{cargo}\nmain.cpp:3:4: warning: unused [-Wunused]\n");
    let stderr =
        format!("Main.java:8: error: cannot find symbol\n  symbol: class Missing\n{cargo}\n");
    let all = f.parse(&stdout, &stderr, ParseOptions::default());
    assert_eq!(all.len(), 3, "{all:?}");
    assert_eq!(all[0].language, DiagnosticLanguage::Rust);
    assert_eq!(all[0].package_id.as_deref(), Some("fixture 0.1.0"));
    assert_eq!(all[0].target.as_deref(), Some("fixture"));
    assert_eq!(all[0].children[0].severity, "help");
    assert_eq!(all[0].backtrace[0].kind, Kind::CompilerContext);
    assert_eq!(all[1].language, DiagnosticLanguage::Cpp);
    assert_eq!(all[1].severity, "warning");
    assert_eq!(all[1].code.as_deref(), Some("-Wunused"));
    assert_eq!(all[2].language, DiagnosticLanguage::Java);
    assert_eq!(all[2].symbols[0].name, "Missing");

    let rust = f.parse(
        &stdout,
        &stderr,
        ParseOptions {
            cargo_json: true,
            text: false,
        },
    );
    let native = f.parse(
        &stdout,
        &stderr,
        ParseOptions {
            cargo_json: false,
            text: true,
        },
    );
    assert_eq!(rust.len(), 1);
    assert_eq!(native.len(), 2);
    assert_eq!(
        serde_json::to_value(&all[..1]).unwrap(),
        serde_json::to_value(&rust).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&all[1..]).unwrap(),
        serde_json::to_value(&native).unwrap()
    );
    assert!(
        f.parse(
            &stdout,
            &stderr,
            ParseOptions {
                cargo_json: false,
                text: false
            }
        )
        .is_empty()
    );

    let json = serde_json::to_value(&all[0]).unwrap();
    assert!(json.get("stage").is_none());
    assert_eq!(json["file"], f.0.join("src/lib.rs").to_str().unwrap());
    let roundtrip: Diagnostic = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(roundtrip).unwrap(), json);
}

#[test]
fn java_finished_diagnostics_deduplicate_without_leaking_details() {
    let f = Fixture::new();
    f.file("Main.java", "");
    let first = "Main.java:3: error: cannot find symbol\n    A a;\n    ^\n  symbol: class A\n  location: class Main\n";
    let second = "Main.java:3: error: cannot find symbol\n    B b;\n    ^\n  symbol: class B\n  location: class Main\n";
    let stdout = format!("{first}[INFO] unrelated build output\n  symbol: class Stale\n{second}");
    let result = f.parse(&stdout, first, ParseOptions::default());
    assert_eq!(result.len(), 2, "{result:?}");
    assert_eq!(result[0].column, Some(5));
    assert_eq!(result[1].column, Some(5));
    assert_eq!(result[0].symbols.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["A"]);
    assert_eq!(result[1].symbols.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["B"]);
    assert!(result.iter().all(|d| d.children.len() == 2 && d.backtrace.len() == 2));
}

#[test]
fn java_package_comments_share_import_and_symbol_facts() {
    let f = Fixture::new();
    f.file("demo/Main.java", "package demo; import demo.Foo.Inner; class Main {}");
    f.file("demo/Foo.java", "package /* comment */ demo; class Foo { static class Inner { int count; } }");
    let result = f.output("demo/Main.java:3: error: cannot find symbol\n  symbol: class demo.Foo.Inner\n");
    assert_eq!(result.len(), 1);
    let foo = f.0.join("demo/Foo.java");
    assert_eq!(result[0].symbols[0].candidate_files, vec![foo.clone()]);
    assert_eq!(result[0].dependencies.direct, vec![foo]);
}

#[test]
fn java_maven_warning_context_and_unprefixed_boundary() {
    let f = Fixture::new();
    f.file("Main.java", "");
    let result = f.output("[WARNING] Main.java:[1,2] first\n[WARNING]   symbol: class A\nunrelated output\n  location: class Stale\n[ERROR] Main.java:[1,2] second\n[ERROR]   symbol: class B\n");
    assert_eq!(result.len(), 2, "{result:?}");
    assert_eq!(result[0].severity, "warning");
    assert_eq!(result[0].children.len(), 1);
    assert_eq!(result[0].symbols[0].name, "A");
    assert_eq!(result[1].symbols[0].name, "B");
}

#[test]
fn java_maven_abbreviated_replays_keep_full_notes_and_distinct_symbols() {
    let f = Fixture::new();
    f.file("Main.java", "");
    let short = "[ERROR] Main.java:[1,2] cannot find symbol\n[ERROR]   symbol: class A\n";
    let full = format!("{short}[ERROR]   location: class Main\n");
    let other = "[ERROR] Main.java:[1,2] cannot find symbol\n[ERROR]   symbol: class B\n[ERROR]   location: class Main\n";
    let conflicting = format!("{short}[ERROR]   location: class Other\n");
    for stdout in [format!("{short}{other}{full}{conflicting}"), format!("{full}{other}{short}{conflicting}")] {
        let result = f.output(&stdout);
        assert_eq!(result.len(), 3, "{result:?}");
        assert_eq!(result[0].symbols[0].name, "A");
        assert_eq!(result[0].children[1].message, "location: class Main");
        assert_eq!(result[1].symbols[0].name, "B");
        assert_eq!(result[2].children[1].message, "location: class Other");
    }
}

#[test]
fn oversized_build_directory_does_not_hide_project_sources() {
    let f = Fixture::new();
    f.file("src/main.cpp", "");
    f.file("src/definition.cpp", "void missing() {}");
    fs::create_dir_all(f.0.join("build")).unwrap();
    for i in 0..16_385 {
        fs::File::create(f.0.join(format!("build/{i}.tmp"))).unwrap();
    }
    let error = "src/main.cpp:1:15: error: 'missing' was not declared in this scope\n";
    for output in [error.to_owned(), format!("make: Entering directory '{}'\n{error}", f.0.join("src").display())] {
        let diagnostics = f.output(&output);
        assert_eq!(diagnostics.len(), 1);
        let d = &diagnostics[0];
        assert!(d.enrichment_truncated);
        assert_eq!(d.symbols[0].candidate_files, vec![f.0.join("src/definition.cpp")]);
        assert_eq!(d.file, Some(f.0.join("src/main.cpp")));
        assert_eq!(serde_json::to_value(d).unwrap()["enrichment_truncated"], true);
    }
    fs::remove_dir_all(f.0.join("build")).unwrap();
    let complete = f.output("src/main.cpp:1:15: error: 'missing' was not declared in this scope\n");
    assert!(!complete[0].enrichment_truncated);
    let json = serde_json::to_value(&complete[0]).unwrap();
    assert!(json.get("enrichment_truncated").is_none());
    assert!(!serde_json::from_value::<Diagnostic>(json).unwrap().enrichment_truncated);
}

#[test]
fn known_source_and_dependency_byte_limits_are_reported() {
    let f = Fixture::new();
    f.file("main.cpp", "");
    f.file("definition.cpp", "void missing() {}");
    let oversized = fs::File::create(f.0.join("large.cpp")).unwrap();
    oversized.set_len(2 * 1024 * 1024 + 1).unwrap();
    let diagnostics = f.output("main.cpp:1:15: error: 'missing' was not declared in this scope\n");
    assert!(diagnostics[0].enrichment_truncated);
    assert_eq!(diagnostics[0].symbols[0].candidate_files, vec![f.0.join("definition.cpp")]);
    fs::remove_file(f.0.join("large.cpp")).unwrap();
    let oversized = fs::File::create(f.0.join("large.d")).unwrap();
    oversized.set_len(64 * 1024 * 1024 + 1).unwrap();
    let diagnostics = f.output("main.cpp:1:15: error: bad expression\n");
    assert!(diagnostics[0].enrichment_truncated);
    assert!(!diagnostics[0].dependencies.complete);
}

#[test]
fn yosys_located_diagnostics_and_related_notes_are_unified() {
    let f = Fixture::new();
    f.file("rtl/top.sv", "");
    f.file("include/defs.svh", "");
    let stdout = "Yosys 0.46\nWarning: wire 'x' is assigned in a block at rtl/top.sv:2.\n\
                  Lexer warning: keyword logic (at rtl/top.sv:3) requires -sv!\n";
    let stderr = "\x1b[31mrtl/top.sv:7: ERROR: syntax error, unexpected TOK_ID\x1b[0m\n\
                  include/defs.svh:4:2: note: declared here\n\
                  unrelated output\n\
                  rtl/top.sv:9:3: error: invalid expression\n\
                  missing.sv:5: ERROR: unresolved source\n";
    let diagnostics = f.parse(stdout, stderr, ParseOptions::default());
    assert_eq!(diagnostics.len(), 5, "{diagnostics:?}");
    assert!(diagnostics.iter().all(|d| d.language == DiagnosticLanguage::SystemVerilog && d.compiler == "yosys"));
    for (diagnostic, line) in diagnostics[..2].iter().zip([2, 3]) {
        assert_eq!(diagnostic.severity, "warning");
        assert_eq!(diagnostic.file, Some(f.0.join("rtl/top.sv")));
        assert_eq!(diagnostic.line, Some(line));
        assert_eq!(diagnostic.column, None);
    }
    let error = &diagnostics[2];
    assert_eq!(error.message, "syntax error, unexpected TOK_ID");
    assert_eq!(error.file, Some(f.0.join("rtl/top.sv")));
    assert_eq!(error.line, Some(7));
    assert_eq!(error.column, None);
    assert_eq!(error.locations[0].reported_file, "rtl/top.sv");
    assert_eq!(error.locations[0].column, 0);
    assert_eq!(error.backtrace.len(), 1);
    assert_eq!(error.backtrace[0].kind, Kind::RelatedLocation);
    assert_eq!(error.backtrace[0].file, Some(f.0.join("include/defs.svh")));
    assert_eq!(error.backtrace[0].line, Some(4));
    assert_eq!(error.backtrace[0].column, Some(2));
    assert!(!error.children[0].locations[0].primary);
    assert_eq!(diagnostics[3].column, Some(3));
    assert!(diagnostics[3].backtrace.is_empty());
    assert_eq!(diagnostics[4].file, None);
    assert_eq!(diagnostics[4].locations[0].reported_file, "missing.sv");
    let json = serde_json::to_value(error).unwrap();
    assert_eq!(json["language"], "system_verilog");
    assert_eq!(json["dependencies"]["scope"], "unavailable");
    assert_eq!(json["column"], serde_json::Value::Null);
    assert!(error.symbols.is_empty());
}

#[test]
fn yosys_unlocated_errors_require_evidence_and_preserve_missing_positions() {
    let f = Fixture::new();
    let output = "ERROR: Module absent not found!\n";
    assert!(f.output(output).is_empty(), "arbitrary build errors must not be classified as Yosys");
    for (program, args, stdout) in [
        ("yosys", vec![], ""),
        ("pixi", vec!["run".into(), "yosys".into()], ""),
        ("make", vec![], "1. Executing Verilog-2005 frontend: rtl/top.sv\n"),
    ] {
        let diagnostics = parse(
            DiagnosticInput { cwd: &f.0, program, args: &args, stdout,
                stderr: &format!("{output}<stdin>:3: ERROR: syntax error\n{output}") },
            ParseOptions::default(),
        );
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
        assert_eq!(diagnostics[0].severity, "error");
        assert_eq!(diagnostics[0].file, None);
        assert_eq!(diagnostics[0].line, None);
        assert_eq!(diagnostics[0].column, None);
        assert!(diagnostics[0].locations.is_empty());
        assert_eq!(diagnostics[1].locations[0].reported_file, "<stdin>");
        assert_eq!(diagnostics[1].file, None);
        assert_eq!(diagnostics[1].line, Some(3));
    }
}

#[test]
fn yosys_forwarded_hdl_errors_coexist_with_other_compilers() {
    let f = Fixture::new();
    f.file("main.cpp", "");
    f.file("top.v", "");
    f.file("Main.java", "");
    let output = "main.cpp:1:2: error: invalid\n\
                  top.v:3: ERROR: syntax error\n\
                  Main.java:4: error: cannot find symbol\n\
                  ERROR: unrelated build failure\n";
    let diagnostics = f.output(output);
    assert_eq!(diagnostics.len(), 3, "{diagnostics:?}");
    assert_eq!(diagnostics[0].language, DiagnosticLanguage::Cpp);
    assert_eq!(diagnostics[1].language, DiagnosticLanguage::Java);
    assert_eq!(diagnostics[2].language, DiagnosticLanguage::SystemVerilog);
    assert_eq!(diagnostics[2].file, Some(f.0.join("top.v")));
    assert!(f.parse("", output, ParseOptions { cargo_json: false, text: false }).is_empty());
}
