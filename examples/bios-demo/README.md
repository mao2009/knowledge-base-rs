# bios-demo — synthetic pilot (合成データ実証)

**All records in this demo are SYNTHETIC and must never be mistaken for
verified hardware facts.** This directory demonstrates that `kb` can persist,
search and reuse the *categories* of knowledge identified in the read-only
survey of `oss-pce-cd-bios` (HuC6280 facts, BIOS API contracts, ABI results,
Geargrafx constraints, MCP procedures, bank-switching contracts, known issues,
observations, owner rulings, tool versions, open questions).

Rules:

- No commercial ROM, no genuine ROM data, no secrets are stored here.
- `rom/` is never accessed. Canonical sources live in the bios repo and are
  only *referenced* (see `sources:` fields), never copied.
- `demo.sh` builds a scratch store, seeds it, verifies selected records,
  and exercises search / export / import / reindex (acceptance T6).

Run: `./demo.sh` (requires the `kb` binary on PATH or `KB_BIN` set).
