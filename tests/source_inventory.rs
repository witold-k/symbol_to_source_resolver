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
