# ADR-0002: 知識エントリ形式に Markdown + YAML front-matter を採用する

- Status: accepted
- Date: 2026-12-07

## Context

知識エントリの記録形式を決める必要があった。
候補: Markdown + front-matter / 純 TOML / 純 YAML / 独自 DSL。

## Decision

Markdown ファイル + YAML front-matter（`id/kind/title/status/...`）を採用する。

## Rationale

- 人間と AI エージェントの双方が読み書きしやすい。
- 既存ドキュメントからの移行が容易。
- 独自 DSL は過剰設計であり、MVP では禁止する（初期指示の非必須事項）。

## Consequences

- front-matter のない Markdown は KB001（parse 失敗）として扱う。
- 構造化が弱い分、必須項目検査（KB001/KB014）が形式の緩さを補う。
