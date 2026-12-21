//! Deterministic validation engine: diagnostics KB001–KB014.
//!
//! Scope discipline (ADR-0004):
//! - Rules that need semantic judgement (KB003 beyond explicit `contradicts`
//!   edges, KB013 beyond id-existence, KB006 beyond exact term match) are
//!   implemented only up to their deterministic core. The report marks every
//!   run `deterministic_only: true` so a deterministic pass can never be
//!   mistaken for semantic approval.

use crate::answers::Answer;
use crate::contract::{KnowledgeContract, ALLOWED_RELATIONS, ALLOWED_STATUSES};
use crate::entry::{EntryStatus, KnowledgeEntry, Relation};
use crate::error::ErrorClass;
use crate::graph::{find_cycles, outgoing_targets};
use crate::loader::KnowledgeBase;
use crate::qa::QaCase;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    /// Stable rule id, e.g. "KB010".
    pub rule: String,
    pub severity: Severity,
    /// File the problem was found in ("" for cross-cutting problems).
    pub file: String,
    /// Involved knowledge id ("" when none).
    pub entry: String,
    pub message: String,
    pub hint: String,
}

impl Diagnostic {
    fn error(rule: &str, file: &str, entry: &str, message: String, hint: &str) -> Self {
        Self {
            rule: rule.to_string(),
            severity: Severity::Error,
            file: file.to_string(),
            entry: entry.to_string(),
            message,
            hint: hint.to_string(),
        }
    }

    fn warning(rule: &str, file: &str, entry: &str, message: String, hint: &str) -> Self {
        Self {
            rule: rule.to_string(),
            severity: Severity::Warning,
            file: file.to_string(),
            entry: entry.to_string(),
            message,
            hint: hint.to_string(),
        }
    }

    pub fn code(&self) -> &str {
        &self.rule
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ValidationReport {
    pub kb_root: String,
    /// Always true in MVP: no LLM/semantic judgement is performed.
    pub deterministic_only: bool,
    pub entry_count: usize,
    pub qa_count: usize,
    pub answer_count: usize,
    pub diagnostics: Vec<Diagnostic>,
    pub errors: usize,
    pub warnings: usize,
    pub passed: bool,
    /// Distinct classes of the load errors folded into `diagnostics`, sorted
    /// by name and de-duplicated. Omitted from JSON when empty.
    ///
    /// `io_error` marks I/O or policy origin (unreadable content dir,
    /// refused symlink/oversize/non-regular file, failed walk): the
    /// KB001/KB009/KB013 diagnostic is the knowledge-integrity symptom, not
    /// a knowledge claim. Parse-origin load errors classify as
    /// `knowledge_violation`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub error_kinds: Vec<ErrorClass>,
}

impl ValidationReport {
    /// Machine-readable verdict: `passed` | `knowledge_violation` | `error`.
    ///
    /// `error` means "cannot verify": at least one load error was folded in
    /// (`error_kinds` non-empty), so a pass or a rule violation cannot be
    /// trusted. It wins over `passed` and over KB diagnostics, which all stay
    /// in the report. Exit codes are unchanged and independent: 0 for a clean
    /// report, 1 for a violation or an unverifiable report, 2 for a fatal
    /// error envelope.
    pub fn outcome(&self) -> &'static str {
        ErrorClass::report_outcome(self.passed, &self.error_kinds)
    }
}

pub fn validate(kb: &KnowledgeBase, contract: &KnowledgeContract) -> ValidationReport {
    // Record load-error origins before they are flattened into diagnostics:
    // a KB001/KB009/KB013 diagnostic must not hide an I/O failure.
    let error_kinds = ErrorClass::load_error_kinds(
        kb.entry_errors
            .iter()
            .chain(&kb.qa_errors)
            .chain(&kb.answer_errors),
    );
    let mut diagnostics = Vec::new();

    // Surface load failures first (fail closed).
    for e in &kb.entry_errors {
        diagnostics.push(Diagnostic::error(
            "KB001",
            e.path(),
            "",
            format!("knowledge entry cannot be parsed and is excluded from the graph: {e}"),
            "Fix the front-matter so the entry participates in validation, or delete the file.",
        ));
    }
    for e in &kb.qa_errors {
        diagnostics.push(Diagnostic::error(
            "KB009",
            e.path(),
            "",
            format!("QA case cannot be parsed: {e}"),
            "Fix the qa/*.yaml file so the regression contract is enforceable.",
        ));
    }
    for e in &kb.answer_errors {
        diagnostics.push(Diagnostic::error(
            "KB013",
            e.path(),
            "",
            format!("recorded answer cannot be parsed: {e}"),
            "Fix the answers/*.yaml file so answer claims are checkable.",
        ));
    }

    let index = kb.index();

    check_duplicates(kb, &mut diagnostics);
    check_entries(kb, contract, &index, &mut diagnostics);
    check_graph(kb, &index, &mut diagnostics);
    check_qa(kb, &index, &mut diagnostics);
    check_answers(kb, &index, &mut diagnostics);

    let errors = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    let warnings = diagnostics.len() - errors;
    let mut passed = errors == 0;
    if contract.validation.deny_warnings && warnings > 0 {
        passed = false;
    }

    ValidationReport {
        kb_root: kb.root.display().to_string(),
        deterministic_only: true,
        entry_count: kb.entries.len(),
        qa_count: kb.qa_cases.len(),
        answer_count: kb.answers.len(),
        diagnostics,
        errors,
        warnings,
        passed,
        error_kinds,
    }
}

// ---- KB011: duplicate ids -------------------------------------------------

fn check_duplicates(kb: &KnowledgeBase, out: &mut Vec<Diagnostic>) {
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    for e in &kb.entries {
        let id = e.id();
        if id.is_empty() {
            continue; // missing id is KB001
        }
        if let Some(first) = seen.get(id) {
            out.push(Diagnostic::error(
                "KB011",
                &e.file,
                id,
                format!("duplicate knowledge id '{id}' (first seen in {first})"),
                "Give every entry a stable unique id; update references to point at the surviving id.",
            ));
        } else {
            seen.insert(id, &e.file);
        }
    }
}

// ---- Per-entry rules: KB001/KB002/KB004/KB005/KB006/KB007/KB008/KB012/KB014

fn check_entries(
    kb: &KnowledgeBase,
    contract: &KnowledgeContract,
    index: &BTreeMap<&str, &KnowledgeEntry>,
    out: &mut Vec<Diagnostic>,
) {
    let defined_terms = collect_terms(kb);

    for e in &kb.entries {
        let id = e.id().to_string();
        let display = if id.is_empty() { "<missing-id>" } else { &id };

        // KB001: structural requirements (id/kind/title/status + known vocab).
        if e.front
            .id
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            out.push(Diagnostic::error(
                "KB001",
                &e.file,
                "",
                "missing required field 'id'".to_string(),
                "Add a stable unique 'id' to the front-matter.",
            ));
        }
        let kind_known = match &e.front.kind {
            Some(k) if contract.kind_rule(k).is_some() => true,
            Some(k) => {
                out.push(Diagnostic::error(
                    "KB001",
                    &e.file,
                    display,
                    format!("unknown kind '{k}' (not declared in knowledge-contract.toml)"),
                    "Declare the kind in the contract or change the entry to a declared kind.",
                ));
                false
            }
            None => {
                out.push(Diagnostic::error(
                    "KB001",
                    &e.file,
                    display,
                    "missing required field 'kind'".to_string(),
                    "Set 'kind' to a kind declared in knowledge-contract.toml.",
                ));
                false
            }
        };
        if e.front
            .title
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            out.push(Diagnostic::error(
                "KB001",
                &e.file,
                display,
                "missing required field 'title'".to_string(),
                "Add a one-line 'title' describing the knowledge.",
            ));
        }
        match &e.front.status {
            Some(s) if ALLOWED_STATUSES.contains(&s.as_str()) => {}
            Some(s) => {
                out.push(Diagnostic::error(
                    "KB001",
                    &e.file,
                    display,
                    format!("unknown status '{s}' (expected one of {})", ALLOWED_STATUSES.join(", ")),
                    "Use a declared lifecycle status so consumers can tell confirmed spec from guesswork.",
                ));
            }
            None => {
                out.push(Diagnostic::error(
                    "KB001",
                    &e.file,
                    display,
                    "missing required field 'status'".to_string(),
                    "Set 'status' (confirmed/draft/uncertain/deprecated/superseded). When in doubt use 'draft'.",
                ));
            }
        }
        // Unknown relation names fail closed (part of the KB001 family:
        // the contract is the SSOT for allowed vocabulary).
        for r in &e.front.refs {
            if !ALLOWED_RELATIONS.contains(&r.rel.as_str()) {
                out.push(Diagnostic::error(
                    "KB001",
                    &e.file,
                    display,
                    format!(
                        "unknown relation '{}' (expected one of {})",
                        r.rel,
                        ALLOWED_RELATIONS.join(", ")
                    ),
                    "Use a declared relation type so the reference graph stays machine-readable.",
                ));
            }
        }

        // Per-kind contract rules.
        if kind_known {
            let rule = contract.kind_rule(e.kind()).expect("checked above");
            for f in &rule.required_fields {
                if !e.field_present(f) {
                    out.push(Diagnostic::error(
                        "KB001",
                        &e.file,
                        display,
                        format!(
                            "kind '{}' requires field '{f}' (missing or empty)",
                            e.kind()
                        ),
                        "Add the field to the front-matter; the contract defines it per kind.",
                    ));
                }
            }
            // KB014: explanation items missing.
            for f in &rule.explain_fields {
                if !e.field_present(f) {
                    out.push(Diagnostic::error(
                        "KB014",
                        &e.file,
                        display,
                        format!("missing required explanation item '{f}' for kind '{}'", e.kind()),
                        "Explainability is enforced: document the item or mark the entry uncertain/draft.",
                    ));
                }
            }
            // KB002: evidence missing.
            if rule.require_evidence && e.front.evidence.is_empty() {
                out.push(Diagnostic::error(
                    "KB002",
                    &e.file,
                    display,
                    format!(
                        "kind '{}' requires evidence but 'evidence' is empty",
                        e.kind()
                    ),
                    "Cite supporting knowledge ids, or narrow the claim until evidence exists.",
                ));
            }
            // KB004: tests missing.
            if rule.require_tests && e.front.tests.is_empty() {
                out.push(Diagnostic::error(
                    "KB004",
                    &e.file,
                    display,
                    format!(
                        "kind '{}' requires test references but 'tests' is empty",
                        e.kind()
                    ),
                    "Reference the tests that guarantee this knowledge, or add them.",
                ));
            }
            // KB005: implementations missing (warning: code may legitimately lag spec).
            if rule.require_impls && e.front.impls.is_empty() {
                out.push(Diagnostic::warning(
                    "KB005",
                    &e.file,
                    display,
                    format!("kind '{}' expects implementation references but 'impls' is empty", e.kind()),
                    "Link the implementing code, or keep the entry draft until implementation exists.",
                ));
            }
            // KB007: transitions missing.
            if rule.require_transitions && e.front.transitions.is_empty() {
                out.push(Diagnostic::error(
                    "KB007",
                    &e.file,
                    display,
                    format!(
                        "kind '{}' requires state transitions but 'transitions' is empty",
                        e.kind()
                    ),
                    "List the required state transitions (e.g. 'draft -> confirmed').",
                ));
            }
        }

        // KB006: concepts must be defined by a term entry (exact match).
        for c in &e.front.concepts {
            if !defined_terms.contains(c) {
                out.push(Diagnostic::warning(
                    "KB006",
                    &e.file,
                    display,
                    format!("business concept '{c}' has no defining term entry"),
                    "Add a kind=term entry with 'term: {c}' or fix the spelling to match the glossary.",
                ));
            }
        }

        // KB012: references to retired entries (except via supersedes).
        if e.status().is_some_and(|s| !s.is_retired()) {
            for (edge, target) in outgoing_targets(e) {
                if let Some(t) = index.get(target.as_str()) {
                    if t.status().is_some_and(|s| s.is_retired()) && !edge.ends_with("supersedes") {
                        out.push(Diagnostic::warning(
                            "KB012",
                            &e.file,
                            display,
                            format!("references retired entry '{target}' via '{edge}'"),
                            "Point at the superseding entry, or use a 'supersedes' relation when migration is intended.",
                        ));
                    }
                }
            }
        }

        // KB008 (entry side): uncertain entries must record open questions so
        // the boundary between confirmed spec and guesswork stays explicit.
        if e.status() == Some(EntryStatus::Uncertain) && e.front.open_questions.is_empty() {
            out.push(Diagnostic::warning(
                "KB008",
                &e.file,
                display,
                "status is 'uncertain' but 'open_questions' is empty".to_string(),
                "Record what is unknown; an uncertain entry without open questions hides the risk.",
            ));
        }
    }

    // KB008 (reference side): confirmed entries must not rest on uncertain ground.
    for e in &kb.entries {
        if e.status() != Some(EntryStatus::Confirmed) {
            continue;
        }
        for ev in &e.front.evidence {
            if let Some(t) = index.get(ev.as_str()) {
                match t.status() {
                    Some(EntryStatus::Uncertain) => {
                        out.push(Diagnostic::error(
                            "KB008",
                            &e.file,
                            e.id(),
                            format!("confirmed entry cites uncertain evidence '{ev}'"),
                            "Confirmed spec must rest on confirmed evidence; downgrade the entry or confirm the evidence first.",
                        ));
                    }
                    Some(s) if s.is_retired() => {
                        out.push(Diagnostic::error(
                            "KB008",
                            &e.file,
                            e.id(),
                            format!("confirmed entry cites retired evidence '{ev}'"),
                            "Confirmed spec must rest on live evidence; migrate to the superseding entry.",
                        ));
                    }
                    _ => {}
                }
            }
        }
    }
}

fn collect_terms(kb: &KnowledgeBase) -> BTreeSet<String> {
    let mut terms = BTreeSet::new();
    for e in &kb.entries {
        if e.kind() == "term" {
            if let Some(t) = &e.front.term {
                if !t.trim().is_empty() {
                    terms.insert(t.clone());
                }
            }
        }
    }
    terms
}

// ---- Graph rules: KB010 (invalid refs + cycles), KB003, KB012 ------------

fn check_graph(
    kb: &KnowledgeBase,
    index: &BTreeMap<&str, &KnowledgeEntry>,
    out: &mut Vec<Diagnostic>,
) {
    for e in &kb.entries {
        for r in &e.front.refs {
            if Relation::parse(&r.rel).is_none() {
                continue; // already KB001
            }
            if !index.contains_key(r.target.as_str()) {
                out.push(Diagnostic::error(
                    "KB010",
                    &e.file,
                    e.id(),
                    format!("invalid reference: '{}' '{}' points at unknown id '{}'", e.id(), r.rel, r.target),
                    "Fix the target id or add the missing entry; dangling references break traceability.",
                ));
            }
        }
        for ev in &e.front.evidence {
            if !index.contains_key(ev.as_str()) {
                out.push(Diagnostic::error(
                    "KB010",
                    &e.file,
                    e.id(),
                    format!("invalid evidence reference '{}' (unknown id)", ev),
                    "Evidence must resolve to a real entry; fix the id or add the entry.",
                ));
            }
        }
        if let Some(s) = &e.front.superseded_by {
            if !index.contains_key(s.as_str()) {
                out.push(Diagnostic::error(
                    "KB010",
                    &e.file,
                    e.id(),
                    format!("invalid 'superseded_by' reference '{s}' (unknown id)"),
                    "Point 'superseded_by' at the entry that replaces this one.",
                ));
            }
        }
    }

    // Cycles fail closed under KB010: they make impact/explain unbounded.
    for cycle in find_cycles(&kb.entries) {
        let first = cycle.first().cloned().unwrap_or_default();
        let file = index
            .get(first.as_str())
            .map(|e| e.file.clone())
            .unwrap_or_default();
        out.push(Diagnostic::error(
            "KB010",
            &file,
            &first,
            format!("circular reference: {}", cycle.join(" -> ")),
            "Break the cycle: derive shared knowledge into a separate entry both sides require.",
        ));
    }

    // KB003: explicit contradictions between live entries.
    // (Only declared `contradicts` edges are deterministic; judging whether
    // two texts semantically conflict needs human/LLM review.)
    for e in &kb.entries {
        for r in &e.front.refs {
            if r.rel != "contradicts" {
                continue;
            }
            if let Some(t) = index.get(r.target.as_str()) {
                let a_live = e.status().is_some_and(|s| !s.is_retired());
                let b_live = t.status().is_some_and(|s| !s.is_retired());
                if a_live && b_live {
                    out.push(Diagnostic::error(
                        "KB003",
                        &e.file,
                        e.id(),
                        format!("explicit contradiction: '{}' contradicts live entry '{}'", e.id(), r.target),
                        "Resolve the contradiction: supersede one side or scope both claims until they no longer conflict.",
                    ));
                }
            }
        }
    }
}

// ---- QA rules: KB009 -------------------------------------------------------

fn check_qa(
    kb: &KnowledgeBase,
    index: &BTreeMap<&str, &KnowledgeEntry>,
    out: &mut Vec<Diagnostic>,
) {
    let defined_terms = collect_terms(kb);
    let mut seen = BTreeSet::new();
    for q in &kb.qa_cases {
        if !seen.insert(q.id.clone()) {
            out.push(Diagnostic::error(
                "KB009",
                "",
                &q.id,
                format!("duplicate QA case id '{}'", q.id),
                "QA ids must be unique so regressions map to a single question.",
            ));
        }
        if q.question.trim().is_empty() {
            out.push(Diagnostic::error(
                "KB009",
                "",
                &q.id,
                "QA case has an empty question".to_string(),
                "Write the spec question this case pins down.",
            ));
        }
        for ev in &q.required_evidence {
            match index.get(ev.as_str()) {
                None => {
                    out.push(Diagnostic::error(
                        "KB009",
                        "",
                        &q.id,
                        format!("QA '{}' requires unknown evidence '{ev}'", q.id),
                        "Required evidence must resolve to a real entry; the regression cannot guard a ghost.",
                    ));
                }
                Some(t) if t.status().is_some_and(|s| s.is_retired()) => {
                    out.push(Diagnostic::error(
                        "KB009",
                        "",
                        &q.id,
                        format!("QA '{}' requires retired evidence '{ev}'", q.id),
                        "Point the QA case at the live superseding entry.",
                    ));
                }
                Some(_) => {}
            }
        }
        for c in &q.required_concepts {
            if !defined_terms.contains(c) {
                out.push(Diagnostic::warning(
                    "KB009",
                    "",
                    &q.id,
                    format!("QA '{}' requires undefined concept '{c}'", q.id),
                    "Define the concept with a term entry or fix the spelling.",
                ));
            }
        }
        if q.required_evidence.is_empty() {
            out.push(Diagnostic::warning(
                "KB009",
                "",
                &q.id,
                format!("QA '{}' declares no required evidence", q.id),
                "A QA case without required evidence cannot fail; pin the evidence ids that justify the answer.",
            ));
        }
    }
}

// ---- Answer rules: KB013 (unfounded citations), KB009 (missing coverage) ---

fn check_answers(
    kb: &KnowledgeBase,
    index: &BTreeMap<&str, &KnowledgeEntry>,
    out: &mut Vec<Diagnostic>,
) {
    let qa_by_id: BTreeMap<&str, &QaCase> =
        kb.qa_cases.iter().map(|q| (q.id.as_str(), q)).collect();
    // KB009: every QA case needs at least one recorded answer. An
    // uncovered QA case would otherwise pass silently, so the regression
    // contract would guard nothing. Duplicate answers for one QA case are
    // fine: each answer is checked independently below, so an extra answer
    // can only add diagnostics, never hide a violation.
    let answered: BTreeSet<&str> = kb.answers.iter().map(|a| a.qa_id.as_str()).collect();
    for q in &kb.qa_cases {
        if !answered.contains(q.id.as_str()) {
            out.push(Diagnostic::error(
                "KB009",
                "",
                &q.id,
                format!("QA '{}' has no recorded answer", q.id),
                "Record an answer in answers/*.yaml covering every required_evidence id, or remove the QA case.",
            ));
        }
    }
    for a in &kb.answers {
        let case = match qa_by_id.get(a.qa_id.as_str()) {
            Some(c) => *c,
            None => {
                out.push(Diagnostic::error(
                    "KB013",
                    "",
                    &a.qa_id,
                    format!("answer references unknown QA case '{}'", a.qa_id),
                    "Record answers only for QA cases declared in qa/*.yaml.",
                ));
                continue;
            }
        };
        // KB013: every cited id must exist. A citation that resolves to
        // nothing is indistinguishable from a hallucinated reference.
        for cited in &a.evidence_cited {
            if !index.contains_key(cited.as_str()) {
                out.push(Diagnostic::error(
                    "KB013",
                    "",
                    &a.qa_id,
                    format!("answer to '{}' cites unknown evidence '{cited}'", a.qa_id),
                    "Cite only real knowledge ids; unknown ids are treated as unfounded claims.",
                ));
            }
        }
        // KB009: required evidence must be covered by the answer.
        let cited: BTreeSet<&str> = a.evidence_cited.iter().map(|s| s.as_str()).collect();
        for req in &case.required_evidence {
            if !cited.contains(req.as_str()) {
                out.push(Diagnostic::error(
                    "KB009",
                    "",
                    &a.qa_id,
                    format!("answer to '{}' omits required evidence '{req}'", a.qa_id),
                    "Cover every required_evidence id of the QA case, or tighten the case.",
                ));
            }
        }
        // Speculation discipline: an answer that claims certainty while the
        // case forbids speculation must still cover all required evidence
        // (checked above); here we flag certainty claims that cite uncertain
        // or retired entries. Retired grounds are unusable for confirmed
        // claims (cf. KB008 philosophy): citing them with certainty would
        // smuggle dead spec into a live answer.
        if a.claims_confirmed && !case.allow_speculation {
            for cited_id in &a.evidence_cited {
                if let Some(t) = index.get(cited_id.as_str()) {
                    if t.status() == Some(EntryStatus::Uncertain) {
                        out.push(Diagnostic::error(
                            "KB013",
                            "",
                            &a.qa_id,
                            format!("answer to '{}' claims certainty on uncertain evidence '{cited_id}'", a.qa_id),
                            "Mark the answer uncertain or confirm the evidence first; speculation is forbidden here.",
                        ));
                    }
                    if t.status().is_some_and(|s| s.is_retired()) {
                        out.push(Diagnostic::error(
                            "KB013",
                            "",
                            &a.qa_id,
                            format!("answer to '{}' claims certainty on retired evidence '{cited_id}'", a.qa_id),
                            "Retired entries cannot ground a certain answer; cite the superseding entry or drop the certainty claim.",
                        ));
                    }
                }
            }
        }
        // KB-F02 deterministic core: a conclusion (claim) must cite
        // evidence that exists and is live. Whether the evidence actually
        // supports the claim semantically stays Issue #2 and is not judged.
        let mut claim_ids: BTreeSet<&str> = BTreeSet::new();
        let mut claim_evidence: BTreeSet<&str> = BTreeSet::new();
        for claim in &a.claims {
            if claim.id.trim().is_empty() || !claim_ids.insert(claim.id.as_str()) {
                out.push(Diagnostic::error(
                    "KB013",
                    "",
                    &a.qa_id,
                    format!(
                        "answer to '{}' has an empty or duplicate claim id '{}'",
                        a.qa_id, claim.id
                    ),
                    "Give every claim a unique non-empty id.",
                ));
            }
            if claim.evidence.is_empty() {
                out.push(Diagnostic::error(
                    "KB013",
                    "",
                    &a.qa_id,
                    format!(
                        "claim '{}' of answer to '{}' cites no evidence",
                        claim.id, a.qa_id
                    ),
                    "A conclusion must name the evidence it rests on.",
                ));
            }
            for cited in &claim.evidence {
                claim_evidence.insert(cited.as_str());
                match index.get(cited.as_str()) {
                    None => out.push(Diagnostic::error(
                        "KB013",
                        "",
                        &a.qa_id,
                        format!(
                            "claim '{}' of answer to '{}' cites unknown evidence '{cited}'",
                            claim.id, a.qa_id
                        ),
                        "Cite only real knowledge ids; unknown ids are unfounded claims.",
                    )),
                    Some(entry)
                        if claim.confidence == crate::answers::ClaimConfidence::Confirmed
                            && entry.status() == Some(EntryStatus::Uncertain) =>
                    {
                        out.push(Diagnostic::error(
                            "KB013",
                            "",
                            &a.qa_id,
                            format!(
                                "claim '{}' of answer to '{}' claims certainty on uncertain evidence '{cited}'",
                                claim.id, a.qa_id
                            ),
                            "Hedge the claim or confirm the evidence first.",
                        ));
                    }
                    Some(entry)
                        if claim.confidence == crate::answers::ClaimConfidence::Confirmed
                            && entry.status().is_some_and(|s| s.is_retired()) =>
                    {
                        out.push(Diagnostic::error(
                            "KB013",
                            "",
                            &a.qa_id,
                            format!(
                                "claim '{}' of answer to '{}' claims certainty on retired evidence '{cited}'",
                                claim.id, a.qa_id
                            ),
                            "Retired entries cannot ground a certain claim.",
                        ));
                    }
                    Some(_) => {}
                }
            }
        }
        // Claim-level coverage: when claims are present, every required
        // evidence id must support at least one conclusion. This is the
        // deterministic link check, not a judgement that the link is apt.
        if !a.claims.is_empty() {
            for req in &case.required_evidence {
                if !claim_evidence.contains(req.as_str()) {
                    out.push(Diagnostic::error(
                        "KB009",
                        "",
                        &a.qa_id,
                        format!(
                            "answer to '{}' has no claim citing required evidence '{req}'",
                            a.qa_id
                        ),
                        "Link each required evidence id to at least one claim.",
                    ));
                }
            }
        }
    }
}

pub fn qa_by_id<'a>(kb: &'a KnowledgeBase, id: &str) -> Option<&'a QaCase> {
    kb.qa_cases.iter().find(|q| q.id == id)
}

pub fn answers_for<'a>(kb: &'a KnowledgeBase, qa_id: &str) -> Vec<&'a Answer> {
    kb.answers.iter().filter(|a| a.qa_id == qa_id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract() -> KnowledgeContract {
        KnowledgeContract::parse(
            r#"
schema_version = 1
[kinds.spec]
require_evidence = true
require_tests = true
[kinds.rule]
[kinds.term]
"#,
            "<test>",
        )
        .unwrap()
    }

    fn kb_from(tag: &str, files: &[(&str, &str)]) -> KnowledgeBase {
        let dir = std::env::temp_dir().join(format!(
            "kb-test-{}-{:?}-{}",
            std::process::id(),
            std::thread::current().id(),
            tag
        ));
        std::fs::remove_dir_all(&dir).ok();
        let kdir = dir.join("knowledge");
        std::fs::create_dir_all(&kdir).unwrap();
        for (name, text) in files {
            std::fs::write(kdir.join(name), text).unwrap();
        }
        let kb = KnowledgeBase::load(&dir).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        kb
    }

    #[test]
    fn clean_base_passes() {
        let kb = kb_from("clean", & [(
            "s.md",
            "---\nid: SPEC-001\nkind: spec\ntitle: T\nstatus: confirmed\nsummary: x\nevidence: [RULE-001]\ntests: [T-001]\n---\nB\n",
        ), (
            "r.md",
            "---\nid: RULE-001\nkind: rule\ntitle: R\nstatus: confirmed\nsummary: y\n---\nB\n",
        )]);
        let rep = validate(&kb, &contract());
        assert!(rep.passed, "{:?}", rep.diagnostics);
    }

    #[test]
    fn fires_kb002_kb004_and_kb011() {
        let kb = kb_from(
            "neg",
            &[
                (
                    "a.md",
                    "---\nid: SPEC-001\nkind: spec\ntitle: T\nstatus: draft\n---\nB\n",
                ),
                (
                    "b.md",
                    "---\nid: SPEC-001\nkind: spec\ntitle: T2\nstatus: draft\n---\nB\n",
                ),
            ],
        );
        let rep = validate(&kb, &contract());
        let codes: Vec<_> = rep.diagnostics.iter().map(|d| d.rule.as_str()).collect();
        assert!(codes.contains(&"KB002"));
        assert!(codes.contains(&"KB004"));
        assert!(codes.contains(&"KB011"));
        assert!(!rep.passed);
    }

    #[test]
    fn claims_link_conclusions_to_existing_live_evidence() {
        let dir = std::env::temp_dir().join(format!(
            "kb-claims-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::remove_dir_all(&dir).ok();
        for sub in ["knowledge", "qa", "answers"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(
            dir.join("knowledge/fact.md"),
            "---\nid: FACT-001\nkind: rule\ntitle: F\nstatus: confirmed\nsummary: f\n---\nB\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("knowledge/rule.md"),
            "---\nid: RULE-001\nkind: rule\ntitle: R\nstatus: confirmed\nsummary: r\n---\nB\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("knowledge/uncertain.md"),
            "---\nid: UNCERTAIN-001\nkind: rule\ntitle: U\nstatus: uncertain\nsummary: u\nopen_questions: [q]\n---\nB\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("qa/QA-001.yaml"),
            "id: QA-001\nquestion: q\nrequired_evidence: [FACT-001, RULE-001]\nallow_speculation: false\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("answers/QA-001.yaml"),
            "qa_id: QA-001\nevidence_cited: [FACT-001, RULE-001, UNCERTAIN-001]\nclaims:\n  - id: C1\n    evidence: [FACT-001, UNKNOWN-999]\n    confidence: confirmed\n  - id: C2\n    evidence: [UNCERTAIN-001]\n    confidence: confirmed\n  - id: C3\n    evidence: [FACT-001]\n    confidence: uncertain\n",
        )
        .unwrap();
        let kb = KnowledgeBase::load(&dir).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        let rep = validate(&kb, &contract());
        let messages: Vec<&str> = rep.diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert!(
            messages.iter().any(|m| m.contains("UNKNOWN-999")),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m.contains("certainty on uncertain evidence 'UNCERTAIN-001'")),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m.contains("no claim citing required evidence 'RULE-001'")),
            "{messages:?}"
        );
        assert!(
            rep.diagnostics.iter().filter(|d| d.rule == "KB013").count() >= 2,
            "{:?}",
            rep.diagnostics
        );
    }
}
