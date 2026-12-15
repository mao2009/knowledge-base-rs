# ADR-0001: 契約形式に TOML を採用する

- Status: accepted
- Date: 2026-12-07

## Context

`knowledge-contract.toml` を検証設定の SSOT とする案があった。
形式の候補: TOML / YAML / JSON。

関連プロジェクト architecture-analyzer-rs は `architecture.contract.json`
(JSON) を採用している。

## Decision

TOML を採用する。

## Rationale

- Cargo エコシステムとの親和性（Rust 開発者が既読である）。
- コメントを書ける（JSON は不可）。
- YAML より仕様が小さく、インデント事故を招きにくい。
- 知識エントリ本文は Markdown + YAML front-matter（ドキュメント親和性）とし、
  設定と知識の形式を分離する。

## Consequences

- 契約のパースは `toml` クレートに依存する。
- 将来 JSON Schema 相当が必要になれば別途提供する（本 ADR の範囲外）。
