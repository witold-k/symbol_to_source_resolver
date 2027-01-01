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

#[test]
fn rust_module_cycles_stop_but_sibling_aliases_remain_visible() {
    let root = std::env::temp_dir().join(format!("rust-cycle-inventory-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let lib = root.join("lib.rs");
    let other = root.join("other.rs");
    fs::write(&lib, r#"#[path="lib.rs"] mod looping;
        #[path="other.rs"] mod first;
        #[path="other.rs"] mod second;
        pub struct Root;"#).unwrap();
    fs::write(&other, r#"#[path="lib.rs"] mod back; pub struct Shared;"#).unwrap();
    let resolver = RustSourceResolver::from_sources([&lib, &other])
        .with_roots([RustSourceRoot { path: lib.clone(), crate_name: "demo".into() }]);
    let (results, truncated) = resolver.resolve_files_many_with_status(["demo::Root", "demo::first::Shared",
        "demo::second::Shared", "demo::looping::Root", "demo::first::back::Root"]);
    assert!(!truncated);
    assert_eq!(results["demo::Root"], vec![lib.canonicalize().unwrap()]);
    for query in ["demo::first::Shared", "demo::second::Shared"] {
        assert_eq!(results[query], vec![other.canonicalize().unwrap()]);
    }
    assert!(results["demo::looping::Root"].is_empty());
    assert!(results["demo::first::back::Root"].is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rust_deep_external_module_chain_is_bounded() {
    let root = std::env::temp_dir().join(format!("rust-deep-inventory-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let paths: Vec<_> = (0..80).map(|i| root.join(format!("m{i}.rs"))).collect();
    for (i, path) in paths.iter().enumerate() {
        let module = if i + 1 == paths.len() { String::new() }
            else { format!("#[path=\"m{}.rs\"] mod next;", i+1) };
        fs::write(path, format!("{module} pub struct Deep{i};")).unwrap();
    }
    let resolver = RustSourceResolver::from_sources(&paths)
        .with_roots([RustSourceRoot { path: paths[0].clone(), crate_name: "demo".into() }]);
    let deepest = format!("demo::{}Deep79", "next::".repeat(79));
    assert!(resolver.resolve_files(&deepest).is_empty());
    assert_eq!(resolver.resolve_files("demo::next::Deep1"), vec![paths[1].canonicalize().unwrap()]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rust_repeated_noncyclic_module_aliases_are_bounded_and_report_partial_results() {
    let root = std::env::temp_dir().join(format!("rust-dag-inventory-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    // Twenty physical files would expand to over a million qualified visits.
    let paths: Vec<_> = (0..21).map(|i| root.join(format!("m{i}.rs"))).collect();
    for (i, path) in paths.iter().enumerate() {
        let contents = if i + 1 == paths.len() { "pub struct Example;".into() }
            else { format!("#[path=\"m{0}.rs\"] mod left; #[path=\"m{0}.rs\"] mod right;", i+1) };
        fs::write(path, contents).unwrap();
    }
    let resolver = RustSourceResolver::from_sources(&paths)
        .with_roots([RustSourceRoot { path: paths[0].clone(), crate_name: "demo".into() }]);
    let first = format!("demo::{}Example", "left::".repeat(20));
    let (results, truncated) = resolver.resolve_files_many_with_status(["Example", first.as_str()]);
    assert!(truncated);
    let expected = vec![paths[20].canonicalize().unwrap()];
    assert_eq!(results["Example"], expected);
    assert_eq!(results[&first], expected);
    assert_eq!(resolver.resolve_files_many_with_status(["Example", first.as_str()]), (results, true));
    fs::remove_dir_all(root).unwrap();
}
