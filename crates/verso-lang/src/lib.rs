//! Language servers and per-language review rules.
//!
//! LSP types and position encodings stay inside this crate. Callers see
//! `verso-core` types, and optional features such as clice's batch queries are
//! exposed as capabilities rather than by server name.
