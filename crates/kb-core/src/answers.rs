//! Recorded answers under test (`answers/*.yaml`).
//!
//! An answer file records, for one QA case, which evidence ids an AI/agent
//! answer cited and whether the answer claimed certainty. Deterministic
//! validation checks the *structure* of that claim (cited ids exist, required
//! evidence is covered, speculation flag respected). It never judges whether
//! the prose answer is correct.
//!
//! KB-F02 adds an optional `claims` list: each conclusion can name the
//! evidence it rests on. The validator checks existence, liveness and (for
//! confirmed claims) that the evidence is not uncertain/retired. Whether the
//! evidence *semantically supports* the claim is out of scope (Issue #2).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Answer {
    pub qa_id: String,
    #[serde(default)]
    pub evidence_cited: Vec<String>,
    /// True when the answer presents itself as established fact.
    #[serde(default)]
    pub claims_confirmed: bool,
    #[serde(default)]
    pub note: String,
    /// Optional conclusion -> evidence links (KB-F02). Absent in legacy
    /// answer files, which stay valid unchanged.
    #[serde(default)]
    pub claims: Vec<Claim>,
}

/// Confidence attached to one claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimConfidence {
    /// The claim is presented as established.
    Confirmed,
    /// Explicitly hedged (the default when omitted).
    #[default]
    Uncertain,
}

/// One conclusion and the evidence it cites (KB-F02 deterministic core).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claim {
    /// Claim id, unique within the answer.
    pub id: String,
    #[serde(default)]
    pub text: String,
    /// Evidence ids this conclusion rests on.
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub confidence: ClaimConfidence,
}

#[cfg(test)]
mod tests {
    use super::{Answer, ClaimConfidence};

    #[test]
    fn legacy_answer_without_claims_parses() {
        let a: Answer = serde_yaml::from_str(
            "qa_id: QA-001\nevidence_cited: [SPEC-001]\nclaims_confirmed: true\nnote: n\n",
        )
        .unwrap();
        assert!(a.claims.is_empty());
    }

    #[test]
    fn claims_parse_with_default_confidence() {
        let a: Answer = serde_yaml::from_str(
            "qa_id: QA-001\nclaims:\n  - id: C1\n    text: t\n    evidence: [SPEC-001]\n  - id: C2\n    confidence: confirmed\n",
        )
        .unwrap();
        assert_eq!(a.claims.len(), 2);
        assert_eq!(a.claims[0].confidence, ClaimConfidence::Uncertain);
        assert_eq!(a.claims[1].confidence, ClaimConfidence::Confirmed);
    }
}
