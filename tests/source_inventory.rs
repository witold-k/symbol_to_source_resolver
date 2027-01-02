// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use std::{collections::BTreeSet, fs, path::PathBuf};
use symbol_to_source_resolver::source_inventory::{DependencyScope, SourceInventory, SourceLanguage, resolve_cargo_path};

struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("resolver-inventory-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
    fn put(&self, path: &str, content: &str) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }
}
impl Drop for Fixture {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

#[test]
fn cpp_and_rust_dependency_records_and_ambiguous_paths() {
    let f = Fixture::new("native");
    let main = f.put("src/main.c", "");
    let header = f.put("include/header.h", "extern int value;");
    let lib = f.put("src/lib.rs", "");
    let other = f.put("src/other.rs", "pub const COUNT: usize = 1;");
    f.put("build/native.d", "native.o: src/main.c include/header.h\n");
    f.put("build/rust.d", &format!("lib.o: {} {}\n", lib.display(), other.display()));
    let inventory = SourceInventory::discover(&f.0, &[], "", "");
    assert_eq!(inventory.resolve("src/main.c"), Some(main.clone()));
    assert_eq!(inventory.resolve("<generated>"), None);
    let cpp = inventory.cpp_dependencies(&BTreeSet::from([main.clone()]));
    assert_eq!(cpp[&main].transitive, vec![header.clone()]);
    assert_eq!(cpp[&main].scope, DependencyScope::CompilationUnit);
    assert!(!cpp[&main].complete);
    let rust = inventory.rust_dependencies(&BTreeSet::from([lib.clone()]));
    assert_eq!(rust[&lib].transitive, vec![other]);
    assert!(!rust[&lib].complete);
    let results = inventory.resolve_symbols(SourceLanguage::C, BTreeSet::from([header.clone()]), &BTreeSet::from(["value".into()]), vec![]);
    assert_eq!(results["value"], vec![header]);
    f.put("build/src/main.c", "");
    let ambiguous = SourceInventory::discover(&f.0, &[], "", "");
    assert_eq!(ambiguous.resolve("src/main.c"), None);
    assert_eq!(resolve_cargo_path("src/lib.rs", &f.0, Some(&f.0.join("Cargo.toml")), None), Some(lib));
}

#[test]
fn java_import_closure_is_exact_partial_and_cycle_safe() {
    let f = Fixture::new("java");
    let main = f.put("custom/Main.java", "package app; import demo.First; import static demo.Tools.run; import demo.Duplicate; import unknown.External; import wild.*; class Main { First x; }");
    let first = f.put("custom/First.java", "package demo; import app.Main; import demo.Second; class First {}");
    let second = f.put("custom/Second.java", "package demo; class Second {}");
    let tools = f.put("custom/Tools.java", "package demo; class Tools { static void run() {} }");
    f.put("custom/Duplicate.java", "package demo; class Duplicate {}");
    f.put("other/Duplicate.java", "package demo; class Duplicate {}");
    f.put("custom/FalseFirst.java", "package other.demo; class First {}");
    f.put("custom/Wild.java", "package wild; class Wild {}");
    let inventory = SourceInventory::discover(&f.0, &[], "", "");
    let graph = inventory.java_dependencies(&BTreeSet::from([main.clone()]));
    let deps = &graph[&main];
    assert_eq!(deps.scope, DependencyScope::File);
    assert_eq!(deps.direct, vec![first.clone(), tools.clone()]);
    assert_eq!(deps.transitive, vec![first, second, tools]);
    assert!(!deps.complete);
    assert!(!deps.transitive.contains(&main));
}

#[test]
fn relative_compilation_database_shared_by_discovery_and_standalone() {
    use symbol_to_source_resolver::compile_commands_clang::CompileCommandsClangResolver;
    let f = Fixture::new("compdb");
    let file = f.put("inputs/source.cpp", "struct FromDatabase {};");
    let db = f.put("build/compile_commands.json", r#"[{"directory":"../inputs","file":"source.cpp","command":"not executed"}]"#);
    let standalone = CompileCommandsClangResolver::new(&db).unwrap();
    assert_eq!(standalone.resolve_files("FromDatabase"), vec![file.clone()]);
    let inventory = SourceInventory::discover(&f.0, &[], "", "");
    assert_eq!(inventory.resolve("source.cpp"), Some(file.clone()));
    assert_eq!(inventory.resolve_symbols(SourceLanguage::Cpp, BTreeSet::new(),
        &BTreeSet::from(["FromDatabase".into()]), vec![])["FromDatabase"], vec![file]);
    assert!(!inventory.discovery_truncated());
}

#[test]
fn discovery_reports_depth_truncation() {
    let f = Fixture::new("depth");
    let deep = format!("{}deep.cpp", "nested/".repeat(14));
    f.put(&deep, "struct Deep {};");
    let inventory = SourceInventory::discover(&f.0, &[], "", "");
    assert!(inventory.discovery_truncated());
    assert!(inventory.resolve_symbols(SourceLanguage::Cpp, BTreeSet::new(),
        &BTreeSet::from(["Deep".into()]), vec![])["Deep"].is_empty());
}

#[test]
fn explicit_output_roots_and_directory_anchors_preserve_source_priority() {
    let f = Fixture::new("source-anchors");
    let source = f.put("src/definition.cpp", "struct FromSource {};");
    let generated = f.put("aaa-output/nested/generated.cpp", "struct FromOutput {};");
    for i in 0..16_385 {
        fs::File::create(f.0.join(format!("aaa-output/{i}.tmp"))).unwrap();
    }
    let notice = format!("make: Entering directory '{}'\nmake: Entering directory '{}'",
        f.0.join("src").display(), generated.parent().unwrap().display());
    for args in [
        vec!["-C".into(), "src".into(), "--build".into(), "aaa-output".into()],
        vec!["-C".into(), "src".into(), "--target-dir=aaa-output".into()],
    ] {
        let inventory = SourceInventory::discover(&f.0, &args, "", &notice);
        assert!(inventory.discovery_truncated());
        assert_eq!(inventory.resolve("definition.cpp"), Some(source.clone()));
        let matches = inventory.resolve_symbols(SourceLanguage::Cpp, BTreeSet::new(),
            &BTreeSet::from(["FromSource".into(), "FromOutput".into()]), vec![]);
        assert_eq!(matches["FromSource"], vec![source.clone()]);
        assert!(matches["FromOutput"].is_empty(), "nested output anchor must not jump the source queue");
    }
    fs::remove_dir_all(f.0.join("aaa-output")).unwrap();
    let generated = f.put("aaa-output/nested/generated.cpp", "struct FromOutput {};");
    let inventory = SourceInventory::discover(&f.0, &["--build".into(), "aaa-output".into()], "", &notice);
    assert!(!inventory.discovery_truncated());
    assert_eq!(inventory.resolve_symbols(SourceLanguage::Cpp, BTreeSet::new(),
        &BTreeSet::from(["FromOutput".into()]), vec![])["FromOutput"], vec![generated]);
}

#[test]
fn meson_custom_output_directory_preserves_source_priority() {
    let f = Fixture::new("meson-output");
    let source = f.put("src/definition.cpp", "void missing() {}");
    let main = f.put("src/main.cpp", "int main() { missing(); }");
    f.put("objects/meson-private/coredata.dat", "");
    let generated = f.put("objects/nested/generated.cpp", "struct FromOutput {};");
    for i in 0..16_385 {
        fs::File::create(f.0.join(format!("objects/{i}.tmp"))).unwrap();
    }
    let notice = format!("ninja: Entering directory `{}'\nmake: Entering directory '{}'",
        f.0.join("objects").display(), generated.parent().unwrap().display());
    // Meson compile -C, or its directory notice alone, identifies the same
    // output root. A nested directory notice must not promote generated files.
    for (args, output) in [
        (vec!["compile".into(), "-C".into(), "objects".into()], ""),
        (vec!["-C".into(), "src".into()], notice.as_str()),
    ] {
        let inventory = SourceInventory::discover(&f.0, &args, output, "");
        assert!(inventory.discovery_truncated());
        assert_eq!(inventory.resolve("../src/main.cpp"), Some(main.clone()));
        let matches = inventory.resolve_symbols(SourceLanguage::Cpp, BTreeSet::from([main.clone()]),
            &BTreeSet::from(["missing".into(), "FromOutput".into()]), vec![]);
        assert_eq!(matches["missing"], vec![source.clone()]);
        assert!(matches["FromOutput"].is_empty());
    }
}

#[test]
fn absolute_dependency_records_ignore_anchors_but_mixed_records_remain_ambiguous() {
    let f = Fixture::new("absolute-records");
    let main = f.put("src/main.cpp", "");
    let header = f.put("include/common.hpp", "");
    let artifact = f.put("build/main.d", &format!("main.o: {} {}\n", main.display(), header.display()));
    let other = f.put("other/include/common.hpp", "");
    let notice = format!("make: Entering directory '{}'", f.0.join("other").display());
    let units = BTreeSet::from([main.clone()]);
    let dependencies = SourceInventory::discover(&f.0, &[], "", &notice).cpp_dependencies(&units);
    assert_eq!(dependencies[&main].transitive, vec![header.clone()]);
    assert_eq!(dependencies[&main].evidence, vec![artifact.clone()]);
    let conflicting = f.put("build/conflicting.d", &format!("main.o: {} {}\n", main.display(), other.display()));
    assert!(SourceInventory::discover(&f.0, &[], "", &notice).cpp_dependencies(&units).is_empty());
    fs::remove_file(conflicting).unwrap();

    // Although the translation unit is absolute, the relative header can
    // resolve against either observed working directory. Do not guess.
    fs::write(&artifact, format!("main.o: {} include/common.hpp\n", main.display())).unwrap();
    assert!(other.is_file());
    assert!(SourceInventory::discover(&f.0, &[], "", &notice).cpp_dependencies(&units).is_empty());
}
