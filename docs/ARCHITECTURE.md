# cairn システムアーキテクチャ設計書 (ARCHITECTURE)

## 1. モノレポおよびワークスペース構成

`cairn` は Cargo Workspace（Rust バックエンド・ドライバ・プラグイン）と pnpm モノレポ（TypeScript/React フロントエンド）を統合した構造を採用する。コア領域（`cairn-core`）は外部ドライバ実装や UI フレームワークに一切依存せず、依存性逆転の原則（DIP）に基づいて設計する。

### 1.1 ディレクトリレイアウト

```text
cairn/
├── AGENTS.md                         # リポジトリ不変ルール・検証ゲート規定
├── Cargo.toml                        # Cargo Workspace ルート定義
├── deny.toml                         # cargo-deny ライセンス・脆弱性・禁止クレート統制
├── package.json                      # pnpm モノレポルートスクリプト
├── pnpm-workspace.yaml               # pnpm ワークスペース定義
├── tsconfig.json                     # 共通 TypeScript strict 設定
├── docs/
│   ├── REQUIREMENTS.md               # 要求・要件定義書
│   └── ARCHITECTURE.md               # システムアーキテクチャ設計書
├── crates/
│   ├── cairn-core/                   # 3パラダイム Trait・DI フック・SQL Lexer・ページャ・Redaction
│   ├── cairn-drivers-sql/            # PostgreSQL / MySQL・MariaDB / TiDB / SQLite / russh トンネル
│   ├── cairn-drivers-nosql/          # MongoDB (maxTimeMS/killOp) / Redis・Valkey (SCAN 強制)
│   ├── cairn-plugin-host/            # Sidecar プロセス管理・JSON-RPC 2.0 + Arrow IPC over stdio
│   └── cairn-store/                  # rusqlite (bundled) 永続化・スキーマキャッシュ・keyring v3 分離
├── plugins/
│   └── cairn-plugin-spanner/         # Cloud Spanner RelationalDriver Sidecar バイナリ
└── apps/
    └── desktop/
        ├── package.json
        ├── src/                      # React 19 + TS strict + Tailwind + Zustand + CodeMirror v6 + virtual
        └── src-tauri/                # Tauri v2 (>= 2.12) シェル・Binary IPC・Capabilities・CSP・Updater
```

### 1.2 全体アーキテクチャおよび依存境界図

```text
+-----------------------------------------------------------------------------------+
| apps/desktop/src (React 19, TypeScript strict, Zustand, CodeMirror v6)            |
|  - @tanstack/react-virtual + apache-arrow (Viewport スライシング 60fps 描画)       |
|  - Cmd/Ctrl + K コマンドパレット / 本番環境バッジ / Read-Only トグル               |
+-----------------------------------------+-----------------------------------------+
                                          | Tauri v2 Binary IPC
                                          | (tauri::ipc::Response: Arrow IPC / NDJSON Slice)
+-----------------------------------------v-----------------------------------------+
| apps/desktop/src-tauri (Tauri v2 >= 2.12, Capabilities, CSP, Air-Gapped Guard)    |
|  - SessionManager / QueryCoordinator / AirGappedInterceptor                       |
|  - DI Composition Root (OSS impl 注入 or 商用/拡張 impl 注入ポイント)              |
+----+-----------------------+------------------------+------------------------+----+
     |                       |                        |                        |
     v                       v                        v                        v
+-----------+       +-----------------+      +------------------+     +-------------+
|cairn-store|       |cairn-drivers-sql|      |cairn-drivers-    |     |cairn-plugin-|
|           |       |                 |      |nosql             |     |host         |
|- rusqlite |       |- tokio-postgres |      |- mongodb >=3.10.2|     |- stdio mux  |
|  (bundled)|       |  + rustls       |      |- redis >= 1.7    |     |  JSON-RPC2.0|
|- keyring  |       |- mysql_async    |      |  (SCAN 強制)     |     |  + ArrowIPC |
|  v3       |       |  (rustls-tls)   |      |                  |     +------+------+
|           |       |- rusqlite       |      |                  |            | stdio
|           |       |- russh >= 0.65  |      |                  |            v
+-----+-----+       +--------+--------+      +--------+---------+     +-------------+
      |                      |                        |               |cairn-plugin-|
      |                      |                        |               |spanner      |
      +----------------------+------------------------+---------------+ (Sidecar)   |
                             |                                        +-------------+
                             v
+-----------------------------------------------------------------------------------+
| crates/cairn-core (Apache-2.0, No UI/Driver Impl Dependency)                      |
|  - DataSourceDriver / RelationalDriver / DocumentDriver / KeyValueDriver          |
|  - DI Hooks: CredentialProvider / PreExecutionPolicy / AuditSink                  |
|  - SQL Lexer (Quotes, --, #, Nested /* */, $$...$$)                               |
|  - ArrowPageHandle / NdjsonPageHandle (0600 Spill + RAII Cleanup)                 |
|  - SecretString / Redactor / CancellationToken / CairnError                       |
+-----------------------------------------------------------------------------------+
```

---

## 2. `cairn-core` Trait および DI アーキテクチャ

### 2.1 コア Trait とパラダイム別 Capability Trait

単一ドライバが複数機能や将来パラダイムへ拡張できるよう、`DataSourceDriver` を共通エントリポイントとし、各パラダイムを **Capability Trait** として分離する（ダウンキャスト不要の型安全なアクセサパターン）。

1. **`DataSourceDriver`（共通ライフサイクル & メタデータ）**
   - 責務: ドライバ識別子（`engine_id`）、接続確立（`connect`）、接続診断（`ping` / `health_check`）、明示的切断（`disconnect`）、対応パラダイム宣言、および Capability Trait 参照の返却。
   - メソッド例:
     - `fn relational(&self) -> Option<&dyn RelationalDriver>`
     - `fn document(&self) -> Option<&dyn DocumentDriver>`
     - `fn key_value(&self) -> Option<&dyn KeyValueDriver>`
2. **`RelationalDriver`（SQL / テーブルパラダイム）**
   - 責務: スキーマイントロスペクション（データベース／スキーマ／テーブル／カラム／インデックス取得）、クエリ実行（`ArrowPageHandle` へのストリーミング書き出し）、セッションレベルの Read-Only 適用、実行中クエリのキャンセル。
   - PostgreSQL / MySQL / MariaDB / TiDB / SQLite / Cloud Spanner Sidecar が実装する。
3. **`DocumentDriver`（ドキュメントパラダイム）**
   - 責務: データベース／コレクション一覧、フィルタ・プロジェクション・集計パイプライン実行（`NdjsonPageHandle` へのストリーミング書き出し）、ドキュメント単位の安全更新／削除、`maxTimeMS` 付与および `killOp` による確実なキャンセル。
   - MongoDB が実装する。
4. **`KeyValueDriver`（Key-Value パラダイム）**
   - 責務: トポロジ情報取得（Standalone / Cluster / Sentinel）、`SCAN` カーソルベース反復（パターン・カウント指定）、キー型別メタデータ・値取得（String / Hash / List / Set / ZSet / Stream）、明示コマンド実行（`PreExecutionPolicy` 経由）。
   - **構造的制約**: `KeyValueDriver` Trait にはキー全列挙のために `KEYS *` を呼ぶ API メソッド自体を存在させない。キー列挙メソッドは `scan_keys(cursor, pattern, count)` のみを提供する。

### 2.2 オープンコア DI フック（無改変拡張境界）

`apps/desktop/src-tauri` の Composition Root で以下の Trait 実装（`Arc<dyn ...>`）を注入することで、OSS コア改変なしに法人向け機能を差し替えられる。

| DI Trait | 責務 | OSS 標準実装 | 将来の商用／エンタープライズ拡張例 |
| :--- | :--- | :--- | :--- |
| **`CredentialProvider`** | 接続プロファイル ID / キー種別から `SecretString` や短期トークン、SSH 秘密鍵を解決 | `KeyringCredentialProvider` (`cairn-store` + `keyring` v3) | HashiCorp Vault / AWS Secrets Manager / OIDC・SSO 動的クレデンシャル発行 |
| **`PreExecutionPolicy`** | SQL Lexer 解析結果、MongoDB 操作種別、Redis コマンド、環境タグ（`Production`）および `read_only` フラグを検査し、`Allow` / `RequireConfirmation(reason)` / `Deny(reason)` を判定 | `DefaultSafetyPolicy` (Read-Only 強制・本番保護・危険コマンド警告・Redis `KEYS` 抑止) | 承認チケット連携（JIT 権限昇格）、RBAC/ABAC ポリシーエンジン |
| **`AuditSink`** | 接続開始・終了・クエリ実行（Redaction 済みテキスト、実行時間、行数、判定結果、エラー種別）を記録 | `LocalAuditSink` (`cairn-store` + Redacted 構造化ログ) | SIEM 送信、改ざん耐性外部監査ログアーカイブ |

### 2.3 エラーモデル・機密保護・キャンセレーション
- **`CairnError`**: 構造化エラー型（`AuthFailed`, `PolicyDenied`, `ReadOnlyViolation`, `Cancelled`, `Timeout`, `Network`, `Tls`, `Protocol`, `SidecarCrashed`, `Internal`）。エラー生成および `Display`/`Debug` 実装は常に Redaction フィルタを通過し、生のクレデンシャルを含めない。
- **`SecretString`**: 内部 `String` に対し `Debug` / `Display` 実装を常に `"[REDACTED]"` に固定したラッパー型。`Drop` 時にメモリゼロ化（`zeroize` 等）を行い、意図しないログ出力をコンパイル時／型レベルで防止する。
- **`ExecutionContext` / `CancellationToken`**: すべての長時間操作に `request_id` とキャンセルシグナルを紐付け、DB ドライバ側のキャンセル（PostgreSQL `CancelToken`、MySQL `KILL QUERY`、SQLite `interrupt_handle`、MongoDB `killOp`、Sidecar JSON-RPC `cancel` 通知）へ即座に伝播させる。

---

## 3. Tauri v2 Binary IPC と大規模データページングパイプライン

100万行 SQL 結果や 10万件ドキュメントを 60fps・一定メモリで扱うため、JSON シリアライズによる全件 IPC 転送を禁止し、**一時ファイルスピル + Binary IPC Viewport スライシング** を採用する。

```text
[DB Driver Stream]
   │  (逐次バッチ読込: 例 4,096 行 / バッチ)
   ▼
[Spill Writer (Rust)] ──▶ 一時ファイル作成 (0600 / Owner ACL)
   │                        - Relational: Arrow IPC File Format (.arrow)
   │                        - Document/KV: NDJSON + オフセットインデックス (.ndjson + .idx)
   ▼
[PageSession Registry] ──▶ フロントエンドへは軽量メタデータのみ返却 (query_id, total_rows, schema)
   │
   │  Viewport スクロール要求: fetch_page(query_id, offset, limit)
   ▼
[Tauri Binary IPC] ──────▶ tauri::ipc::Response::new(raw_bytes)
   │                        - Relational: 指定行範囲のみを切り出した Arrow IPC バイト列
   │                        - Document/KV: .idx で O(1) シークした NDJSON スライス
   ▼
[Frontend (WebView)] ────▶ apache-arrow でゼロコピー指向パース / @tanstack/react-virtual 描画
                           保持ウィンドウ外の旧チャンクは破棄しメモリ上限を一定に維持
```

### 3.1 一時ファイルのパーミッションと確実な破棄
- **パーミッション制限**:
  - Unix 系（macOS / Linux）: `OpenOptionsExt::mode(0o600)` でファイルを生成し、親ディレクトリも `0700` のアプリ専用一時ディレクトリ配下に限定する。
  - Windows: ユーザー専用ローカルアプリ一時ディレクトリ配下に所有者のみアクセス可能な DACL（Owner-only ACL）を適用して生成する。
- **確実な破棄（3段階保証）**:
  1. **RAII `Drop`**: `ArrowPageHandle` / `NdjsonPageHandle` のドロップ時に即時ファイル削除。
  2. **キャンセル・タブ閉鎖時の明示クリーンアップ**: クエリキャンセルおよび結果タブ閉鎖時にセッションレジストリから解放。
  3. **起動時孤児スイープ（Orphan Sweep）**: 異常終了等で残存した前回プロセスのセッション一時ファイルを起動時バックグラウンドで検出し安全に削除する。

---

## 4. Sidecar プロトコル (`cairn-plugin-host` <-> `plugins/cairn-plugin-spanner`)

外部 SDK やプロプライエタリ／重量級依存関係（例: Cloud Spanner）をコアプロセスから分離するため、`cairn-plugin-host` は子プロセス（Sidecar）と **stdio（標準入力／標準出力）上の二重チャネルプロトコル** で通信する。

### 4.1 フレーミング仕様（JSON-RPC 2.0 + Arrow IPC over stdio）
`stdout` 上でテキスト制御フレームとバイナリ結果データを混線させないため、全メッセージに固定長バイナリヘッダを付与する（`stderr` は構造化診断ログ専用とし、ホストが Redaction フィルタを通して取り込む）。

```text
+------------------+-------------------+----------------------------------+
| Magic (4 bytes)  | FrameType (1 byte)| Payload Length (4 bytes, BE u32) |
| b"CRNP"          | 0x01 = JSON-RPC   | N bytes                          |
|                  | 0x02 = Arrow IPC  |                                  |
+------------------+-------------------+----------------------------------+
| Payload (N bytes)                                                       |
|  - FrameType 0x01: UTF-8 JSON-RPC 2.0 Request / Response / Notification |
|  - FrameType 0x02: [request_id (16B UUID)] + [Arrow IPC Stream/Chunk]   |
+-------------------------------------------------------------------------+
```

- **制御・メタデータ (`0x01` JSON-RPC 2.0)**:
  - `plugin.handshake`: プロトコルバージョン、プラグイン機能宣言（`RelationalDriver` 等）、ヘルス状態。
  - `driver.connect` / `driver.disconnect` / `driver.ping`: 接続確立・診断。認証情報は必要最小限のスコープでのみ渡し、プロセス環境変数やログへの露出を禁じる。
  - `relational.introspect`: スキーマメタデータ取得。
  - `relational.execute`: SQL 実行開始。応答メタデータに `stream_id` とスキーマ要約を返し、実データバッチは `0x02` Arrow IPC フレームで連続ストリーミングする。
  - `driver.cancel`: 実行中 `request_id` のキャンセル通知。
- **データプレーン (`0x02` Arrow IPC)**:
  - プラグイン側が Arrow `RecordBatch` を IPC フォーマットへエンコードして送出し、ホスト側の `cairn-plugin-host` がそのまま `ArrowPageHandle` へ書き込むことで、JSON 変換コストを回避する。

### 4.2 信頼境界・障害隔離
- プラグインマニフェスト検証（許可されたバイナリパス・SHA-256 またはコード署名検証、Air-Gapped モード時は外部通信を伴うクラウドプラグイン起動をポリシー制御可能）。
- Sidecar クラッシュ時はコアアプリ（Tauri プロセス）へ波及させず、該当接続セッションのみ `CairnError::SidecarCrashed` として安全に回復・再起動オプションを提示する。

---

## 5. SQL 字句解析器 (SQL Lexical Analyzer / Lexer)

単なる `;` による `split(';')` は文字列リテラルやコメント内のセミコロンを誤分割し、Read-Only 検査や `PreExecutionPolicy` バイパスの原因となる。そのため `cairn-core` に専用の **ステートマシン型 SQL Lexer** を実装する。

### 5.1 対応構文要素
1. **単一引用符文字列 (`'...'`)**:
   - SQL 標準のエスケープ `''` の連続を正しく消費。
   - MySQL 系方言でのバックスラッシュエスケープ（`\'`, `\\`）のオプション対応。
2. **二重引用符識別子 (`"..."`)**:
   - PostgreSQL / SQLite / ANSI SQL の識別子（`""` エスケープ対応）。
3. **バッククォート識別子 (`` `...` ``)**:
   - MySQL / MariaDB / TiDB の識別子（```` `` ```` エスケープ対応）。
4. **行コメント (`-- ...`, `# ...`)**:
   - `--` は全 SQL 方言、`#` は MySQL / MariaDB / TiDB 方言で有効化。
5. **ネスト対応ブロックコメント (`/* ... */`)**:
   - PostgreSQL のネストされたブロックコメント（`/* outer /* inner */ outer */`）を深さカウンタで正確に処理する。
6. **PostgreSQL ドル引用符文字列 (`$$...$$`, `$tag$...$tag$`)**:
   - 任意の識別子タグ（`[A-Za-z_][A-Za-z0-9_]*` または空タグ `$$`）を開始時に記録し、一致する終端 `$tag$` が出現するまで内部の `;`, `'`, `--`, `/*` をすべてリテラル文字として扱う。PL/pgSQL 関数定義等の正確な文分割に不可欠。

### 5.2 Lexer の活用先
- **マルチステートメント安全分割**: トークン境界でのみ `;` を文区切りと判定し、各文のバイトオフセット範囲を返す。
- **ステートメント分類 (`StatementKind`)**: 先頭の実効キーワード（コメント・空白除外後）および `WITH` CTE 後の本体動詞から、`Read`（`SELECT`, `SHOW`, `EXPLAIN`, `DESCRIBE`, `PRAGMA` 読み取り等）、`Write`（`INSERT`, `UPDATE`, `DELETE`, `MERGE`）、`Ddl`（`CREATE`, `ALTER`, `DROP`, `TRUNCATE`）、`Transaction`（`BEGIN`, `COMMIT`, `ROLLBACK`）、`Unknown` に分類する。
- **`PreExecutionPolicy` 連携**: Read-Only モード時に `Read` 以外の `StatementKind` を実行前ブロックし、条件なし `DELETE`/`UPDATE`（`WHERE` キーワード欠如）や `DROP`/`TRUNCATE` を検出して確認または拒否する。

---

## 6. ローカル永続化 (`cairn-store`) と OS キーチェーン分離

### 6.1 責任分離原則
設定・履歴・キャッシュと機密クレデンシャルを物理的に分離する。

- **`cairn-store` (`rusqlite` with `bundled`)**:
  - 保存対象: 接続プロファイル（ホスト、ポート、DB 名、環境タグ、Read-Only 既定値、TLS 設定、SSH ホスト設定 — **パスワード・秘密鍵は含めない**）、スキーマキャッシュ（テーブル／カラム／型情報の TTL 付きローカルキャッシュ）、Redaction 済みクエリ履歴、アプリ設定（Air-Gapped フラグ等）。
  - 保存先 SQLite ファイルも `0600` / Owner ACL で保護し、WAL モードで高速読み書きする。
- **OS キーチェーン (`keyring` v3)**:
  - 保存対象: DB パスワード、API トークン、SSH 秘密鍵パスフレーズ／秘密鍵データ参照。
  - サービス名 `dev.cairn.desktop`（またはアプリ識別子）配下に、プロファイル UUID + クレデンシャル種別をキーとして格納する。
  - 認証情報はメモリ上でも `SecretString` として扱い、使用後は即時ドロップ・ゼロ化する。

---

## 7. SSH トンネリング (`russh >= 0.65`)

- Pure Rust 非同期 SSH クライアント **`russh >= 0.65`** を用い、外部 `ssh` コマンドや OpenSSL 依存なしにローカルポートフォワーディング（`127.0.0.1:0` のエフェメラルポートへバインドし、SSH チャネル `direct-tcpip` 経由でリモート DB へ転送）を構築する。
- 秘密鍵・パスフレーズ・SSH パスワードの取得はすべて `CredentialProvider`（DI フック）経由で行う。
- 初回接続時のホスト鍵フィンガープリント検証（`known_hosts` 相当の確認・保存を `cairn-store` で管理し、鍵不一致時は MITM 警告で接続を中断する）を実装する。
- 接続クローズ時またはエラー時にエフェメラルリスナーと SSH セッションタスクを確実にシャットダウンする。

---

## 8. セキュリティ境界設計

1. **TLS と暗号の純粋性 (`rustls`)**:
   - 全ネットワークドライバ・HTTPS 通信で `rustls` を使用し、`brotli` feature は無効、`openssl` クレートは `deny.toml` で完全排除。
2. **厳格な CSP (Content Security Policy)**:
   - `default-src 'self'` を基本とし、`script-src 'self'`（`'unsafe-inline'` / `'unsafe-eval'` 禁止）、`connect-src 'self' ipc: http://ipc.localhost` に制限し、外部オリジンへの任意フェッチや XSS 経路を遮断する。
3. **最小権限 Tauri v2 Capabilities**:
   - `apps/desktop/src-tauri/capabilities/` でウィンドウ単位にコマンドとプラグイン権限を最小化。Arbitrary Shell 実行や広域 FS アクセスを許可しない。
4. **Redaction パイプライン**:
   - 接続 URI パース時、エラー文字列整形時、ログ出力時（`tracing` カスタムレイヤー）、および `cairn-store` 履歴保存時に、正規表現および構造化フィールド単位で機密情報（`password=`, `://user:pass@`, `Bearer ...`, `SecretString`）を `[REDACTED]` へ置換する。
5. **Air-Gapped 完全オフラインモード**:
   - `AppSettings::air_gapped == true` の場合、プロセスレベルのネットワークポリシーガードが `tauri-plugin-updater` の初期化・更新確認を完全にスキップし、外部 HTTP クライアント呼び出しおよび外部通信を伴う機能を遮断する。
6. **署名検証付き自動アップデータ (`tauri-plugin-updater >= 2.14.1`)**:
   - `require_signed_version` に対応した構成とし、公開鍵による署名検証を通過しないアップデートアーティファクトの適用を一切許可しない。Air-Gapped モード時は動作自体を停止する。
7. **Zero Telemetry**:
   - テレメトリ SDK・クラッシュ送信・匿名利用統計エンドポイントをコードベース内に持たない。
