//! Knowledge Contract model (`knowledge-contract.toml`, SSOT).
//!
//! The contract declares which knowledge kinds exist, which front-matter
//! fields each kind requires, and which evidence obligations apply.
//! Anything not declared here is rejected (fail closed).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use thiserror::Error;

pub const CONTRACT_FILE_NAME: &str = "knowledge-contract.toml";
pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;

/// Relation types between knowledge entries (fixed vocabulary, MVP).
pub const ALLOWED_RELATIONS: &[&str] = &[
    "requires",
    "implements",
    "verifies",
    "explains",
    "supersedes",
    "contradicts",
    "relates_to",
    "derived_from",
];

/// Entry lifecycle states (fixed vocabulary, MVP).
pub const ALLOWED_STATUSES: &[&str] = &[
    "confirmed",
    "draft",
    "uncertain",
    "deprecated",
    "superseded",
];

#[derive(Debug, Error)]
pub enum ContractError {
    #[error("cannot read contract file {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot parse contract file {path}: {source}")]
    Parse {
        path: String,
        #[source]
        source: toml::de::Error,
    },
    #[error("unsupported schema_version {found}, supported: {SUPPORTED_SCHEMA_VERSION}")]
    SchemaVersion { found: u32 },
    #[error("contract error: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KnowledgeContract {
    pub schema_version: u32,
    #[serde(default)]
    pub project: ProjectMeta,
    #[serde(default)]
    pub kinds: BTreeMap<String, KindRule>,
    #[serde(default)]
    pub validation: ValidationPolicy,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ProjectMeta {
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct KindRule {
    #[serde(default)]
    pub description: String,
    /// Front-matter fields that must be present and non-empty (besides
    /// id/kind/title/status, which are always required: KB001).
    #[serde(default)]
    pub required_fields: Vec<String>,
    /// Explanation items (a subset of fields) whose absence is reported as
    /// KB014 instead of KB001, so "what must be explained" stays visible.
    #[serde(default)]
    pub explain_fields: Vec<String>,
    /// Entry must cite at least one evidence id (KB002).
    #[serde(default)]
    pub require_evidence: bool,
    /// Entry must reference at least one test (KB004).
    #[serde(default)]
    pub require_tests: bool,
    /// Entry must reference at least one implementation (KB005).
    #[serde(default)]
    pub require_impls: bool,
    /// Entry must define state transitions (KB007).
    #[serde(default)]
    pub require_transitions: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ValidationPolicy {
    /// Treat `warning` diagnostics as failures (exit code 1).
    #[serde(default)]
    pub deny_warnings: bool,
}

impl KnowledgeContract {
    pub fn load(path: &Path) -> Result<Self, ContractError> {
        let text = std::fs::read_to_string(path).map_err(|e| ContractError::Io {
            path: path.display().to_string(),
            source: e,
        })?;
        Self::parse(&text, &path.display().to_string())
    }

    pub fn parse(text: &str, origin: &str) -> Result<Self, ContractError> {
        let contract: Self = toml::from_str(text).map_err(|e| ContractError::Parse {
            path: origin.to_string(),
            source: e,
        })?;
        contract.check()?;
        Ok(contract)
    }

    /// Validate the contract against itself (used by `validate-contract`).
    /// Returns human-readable problems; empty means the contract is usable.
    pub fn check(&self) -> Result<(), ContractError> {
        if self.schema_version != SUPPORTED_SCHEMA_VERSION {
            return Err(ContractError::SchemaVersion {
                found: self.schema_version,
            });
        }
        if self.kinds.is_empty() {
            return Err(ContractError::Invalid(
                "contract defines no [kinds.*]; at least one kind is required".to_string(),
            ));
        }
        for (kind, rule) in &self.kinds {
            for f in rule
                .required_fields
                .iter()
                .chain(rule.explain_fields.iter())
            {
                if is_reserved_field(f) {
                    return Err(ContractError::Invalid(format!(
                        "kinds.{kind}: field '{f}' is reserved and must not be listed"
                    )));
                }
            }
            if rule.require_transitions
                && !rule.required_fields.iter().any(|f| f == "transitions")
                && !rule.explain_fields.iter().any(|f| f == "transitions")
            {
                return Err(ContractError::Invalid(format!(
                    "kinds.{kind}: require_transitions=true but 'transitions' is not a required/explain field"
                )));
            }
        }
        Ok(())
    }

    pub fn kind_rule(&self, kind: &str) -> Option<&KindRule> {
        self.kinds.get(kind)
    }
}

fn is_reserved_field(name: &str) -> bool {
    // id/kind/title/status are always required (KB001); listing them per kind
    // is redundant. All other structural fields (evidence, tests, concepts,
    // transitions, ...) may be listed when a kind wants them enforced.
    matches!(name, "id" | "kind" | "title" | "status")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> &'static str {
        r#"
schema_version = 1
[project]
name = "demo"
[kinds.spec]
description = "functional spec"
required_fields = ["summary"]
explain_fields = ["rationale"]
require_evidence = true
require_tests = true
"#
    }

    #[test]
    fn parses_sample_contract() {
        let c = KnowledgeContract::parse(sample(), "<test>").unwrap();
        assert_eq!(c.kinds["spec"].required_fields, vec!["summary"]);
    }

    #[test]
    fn rejects_unknown_schema_version() {
        let err = KnowledgeContract::parse("schema_version = 99\n", "<t>").unwrap_err();
        assert!(matches!(err, ContractError::SchemaVersion { .. }));
    }

    #[test]
    fn rejects_empty_kinds_fail_closed() {
        let err = KnowledgeContract::parse("schema_version = 1\n", "<t>").unwrap_err();
        assert!(matches!(err, ContractError::Invalid(_)));
    }
}
