//! Regenerable `.kb/index.json` snapshot with corruption detection.
//!
//! The canonical files are the source of truth; the index is an auxiliary
//! snapshot rebuilt by [`crate::Store::reindex`]. A malformed index or an
//! index with an unknown version is reported as
//! [`crate::StoreError::IndexCorrupt`], never silently repaired.

use serde::{Deserialize, Serialize};

use crate::model::{Kind, Record, Status};
use crate::now_rfc3339;

/// Index format version.
pub const INDEX_VERSION: u32 = 1;

/// One entry of the `.kb/index.json` snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    pub id: String,
    pub kind: Kind,
    pub status: Status,
    pub title: String,
    pub project: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub updated_at: String,
    pub generation: u64,
}

impl From<&Record> for IndexEntry {
    fn from(record: &Record) -> Self {
        Self {
            id: record.id.clone(),
            kind: record.kind,
            status: record.status,
            title: record.title.clone(),
            project: record.project.clone(),
            tags: record.tags.clone(),
            updated_at: record.updated_at.clone(),
            generation: record.generation,
        }
    }
}

/// The `.kb/index.json` snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub version: u32,
    pub generated_at: String,
    pub entries: Vec<IndexEntry>,
}

impl Index {
    /// Empty snapshot stamped with the current time.
    pub fn empty() -> Self {
        Self {
            version: INDEX_VERSION,
            generated_at: now_rfc3339(),
            entries: Vec::new(),
        }
    }

    /// Build a snapshot from records, sorted by ID for determinism.
    pub fn from_records(records: &[Record]) -> Self {
        let mut entries: Vec<IndexEntry> = records.iter().map(IndexEntry::from).collect();
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        Self {
            version: INDEX_VERSION,
            generated_at: now_rfc3339(),
            entries,
        }
    }

    /// Find an entry by ID.
    pub fn find(&self, id: &str) -> Option<&IndexEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Number of indexed records.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when the snapshot holds no records.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::Index;
    use crate::model::{Kind, Record, Status};

    fn sample(id: &str) -> Record {
        Record {
            id: id.to_string(),
            kind: Kind::Fact,
            title: format!("title {id}"),
            status: Status::Unverified,
            project: "p".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
            schema_version: 1,
            generation: 0,
            tags: vec![],
            sources: vec![],
            issues: vec![],
            prs: vec![],
            commits: vec![],
            method: None,
            evidence: vec![],
            related: vec![],
            supersedes: None,
            superseded_by: None,
            approvals: vec![],
            verification: None,
            effectiveness: None,
            body: String::new(),
        }
    }

    #[test]
    fn snapshot_is_sorted_and_found() {
        let records = [sample("KB-B"), sample("KB-A")];
        let index = Index::from_records(&records);
        assert_eq!(index.version, 1);
        assert_eq!(index.entries[0].id, "KB-A");
        assert!(index.find("KB-B").is_some());
        assert!(index.find("KB-Z").is_none());
    }
}
