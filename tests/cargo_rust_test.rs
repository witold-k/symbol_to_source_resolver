#![cfg(feature = "project-discovery")]

// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#[path = "cargo_rust/resolver_test.rs"]
mod resolver_test;
#[path = "cargo_rust/qualified_resolver_test.rs"]
mod qualified_resolver_test;
#[path = "cargo_rust/aliases_test.rs"]
mod aliases_test;

#[path = "cargo_rust/tolerant_test.rs"]
mod tolerant_test;

#[path = "cargo_rust/tolerant_alias_impl_test.rs"]
mod tolerant_alias_impl_test;
