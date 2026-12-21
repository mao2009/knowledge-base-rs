# ADR-0005: Declarative Owner-ruling (approval) model

- Status: proposed
- Date: 2026-01-01

## Context

Issue #11 (OpenDumper feedback, KB-F01/F02/F03) observed that merges,
artifact SHAs, tags and Release approvals are recorded separately, that a
deferred item was transferred to another Issue before the original was
closed, and that READ_COMPLETE / VERIFIED / ARTIFACT_VERIFIED / TAG_VERIFIED
/ RELEASED have different targets. The store already pins evidence identity
(`EvidencePin`), derives read-time `Effectiveness`, and models a replacement
pointer (`superseded_by`) with a DAG check, but has no approval entity: a
record body saying "Owner approved" is prose, and `verification.verifier` is
free text that nothing authenticates.

Constraints: deterministic only (ADR-0004), no semantic judgement, no
fabricated Owner rulings, existing knowledge files stay compatible.

## Decision

Add an optional, declarative `approvals` list to the record front matter.

- An `Approval` carries `id`, `decision` (`approved|rejected|deferred`),
  `scope` (record ids), `target {kind, value}` (`record|commit`),
  `preconditions` (reused `EvidencePin`s captured by the store at grant
  time), `granted_by` (label only), `granted_at`, `expires_at`, `transfer`,
  `residual_risks`, `resolved_by`, `superseded_by`.
- Read-time state (`active|expired|revoked|superseded|ineffective`) is
  derived like `Effectiveness` and is never persisted.
- The only writer is the explicit `kb approve` command. Validation, import,
  search, MCP and verification never synthesize a ruling.
- A deferred ruling requires a transfer target and is never a pass; an
  Issue close (`resolved_by: "#41"`) is classified as `issue_closed_only`,
  never as a technical resolution.
- Target identity is bound by a content-hash pin, so a ruling cannot be
  reused across a different version/SHA of the target.

## Schema compatibility

Two schema versions are accepted on read: `1` (base) and `2` (approvals).
Records are written as `2` **only when they carry approvals**; approval-free
records stay `1`, so every existing file and every existing tool keeps
working. `#[serde(default)]` makes the field additive for schema-1 files.

This is the fail-closed middle ground: an *old* binary refuses schema 2 with
`UnknownSchema` exactly on the records it could otherwise corrupt by
silently dropping `approvals` on a read-modify-write, while it still reads
all schema-1 data. Mixed-version operation (old and new binaries against the
same store) is therefore unsupported and documented in README/AGENTS.md;
operators must run matching binaries. Approvals are also part of
`content_hash`, and the hash uses the canonical schema version so an
approval-free record's identity is unchanged.

## Consequences

- `granted_by` is unauthenticated: an approval is reviewable evidence of a
  declaration, never proof of who approved.
- Expiry is time-dependent: `--at` makes it injectable and testable, and it
  is reported separately from structural errors.
- Semantic support of a conclusion by its evidence is still out of scope
  (Issue #2). `kb chain` exposes only deterministic traceability.
- MCP verified-decision fail-open remains Issue #7 (KB-R26) and is only
  cross-referenced here.
