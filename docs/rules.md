# 診断規則リファレンス（KB001–KB014）

すべての診断は機械可読（JSON / SARIF / Markdown）で出力される。
`severity` は `error`（終了コード 1）または `warning`（`--strict` でのみ失敗）。

`diagnostics` は知識違反（KB001–KB014）を表す。読み込みの I/O/ポリシー失敗は
KB001/KB009/KB013 として現れることがあるが、その由来は
`validate --format json` の `error_kinds`（例: `io_error`）に記録される。
その場合 `outcome` は `error`（不能検証）となり、`passed` や KB 診断より優先される
（診断と `error_kinds` は保持され、終了コードは 1 のままで 0/1/2 の割当は変わらない）。
契約不正・I/O 例外・実行例外は診断ではなくエラー envelope（`kind`）で返る。
語彙・出力形状・終了コードの契約は README の「機械可読なエラー契約」を参照。

| ID | severity | 内容 | 検出（確定的コア） |
|----|----------|------|-------------------|
| KB001 | error | 必須知識の欠落・未知の語彙 | id/kind/title/status 欠落、未宣言 kind、未知 status、未知 relation |
| KB002 | error | 根拠の欠落 | 契約が `require_evidence` の種別で `evidence` が空 |
| KB003 | error | 明示的な知識の矛盾 | 宣言された `contradicts` 辺の両端が live。意味的矛盾の検出は対象外 |
| KB004 | error | 必須テスト参照の欠落 | 契約が `require_tests` の種別で `tests` が空 |
| KB005 | warning | 実装参照の欠落 | 契約が `require_impls` の種別で `impls` が空（実装は仕様に遅れてよい） |
| KB006 | warning | 未定義の業務用語 | `concepts` が `kind: term` の `term` と完全一致しない |
| KB007 | error | 必須状態遷移の欠落 | 契約が `require_transitions` の種別で `transitions` が空 |
| KB008 | error/warning | 未確定知識の不正な取り扱い | confirmed が uncertain/retired を evidence に引用（error）。uncertain に `open_questions` なし（warning） |
| KB009 | error/warning | QA 契約に必要な根拠の欠落 | 必須 evidence の不明・retired・未カバー（error）。QA の evidence 未宣言・用語未定義（warning） |
| KB010 | error | 無効な知識参照 | 未知 ID への参照・evidence・superseded_by、参照循環 |
| KB011 | error | 重複した知識 ID | 同一 ID の複数エントリ |
| KB012 | warning | 廃止済み知識への不正参照 | live エントリから retired への参照（`supersedes` 経由を除く） |
| KB013 | error | 根拠のない回答 | 回答が未知 ID を引用、未知 QA への回答、不確実な根拠での確定的主張 |
| KB014 | error | 必須説明項目の欠落 | 契約の `explain_fields` の欠落（KB001 と区別し説明不足を明示） |

注: 意味的判定が必要な規則は確定的コアのみ実装する。
詳細は ADR-0004 と `docs/limitations.md` を参照。

## 承認・解決の規則（kb-store, KB-R40〜KB-R51）

Owner 裁定（`approvals`）と解決区分の規則。診断は
`kb validate --format json` の `approval_issues`（`class` / `severity` /
`host` / `approval`）と `expired_approvals` に機械可読で出力される。
`error` は検証失敗、`warning` は「有効ではない」ことを示し `--strict` でのみ失敗する。
承認は宣言であり、`granted_by` は認証されないラベルである（誰が承認したかの証明ではない）。

| ID | 主な class | 内容 |
|----|-----------|------|
| KB-R40 | `target_mismatch` / `unpinned_target` / `missing_target` | 承認対象は実在し、承認時の同一性（content hash ピン）と一致しなければならない。異なる SHA/版への流用は無効。 |
| KB-R41 | `empty_scope` / `unknown_scope` / `target_out_of_scope` | 承認は `scope` に列挙された記録のみを対象とする。空 scope・不明記録・scope 外 target は不正。 |
| KB-R42 | `missing_precondition` / `dead_precondition` / `precondition_mismatch` | 前提（`EvidencePin`）は実在・生存・ハッシュ一致が必要。欠落は error、失効・変更は warning（無効）。 |
| KB-R43 | `invalid_timestamp` / `expired` | 失効は注入可能な時計（`--at`, UTC RFC 3339 固定形）で評価し、構造エラーとは別に報告する。 |
| KB-R44 | `deferred_without_transfer` / `deferred_not_pass` | `deferred` は移管先必須。延期は PASS・verified として扱わず、有効表示から除外し理由を明示する。 |
| KB-R45 | `issue_close_not_resolution` | 解決は明示（`resolved_by` または新しい承認）のみ。Issue close は技術解決ではなく、延期は PASS ではない。 |
| KB-R46 | `self_approval` / `self_reference` | 自己承認の禁止: 自分の host を scope/target/前提にできない。自己参照も不正。 |
| KB-R47 | `chain_cycle` | transfer / resolved_by / superseded_by の連鎖は DAG でなければならない（既存 superseded_by 検査と同じ循環検出）。 |
| KB-R48 | （import 時の除去） | 承認は validate / import / search / MCP / verify から自動生成されない。信頼しない import は承認を保持しない（`--trust-verified` は自前バックアップ専用）。 |
| KB-R49 | （保存されない） | `state`（active/expired/revoked/superseded/ineffective）は読取時導出のみで永続化しない。承認を含む記録は schema_version 2、含まない記録は 1 で書く。新リーダーは両方を読み、旧バイナリは 2 を拒否する（混在運用は非対応、ADR-0005）。 |
| KB-R50 | （`kb chain`） | 結論→根拠→対象の鎖を JSON で提示する。存在・生存・ピン一致のみを判定し、意味的支援は判定しない（Issue #2）。 |
| KB-R51 | （claims 検証） | `answers/*.yaml` の `claims[]` は結論ごとに実在・生存する根拠を引用する。確定主張は uncertain/retired を根拠にできない。`claims` がある場合、QA の必須根拠は少なくとも1つの claim にリンクされる。意味的支援は判定しない（Issue #2）。 |

相互参照: MCP の verified 表示の fail-open は Issue #7（KB-R26）で扱う。
本節の規則はそれを変更しない。
