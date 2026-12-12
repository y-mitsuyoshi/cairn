# AGENTS.md — cairn リポジトリ不変ルール / Repository Governance Rules

本ドキュメントは、クロスプラットフォーム（Windows / macOS / Linux）対応・商用利用可能なオープンコア型（Apache-2.0）マルチパラダイム DB クライアント **`cairn`** における不変の開発・設計・検証ルールを定める。本リポジトリに関わるすべての AI エージェントおよび開発者は、本規約を例外なく遵守しなければならない。

---

## 1. 初回ターンの作業範囲制限 (Initial Turn Scope Restriction)

初回ターンにおける作業範囲は、以下の基盤ドキュメント4ファイルの作成および Milestone 1 Implementation Plan の提示・レビュー依頼に厳密に限定される。

1. `AGENTS.md`
2. `deny.toml`
3. `docs/REQUIREMENTS.md`
4. `docs/ARCHITECTURE.md`

**厳禁事項**:
- 人間による設計および Milestone 1 Implementation Plan のレビュー承認を得る前に、Milestone 1 以降の実装コード・プロジェクトマニフェスト（`crates/`, `plugins/`, `apps/`, `Cargo.toml`, `package.json`, `pnpm-workspace.yaml` 等）を作成してはならない。

---

## 2. プロダクト命名統一ルール (Unified Naming Rule)

本プロジェクトの名称は、すべてのドキュメント・設定・ソースコード・クレート名・ディレクトリ構成・CLI/UI 表示において **`cairn`** に統一する。過去の仮称や別称はいかなる表記（大文字・小文字を問わず）であっても使用を禁止する。

主要コンポーネントおよびディレクトリ構成の正式名称は以下の通りとする：
- **Product / Repository**: `cairn`
- **Rust Workspace Crates**:
  - `crates/cairn-core` (`cairn-core`)
  - `crates/cairn-drivers-sql` (`cairn-drivers-sql`)
  - `crates/cairn-drivers-nosql` (`cairn-drivers-nosql`)
  - `crates/cairn-plugin-host` (`cairn-plugin-host`)
  - `crates/cairn-store` (`cairn-store`)
- **Sidecar Plugins**:
  - `plugins/cairn-plugin-spanner` (`cairn-plugin-spanner`)
- **Desktop Application**:
  - `apps/desktop`

---

## 3. 6マイルストーン段階的進行ルール (6-Milestone Staged Progression)

開発は以下の Milestone 1〜6 に沿って厳密に段階的（順次）に進行する。現在のマイルストーンについて第4節の決定論的検証ゲートをすべて通過し、必要な計画・確認プロセスを完了するまで、後続マイルストーンの実装に着手したり複数マイルストーンを一括実装したりしてはならない。

- **Milestone 1**: Workspace 基盤・Core Trait（3パラダイム + DI フック）・SQL Lexer・Arrow IPC / NDJSON ページャ・SQLite E2E 疎通
- **Milestone 2**: PostgreSQL / MySQL・MariaDB / TiDB ドライバ + `russh` SSH トンネル + OS キーチェーン（`keyring` v3）分離
- **Milestone 3**: MongoDB (`DocumentDriver`, `maxTimeMS` / `killOp` キャンセル) + Redis / Valkey (`KeyValueDriver`, Standalone / Cluster / Sentinel, `SCAN` 強制・`KEYS *` 自動実行の構造的禁止)
- **Milestone 4**: Cloud Spanner Sidecar (`cairn-plugin-host` + `plugins/cairn-plugin-spanner`, JSON-RPC 2.0 + Arrow IPC over stdio)
- **Milestone 5**: 高速仮想スクロールグリッド（100万行 / 10万ドキュメント 60fps）・`Cmd/Ctrl + K` コマンドパレット・本番環境タグ・真の Read-Only モード・`PreExecutionPolicy` UI 統合
- **Milestone 6**: セキュリティ監査（CSP / Capabilities / Redaction / `0600` 一時ファイル破棄）・Air-Gapped 完全オフライン切替・署名検証付き Updater (`require_signed_version`)・リリース品質検証

---

## 4. 決定論的検証ゲート (Mandatory Deterministic Verification Gates)

各マイルストーン完了時（および実装コードを伴うあらゆる変更完了前）には、以下の5種の決定論的検証コマンドおよび依存関係・ライセンス統制コマンドをすべてエラー・警告ゼロで通過させなければならない。

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pnpm typecheck
pnpm test
```

あわせて、`deny.toml` に基づくライセンス・脆弱性・禁止クレート検証を必須とする：

```bash
cargo deny check
```

すべてのゲートが通過した事実と検証結果を記録せずにマイルストーン完了を宣言してはならない。

---

## 5. テストおよびゲート整合性の保護 (Test & Gate Integrity)

検証ゲートを通過させるための不正・回避行為を厳禁とする：
- 既存テストまたは新規作成したテストを削除してはならない。
- テストを無断でスキップしてはならない（Rust の `#[ignore]`、TypeScript/Vitest の `.skip` / `.todo`、環境変数や条件分岐による無言バイパスを含む）。
- 失敗を隠蔽するためにアサーション（期待値・精度・エラー検証）を緩和してはならない。
- テストが失敗した場合は、テストの条件を緩めるのではなく、実装または仕様整合性の根本原因を修正する。

---

## 6. Rust 安全性・エラーハンドリング規約 (Rust Safety & Error Handling)

- **安易な `unsafe` の禁止**: プロダクションコードにおいて安易に `unsafe` を使用してはならない。FFI や OS レベルのファイル権限・メモリ境界等でやむを得ず `unsafe` が不可欠な場合は、安全な代替手段が存在しない理由とすべての安全性不変条件を明示した `// SAFETY:` コメントを付記し、明示的なレビュー承認を必須とする。
- **安易な `.unwrap()` / `.expect()` の禁止**: プロダクションコード（テストコードを除く）において、失敗可能な処理に対する `.unwrap()` および `.expect()` の使用を原則禁止する。
- **明示的なエラー伝播**: 失敗可能な処理は `?` 演算子および型付きエラーで明示的に伝播させる。ライブラリクレート（`cairn-core` 等）では `thiserror` による構造化エラーを定義し、アプリケーション境界・プラグインホスト境界では `anyhow` または明示的なエラー変換を用いて機密情報 Redaction を経た安全なエラー返却を行う。

---

## 7. 破壊的コマンド・外部ネットワーク変更前の事前説明義務 (Pre-Execution Explanation Duty)

以下のコマンドを実行する前には、必ずその**影響範囲**と**リスク**を簡潔に事前説明しなければならない。

- **破壊的コマンド**:
  - ファイル・ディレクトリ削除（`rm`, `rm -rf` 等）
  - Git 履歴・作業ツリーの破壊的変更（`git reset --hard`, `git clean -fd`, `git push --force` 等）
  - データベースのスキーマ・データ削除または破壊的操作（`DROP`, `TRUNCATE`, 状態ファイル破棄等）
- **外部ネットワーク変更を伴うコマンド**:
  - リモートリポジトリ作成（`gh repo create` 等）
  - リモートへのプッシュ・タグ公開（`git push`, `git push --tags` 等）
  - パッケージ・リリース公開（`cargo publish`, `pnpm publish`, GitHub Release 作成等）

---

## 8. 依存関係・TLS・オープンコア統制方針 (Dependency, TLS & Open-Core Policy)

- **Apache-2.0 オープンコア戦略**: コア実装は Apache-2.0 ライセンスを維持し、`CredentialProvider`, `PreExecutionPolicy`, `AuditSink` 等の DI 可能な Trait 境界および Sidecar 機構を通じて、コアを改変することなく将来の法人向け拡張を注入できる設計を保つ。
- **ライセンス統制 (`deny.toml`)**: 許可ライセンスは `MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `MPL-2.0`, `Unicode-3.0`, `Zlib` のみに限定し、`GPL` / `AGPL` 等のコピーレフトライセンスの混入を禁止する。
- **Pure Rust TLS (`rustls`) 統一**: すべての通信・DB ドライバ・SSH トンネルにおいて TLS バックエンドを Pure Rust の `rustls` に統一する。`rustls` の `brotli` feature は無効状態を維持する。
- **禁止クレート**: C 言語ライブラリ依存およびサプライチェーン・静的リンク上の問題を避けるため、`openssl` 系クレート（`openssl`, `openssl-sys`, `openssl-src`）および `sqlx` 系クレート（`sqlx`, `sqlx-core`, `sqlx-macros`, `sqlx-postgres`, `sqlx-mysql`, `sqlx-sqlite`）の依存追加を厳禁とする。
- **セキュリティ・プライバシー基本原則**: Zero Telemetry、最小権限 Tauri Capabilities、厳格な CSP、機密情報 Redaction、Air-Gapped 完全オフライン切替、および Arrow IPC / NDJSON 一時ファイルの `0600` パーミッション（Windows は所有者限定 ACL）と確実破棄をすべての設計・実装で遵守する。
