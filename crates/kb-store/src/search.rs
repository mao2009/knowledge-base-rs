//! Substring full-text search with filters and verified-first ranking.
//!
//! Phase 3 initial implementation: plain case-insensitive substring matching
//! only (no tantivy, no embeddings). By default `superseded`/`invalidated`
//! records are excluded; pass `include_superseded = true` or an explicit
//! `statuses` filter to see them.

use crate::model::{Kind, Record, Status};

/// Search filters. All collection filters are empty-means-any except
/// `statuses`, which falls back to the live-only default.
#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    /// Case-insensitive substring over title + body + tags. Empty matches all.
    pub text: String,
    /// Record kinds (any match).
    pub kinds: Vec<Kind>,
    /// Statuses (any match). Non-empty overrides the live-only default.
    pub statuses: Vec<Status>,
    /// Tags (any match).
    pub tags: Vec<String>,
    /// Exact project match.
    pub project: Option<String>,
    /// Records citing this issue ID.
    pub issue: Option<String>,
    /// Records citing this PR ID.
    pub pr: Option<String>,
    /// Records citing this commit SHA (exact or prefix match).
    pub sha: Option<String>,
    /// Records related to this ID (`related`, `evidence`, `supersedes`,
    /// `superseded_by`, or the record itself).
    pub related: Option<String>,
    /// Include `superseded`/`invalidated` records in results.
    pub include_superseded: bool,
}

/// One search result row: identity plus display fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub id: String,
    pub title: String,
    pub kind: Kind,
    pub status: Status,
    pub sources: Vec<String>,
    /// Leading slice of the body (at most [`SNIPPET_CHARS`] characters).
    pub snippet: String,
    /// Read-time effectiveness (KB-R11). `true` unless the hit is a
    /// `verified` record with dead evidence; set by [`crate::Store::search`]
    /// (plain [`apply`] leaves the default `true`).
    pub effective: bool,
    /// Dead-evidence reason; present only when `effective` is false.
    pub effectiveness_reason: Option<String>,
}

/// Maximum snippet length in characters.
pub const SNIPPET_CHARS: usize = 160;

/// Rank bucket: verified first, terminal states last.
///
/// `pub(crate)` so [`crate::Store::search`] can demote ineffective verified
/// hits into the unverified bucket while keeping this ranking stable.
pub(crate) fn status_rank(status: Status) -> u8 {
    match status {
        Status::Verified => 0,
        Status::Disputed => 1,
        Status::Unverified => 2,
        Status::Superseded => 3,
        Status::Invalidated => 4,
    }
}

/// Apply `query` to already-loaded `records`.
pub fn apply(records: &[Record], query: &SearchQuery) -> Vec<SearchHit> {
    let needle = query.text.to_lowercase();
    let mut hits: Vec<(SearchHit, String)> = Vec::new();
    for record in records {
        if !status_matches(record, query) {
            continue;
        }
        if !query.kinds.is_empty() && !query.kinds.contains(&record.kind) {
            continue;
        }
        if !query.tags.is_empty() && !query.tags.iter().any(|tag| record.tags.contains(tag)) {
            continue;
        }
        if let Some(project) = &query.project {
            if record.project != *project {
                continue;
            }
        }
        if let Some(issue) = &query.issue {
            if !record.issues.contains(issue) {
                continue;
            }
        }
        if let Some(pr) = &query.pr {
            if !record.prs.contains(pr) {
                continue;
            }
        }
        if let Some(sha) = &query.sha {
            if !record
                .commits
                .iter()
                .any(|commit| commit == sha || commit.starts_with(sha.as_str()))
            {
                continue;
            }
        }
        if let Some(related) = &query.related {
            let linked = record.id == *related
                || record.related.contains(related)
                || record.evidence.contains(related)
                || record.supersedes.as_ref() == Some(related)
                || record.superseded_by.as_ref() == Some(related);
            if !linked {
                continue;
            }
        }
        if !needle.is_empty() {
            let haystack = format!(
                "{}\n{}\n{}",
                record.title,
                record.body,
                record.tags.join(" ")
            )
            .to_lowercase();
            if !haystack.contains(&needle as &str) {
                continue;
            }
        }
        let snippet: String = record.body.chars().take(SNIPPET_CHARS).collect();
        hits.push((
            SearchHit {
                id: record.id.clone(),
                title: record.title.clone(),
                kind: record.kind,
                status: record.status,
                sources: record.sources.clone(),
                snippet,
                // Store::search overwrites both fields from the
                // effectiveness assessment; direct apply() callers see the
                // neutral default (effective, no reason).
                effective: true,
                effectiveness_reason: None,
            },
            record.updated_at.clone(),
        ));
    }
    hits.sort_by(|a, b| {
        status_rank(a.0.status)
            .cmp(&status_rank(b.0.status))
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.0.id.cmp(&b.0.id))
    });
    hits.into_iter().map(|(hit, _)| hit).collect()
}

fn status_matches(record: &Record, query: &SearchQuery) -> bool {
    if !query.statuses.is_empty() {
        return query.statuses.contains(&record.status);
    }
    if query.include_superseded {
        return true;
    }
    !matches!(record.status, Status::Superseded | Status::Invalidated)
}

#[cfg(test)]
mod tests {
    use super::{apply, SearchQuery};
    use crate::model::{Kind, Record, Status};

    fn sample(id: &str, status: Status, body: &str) -> Record {
        Record {
            id: id.to_string(),
            kind: Kind::Fact,
            title: format!("title {id}"),
            status,
            project: "bios".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-02T00:00:00Z".to_string(),
            schema_version: 1,
            generation: 0,
            tags: vec!["boot".to_string()],
            sources: vec![format!("src-{id}")],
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
            body: body.to_string(),
        }
    }

    #[test]
    fn excludes_terminal_by_default() {
        let records = [
            sample("KB-A", Status::Unverified, "boot order"),
            sample("KB-B", Status::Superseded, "boot order"),
            sample("KB-C", Status::Invalidated, "boot order"),
        ];
        let hits = apply(&records, &SearchQuery::default());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "KB-A");
    }

    #[test]
    fn explicit_status_filter_overrides_default() {
        let records = [sample("KB-B", Status::Superseded, "boot order")];
        let hits = apply(
            &records,
            &SearchQuery {
                statuses: vec![Status::Superseded],
                ..Default::default()
            },
        );
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn verified_ranks_first() {
        let records = [
            sample("KB-A", Status::Unverified, "boot order"),
            sample("KB-B", Status::Verified, "boot order"),
        ];
        let hits = apply(&records, &SearchQuery::default());
        assert_eq!(hits[0].id, "KB-B");
        assert_eq!(hits[1].id, "KB-A");
    }

    #[test]
    fn substring_match_is_case_insensitive() {
        let records = [sample("KB-A", Status::Unverified, "Secure BOOT keys")];
        let query = SearchQuery {
            text: "secure boot".to_string(),
            ..Default::default()
        };
        assert_eq!(apply(&records, &query).len(), 1);
        let query = SearchQuery {
            text: "no such thing".to_string(),
            ..Default::default()
        };
        assert!(apply(&records, &query).is_empty());
    }
}
