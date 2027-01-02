# symbol_to_source_resolver

A Rust library for syntactic Rust, C/C++ and Java symbol-to-source lookup,
read-only dependency evidence and unified compiler diagnostics, including
Yosys Verilog/SystemVerilog output. The library
does not implement a compiler, semantic language server or build system.

## Architecture and feature profiles

```mermaid
flowchart TD
    OUTPUT["Captured Rust / C/C++ / Java / Yosys compiler output"] --> PARSE["Compiler diagnostics parser"]
    PARSE --> INVENTORY["Bounded source inventory"]
    PARSE -->|Unlocated Yosys messages| REPORT
    INVENTORY --> FACTS["Source-only language analysis"]
    INVENTORY --> RECORDS["Existing dependency records"]
    FACTS --> REPORT["Stage-free diagnostic records / candidates"]
    RECORDS --> REPORT
    ADAPTERS["Optional Cargo / Maven project discovery"] --> FACTS
    EXPLICIT["Explicit source paths"] --> FACTS
```

See [Architecture and source-analysis contract](docs/architecture.md) for
module boundaries, the diagnostic lifecycle and discovery limits.

The default `project-discovery` feature retains all existing project-aware
APIs: `CargoRustResolver`, `MavenJavaResolver::new` and the top-level
`Resolver` facade. Cargo metadata and filesystem-scanner dependencies are
optional. For consumers such as [build-wrapper](https://github.com/witold-k/build-wrapper),
disable default features to use source-only diagnostics and lookup:

```toml
symbol_to_source_resolver = { git = "https://github.com/witold-k/symbol_to_source_resolver", default-features = false }
```

The explicit source resolvers, C/C++ compilation database constructor,
source inventory and compiler parsing remain available. No Cargo metadata,
Maven, javac or other tool is launched by these source-only APIs.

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
resolution; inheritance and overload resolution are not supported. Explicit import dependencies are separately resolved from shared declaration/import facts. Methods,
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
metadata command or compiler is started by these APIs. Discovery traverses source roots before generated output roots, with separate
entry budgets. Observed directory notices inside ordinary source trees
remain source anchors, rather than automatically becoming output roots.
Configured Meson output directories identified by their
`meson-private/coredata.dat` marker use the generated-output budget even
when selected through `-C` or a directory notice and named differently from
`build`, `target` or `out`.
`discovery_truncated()` reports discovery safety limits;
`resolve_symbols_with_status()` adds indexing and source selection limits to
its candidate map. Results remain scoped to observed sources.

`cpp_dependencies` reads existing Make-style depfiles and Ninja v4 logs;
`rust_dependencies` accepts records with the absolute matching crate root.
Both return flat compilation-unit evidence, rejecting conflicting records.
Fully absolute depfile records are resolved only once; relative paths
retain the directory-anchor ambiguity checks.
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
- **Verilog/SystemVerilog (Yosys):** source-located errors, warnings and notes
  from either stream, including `file.sv:line: ERROR: ...`, embedded
  `at file.sv:line` locations and messages with explicit columns. Native
  unlocated errors/warnings need Yosys command or log evidence. The language
  value is `system_verilog` for HDL files (`.v`, `.vh`, `.sv`, `.svh`);
  `compiler` is `yosys`. Related notes retain their reported locations.
  Unknown positions remain null; missing columns in location records are zero.
  HDL symbol lookup, dependency reconstruction and semantic elaboration are
  not implemented. Dependency scope is unavailable.

`ParseOptions::default()` recognizes both Cargo JSON and textual diagnostics.
Set `cargo_json` or `text` to false to disable the corresponding formats.
Malformed or unrelated output is ignored; compiler stack traces are not
application/test exceptions. Related notes and GCC/Clang context retain their
ordering and are not associated across unrelated output. Identical C/C++ headers with distinct backtraces and Java headers with distinct related notes or caret positions remain separate. Java context is completed before deduplication; abbreviated Maven summaries with the same symbol and matching note prefix retain the richer diagnostic. Results are ordered as
Cargo JSON, textual Rust compiler panics, C/C++, Java, then Yosys, rather than a
reconstructed chronology across stdout and stderr.

A source inventory is discovered lazily only for recognized diagnostics.
C/C++, Java and source-located Yosys messages share it; Java import and symbol matching reuse parsed source facts (including comments in package declarations). Rust module traversal guards against circular physical-file references without
dropping valid sibling aliases. It also bounds qualified module visits and
indexing work and reuses a bounded per-query parse cache, preventing repeated
noncyclic aliases from expanding without limit. `RustSourceResolver::resolve_files_many_with_status()`
returns the candidates and a truncation flag. Rust may require separate crate-root and stream
evidence. Reported source filenames, optional resolved absolute paths and
locations, ordered backtrace frames, nested notes and bounded symbol
candidates are preserved. Unknown files or positions remain unknown; a
candidate symbol file never replaces a compiler-reported location. Dependency
evidence is taken only from existing local records and is explicitly
incomplete (see the source-inventory section above). This is compiler-output
interpretation, not a compiler or semantic analyzer.

When a known discovery, source-byte, dependency-artifact or Rust indexing
bound omits work, the affected diagnostic batch has
`enrichment_truncated: true`. The field is omitted when false and defaults to
false when reading older JSON. It never replaces compiler locations, notes
or available candidates. False is not a completeness guarantee. See
[Source inventory and limits](docs/architecture.md#source-inventory-and-limits)
for the exact budgets.

Regression tests exercise the standalone parser with captured mixed-language
output, nested backtraces, note association, unresolved paths and dependency
and symbol enrichment. The build-wrapper integration tests exercise actual
compiler output and the existing stage-scoped report schema.
