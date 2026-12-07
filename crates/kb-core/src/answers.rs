//! Recorded answers under test (`answers/*.yaml`).
//!
//! An answer file records, for one QA case, which evidence ids an AI/agent
//! answer cited and whether the answer claimed certainty. Deterministic
//! validation checks the *structure* of that claim (cited ids exist, required
//! evidence is covered, speculation flag respected). It never judges whether
//! the prose answer is correct.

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
}
