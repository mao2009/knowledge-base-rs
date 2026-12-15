# knowledge-base-rs

Rust 製の、AI 駆動開発における知識管理・仕様説明可能性検証ツール。

単なるドキュメント管理・全文検索・RAG ではない。
**Explainability as Code** と **Knowledge as Contract** を基本理念とし、
AI エージェントが仕様・業務ルール・設計判断を検証可能な根拠に基づいて
説明できる状態を CI で強制する。

関連プロジェクトの責務分担:

- `architecture-analyzer-rs`: アーキテクチャの強制
- `documentation-analyzer-rs`: 文書構造・記述規則の強制
- **knowledge-base-rs（本リポジトリ）**: 知識の整合性・根拠・仕様説明可能性の強制

既存ツールへの必須依存はなく、独立に利用できる。

## 設計思想（関連プロジェクトから継承）

- Contract as Single Source of Truth（`knowledge-contract.toml`）
- Fail Closed（未知は黙認せず失敗）
- 明示的な診断 ID（KB001–KB014）
- 機械可読な検証結果（JSON / SARIF / Markdown）
- CI による品質強制
- 決定論的な検証（LLM なしで CI 完結）
- 設定によるルール拡張
- 過剰設計の抑制

## クイックスタート

```sh
cargo build --workspace --release
./target/release/knowledge-base --kb examples/sample-shipping validate
```

新規に知識ベースを作る:

```sh
knowledge-base init --path ./my-kb
knowledge-base --kb ./my-kb validate
```

## CLI

```sh
knowledge-base init --path ./my-kb      # 雛形生成
knowledge-base --kb . validate          # 完全検証（終了コード: 0=合格 1=違反 2=実行異常）
knowledge-base --kb . validate-contract # 契約自体の検査
knowledge-base --kb . coverage          # カバレッジ集計
knowledge-base --kb . list [--kind spec]# エントリ一覧
knowledge-base --kb . explain SPEC-001  # 構造化された説明（LLM生成なし）
knowledge-base --kb . evidence SPEC-001 # 根拠の推移的閉包
knowledge-base --kb . impact SPEC-001   # 変更影響範囲（推移的被参照）
knowledge-base --kb . verify-answers    # QA回帰検査（KB009/KB013のみ）
```

出力形式: `--format text|json|sarif|markdown`（`--strict` で warning も失敗扱い、`verify-answers` にも `--strict` あり）。
SARIF は `validate` / `verify-answers` 向けの正式形式であり、
他コマンドの `--format sarif` はデータ運搬用のラッパー（`results` は空、`properties.data` に JSON）を返す。

`explain` は検証済み知識を固定構造で返すのみで、自然言語生成はしない。
欠落は `UNKNOWN` / `INSUFFICIENT_EVIDENCE` として返す。

## 知識ベースの構成

```text
<root>/
  knowledge-contract.toml  # 検証設定のSSOT（ADR-0001）
  knowledge/*.md           # 知識エントリ（Markdown + YAML front-matter）
  qa/*.yaml                # QA契約（質問と必須根拠）
  answers/*.yaml           # 記録された回答（回帰対象）
```

エントリ関係: `requires / implements / verifies / explains / supersedes /
contradicts / relates_to / derived_from`。

## 診断規則

KB001–KB014。詳細は [`docs/rules.md`](docs/rules.md)。
意味的判定が必要な規則は確定的コアのみ実装する（ADR-0004）。
限界は [`docs/limitations.md`](docs/limitations.md) に明記。

## 自己検証（self-check）

本リポジトリ直下の `knowledge/` `qa/` `answers/` は本ツール自身の知識ベースであり、
CI で自身を検証する（ドッグフーディング）。

## 汎用ナレッジ基盤 `kb`（実用化ラウンド）

Human and AI Developers向けの永続化・検索・再利用基盤。ローカルファースト、
オフライン可、特定LLM/クラウド非依存。詳細は `docs/kb-infra-spec.md`。

```sh
KB=/tmp/my-kb; ./target/debug/kb --root $KB init
./target/debug/kb --root $KB add --kind fact --id F-001 --title "..." --project demo --body "..."
./target/debug/kb --root $KB verify F-001 --method "doc-review" --evidence OTHER-ID --verifier owner
./target/debug/kb --root $KB search "..." --project demo
./target/debug/kb --root $KB validate
```

- 同時更新は `generation`＋`--if-generation` で競合検出（後勝ち禁止）、原子書込、ロック。
- `verified` 昇格は `method`＋実在 `evidence` が必須（自己申告のみ不可）。
- MCPサーバー: `kb-mcp --root $KB [--read-only]`（stdio JSON-RPC、9ツール、書込分離）。
- 合成パイロット: `examples/bios-demo/demo.sh`（合成データのみ、`rom/` 禁止）。

## 開発

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo build --workspace --release
```

AI エージェント連携の導入手順は [`AGENTS.md`](AGENTS.md) を参照。

## Support this project

If you find this project useful, you can support its maintenance via [GitHub Sponsors](https://github.com/sponsors/mao2009).

Support is entirely optional and does not change the MIT license, add paid features, or include any SLA. Sponsorship does not affect how issues or feature requests are handled.

## ライセンス

MIT（[`LICENSE`](LICENSE)）。
