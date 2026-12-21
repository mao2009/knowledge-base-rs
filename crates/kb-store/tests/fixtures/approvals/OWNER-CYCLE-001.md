---
id: OWNER-CYCLE-001
kind: decision
title: Owner ruling with a transfer cycle
status: unverified
project: bios
created_at: 2026-01-01T00:00:00Z
updated_at: 2026-01-01T00:00:00Z
schema_version: 1
generation: 0
tags: []
sources: []
issues: []
prs: []
commits: []
evidence: []
related: []
approvals:
  - id: AP-CYCLE-A
    decision: deferred
    scope: [TARGET-001]
    target: { kind: record, value: TARGET-001 }
    granted_by: owner
    granted_at: 2026-01-01T00:00:00Z
    transfer: AP-CYCLE-B
  - id: AP-CYCLE-B
    decision: deferred
    scope: [TARGET-001]
    target: { kind: record, value: TARGET-001 }
    granted_by: owner
    granted_at: 2026-01-01T00:00:00Z
    transfer: AP-CYCLE-A
---

A transfer chain that loops. It must never read as a pass.
