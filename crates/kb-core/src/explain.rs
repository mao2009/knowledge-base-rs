//! Structured explainability: `explain`, `evidence`, `impact`.
//!
//! The CLI `explain` command never generates natural language. It returns the
//! validated knowledge and its cited grounds in a fixed structure, with an
//! explicit certainty label per entry:
//! - `confirmed` facts come from confirmed entries,
//! - everything else is labelled, and anything absent is reported as
//!   `UNKNOWN` / `INSUFFICIENT_EVIDENCE` instead of being guessed.

use crate::entry::KnowledgeEntry;
use crate::graph::{impact_of, outgoing_targets};
use crate::loader::KnowledgeBase;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Certainty {
    pub status: String,
    pub label: String,
}

pub fn certainty_of(entry: &KnowledgeEntry) -> Certainty {
    let status = entry.status_raw().to_string();
    let label = match entry.status() {
        Some(crate::entry::EntryStatus::Confirmed) => "CONFIRMED",
        Some(crate::entry::EntryStatus::Draft) => "DRAFT",
        Some(crate::entry::EntryStatus::Uncertain) => "INSUFFICIENT_EVIDENCE",
        Some(crate::entry::EntryStatus::Deprecated) => "DEPRECATED",
        Some(crate::entry::EntryStatus::Superseded) => "SUPERSEDED",
        None => "UNKNOWN",
    };
    Certainty {
        status,
        label: label.to_string(),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Explanation {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub certainty: Certainty,
    /// Core explanation items pulled from front-matter; missing items are
    /// reported as absent (UNKNOWN) rather than invented.
    pub items: std::collections::BTreeMap<String, Option<String>>,
    pub evidence: Vec<String>,
    pub tests: Vec<String>,
    pub impls: Vec<String>,
    pub concepts: Vec<String>,
    pub transitions: Vec<String>,
    pub open_questions: Vec<String>,
    pub outgoing: Vec<(String, String)>,
    pub impacted_by_change: Vec<String>,
    pub file: String,
}

pub const EXPLAIN_ITEMS: &[&str] = &[
    "summary",
    "rationale",
    "conditions",
    "non_conditions",
    "failure_behavior",
    "boundary",
];

pub fn explain(kb: &KnowledgeBase, id: &str) -> Option<Explanation> {
    let index = kb.index();
    let e = index.get(id)?;
    let mut items = std::collections::BTreeMap::new();
    for key in EXPLAIN_ITEMS {
        let v = e.front.extra.get(*key).and_then(|v| match v {
            serde_yaml::Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
            serde_yaml::Value::String(_) => None,
            other => Some(serde_yaml::to_string(other).unwrap_or_default()),
        });
        items.insert((*key).to_string(), v);
    }
    let impacted = impact_of(id, &kb.entries).into_iter().collect();
    Some(Explanation {
        id: e.id().to_string(),
        kind: e.kind().to_string(),
        title: e.front.title.clone().unwrap_or_default(),
        certainty: certainty_of(e),
        items,
        evidence: e.front.evidence.clone(),
        tests: e.front.tests.clone(),
        impls: e.front.impls.clone(),
        concepts: e.front.concepts.clone(),
        transitions: e.front.transitions.clone(),
        open_questions: e.front.open_questions.clone(),
        outgoing: outgoing_targets(e),
        impacted_by_change: impacted,
        file: e.file.clone(),
    })
}

/// Transitive evidence closure of an entry (ids only, cycle-safe).
pub fn evidence_closure(kb: &KnowledgeBase, id: &str) -> Option<Vec<String>> {
    let index = kb.index();
    if !index.contains_key(id) {
        return None;
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut stack: Vec<String> = index
        .get(id)
        .map(|e| {
            e.front
                .evidence
                .iter()
                .chain(e.front.refs.iter().map(|r| &r.target))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut ordered = Vec::new();
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur.clone()) {
            continue;
        }
        if index.contains_key(cur.as_str()) {
            ordered.push(cur.clone());
            if let Some(e) = index.get(cur.as_str()) {
                for t in e
                    .front
                    .evidence
                    .iter()
                    .chain(e.front.refs.iter().map(|r| &r.target))
                {
                    if !seen.contains(t) {
                        stack.push(t.clone());
                    }
                }
            }
        }
    }
    Some(ordered)
}
