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
