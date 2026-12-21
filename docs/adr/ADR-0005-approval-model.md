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

`CURRENT_SCHEMA_VERSION` stays `1`. The field is additive with
`#[serde(default)]`, so every existing file keeps parsing. Trade-off: an
*old* binary ignores the unknown YAML key on read and silently drops
`approvals` on a read-modify-write. Bumping the schema would instead reject
all existing schema-1 files (fail closed) but break compatibility, which the
Issue forbids. Decision: keep schema 1, document that approval-bearing
stores must be operated with matching binaries, and include approvals in
`content_hash` so a dropped ruling is detectable through a stale evidence
pin.

## Consequences

- `granted_by` is unauthenticated: an approval is reviewable evidence of a
  declaration, never proof of who approved.
- Expiry is time-dependent: `--at` makes it injectable and testable, and it
  is reported separately from structural errors.
- Semantic support of a conclusion by its evidence is still out of scope
  (Issue #2). `kb chain` exposes only deterministic traceability.
- MCP verified-decision fail-open remains Issue #7 (KB-R26) and is only
  cross-referenced here.
