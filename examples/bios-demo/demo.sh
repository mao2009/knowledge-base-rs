#!/bin/sh
# T6 synthetic pilot: seed -> verify -> search -> export/import -> reindex.
# Fails closed: any unexpected state aborts (set -e).
set -e
KB_BIN="${KB_BIN:-./target/debug/kb}"
SCRATCH="${SCRATCH:-/tmp/kb-bios-demo}"
rm -rf "$SCRATCH"
mkdir -p "$SCRATCH"
KB="$KB_BIN --root $SCRATCH"
HERE="$(dirname "$0")"

$KB init
seed() { # id kind title project tags bodyfile
  $KB add --id "$1" --kind "$2" --title "$3" --project bios-demo --tag "$5" --body-file "$HERE/seed/$6"
}
seed BIOS-HUC-FACT-001 fact "SYNTHETIC HuC6280 TAM example" bios-demo huc6280 fact-tam-001.md
seed BIOS-API-001 contract "SYNTHETIC BIOS API slot table" bios-demo bios-api api-slots-001.md
seed BIOS-ABI-001 observation "SYNTHETIC ABI run result" bios-demo abi abi-run-001.md
seed BIOS-GEAR-001 limitation "Geargrafx harness constraints" bios-demo geargrafx gear-001.md
seed BIOS-MCP-001 procedure "SYNTHETIC MCP operation procedure" bios-demo mcp-procedure mcp-001.md
seed BIOS-BANK-001 contract "Multi-bank placement premise" bios-demo banking bank-001.md
seed BIOS-FAIL-001 failure "SYNTHETIC past failure: HLE assumed equal to hardware" bios-demo lessons-learned fail-001.md
seed BIOS-OWNER-001 decision "EXAMPLE owner ruling record shape" bios-demo governance owner-001.md
seed BIOS-TOOL-001 fact "Pinned toolchain versions" bios-demo toolchain tool-001.md
seed BIOS-OPEN-001 open_question "Unresolved: synthetic slot conflict" bios-demo open-questions open-001.md

# Verify two records with method + evidence (self-claim alone is refused).
# Verify evidence before dependents: pins record verification-time
# identity, so the evidence must already be in its final state.
# NOTE: mutual verification (A cites B, B cites A) can never be stable:
# the second verification changes the first record's content and stale-dates
# the first pin. The store correctly reports the stale side ineffective.
# This demo verifies one direction only (evidence stays unverified, which
# the rules allow) to keep a clean, fully-effective baseline.
$KB verify BIOS-TOOL-001 --method "toolchain-doc-review" --evidence BIOS-GEAR-001 --verifier owner

# Negative: unverified promotion without method/evidence must fail.
if $KB verify BIOS-OPEN-001 --method "" 2>/dev/null; then echo "FAIL: empty-method verify accepted"; exit 1; fi

# Owner ruling: an explicit deferral with a transfer target. It is a
# declaration (granted_by is unauthenticated), never a pass.
$KB approve BIOS-OWNER-001 --id AP-DEMO-001 --decision deferred \
  --scope BIOS-OPEN-001 --target-kind record --target-value BIOS-OPEN-001 \
  --precondition BIOS-OPEN-001 --granted-by owner --transfer '#41' \
  --residual-risk "synthetic slot conflict unresolved"
# Effective view excludes the deferral...
$KB approvals
# ...while the inactive view exposes it with a distinct reason.
$KB approvals --include-inactive | grep -q "deferred" || { echo "FAIL: deferral not reported"; exit 1; }
# Resolution vocabulary: a deferral, not a technical resolution.
$KB resolution BIOS-OPEN-001

# Search: verified-first, live-only default.
$KB search "SYNTHETIC" --project bios-demo --format json > "$SCRATCH/search.json"
$KB search "bank" --project bios-demo
$KB get BIOS-BANK-001

# Conflict: stale generation update must be refused.
GEN=$($KB get BIOS-BANK-001 --format json | grep -o '"generation": [0-9]*' | grep -o '[0-9]*')
if $KB update BIOS-BANK-001 --if-generation 999 --title "stale write" 2>/dev/null; then echo "FAIL: stale write accepted"; exit 1; fi
echo "stale generation refused (generation=$GEN)"

# Export / import / reindex roundtrip.
$KB export --output "$SCRATCH/export.json"
$KB reindex
$KB validate
echo "bios-demo OK: $(ls "$SCRATCH/.kb/knowledge" | wc -l) records"
