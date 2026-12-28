// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use std::fs;
use symbol_to_source_resolver::cargo_rust::{RustSourceResolver, RustSourceRoot};
use symbol_to_source_resolver::maven_java::MavenJavaResolver;

#[test]
fn rust_batch_without_manifest_or_cargo_process() {
    let root = std::env::temp_dir().join(format!("rust-source-inventory-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    let lib = root.join("src/lib.rs");
    let model = root.join("src/model.rs");
    let orphan = root.join("src/extra.rs");
    fs::write(&lib, "mod model; pub use crate::model::Widget as Alias;").unwrap();
    fs::write(&model, "pub struct Widget; impl Widget { pub fn run() {} } pub const COUNT: usize = 1; pub type Number = u32;").unwrap();
    fs::write(&orphan, "pub struct Recovered; fn broken( {").unwrap();
    let resolver = RustSourceResolver::from_sources([&lib, &model, &orphan])
        .with_roots([RustSourceRoot { path: lib.clone(), crate_name: "demo".into() }]);
    let results = resolver.resolve_files_many(["demo::model::Widget", "demo::Alias", "Widget::run", "COUNT", "Number", "Recovered", "Unknown"]);
    for name in ["demo::model::Widget", "demo::Alias", "Widget::run", "COUNT", "Number"] {
        assert_eq!(results[name], vec![model.canonicalize().unwrap()], "{name}");
    }
    assert_eq!(results["Recovered"], vec![orphan.canonicalize().unwrap()]);
    assert!(results["Unknown"].is_empty());
    assert!(!root.join("Cargo.toml").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn java_batch_from_nonstandard_source_roots() {
    let root = std::env::temp_dir().join(format!("java-source-inventory-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("custom")).unwrap();
    let file = root.join("custom/Widget.java");
    let broken = root.join("custom/Broken.java");
    fs::write(&file, "package demo; class Widget { int first, second; void run() {} static class Nested {} }").unwrap();
    fs::write(&broken, "package demo; class Recovered { void broken( {").unwrap();
    let resolver = MavenJavaResolver::from_sources([&file, &broken, &file]);
    let results = resolver.resolve_files_many(["demo.Widget", "Widget.run", "Widget.second", "demo.Widget.Nested", "Recovered", "Unknown"]).unwrap();
    for name in ["demo.Widget", "Widget.run", "Widget.second", "demo.Widget.Nested"] {
        assert_eq!(results[name], vec![file.canonicalize().unwrap()], "{name}");
    }
    assert_eq!(results["Recovered"], vec![broken.canonicalize().unwrap()]);
    assert!(results["Unknown"].is_empty());
    assert!(!root.join("pom.xml").exists());
    fs::remove_dir_all(root).unwrap();
}
