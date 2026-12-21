//! kb-store: knowledge record model, atomic persistence, search and integrity.
//!
//! Canonical records live at `<root>/.kb/knowledge/<ID>.md` as Markdown with
//! YAML front-matter. This crate implements exactly the kb-store portions of
//! `docs/kb-infra-spec.md`: the record model (kind/status vocabularies,
//! `schema_version: 1`), atomic temp+rename writes, the `.kb/lock` lockfile,
//! the `generation` counter with conflict detection, the verification
//! state machine, ID validation, size limits, secret-pattern refusal,
//! fail-closed unknown schemas, substring search with filters, and the
//! regenerable `.kb/index.json` with corruption detection.

pub mod error;
pub mod index;
pub mod lock;
pub mod model;
pub mod search;
pub mod secrets;
pub mod store;

pub use error::StoreError;
pub use index::{Index, IndexEntry};
pub use lock::LockGuard;
pub use model::{
    can_transition, content_hash, is_content_frozen, is_supported_schema, is_timestamp,
    validate_id, Approval, ApprovalDecision, ApprovalErrorClass, ApprovalState, ApprovalStatus,
    ApprovalTarget, ApprovalTargetKind, Effectiveness, EvidencePin, Kind, Record, Resolution,
    ResolutionStatus, Status, Verification, APPROVAL_SCHEMA_VERSION, CURRENT_SCHEMA_VERSION,
    MAX_SCHEMA_VERSION,
};
pub use search::{SearchHit, SearchQuery};
pub use store::{
    ApprovalIssue, ApprovalQuery, ApprovalSeverity, ApprovalView, ApproveRequest, EvidenceChain,
    EvidenceLink, ImportReport, ListFilter, NewRecord, Store, UpdateRequest, ValidationReport,
    VerifyRequest, MAX_BODY_BYTES, MAX_FILE_BYTES,
};

use std::time::{SystemTime, UNIX_EPOCH};

/// Current Unix time in seconds since the epoch.
pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Current time formatted as RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
///
/// Implemented by hand (Howard Hinnant's civil-from-days algorithm) so the
/// crate stays within the workspace-approved dependency set.
pub(crate) fn now_rfc3339() -> String {
    format_rfc3339(now_secs())
}

fn format_rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        (rem % 3_600) / 60,
        rem % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

#[cfg(test)]
mod time_tests {
    use super::{civil_from_days, format_rfc3339};

    #[test]
    fn epoch_formats_to_1970() {
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn known_date_roundtrip() {
        // 2026-01-01 is 20,454 days after the epoch.
        let (y, m, d) = civil_from_days(20_454);
        assert_eq!((y, m, d), (2026, 1, 1));
        assert_eq!(format_rfc3339(20_454 * 86_400), "2026-01-01T00:00:00Z");
    }
}
