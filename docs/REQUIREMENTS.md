# cairn 要件定義書 (REQUIREMENTS)

## 1. プロダクト概要とオープンコア戦略

### 1.1 ビジョンと位置づけ
**cairn** は、Windows / macOS / Linux のクロスプラットフォームで動作する、商用利用可能なオープンコア型（**Apache-2.0**）のマルチパラダイム・高速・高セキュリティなデータベースクライアントである。

単一の軽量ネイティブデスクトップアプリケーション（Tauri v2 + Rust バックエンド + React 19 / TypeScript フロントエンド）として、リレーショナル（SQL）・ドキュメント（NoSQL）・Key-Value の3パラダイムを統一的な操作感と厳格な安全境界のもとで扱うことを目的とする。

### 1.2 Apache-2.0 オープンコア戦略と拡張境界
`cairn` の OSS コアは **Apache-2.0** ライセンスで提供し、GPL/AGPL 等のコピーレフト伝播を完全に排除する。将来のエンタープライズ・商用拡張（SSO/OIDC 認証プロバイダ、法人向け監査ログシンク、外部シークレット管理 Vault 連携、追加クラウドドライバ等）は、コアソースコードを改変することなく以下の2つの公式境界から無改変で注入できる設計とする。

1. **インプロセス DI（Dependency Injection）Trait 境界（`cairn-core`）**
   - `CredentialProvider`: 認証情報（パスワード、SSH 秘密鍵、トークン、動的短期クレデンシャル）の取得・解決を抽象化する DI フック。OSS 標準実装は `keyring` v3 を用いた OS キーチェーン連携を提供し、商用拡張では外部 Vault / OIDC トークンプロバイダへ差し替え可能とする。
   - `PreExecutionPolicy`: クエリ／コマンド実行前の検査・承認ゲート。Read-Only 強制、本番環境保護警告、危険操作ブロック、承認ワークフロー等をプラグイン可能とする。
   - `AuditSink`: 接続・クエリ実行・キャンセル・エラー等の監査イベント出力先（機密情報 Redaction 済み）。OSS 標準はローカル構造化ログ／履歴保存、商用拡張では SIEM / 外部監査ストア連携を無改変注入可能とする。
2. **アウトオブプロセス Sidecar プラグイン境界（`cairn-plugin-host`）**
   - `JSON-RPC 2.0`（制御・メタデータ）+ `Arrow IPC`（大容量結果セットのゼロコピー指向バイナリ転送）を stdio 上で多重化するプロトコルにより、プロプライエタリまたは重い依存関係（例: Cloud Spanner SDK 等）を持つドライバをコアバイナリから分離し、プロセス境界の外側で安全に稼働させる。

---

## 2. 対応パラダイムとターゲットエンジン

`cairn` は以下の 3 つのデータパラダイムおよび対象データベースエンジンを標準サポートする。

| パラダイム | Capability Trait | 対象エンジン | 実装形態 / クレート・プラグイン | 備考 |
| :--- | :--- | :--- | :--- | :--- |
| **Relational** | `RelationalDriver` | PostgreSQL | `crates/cairn-drivers-sql` (`tokio-postgres` + `tokio-postgres-rustls`) | ドル引用符 `$$` 対応 Lexer 統合 |
| **Relational** | `RelationalDriver` | MySQL / MariaDB | `crates/cairn-drivers-sql` (`mysql_async`, `rustls-tls`) | `#` 行コメント・バッククォート対応 |
| **Relational** | `RelationalDriver` | TiDB | `crates/cairn-drivers-sql` (`mysql_async`, `rustls-tls`) | MySQL 互換プロトコル + TLS 強制対応 |
| **Relational** | `RelationalDriver` | SQLite | `crates/cairn-drivers-sql` (`rusqlite`, `bundled`) | Milestone 1 E2E 対象 |
| **Relational** | `RelationalDriver` | Google Cloud Spanner | `plugins/cairn-plugin-spanner` (Sidecar) | `cairn-plugin-host` 経由で稼働 |
| **Document** | `DocumentDriver` | MongoDB | `crates/cairn-drivers-nosql` (`mongodb >= 3.10.2`) | `maxTimeMS` / `killOp` キャンセル対応 |
| **Key-Value** | `KeyValueDriver` | Redis / Valkey | `crates/cairn-drivers-nosql` (`redis >= 1.7`) | Standalone / Cluster / Sentinel 対応 |

---

## 3. TLS 方針および禁止技術制約

### 3.1 Pure Rust `rustls` 統一と `brotli` 無効化
- すべてのネットワークドライバ（PostgreSQL, MySQL/MariaDB/TiDB, MongoDB, Redis/Valkey）および SSH トンネル／HTTPS 通信（Air-Gapped 非稼働時）における TLS 実装は **Pure Rust の `rustls` に統一**する。
- **`rustls` の `brotli` feature は無効化を維持**し、不要な攻撃面・依存肥大化・ライセンス複雑化を排除する。
- プラットフォーム固有の OpenSSL 動的リンク差異やビルド環境依存を排除し、再現性のあるクロスプラットフォームビルドを実現する。

### 3.2 禁止クレート・禁止ライブラリ（`deny.toml` による CI 強制）
以下のクレートおよびシステムライブラリは `cairn` ワークスペース全体で**使用を厳禁**とし、`cargo-deny` (`deny.toml`) によって混入を機械的にブロックする。

- **C 言語 `openssl` の完全排除**: `openssl`, `openssl-sys`, `openssl-src` の直接・間接依存を一切禁止する。
- **`sqlx` の使用禁止**: `sqlx`, `sqlx-core`, `sqlx-macros`, `sqlx-postgres`, `sqlx-mysql`, `sqlx-sqlite` の使用を全面禁止する。リレーショナルドライバは各エンジンの専用非同期ドライバおよび `rusqlite` を直接統合し、Arrow IPC 出力および Lexer 制御を精密に管理する。
- **非許可ライセンスの排除**: 許可ライセンスは `MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `MPL-2.0`, `Unicode-3.0`, `Zlib` のみに限定し、`GPL` / `AGPL` 等をエラーとする。

---

## 4. 技術スタックおよび厳格なバージョン制約

### 4.1 Rust / デスクトップ基盤 (`apps/desktop/src-tauri`, `crates/*`, `plugins/*`)

| コンポーネント | 採用技術 / クレート | バージョン・feature 制約 | 用途・要件 |
| :--- | :--- | :--- | :--- |
| アプリケーションフレームワーク | `tauri` | `>= 2.12` | デスクトップシェル、Binary IPC (`tauri::ipc::Response`)、Capabilities |
| 自動アップデータ | `tauri-plugin-updater` | `>= 2.14.1` | `require_signed_version` 対応、Air-Gapped モード時は完全停止 |
| PostgreSQL ドライバ | `tokio-postgres` + `tokio-postgres-rustls` | Pure Rust `rustls` 連携 | 非同期接続・キャンセル・型マッピング |
| MySQL / MariaDB / TiDB ドライバ | `mysql_async` | `default-features = false`, `rustls-tls` | OpenSSL 不使用・`rustls` TLS 接続 |
| SQLite ドライバ / ローカルストア | `rusqlite` | `features = ["bundled"]` | SQLite エンジンおよび `cairn-store` 永続化 |
| MongoDB ドライバ | `mongodb` | `>= 3.10.2` | Document パラダイム、`rustls` 対応、コマンドキャンセル |
| Redis / Valkey ドライバ | `redis` | `>= 1.7` | Standalone / Cluster / Sentinel、`rustls` 対応 |
| 列指向データ交換 | `arrow-array`, `arrow-schema`, `arrow-ipc` | 同一メジャーバージョン整合 | Relational 結果セットの IPC シリアライズ・ページング |
| SSH トンネリング | `russh` | `>= 0.65` | Pure Rust 非同期 SSH ローカルポートフォワーディング |
| OS キーチェーン連携 | `keyring` | `v3` (`>= 3`) | OS セキュアストレージへのシークレット分離保存 |

### 4.2 フロントエンド (`apps/desktop/src`)

| コンポーネント | 採用技術 | バージョン・設定制約 | 用途・要件 |
| :--- | :--- | :--- | :--- |
| UI フレームワーク | React | `19.x` | デスクトップ UI レンダリング |
| 型システム | TypeScript | `strict: true` | `any` 乱用禁止・厳格型検査 |
| スタイリング | Tailwind CSS | ユーティリティファースト構成 | 高密度・低オーバーヘッド UI |
| 状態管理 | Zustand | 軽量ストア分割 | タブ・接続状態・クエリ実行・ページャ状態管理 |
| コードエディタ | `@codemirror/*` | `v6` | SQL / MongoDB JSON / Redis コマンド補完・構文強調 |
| 仮想スクロール | `@tanstack/react-virtual` | 最新安定版 | 100万行 SQL グリッド / 10万ドキュメントツリーの 60fps 描画 |
| テストランナー | Vitest | 単体・UI ロジック検証 | 決定論的 `pnpm test` ゲート |
| Arrow クライアント | `apache-arrow` | Rust 側 `arrow-ipc` と互換 | Binary IPC で受信した Arrow IPC バイト列の高速デコード |

---

## 5. 非機能・パフォーマンス・セキュリティ・UX 要件

### 5.1 パフォーマンスおよびリソース目標
- **コールドスタート時間**: アプリ起動から操作可能状態まで **1.0 秒未満 (`< 1.0s`)**。
- **アイドル時メモリ使用量**: 初期画面（未接続／軽量セッション）において **80MB 以下 (`<= 80MB`)**。
- **大規模データ描画性能**:
  - **1,000,000 行（100万行）の SQL 結果セット** および **100,000 件（10万ドキュメント）の Document/KV 結果** に対し、スクロールおよび操作を **60fps** で維持する。
  - フロントエンド（WebView）およびバックエンドの常駐メモリを **一定／有界（Bounded Memory）** に保つため、全件を WebView ヒープへ一括ロードせず、バックエンドのディスク一時ファイル（Arrow IPC / NDJSON）へのスピルと **Viewport スライシング（Windowed Paging）** を採用する。

### 5.2 セキュリティ・プライバシー要件
- **Zero Telemetry（テレメトリ完全ゼロ）**: 利用統計、クラッシュレポート、外部アナリティクス、ライセンス確認ビーコン等の外部送信を一切実装・実行しない。
- **最小権限 Tauri Capabilities**: ウィンドウごとに必要な IPC コマンドおよびプラグイン権限のみを明示的に許可し、不要な FS / Shell / Network 権限を付与しない。
- **厳格な CSP (Content Security Policy)**: インラインスクリプト実行や未許可外部オリジンへの通信を禁止する厳格な CSP を `tauri.conf.json` に設定する。
- **機密情報 Redaction（マスキング）**: パスワード、アクセストークン、秘密鍵、秘密鍵パスフレーズ、認証情報を含む接続文字列（URI 内の `user:password@` 等）は、ログ出力・エラーメッセージ・UI 表示・ローカルクエリ履歴（`cairn-store`）のすべてにおいて自動的に Redaction される。
- **一時ファイルのセキュア管理**: ページング用 Arrow IPC / NDJSON 一時ファイルは、`0600`（Unix）または所有者限定 ACL（Windows）で作成し、セッション終了・クエリキャンセル・プロセス終了・起動時孤児スイープで確実に破棄する。
- **OS キーチェーン分離**: シークレットは `cairn-store`（SQLite）には一切平文保存せず、`keyring` v3 を通じて OS キーチェーン（Windows Credential Manager / macOS Keychain / Linux Secret Service）に分離保管する。
- **Air-Gapped（完全オフライン）モード**: ユーザー設定で Air-Gapped モードを有効化した際、自動アップデータ（`tauri-plugin-updater`）の通信、外部ドキュメント取得、更新チェック、その他すべての非接続先外部ネットワーク通信を遮断する。
- **署名検証付きアップデータ**: `tauri-plugin-updater >= 2.14.1` を使用し、`require_signed_version` に対応した暗号署名検証を必須とする。

### 5.3 セーフティおよび UX 要件
- **本番環境タグ（Production Tag / Badge）**: 接続プロファイルに環境区分（例: `Development` / `Staging` / `Production`）を設定可能とし、`Production` 環境接続時は UI ヘッダ・エディタ枠・タブに視認性の高い警告バッジ／インジケータを常時表示する。
- **真の Read-Only モード（True Read-Only Mode）**:
  - UI 上の表示制御だけでなく、`PreExecutionPolicy` による Lexer/コマンド解析での書き込み系構文ブロック、および対応ドライバセッションにおける DB 側の Read-Only トランザクション／セッション設定（例: PostgreSQL `SET default_transaction_read_only = on`、MySQL `SET SESSION TRANSACTION READ ONLY`、SQLite `SQLITE_OPEN_READ_ONLY`）を組み合わせて多層防御する。
- **`PreExecutionPolicy` 実行前ゲート**: 破壊的クエリ（`DROP`, `TRUNCATE`, 条件なし `DELETE`/`UPDATE`, MongoDB `drop`/`deleteMany` 等）、Production 環境での更新操作、Read-Only 違反を実行前に捕捉し、許可・確認ダイアログ要求・拒否を制御する。
- **`Cmd/Ctrl + K` コマンドパレット**: 接続切替、タブ移動、クエリ実行／キャンセル、Read-Only 切替、Air-Gapped 切替、スキーマオブジェクト検索等をキーボードのみで完結できる高速コマンドパレットを提供する。
- **MongoDB クエリキャンセル**: クエリオプションへの `maxTimeMS` 自動／明示付与、およびユーザーによるキャンセル操作時のサーバー側 `killOp` 発行を実装する。
- **Redis / Valkey 安全ガード**:
  - キー一覧取得時は常に **`SCAN`（カーソルベース反復）を強制**する。
  - **自動的な `KEYS *` 実行を構造的に禁止**する（ドライバ API・UI ブラウザ経路に `KEYS *` を生成するパスを持たせない。手動コンソール入力時にも `PreExecutionPolicy` で危険警告／ブロック対象とする）。

---

## 6. マイルストーン定義（Milestone 1 〜 Milestone 6）

本プロジェクトは全 6 マイルストーンで段階的に構築する。各マイルストーン完了時には `AGENTS.md` に定義された全決定論的検証ゲートの通過を必須とする。

### Milestone 1: Workspace 基盤・Core Trait・SQLite E2E
- **スコープ**:
  - Cargo Workspace（`crates/cairn-core`, `crates/cairn-drivers-sql`, `crates/cairn-store`, `apps/desktop/src-tauri`）および pnpm モノレポ（React 19 + TypeScript strict + Tailwind + Zustand + `@codemirror/*` v6 + `@tanstack/react-virtual` + `apache-arrow` + Vitest）の骨格構築。
  - `cairn-core` の 3 パラダイム Trait（`DataSourceDriver`, `RelationalDriver`, `DocumentDriver`, `KeyValueDriver`）、DI フック（`CredentialProvider`, `PreExecutionPolicy`, `AuditSink`）、SQL 字句解析器（Lexer: 単一／二重引用符、バッククォート、`--` / `#` / ネスト対応 `/* */` コメント、`$$` / `$tag$` ドル引用符）、Arrow IPC 一時ファイルページャ、NDJSON ページャ、`SecretString` Redaction の実装と単体テスト。
  - `cairn-drivers-sql` における SQLite（`rusqlite` `bundled`）ドライバ実装（接続、クエリ実行、Read-Only オープン、Arrow IPC スピル、キャンセル）。
  - `cairn-store` 最小基盤（接続プロファイル・クエリ履歴・設定スキーマ）。
  - Tauri v2 Binary IPC（`tauri::ipc::Response`）経由で Arrow IPC ページをフロントエンドへ転送し、React/TS UI で SQLite クエリを実行・表示する E2E 疎通。
- **完了基準**: 全決定論的ゲート通過、`cargo deny check` 通過、SQLite E2E Binary IPC 疎通テスト通過。

### Milestone 2: Relational ドライバ群・SSH トンネル・永続化分離・安全ガード
- **スコープ**:
  - `cairn-drivers-sql` への PostgreSQL（`tokio-postgres` + `tokio-postgres-rustls`）、MySQL / MariaDB / TiDB（`mysql_async` with `default-features = false`, `rustls-tls`）ドライバ実装。
  - `russh >= 0.65` による非同期 SSH ポートフォワーディングトンネル実装（`CredentialProvider` 連携、ホスト鍵検証）。
  - `cairn-store` のスキーマキャッシュ（テーブル／カラム／インデックス／メタデータ）実装と `keyring` v3 による OS キーチェーン完全分離。
  - 本番環境（Production）タグ表示、真の Read-Only モード（DB セッションレベル + `PreExecutionPolicy`）、クエリキャンセル実装。
- **完了基準**: 全決定論的ゲート通過、PostgreSQL / MySQL / TiDB / SQLite 統合テスト（モック／コンテナ環境含む）および SSH トンネル・Keychain 分離・Read-Only 強制の検証通過。

### Milestone 3: Document & Key-Value パラダイム (`cairn-drivers-nosql`)
- **スコープ**:
  - `crates/cairn-drivers-nosql` 新設。
  - MongoDB（`mongodb >= 3.10.2`、`rustls`）ドライバ: コレクション／ドキュメント検索・集計、NDJSON ページャへのストリーミングスピル、`maxTimeMS` 付与と `killOp` による確実な実行キャンセル。
  - Redis / Valkey（`redis >= 1.7`、`rustls`）ドライバ: Standalone / Cluster / Sentinel トポロジ対応、`SCAN` ベースのキースキャン強制、`KEYS *` 自動実行の構造的禁止（型／API 設計による排除 + `PreExecutionPolicy` ガード）、値型別インスペクタデータ返却。
- **完了基準**: 全決定論的ゲート通過、MongoDB キャンセル（`maxTimeMS`/`killOp`）テスト、Redis `SCAN` 強制および `KEYS *` 構造的禁止テスト通過。

### Milestone 4: Sidecar プラグインアーキテクチャ & Cloud Spanner
- **スコープ**:
  - `crates/cairn-plugin-host` 実装: Sidecar プロセス起動・監視・タイムアウト・キャンセル伝播・異常終了隔離・stdio 上の `JSON-RPC 2.0` + `Arrow IPC` フレーミングプロトコル。
  - `plugins/cairn-plugin-spanner` 実装: Cloud Spanner 向け `RelationalDriver` Sidecar プラグイン（SQL クエリ、Read-Only スナップショット実行、スキーマイントロスペクション、Arrow IPC 出力）。
  - コアアプリへのプラグイン登録・動的ロード（コアの `DataSourceDriver` / `RelationalDriver` 境界を介した透過的統合）。
- **完了基準**: 全決定論的ゲート通過、JSON-RPC 2.0 + Arrow IPC over stdio プロトコル単体／結合テスト、Spanner Sidecar 疎通テスト通過。

### Milestone 5: UX ポリッシュ & 大規模データ 60fps パフォーマンス最適化
- **スコープ**:
  - `@codemirror/*` v6 マルチ言語エディタ完成（SQL 方言別・MongoDB JSON・Redis コマンドのシンタックスハイライトおよびスキーマキャッシュ連携オートコンプリート）。
  - `@tanstack/react-virtual` + `apache-arrow` 仮想化テーブル（100万行 SQL 結果）および仮想化 JSON/Document ツリービューア（10万ドキュメント）の 60fps・一定メモリ動作の最適化。
  - `Cmd/Ctrl + K` コマンドパレット実装。
  - コールドスタート `< 1.0s`、アイドル時メモリ `<= 80MB` のプロファイリングおよび最適化（遅延ロード、バンドル分割、Tokio スレッド／バッファチューニング）。
- **完了基準**: 全決定論的ゲート通過、100万行／10万ドキュメント仮想スクロール・メモリ有界ベンチマーク検証、起動時間・メモリ基準達成。

### Milestone 6: セキュリティ強化・パッケージング・リリース準備
- **スコープ**:
  - 厳格な CSP 監査、ウィンドウ別最小権限 Tauri Capabilities 監査、全経路（ログ・UI・エラー・履歴）の機密情報 Redaction 網羅監査。
  - Air-Gapped 完全オフラインモードの実機レベル通信遮断検証（アップデータ無効化含む）。
  - `tauri-plugin-updater >= 2.14.1`（`require_signed_version` 対応）統合および署名鍵検証フロー整備。
  - Windows / macOS / Linux 向けクロスプラットフォームビルドパイプライン、Zero Telemetry 確認、`cargo deny check` および全決定論的ゲートの最終サインオフ。
- **完了基準**: 全決定論的ゲート・`cargo deny check`・セキュリティチェックリスト・クロスプラットフォームリリースビルドの完全合格。
