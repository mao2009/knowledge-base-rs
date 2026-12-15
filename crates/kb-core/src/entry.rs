//! Knowledge entry model: Markdown files with YAML front-matter.
//!
//! ```markdown
//! ---
//! id: SPEC-SHP-001
//! kind: spec
//! title: Shipment confirmation
//! status: confirmed
//! summary: ...
//! evidence: [RULE-SHP-002]
//! tests: [TEST-SHP-001]
//! impls: ["src/shipment.rs"]
//! concepts: [積込完了]
//! refs:
//!   - { rel: requires, target: RULE-SHP-002 }
//! ---
//! Body (free form).
//! ```

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EntryError {
    #[error("missing front-matter (expected leading '---' block)")]
    MissingFrontMatter,
    #[error("invalid front-matter YAML: {0}")]
    FrontMatter(#[from] serde_yaml::Error),
    #[error("missing required key '{0}'")]
    MissingKey(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    Requires,
    Implements,
    Verifies,
    Explains,
    Supersedes,
    Contradicts,
    RelatesTo,
    DerivedFrom,
}

impl Relation {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Requires => "requires",
            Self::Implements => "implements",
            Self::Verifies => "verifies",
            Self::Explains => "explains",
            Self::Supersedes => "supersedes",
            Self::Contradicts => "contradicts",
            Self::RelatesTo => "relates_to",
            Self::DerivedFrom => "derived_from",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "requires" => Some(Self::Requires),
            "implements" => Some(Self::Implements),
            "verifies" => Some(Self::Verifies),
            "explains" => Some(Self::Explains),
            "supersedes" => Some(Self::Supersedes),
            "contradicts" => Some(Self::Contradicts),
            "relates_to" => Some(Self::RelatesTo),
            "derived_from" => Some(Self::DerivedFrom),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryStatus {
    Confirmed,
    Draft,
    Uncertain,
    Deprecated,
    Superseded,
}

impl EntryStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "confirmed" => Some(Self::Confirmed),
            "draft" => Some(Self::Draft),
            "uncertain" => Some(Self::Uncertain),
            "deprecated" => Some(Self::Deprecated),
            "superseded" => Some(Self::Superseded),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Draft => "draft",
            Self::Uncertain => "uncertain",
            Self::Deprecated => "deprecated",
            Self::Superseded => "superseded",
        }
    }

    /// No guarantees may be derived from these states.
    pub fn is_retired(&self) -> bool {
        matches!(self, Self::Deprecated | Self::Superseded)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntryRef {
    pub rel: String,
    pub target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FrontMatter {
    pub id: Option<String>,
    pub kind: Option<String>,
    pub title: Option<String>,
    pub status: Option<String>,
    #[serde(default)]
    pub term: Option<String>,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub tests: Vec<String>,
    #[serde(default)]
    pub impls: Vec<String>,
    #[serde(default)]
    pub concepts: Vec<String>,
    #[serde(default)]
    pub refs: Vec<EntryRef>,
    #[serde(default)]
    pub transitions: Vec<String>,
    #[serde(default)]
    pub superseded_by: Option<String>,
    #[serde(default)]
    pub open_questions: Vec<String>,
    /// Any other scalar/list fields (summary, rationale, conditions, ...).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml::Value>,
}

#[derive(Debug, Clone)]
pub struct KnowledgeEntry {
    pub file: String,
    pub front: FrontMatter,
    pub body: String,
}

impl KnowledgeEntry {
    pub fn id(&self) -> &str {
        self.front.id.as_deref().unwrap_or("")
    }

    pub fn kind(&self) -> &str {
        self.front.kind.as_deref().unwrap_or("")
    }

    pub fn status_raw(&self) -> &str {
        self.front.status.as_deref().unwrap_or("")
    }

    pub fn status(&self) -> Option<EntryStatus> {
        EntryStatus::parse(self.status_raw())
    }

    pub fn parse(file: &str, text: &str) -> Result<Self, EntryError> {
        let (front_text, body) = split_front_matter(text)?;
        let front: FrontMatter = serde_yaml::from_str(front_text)?;
        Ok(Self {
            file: file.to_string(),
            front,
            body: body.to_string(),
        })
    }

    /// Non-empty check for arbitrary (possibly nested) YAML values.
    pub fn field_present(&self, name: &str) -> bool {
        match name {
            "title" => self.front.title.as_deref().is_some_and(non_empty),
            "term" => self.front.term.as_deref().is_some_and(non_empty),
            "evidence" => !self.front.evidence.is_empty(),
            "tests" => !self.front.tests.is_empty(),
            "impls" => !self.front.impls.is_empty(),
            "concepts" => !self.front.concepts.is_empty(),
            "refs" => !self.front.refs.is_empty(),
            "transitions" => !self.front.transitions.is_empty(),
            "superseded_by" => self.front.superseded_by.as_deref().is_some_and(non_empty),
            "open_questions" => !self.front.open_questions.is_empty(),
            other => self.front.extra.get(other).is_some_and(value_present),
        }
    }
}

fn non_empty(s: &str) -> bool {
    !s.trim().is_empty()
}

fn value_present(v: &serde_yaml::Value) -> bool {
    match v {
        serde_yaml::Value::Null => false,
        serde_yaml::Value::String(s) => non_empty(s),
        serde_yaml::Value::Sequence(s) => !s.is_empty(),
        serde_yaml::Value::Mapping(m) => !m.is_empty(),
        _ => true,
    }
}

fn split_front_matter(text: &str) -> Result<(&str, &str), EntryError> {
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("");
    if first.trim() != "---" {
        return Err(EntryError::MissingFrontMatter);
    }
    // Find closing '---' on its own line, tracking byte offsets.
    let mut end: Option<usize> = None;
    let mut pos = text.find('\n').map(|i| i + 1).unwrap_or(text.len());
    for line in lines {
        if line.trim() == "---" {
            end = Some(pos);
            break;
        }
        pos += line.len() + 1; // + '\n'
    }
    match end {
        Some(e) => {
            let front = &text[first.len() + 1..e];
            // Skip the closing line itself.
            let rest_start = text[e..]
                .find('\n')
                .map(|i| e + i + 1)
                .unwrap_or(text.len());
            Ok((front, &text[rest_start..]))
        }
        None => Err(EntryError::MissingFrontMatter),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "---\nid: SPEC-001\nkind: spec\ntitle: T\nstatus: confirmed\nsummary: hi\nevidence: [RULE-001]\nrefs:\n  - { rel: requires, target: RULE-001 }\n---\nBody here.\n";

    #[test]
    fn parses_sample() {
        let e = KnowledgeEntry::parse("f.md", SAMPLE).unwrap();
        assert_eq!(e.id(), "SPEC-001");
        assert!(e.field_present("summary"));
        assert!(!e.field_present("rationale"));
        assert_eq!(e.body.trim(), "Body here.");
    }

    #[test]
    fn rejects_missing_front_matter() {
        assert!(matches!(
            KnowledgeEntry::parse("f.md", "no front matter"),
            Err(EntryError::MissingFrontMatter)
        ));
    }
}
