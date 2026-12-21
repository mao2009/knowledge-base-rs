//! Minimal secret-pattern refusal (spec §10).
//!
//! MVP uses simple substring patterns only: high-value token prefixes
//! (case-sensitive) plus well-known key names and `password = ...`
//! assignments (case-insensitive). Anything matching is refused unless the
//! caller passes `allow_secrets`.

/// Case-sensitive token/pem markers.
const CASE_SENSITIVE_PATTERNS: &[&str] = &[
    "AKIA",
    "ghp_",
    "gho_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "BEGIN PRIVATE KEY",
    "BEGIN RSA PRIVATE KEY",
    "BEGIN OPENSSH PRIVATE KEY",
    "BEGIN DSA PRIVATE KEY",
    "BEGIN EC PRIVATE KEY",
];

/// Case-insensitive key-name markers (matched against lowercased text).
const LOWER_PATTERNS: &[&str] = &[
    "aws_secret_access_key",
    "secret_access_key",
    "api_key",
    "apikey",
    "client_secret",
    "sk-live",
    "sk-test",
];

/// Returns true when `text` contains a secret-like pattern.
pub fn contains_secret(text: &str) -> bool {
    if CASE_SENSITIVE_PATTERNS.iter().any(|pat| text.contains(pat)) {
        return true;
    }
    let lower = text.to_lowercase();
    if LOWER_PATTERNS.iter().any(|pat| lower.contains(pat)) {
        return true;
    }
    contains_password_assignment(&lower)
}

/// Returns true when any persisted free-text field of `record` contains a
/// secret-like pattern.
///
/// Scanned (the full persisted string surface): `title`, `body`, `project`,
/// every entry of `tags` / `sources` / `issues` / `prs` / `commits`, the
/// top-level `method`, and `verification.method` / `verification.verifier` /
/// `verification.note` when present.
///
/// Not scanned (no free text): `id`, `kind`, `status`, timestamps,
/// `schema_version`, `generation`, plus `related`, `evidence`, `supersedes`
/// and `superseded_by`, which are validated record IDs (`validate_id`:
/// `^[A-Z0-9][A-Z0-9_-]{1,63}$`) and therefore cannot carry the detector's
/// markers outside the bare-uppercase `AKIA` prefix (which `validate_id`
/// permits but which alone is not persisted secret content and is still
/// gated by ID validity, not free-text scanning).
///
/// Callers must map a `true` result to an error naming only the record ID,
/// never echoing the matched content (spec §10).
pub fn record_contains_secret(record: &crate::model::Record) -> bool {
    if contains_secret(&record.title)
        || contains_secret(&record.body)
        || contains_secret(&record.project)
    {
        return true;
    }
    if record.tags.iter().any(|s| contains_secret(s))
        || record.sources.iter().any(|s| contains_secret(s))
        || record.issues.iter().any(|s| contains_secret(s))
        || record.prs.iter().any(|s| contains_secret(s))
        || record.commits.iter().any(|s| contains_secret(s))
    {
        return true;
    }
    if record.method.as_deref().is_some_and(contains_secret) {
        return true;
    }
    if let Some(verification) = &record.verification {
        if contains_secret(&verification.method)
            || verification
                .verifier
                .as_deref()
                .is_some_and(contains_secret)
            || verification.note.as_deref().is_some_and(contains_secret)
        {
            return true;
        }
    }
    // Approval declarations are free-text-bearing content fields (owner
    // label, risks, transfer/resolution links, target identity): scan every
    // string surface so a ruling cannot smuggle a secret past the gate.
    for approval in &record.approvals {
        if contains_secret(&approval.id)
            || contains_secret(&approval.target.value)
            || contains_secret(&approval.granted_by)
            || contains_secret(&approval.granted_at)
            || approval.expires_at.as_deref().is_some_and(contains_secret)
            || approval.transfer.as_deref().is_some_and(contains_secret)
            || approval.resolved_by.as_deref().is_some_and(contains_secret)
            || approval
                .superseded_by
                .as_deref()
                .is_some_and(contains_secret)
            || approval.scope.iter().any(|s| contains_secret(s))
            || approval.residual_risks.iter().any(|s| contains_secret(s))
            || approval
                .preconditions
                .iter()
                .any(|pin| contains_secret(&pin.id) || contains_secret(&pin.content_hash))
        {
            return true;
        }
    }
    false
}

/// Detects `password = ...` / `password: ...` assignments (input pre-lowercased).
fn contains_password_assignment(lower: &str) -> bool {
    let mut rest = lower;
    while let Some(pos) = rest.find("password") {
        let after_id = &rest[pos + "password".len()..];
        let after_ws = after_id.trim_start_matches([' ', '\t', '"', '\'']);
        if matches!(after_ws.chars().next(), Some('=' | ':')) {
            return true;
        }
        rest = after_id;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::contains_secret;

    #[test]
    fn detects_token_prefixes() {
        assert!(contains_secret("token ghp_abc123 here"));
        assert!(contains_secret("xoxb-12345 secret"));
        assert!(contains_secret("AKIAIOSFODNN7EXAMPLE"));
        assert!(contains_secret("-----BEGIN PRIVATE KEY-----"));
    }

    #[test]
    fn detects_key_names_case_insensitively() {
        assert!(contains_secret("my API_KEY is set"));
        assert!(contains_secret("aws_secret_access_key=wJalr"));
    }

    #[test]
    fn detects_password_assignments() {
        assert!(contains_secret("password = hunter2"));
        assert!(contains_secret("db password: s3cret"));
        assert!(!contains_secret("the password is unknown"));
        assert!(!contains_secret("passwordless login works"));
    }

    #[test]
    fn clean_text_passes() {
        assert!(!contains_secret(
            "The quick brown fox documents the BIOS boot order."
        ));
    }
}
