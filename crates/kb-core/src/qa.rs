//! Knowledge QA Contract: regression-testable spec questions.
//!
//! A QA case pins a question to the evidence that must exist to answer it.
//! Only *deterministic* checks run here (existence/validity of evidence,
//! concept definitions). Whether an answer is semantically adequate requires
//! human or LLM judgement and is explicitly out of scope (see ADR-0004).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QaCase {
    pub id: String,
    pub question: String,
    #[serde(default)]
    pub required_evidence: Vec<String>,
    #[serde(default)]
    pub required_concepts: Vec<String>,
    #[serde(default)]
    pub allow_speculation: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sample_qa() {
        let y = r#"
id: QA-001
question: 出荷を確定できる条件は何か
required_evidence: [SPEC-SHP-001, RULE-SHP-002]
required_concepts: [積込完了]
allow_speculation: false
"#;
        let q: QaCase = serde_yaml::from_str(y).unwrap();
        assert_eq!(q.id, "QA-001");
        assert!(!q.allow_speculation);
    }
}
