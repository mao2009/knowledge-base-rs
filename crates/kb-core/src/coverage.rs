//! Coverage: how much of the knowledge base is evidenced, tested,
//! implemented, and pinned by QA contracts.

use crate::loader::KnowledgeBase;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Coverage {
    pub entries: usize,
    pub confirmed: usize,
    pub with_evidence: usize,
    pub with_tests: usize,
    pub with_impls: usize,
    pub evidence_pct: f64,
    pub tests_pct: f64,
    pub impls_pct: f64,
    pub qa_cases: usize,
    pub qa_evidence_links: usize,
    pub answers: usize,
    /// Per-kind breakdown: (kind, total, with_evidence).
    pub by_kind: Vec<(String, usize, usize)>,
}

pub fn coverage(kb: &KnowledgeBase) -> Coverage {
    let mut by_kind_map: std::collections::BTreeMap<String, (usize, usize)> =
        std::collections::BTreeMap::new();
    let mut confirmed = 0;
    let mut with_evidence = 0;
    let mut with_tests = 0;
    let mut with_impls = 0;
    for e in &kb.entries {
        if e.status() == Some(crate::entry::EntryStatus::Confirmed) {
            confirmed += 1;
        }
        let ev = !e.front.evidence.is_empty();
        if ev {
            with_evidence += 1;
        }
        if !e.front.tests.is_empty() {
            with_tests += 1;
        }
        if !e.front.impls.is_empty() {
            with_impls += 1;
        }
        let slot = by_kind_map.entry(e.kind().to_string()).or_insert((0, 0));
        slot.0 += 1;
        if ev {
            slot.1 += 1;
        }
    }
    let pct = |n: usize, d: usize| {
        if d == 0 {
            100.0
        } else {
            (n as f64) * 100.0 / (d as f64)
        }
    };
    let n = kb.entries.len();
    Coverage {
        entries: n,
        confirmed,
        with_evidence,
        with_tests,
        with_impls,
        evidence_pct: pct(with_evidence, n),
        tests_pct: pct(with_tests, n),
        impls_pct: pct(with_impls, n),
        qa_cases: kb.qa_cases.len(),
        qa_evidence_links: kb.qa_cases.iter().map(|q| q.required_evidence.len()).sum(),
        answers: kb.answers.len(),
        by_kind: by_kind_map
            .into_iter()
            .map(|(k, (t, e))| (k, t, e))
            .collect(),
    }
}
