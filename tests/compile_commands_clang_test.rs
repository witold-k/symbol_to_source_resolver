// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use std::fs;
use symbol_to_source_resolver::compile_commands_clang::CompileCommandsClangResolver;

#[test]
fn resolves_cpp_declarations_despite_syntax_errors() {
    let root = std::env::temp_dir().join(format!("clang-resolver-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("sample.cpp"), "namespace demo { class Widget {}; int execute() { return 1; } }\nint broken( {\n").unwrap();
    let db = serde_json::json!([{"directory":root,"file":"sample.cpp","command":"clang++ -c sample.cpp"}]);
    fs::write(root.join("compile_commands.json"), db.to_string()).unwrap();
    let resolver = CompileCommandsClangResolver::new(&root).unwrap();
    assert_eq!(resolver.resolve_files("demo::Widget").len(), 1);
    assert_eq!(resolver.resolve_files("execute").len(), 1);
    assert!(resolver.resolve_files("Missing").is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn discovers_project_headers_not_listed_in_compilation_database() {
    let root = std::env::temp_dir().join(format!("clang-headers-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("include/nested")).unwrap();
    fs::write(root.join("sample.cpp"), "#include \"nested/widget.hpp\"\n").unwrap();
    fs::write(root.join("include/nested/widget.hpp"), "namespace demo { struct HeaderWidget {}; }\n").unwrap();
    let db = serde_json::json!([{"directory":root,"file":"sample.cpp","command":"clang++ -c sample.cpp"}]);
    fs::write(root.join("compile_commands.json"), db.to_string()).unwrap();
    let resolver = CompileCommandsClangResolver::new(&root).unwrap();
    let found = resolver.resolve_files("demo::HeaderWidget");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].ends_with("widget.hpp"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn explicit_inventory_without_database_and_batch_queries() {
    let root = std::env::temp_dir().join(format!("clang-inventory-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let header = root.join("types.hpp");
    let implementation = root.join("impl.C");
    let c_source = root.join("plain.c");
    fs::write(&header, "namespace demo { struct Widget { int first, second; void run(); }; }\n").unwrap();
    fs::write(&implementation, "namespace demo { void Widget::run() {} }\nint broken( {\n").unwrap();
    fs::write(&c_source, "int left, right;\n").unwrap();
    fs::write(root.join("ignored.txt"), "int ignored;").unwrap();
    let resolver = CompileCommandsClangResolver::from_sources([
        &header, &implementation, &c_source, &header, &root.join("missing.c"), &root.join("ignored.txt"),
    ]);
    let results = resolver.resolve_files_many(["demo::Widget", "demo::Widget::run", "second", "right", "ignored", "missing"]);
    assert_eq!(results["demo::Widget"], vec![header.canonicalize().unwrap()]);
    assert_eq!(results["demo::Widget::run"], vec![implementation.canonicalize().unwrap(), header.canonicalize().unwrap()]);
    assert_eq!(results["second"], vec![header.canonicalize().unwrap()]);
    assert_eq!(results["right"], vec![c_source.canonicalize().unwrap()]);
    assert!(results["ignored"].is_empty());
    assert!(results["missing"].is_empty());
    assert!(!root.join("compile_commands.json").exists());
    fs::remove_dir_all(root).unwrap();
}
