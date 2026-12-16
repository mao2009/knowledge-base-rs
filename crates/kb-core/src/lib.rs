//! kb-core: knowledge integrity, evidence and spec-explainability validation.
//!
//! Design notes (see docs/adr):
//! - `knowledge-contract.toml` is the Single Source of Truth for validation.
//! - Fail closed: unknown kinds, unknown relations, unknown statuses, and
//!   unparseable files are reported as diagnostics, never silently accepted.
//! - Only *deterministic* validation lives here. Semantic validation
//!   (whether an answer is actually adequate) is explicitly out of scope and
//!   must never be reported as passed on the basis of deterministic checks.

pub mod answers;
pub mod contract;
pub mod coverage;
pub mod entry;
pub mod error;
pub mod explain;
pub mod graph;
pub mod loader;
pub mod qa;
pub mod validate;

pub use contract::KnowledgeContract;
pub use entry::{EntryStatus, KnowledgeEntry, Relation};
pub use error::ErrorClass;
pub use validate::{Diagnostic, Severity, ValidationReport};
