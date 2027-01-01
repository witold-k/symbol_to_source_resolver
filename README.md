# symbol_to_source_resolver

Resolve source symbols to source files. Rust/Cargo has an initial
implementation; Maven/Java has initial type discovery; compile_commands/Clang
has an experimental C/C++ implementation.

## Rust usage

```rust
use symbol_to_source_resolver::cargo_rust::CargoRustResolver;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let resolver = CargoRustResolver::new("/path/to/mycrate")?;

    // All matching definitions and impl blocks across the Cargo workspace:
    for path in resolver.resolve_files("MyStruct")? {
        println!("{}", path.display());
    }

    // Partially qualified: matches the end of a module path.
    let files = resolver.resolve_files("mymod::MyStruct")?;

    // Fully qualified: crate name is included.
    let files = resolver.resolve_files("mycrate::mymod::MyStruct")?;
    Ok(())
}
```

For example, a declaration in `src/mymod.rs` and separate `impl MyStruct` blocks
in `src/mymod/extra.rs` are returned together, provided the files are part of
the Rust module tree.

## Optional macro expansion

Install [cargo-expand](https://github.com/dtolnay/cargo-expand):

```sh
cargo install cargo-expand
cargo expand --version
```

Some toolchains require a nightly Rust toolchain for expansion; install one with
`rustup toolchain install nightly` if needed. The resolver first scans source
files with `syn`. If macro expansion is explicitly enabled and no match is
found, it tries `cargo expand --lib` for workspace packages. If cargo-expand is
unavailable or expansion fails, this fallback is skipped. Enable expansion
explicitly with
`CargoRustResolver::new(project_dir)?.with_macro_expansion(true)`. Expansion is
disabled by default to prevent additional builds and long-running processes
during normal symbol searches.

**Important:** Expanded code does not reliably retain original source-file
locations. A macro-generated match therefore returns the Cargo target root (e.g.
`src/lib.rs`) as a *candidate*, not the exact macro definition or invocation
file. Expansion may also be slow.

## Aliases and re-exports

Simple named imports and re-exports are followed, including:

```rust
use crate::model::MyStruct as Alias;
pub use crate::model::MyStruct;
```

Queries such as `Alias` or `mycrate::Alias` can return the original definition
file. Glob imports and more complex semantic name resolution are not yet
supported.

## File discovery

Rust source files are discovered using
[`fsscanner`](https://github.com/witold-k/fsscanner) (`collect_files_fast` with
the `rs` extension). Cargo metadata locates the workspace targets; module
parsing continues to determine Rust module ownership. The dependency is fetched
from GitHub by Cargo and pinned to a specific commit on `fsscanner`'s `master`
branch for reproducible builds.

## Current limitations

- Uses `cargo metadata` to discover workspace targets, then `syn` to inspect reachable source files. Cargo itself does not index symbol definitions.
- Qualified names match **path suffixes**. An unqualified name can match multiple types; results are sorted and deduplicated.
- Basic `mod`, inline modules, `#[path = "..."]`, and simple `crate::`, `self::`, `super::` impl paths are supported.
- Named `use` aliases and re-exports are handled syntactically; glob imports, cross-crate resolution, conditional compilation, type aliases, and macro source provenance remain limited.
- This returns file candidates, not exact line ranges. Java and C/C++ provide initial syntactic symbol discovery.

## Rust source-only and batched resolution

For diagnostic integrations use `RustSourceResolver::from_sources(paths)`
and optionally `.with_roots([RustSourceRoot { path, crate_name }])` with
compiler-reported target roots. `resolve_files_many(["Widget", "Widget::run"])`
indexes the supplied files once, including tolerant parsing when needed.
This path never launches Cargo metadata, cargo-expand or rustc and does not
require a manifest. Orphan files use conventional module suffixes; no crate
name is invented. Results are syntactic candidates, not compiler bindings.

## Maven / Java

`MavenJavaResolver::new(project_dir)?` accepts a project directory even without
`pom.xml`. Call `resolve_files("org.example.MyClass")?` to locate Java classes,
interfaces, enums and records. Uses `fsscanner` to find `src/main/java` and
`src/test/java` files, including nested modules, excluding `target`. No Maven
subprocess is launched. This is syntactic matching, not Java compiler name
resolution; imports, inheritance and overload resolution are not yet supported. Methods,
fields and nested types are indexed syntactically. Use
`MavenJavaResolver::from_sources(paths)` for Meson, direct javac, generated
sources or arbitrary source roots, and `resolve_files_many` for batches.

### Broken / incomplete Maven projects

Java declarations are parsed using Tree-sitter, which produces partial syntax
trees for malformed source files. Neither Maven nor javac is executed, and a
missing `pom.xml` does not prevent lookup. Unreadable individual files are
skipped. Maven-specific source-root configuration is not yet evaluated;
conventional `src/main/java` and `src/test/java` paths are scanned.

## compile_commands.json / C and C++

Use `CompileCommandsClangResolver::new(project_dir)?` with a directory
containing `compile_commands.json` (or pass the database path directly). Call
`resolve_files("Widget")` or `resolve_files("demo::Widget")`. The backend reads
translation-unit paths from the compilation database and uses Tree-sitter to
recover named declarations even in malformed C/C++ files. It does not execute
Clang or compile sources. Project-local headers (`.h`, `.hpp`, `.hh`, `.hxx`,
`.h++`) are also scanned recursively from the supplied project directory;
`.git`, `target`, `build`, `out` and `.cache` directories are skipped. This is a
project-wide scan, not a compiler-accurate include graph; headers outside the
project (including system headers and external `-I` directories) are not yet
indexed. Initial limitations: no macro expansion, compiler-level name resolution
or exact source ranges. The compilation database itself must be valid JSON.

### Explicit source inventory and batch resolution

Build-system integrations can use `CompileCommandsClangResolver::from_sources`
with their own C/C++ source/header paths, even if no compilation database is
available. No directory scan or compiler invocation is required. Resolve a
batch via `resolve_files_many(["demo::Widget", "demo::Widget::run"])` to read
and parse each file once; results are sorted file candidates, not verified
compiler name bindings.


## Source inventory and file dependencies

Build integrations can call `source_inventory::SourceInventory::discover`
with the working directory, existing command arguments and captured output.
The resolver performs bounded, read-only discovery, resolves reported paths,
and batches symbol queries for C/C++, Rust and Java. Cargo locations use
`resolve_cargo_path` with the reported manifest and target context. No build,
metadata command or compiler is started by these APIs.

`cpp_dependencies` reads existing Make-style depfiles and Ninja v4 logs;
`rust_dependencies` accepts records with the absolute matching crate root.
Both return flat compilation-unit evidence, rejecting conflicting records.
`java_dependencies` indexes exact qualified declarations and follows
unambiguous explicit imports (including static imports) through local Java
files, returning direct and transitive paths. Cycles are handled and ambiguous
or unresolved imports are not guessed. Wildcard package imports, implicit
same-package references, generated or external classpaths and semantic
binding are not fully analyzed. All results are explicitly incomplete; missing
evidence does not prove that there are no dependencies.

## Unified compiler diagnostics

Applications that have already captured compiler output, such as
[build-wrapper](https://github.com/witold-k/build-wrapper), can use a single
read-only API to parse and enrich messages:

```rust
use std::path::Path;
use symbol_to_source_resolver::diagnostics::{DiagnosticInput, ParseOptions, parse};

let diagnostics = parse(
    DiagnosticInput {
        cwd: Path::new("/path/to/project"),
        program: "g++",
        args: &[],
        stdout: "",
        stderr: "main.cpp:7:2: error: invalid expression",
    },
    ParseOptions::default(),
);

assert_eq!(diagnostics[0].severity, "error");
assert_eq!(diagnostics[0].line, Some(7));
assert_eq!(diagnostics[0].column, Some(2));
```

The parser accepts observed arguments and effective working directory as
evidence; it does not change them, execute commands, request metadata, or
generate dependency records. Capture policy, Cargo message-format flags,
build-stage labels, exit codes, live streaming and report publication remain
the caller's responsibility. The new serializable `Diagnostic` model has no
build-stage field. Existing source-resolution and dependency APIs are
unchanged.

Supported captured formats:

- **Rust/Cargo:** newline-delimited Cargo compiler-message JSON on stdout,
  spans, diagnostics and nested notes, macro expansion and definition chains,
  and textual rustc compiler-panic frames.
- **C/C++:** GCC/Clang-style file/line/column messages on either stream,
  severity and warning codes, include stacks, template instantiations and macro
  notes, related notes, GNU/LLVM undefined-reference messages.
- **Java:** Maven and plain javac diagnostics, caret columns where known,
  symbol/location notes and compiler or annotation-processor exception stacks.

`ParseOptions::default()` recognizes both Cargo JSON and textual diagnostics.
Set `cargo_json` or `text` to false to disable the corresponding formats.
Malformed or unrelated output is ignored; compiler stack traces are not
application/test exceptions. Related notes and GCC/Clang context retain their
ordering and are not associated across unrelated output. Identical C/C++
diagnostics with distinct backtraces remain separate. Results are ordered as
Cargo JSON, textual Rust compiler panics, C/C++, then Java, rather than a
reconstructed chronology across stdout and stderr.

A source inventory is discovered lazily only for recognized diagnostics.
C/C++ and Java share it; Rust may require separate crate-root and stream
evidence. Reported source filenames, optional resolved absolute paths and
locations, ordered backtrace frames, nested notes and bounded symbol
candidates are preserved. Unknown files or positions remain unknown; a
candidate symbol file never replaces a compiler-reported location. Dependency
evidence is taken only from existing local records and is explicitly
incomplete (see the source-inventory section above). This is compiler-output
interpretation, not a compiler or semantic analyzer.

Regression tests exercise the standalone parser with captured mixed-language
output, nested backtraces, note association, unresolved paths and dependency
and symbol enrichment. The build-wrapper integration tests exercise actual
compiler output and the existing stage-scoped report schema.
