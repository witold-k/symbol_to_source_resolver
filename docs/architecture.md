# Architecture and source-analysis contract

[Back to README](../README.md)

This is a Rust library for interpreting compiler messages and locating
syntactic source candidates. It is not a compiler, language server, build
system or semantic name resolver.

## Library layers

```mermaid
flowchart TD
    CLIENT["Captured compiler output + cwd + args"] --> PARSE["diagnostics::parse"]
    PARSE --> RUST["Cargo JSON / rustc traces"]
    PARSE --> CPP["GCC / Clang context"]
    PARSE --> JAVA["Maven / javac context"]
    PARSE --> HDL["Yosys HDL messages / notes"]
    HDL -->|Reported locations| INVENTORY
    HDL -->|Stage-free records; no HDL symbol analysis| RESULT
    RUST --> ENRICH["Read-only enrichment"]
    CPP --> ENRICH
    JAVA --> ENRICH
    ENRICH --> INVENTORY["Bounded source inventory"]
    INVENTORY --> RECORDS["Existing depfiles / Ninja logs / compilation DB"]
    INVENTORY --> ANALYSIS["Source-only language analysis"]
    ANALYSIS --> RS["Rust: syn + Tree-sitter fallback"]
    ANALYSIS --> CC["C/C++: Tree-sitter"]
    ANALYSIS --> JJ["Java: shared declaration and import facts"]
    RECORDS --> RESULT["Stage-free diagnostics / file candidates"]
    RS --> RESULT
    CC --> RESULT
    JJ --> RESULT
    PROJECT["Optional project-discovery feature"] --> CARGO["Cargo metadata / optional macro expansion"]
    PROJECT --> MAVEN["Maven-layout filesystem discovery"]
    CARGO --> RS
    MAVEN --> JJ
```

The optional project adapters are default-on for existing standalone API
consumers. With `default-features = false`, the Cargo project adapter,
Maven project-directory constructor, and project-selection facade are absent.
Explicit `RustSourceResolver`, `MavenJavaResolver::from_sources`,
`CompileCommandsClangResolver`, the inventory and diagnostics parser remain
available. Neither `cargo_metadata` nor `fsscanner` is compiled by the
source-only profile. The C/C++ compilation database constructor requires
neither dependency and stays available.

## Capture and enrichment

```mermaid
flowchart TD
    INPUT["Compiler stdout and stderr"] --> FORMAT{"Recognized diagnostic format?"}
    FORMAT -->|No| EMPTY["No diagnostic / no discovery"]
    FORMAT -->|Yes| DETAIL["Extract locations, severity, context, notes"]
    DETAIL --> FINISH["Finish and associate diagnostic records"]
    FINISH --> INVENTORY["Discover bounded source evidence lazily"]
    INVENTORY --> DEP["Resolve observed file dependencies"]
    DEP --> SYMBOLS["Batch syntactic symbol candidates"]
    SYMBOLS --> RESULT["Stage-free diagnostic records"]
```

- Native languages share one lazy inventory; Rust can use separate observed
  crate roots and stream evidence. Capture streams are not merged into a
  claimed chronological order.
- Yosys Verilog/SystemVerilog parsing uses the existing lazy inventory only
  for reported locations. The source language is `system_verilog`;
  unknown positions remain unknown. Generic unlocated errors require
  executable or Yosys log evidence. Related notes are scoped to contiguous
  context in one stream. No HDL symbol index, dependency reconstruction or
  new frontend process is introduced.
- Compiler-reported locations are preserved. Unresolved filenames and columns
  remain unknown; a syntactic match does not establish a diagnostic location.
- Java uses one parsed declaration/import index per file within a capture.
  Exact, unambiguous qualified types are used for explicit import edges.
  Tolerant suffix matches, including incomplete declarations and members,
  are used for symbol candidates only. Separate bounded source selections
  for dependencies and symbols share the parsed facts where they overlap.
- Java finalizes a diagnostic before deduplicating. Distinct symbol details
  and caret columns remain separate; unrelated output ends the context. An
  abbreviated Maven summary with the same symbol and a prefix of the full
  notes is represented by the richer record, not combined with another error.
- Rust protects external module traversal against active physical-file
  cycles and bounds qualified module traversal to 64 components. The same
  physical file may still be indexed under separate noncyclic module aliases.
  A total of 16,384 qualified file visits and 262,144 indexing steps (items,
  import nodes and alias expansion steps) bounds alias branching as well as
  depth. A per-scan parse cache holds up to 2,048 files and 4 MiB of
  source text by input size, with a 64 MiB total parsing input budget.
  There is no persisted index.

## Source inventory and limits

Discovery is read-only and bounded: up to 256 observed directory anchors,
depth 12 from discovered roots and two independent 16,384 directory-entry
budgets. The project and compiler-reported source roots are traversed first;
explicitly selected output roots and conventional `build`, `target` and
`out` subdirectories are deferred to a separate generated-output queue.
Observed working-directory anchors within a source tree retain source
priority unless they are inside a known output root. External anchors are
searched with the secondary budget; a directory notice or `-C` argument
alone does not identify generated output.
An observed anchor containing Meson's `meson-private/coredata.dat` setup
marker identifies an output root regardless of its directory name; nested
anchors inherit that classification.
Generated sources and dependency records are still eligible for enrichment,
but a large output directory cannot exhaust the source discovery budget.
Directory entries are processed in sorted order. A directory that cannot fit within
the remaining entry budget is omitted instead of choosing an arbitrary
filesystem-ordered subset. `SourceInventory::discovery_truncated()`
indicates an anchor, entry, depth or compilation-database byte limit; it does
not assert completeness when false. Explicit source paths and candidate sources can still be
missing. C/C++ compilation database entries are read through a common
parser for both the standalone resolver and diagnostic inventory, including
relative directory paths interpreted relative to the database. Only directory
and file fields are read as evidence, never command strings.

Existing dependency artifacts are bounded (32 MiB per file, 64 MiB total
per dependency matching pass). Symbols are selected with a 32 MiB source
budget and 2 MiB maximum per source file within inventory queries; locations
and observed dependencies are preferred, followed by project sources and
then generated output sources. Rust and C/C++ dependency records
are flat compilation-unit evidence. Entirely absolute depfile records are
resolved once, regardless of the number of directory anchors; relative
or mixed records still check all applicable anchors for ambiguity. Ninja
records retain their recorded build-directory context. Java import closure is partial.
All dependency results have `complete: false`; candidate uniqueness is
limited to the observed, selected sources. There is no persisted global
index or new build-system query. The standalone optional project adapters
retain their own discovery behavior (the Rust indexing bounds also protect
the Cargo adapter).

Known bound exhaustion is propagated as the optional
`Diagnostic.enrichment_truncated` flag across the affected batch. It is
omitted in JSON when false, and missing values deserialize as false. The
existing `dependencies.complete: false` contract is independent of this
flag. Neither a false flag nor an empty candidate list proves exhaustive
semantic resolution. The map-only lookup APIs remain available; their
`resolve_symbols_with_status` and `resolve_files_many_with_status`
counterparts return the same map plus an explicit truncation boolean.

## Module map

| Module | Responsibility |
| --- | --- |
| `diagnostics/` | Rust, C/C++, Java and Yosys compiler parsing; source enrichment where supported |
| `cargo_rust/mod.rs` | Pure Rust source index, aliases, impls, tolerant recovery |
| `cargo_rust/project.rs` | Optional Cargo metadata and macro expansion |
| `maven_java/analysis.rs` | Shared per-analysis Java declaration/import facts |
| `maven_java/project.rs` | Optional conventional Maven source discovery |
| `compile_commands_clang/` | C/C++ candidate lookup |
| `source_inventory/inventory.rs` | Bounded discovery, path resolution and evidence selection |
| `source_inventory/compilation_database.rs` | Shared compilation database reader |
| `source_inventory/depfile.rs`, `ninja_deps.rs` | Read-only native dependency record parsers |
| `source_inventory/java_dependencies.rs` | Exact import edges and cycle-safe closure |

Test both feature profiles with `cargo test --all-targets` and
`cargo test --all-targets --no-default-features`. The library is useful
independently of build-wrapper; captured-output inputs require no compiler or
build-system subprocess.
