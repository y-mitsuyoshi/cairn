import type { Messages } from "./types";

export const ja: Messages = {
  "meta.title": "cairn — 20種類のDBに対応するネイティブデスクトップクライアント",
  "meta.description":
    "リレーショナル・分析・ドキュメント・キーバリューの20種類に対応する Apache-2.0 ネイティブ Rust 製デスクトップ DB クライアント。Windows・macOS・Linux 対応。",
  "a11y.skipToContent": "本文へスキップ",
  "a11y.primaryNav": "メインナビゲーション",
  "a11y.languageSelect": "言語を選択",
  "a11y.toggleTheme": "カラーテーマを切り替え",
  "a11y.switchToDark": "ダークテーマに切り替え",
  "a11y.switchToLight": "ライトテーマに切り替え",

  "nav.features": "機能",
  "nav.databases": "対応DB",
  "nav.security": "セキュリティ",
  "nav.downloads": "ダウンロード",
  "nav.github": "GitHub",

  "hero.eyebrow": "v{version} · Apache-2.0 · Windows · macOS · Linux",
  "hero.headline": "20種類のデータベースを、静かな一つのデスクトップで。",
  "hero.subtitle":
    "リレーショナル、分析、ドキュメント、キーバリューを横断するネイティブ Rust 製クライアント。Apache Arrow、テレメトリゼロ、明示的な本番保護ガードレールを備えています。",
  "hero.downloadFor": "{os} 版をダウンロード (.{format})",
  "hero.viewAllPlatforms": "全プラットフォーム",
  "hero.recommended": "推奨",
  "hero.versionLabel": "バージョン {version}",
  "hero.sizePending": "リリース時にインストーラを配信",
  "hero.copySha256": "SHA-256 をコピー",
  "hero.copied": "コピーしました",
  "hero.checksumsLink": "SHA256SUMS.txt",
  "hero.checksumsPending": "リリースチェックサムで検証可能",
  "hero.allPlatformsTitle": "すべてのプラットフォーム",
  "hero.platform.winExe": "Windows .exe",
  "hero.platform.winMsi": "Windows .msi",
  "hero.platform.macDmg": "macOS .dmg",
  "hero.platform.linuxDeb": "Linux .deb",
  "hero.platform.linuxAppImage": "Linux .AppImage",
  "hero.platform.checksums": "SHA256SUMS.txt",
  "hero.platform.winExeSub": "x64 NSIS · ユーザー単位",
  "hero.platform.winMsiSub": "x64 MSI · 法人配布向け",
  "hero.platform.macDmgSub": "Apple Silicon (arm64)",
  "hero.platform.linuxDebSub": "Debian / Ubuntu x64",
  "hero.platform.linuxAppImageSub": "ポータブル x64",
  "hero.platform.checksumsSub": "SHA-256 一覧",

  "preview.badgeProd": "本番環境",
  "preview.badgeReadOnly": "読み取り専用",
  "preview.schemaTitle": "public",
  "preview.explainTitle": "Visual EXPLAIN",
  "preview.explainNode": "Index Scan on orders_created_at_idx",
  "preview.explainMeta": "cost 0.42..18.60 · 推定 500 行",
  "preview.statusRows": "500 行 · 4.2 ms · Arrow IPC",
  "preview.statusEngine": "PostgreSQL 16 · TLS (rustls)",

  "features.eyebrow": "機能",
  "features.title": "日々のデータベース作業を、確実に。",
  "features.subtitle":
    "スキーマ確認、安全なレコード編集、SQL / NoSQL クエリを、アプリを切り替えず一つの作業空間で行えます。",
  "features.multiTab.title": "マルチDBタブと素早い切り替え",
  "features.multiTab.body":
    "20種類のエンジンをタブで並べて操作できます。環境カラータグ、お気に入り、フォルダ整理、内蔵 russh SSH トンネルに対応しています。",
  "features.stageEdit.title": "閲覧・編集・安全なステージング",
  "features.stageEdit.body":
    "Apache Arrow による仮想グリッドと縦型 Row Form で大量データを軽快に閲覧。インライン編集をステージングし、コミット前に SQL / JSON 差分を確認できます。",
  "features.queryExplain.title": "クエリ・実行計画・可視化",
  "features.queryExplain.body":
    "CodeMirror 6 の補完、ライブ診断、:param バインドに対応。Visual EXPLAIN ツリー、インタラクティブ ER 図、スキーマ・データ差分を一貫して確認できます。",
  "features.nosql.title": "NoSQL もネイティブに第一級対応",
  "features.nosql.body":
    "MongoDB の JSON ツリー・フラットテーブル・Aggregation、Redis / Valkey の安全な SCAN プレフィックスツリーと CLI、さらに DynamoDB・Elasticsearch・CouchDB・Memcached を扱えます。",
  "features.updates.title": "アプリ内アップデートとオフライン対応",
  "features.updates.body":
    "Ed25519 署名検証付きの控えめなアプリ内更新通知に対応。ワンクリックで通信を遮断する Air-Gapped オフラインモードにも切り替えられます。",
  "features.native.title": "軽量なネイティブ Rust コア",
  "features.native.body":
    "Pure Rust バックエンドと Apache Arrow バイナリ IPC ページングで低いメモリ使用量を維持。テレメトリゼロ、商用利用可能な Apache-2.0 ライセンスです。",

  "databases.eyebrow": "対応エンジン",
  "databases.title": "20種類のデータベースを、同じ操作感で。",
  "databases.subtitle":
    "ネイティブ Rust ドライバと、Cloud Spanner 用の分離 stdio サイドカーで構成されています。",
  "databases.group.relational": "リレーショナル SQL",
  "databases.group.analytical": "分析・分散データベース",
  "databases.group.document": "ドキュメント・検索",
  "databases.group.keyValue": "キーバリュー・キャッシュ",
  "databases.note.spanner":
    "Cloud Spanner は分離された JSON-RPC + Arrow IPC サイドカー経由で動作します。",
  "databases.note.redis":
    "Redis / Valkey のキー閲覧はカーソルベースの SCAN を強制し、自動的な KEYS * 実行を構造的に禁止しています。",

  "security.eyebrow": "セキュリティと検証",
  "security.title": "構造から検証できる設計。",
  "security.subtitle":
    "本番データベースや厳格な規制環境に接続するエンジニアのために設計されています。",
  "security.item.rustls.title": "Pure Rust rustls TLS 統一",
  "security.item.rustls.body":
    "すべての DB ドライバ、HTTP クライアント、SSH トンネルで rustls を採用し、OpenSSL に依存しません。",
  "security.item.keychain.title": "OS キーチェーンによる機密分離",
  "security.item.keychain.body":
    "パスワード・API トークン・SSH 鍵は Windows 資格情報マネージャー、macOS キーチェーン、Linux Secret Service に分離保存し、SQLite には書き込みません。",
  "security.item.guardrails.title": "本番 Read-Only と実行前ガード",
  "security.item.guardrails.body":
    "本番タグ接続では真の読み取り専用モードと PreExecutionPolicy による書き込み・破壊的 DDL の事前確認を強制します。",
  "security.item.offline.title": "テレメトリゼロと Air-Gapped MDM",
  "security.item.offline.body":
    "利用統計や外部ビーコンは一切ありません。ワンクリックの完全オフライン切替と、フェイルクローズな IT/MDM ポリシーファイルに対応します。",
  "security.verify.title": "ダウンロードの整合性を検証",
  "security.verify.subtitle":
    "実行前にインストーラの SHA-256 ハッシュを SHA256SUMS.txt と照合できます。",
  "security.verify.tabWindows": "Windows (PowerShell)",
  "security.verify.tabMacos": "macOS",
  "security.verify.tabLinux": "Linux",
  "security.verify.copyCommand": "コマンドをコピー",
  "security.verify.unsignedNote":
    "未署名の OSS ビルドでは、Windows SmartScreen で「詳細情報」→「実行」を選択してください。macOS では Applications へ配置後、xattr -cr /Applications/cairn.app を実行します。",

  "footer.license": "Apache-2.0",
  "footer.github": "GitHub",
  "footer.releaseNotes": "リリースノート",
  "footer.checksums": "SHA256SUMS.txt",
  "footer.codeSigningPolicy": "コード署名ポリシー",
  "footer.privacyPolicy": "プライバシーポリシー",
};
