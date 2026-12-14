import type { Messages } from "./types";

export const ja: Messages = {
  "meta.title": "cairn — SQL も NoSQL も、軽快に扱う DB クライアント",
  "meta.description":
    "PostgreSQL・MySQL・SQLite から MongoDB・Redis・Cloud Spanner まで。Rust 製の軽量・高セキュリティなオープンソース（Apache-2.0）DB クライアント。Windows・macOS・Linux 対応。",
  "a11y.skipToContent": "本文へスキップ",
  "a11y.primaryNav": "メインナビゲーション",
  "a11y.languageSelect": "言語を選択",
  "a11y.toggleTheme": "カラーテーマを切り替え",
  "a11y.switchToDark": "ダークモードにする",
  "a11y.switchToLight": "ライトモードにする",

  "nav.features": "機能",
  "nav.databases": "対応DB",
  "nav.security": "安全性",
  "nav.downloads": "ダウンロード",
  "nav.github": "GitHub",

  "hero.eyebrow": "v{version} · Apache-2.0 · OSS",
  "hero.headline": "SQL も NoSQL も、ひとつの軽快なアプリで。",
  "hero.subtitle":
    "PostgreSQL・MySQL・SQLite から MongoDB・Redis・Cloud Spanner まで。Rust 製で起動が速く、本番の誤操作を防ぐ設計です。",
  "hero.downloadFor": "{os} 版をダウンロード (.{format})",
  "hero.getFromMicrosoftStore": "Microsoft Store から入手",
  "hero.directDownloadExe": "直接 .exe を落とす",
  "hero.directDownloadDmg": ".dmg を直接ダウンロード",
  "hero.viewAllPlatforms": "他のOS・形式を見る",
  "hero.homebrew.label": "Homebrew で入れる",
  "hero.homebrew.copy": "コピー",
  "hero.homebrew.copied": "コピー済み",
  "hero.homebrew.macUnsignedTip":
    "Homebrew 経由なら検疫属性を自動解除するためそのまま起動できます。.dmg を直接ダウンロードした場合は Applications へ移動後、xattr -dr com.apple.quarantine /Applications/cairn.app を 1 回実行するか「システム設定 → プライバシーとセキュリティ → このまま開く」を選んでください。",
  "hero.macosInstall.tabHomebrew": "Homebrew",
  "hero.macosInstall.tabCurl": "curl（Homebrew 不要）",
  "hero.macosInstall.recommendedBadge": "おすすめ",
  "hero.macosInstall.homebrewNote":
    "検疫属性を自動解除するため、インストール後そのまま警告なしで起動できます。",
  "hero.macosInstall.curlNote":
    "SHA-256 検証・Applications への配置・検疫解除まで 1 コマンドで完了（sudo 不要）。",
  "hero.macosInstall.inspectScript": "install.sh を確認",
  "hero.macosInstall.firstLaunchLink": ".dmg 初回起動ガイド",
  "dmgGuide.title": "macOS での .dmg 初回起動ガイド",
  "dmgGuide.subtitle":
    "cairn は無料のオープンソースビルド（Apple 有料公証なし）のため、ブラウザから直接落とした .dmg は初回のみ macOS が起動を保留します。",
  "dmgGuide.step1Title": "1. cairn.app を Applications へ移動",
  "dmgGuide.step1Body":
    "ダウンロードした cairn-macos-arm64.dmg を開き、cairn.app を Applications フォルダへドラッグします。",
  "dmgGuide.step2Title": "2. 初回のみ起動を許可（どちらか一方）",
  "dmgGuide.optionGuiLabel": "設定画面から許可（ターミナル不要）",
  "dmgGuide.optionGuiBody":
    "cairn を 1 回開こうとしたあと、「システム設定 → プライバシーとセキュリティ」の下部にある「このまま開く」をクリックします。",
  "dmgGuide.optionCliLabel": "またはターミナルで 1 コマンド",
  "dmgGuide.footerNote":
    "この操作は初回のみです。次回からは普通に起動します。この手順を省きたい場合は Homebrew または curl インストーラをご利用ください。",
  "dmgGuide.close": "閉じる",
  "hero.recommended": "お使いのOS向け",
  "hero.versionLabel": "バージョン {version}",
  "hero.sizePending": "リリース時に配信",
  "hero.copySha256": "SHA-256 をコピー",
  "hero.copied": "コピー済み",
  "hero.checksumsLink": "SHA256SUMS.txt",
  "hero.checksumsPending": "SHA256SUMS.txt で検証できます",
  "hero.allPlatformsTitle": "ダウンロード",
  "hero.downloadsSubtitle": "Windows・macOS・Linux 向けインストーラと SHA-256 チェックサム。",
  "hero.platform.winStore": "Windows（Microsoft Store）",
  "hero.platform.winStoreSub": "Windows 10 / 11 · Microsoft 署名済み・自動更新対応",
  "hero.platform.winStoreAction": "Store を開く",
  "hero.platform.winExe": "Windows インストーラ (.exe)",
  "hero.platform.winMsi": "Windows 法人配布向け (.msi)",
  "hero.platform.macDmg": "macOS Apple Silicon (.dmg)",
  "hero.platform.linuxDeb": "Debian / Ubuntu (.deb)",
  "hero.platform.linuxAppImage": "Linux ポータブル (.AppImage)",
  "hero.platform.checksums": "SHA256SUMS.txt",
  "hero.platform.winExeSub": "x64 NSIS · 管理者権限不要",
  "hero.platform.winMsiSub": "x64 MSI · 一括配布向け",
  "hero.platform.macDmgSub": "arm64 · macOS 12 以降",
  "hero.platform.linuxDebSub": "x64 · Ubuntu 22.04+ / Debian 12+",
  "hero.platform.linuxAppImageSub": "x64 · インストール不要",
  "hero.platform.checksumsSub": "全ファイルの SHA-256 一覧",

  "preview.tabSql": "SQL・グリッド",
  "preview.tabEr": "ER 図",
  "preview.tabNosql": "Document / KV",
  "preview.badgeProd": "本番",
  "preview.badgeReadOnly": "読み取り専用",
  "preview.schemaTitle": "public",
  "preview.explainTitle": "実行計画 (EXPLAIN)",
  "preview.explainNode": "Index Scan · orders_created_at_idx",
  "preview.explainMeta": "cost 0.42..18.60 · 500行",
  "preview.erSummary": "4テーブル · 外部キー3件 · ドラッグ配置・SVG / Mermaid 出力",
  "preview.nosqlScanNote": "カーソル SCAN (COUNT 100) · KEYS * 自動実行は無効",
  "preview.statusRows": "500行 · 4.2 ms · Arrow IPC",
  "preview.statusEngine": "PostgreSQL 16 · rustls",

  "features.title": "毎日のDB作業で、欲しかった機能だけ。",
  "features.subtitle":
    "テーブル確認、安全なデータ編集、実行計画や ER 図、NoSQL 操作まで1つのウィンドウで完結します。",
  "features.stageEdit.title": "編集内容はコミット前にSQL差分で確認",
  "features.stageEdit.body":
    "グリッドや縦型フォームでの編集はローカルに一時保持。発行される SQL / JSON の差分を目視確認してから1トランザクションで反映します。",
  "features.stageEdit.badge": "安全な編集",
  "features.queryExplain.title": "動かせる ER 図と、見やすい実行計画",
  "features.queryExplain.body":
    "テーブル間の外部キー関係をドラッグ可能な ER 図で一覧でき、SVG や Mermaid でも出力可能。EXPLAIN のフルスキャン警告もすぐ分かります。",
  "features.queryExplain.badge": "可視化",
  "features.cloudIam.title": "クラウドネイティブ IAM 認証と Cloud Explorer",
  "features.cloudIam.body":
    "固定パスワードなしでクラウド上の DB インスタンスを一覧検出し、ワンクリックで接続。AWS（~/.aws/config・AWS SSO・RDS/Aurora IAM トークン）、GCP（ADC 自動更新・Cloud SQL IAM）、Azure（Microsoft Entra ID OAuth2 / Device Code）に対応し、Air-Gapped モードでは外部通信を厳格に遮断します。",
  "features.cloudIam.badge": "Cloud IAM & Explorer",
  "features.gridInsights.title": "データグリッドと即席インサイト",
  "features.gridInsights.body":
    "外部キーのワンクリックジャンプ、縦横転置（Transpose）、単一レコードインスペクタ、選択範囲の Sum/Avg/Min/Max 集計や結果セット差分比較に対応。Visual Query Builder、インポートウィザード＆テストデータ生成、即席グラフ描画、.xlsx / Markdown 出力も備えます。",
  "features.schemaSql.title": "スキーマ差分と SQL インテリジェンス",
  "features.schemaSql.body":
    "環境間のスキーマ比較からマイグレーション DDL を生成し、View・Routine・Trigger も一覧確認。Expand * や :param バインドのリアルタイム診断、Live Templates、DB 横断検索、ネイティブ .xlsx / Markdown / CSV / SQL 出力に対応します。",
  "features.multiTab.title": "高機能コンソール・Notebook・ローカル履歴",
  "features.multiTab.body":
    "実行範囲を賢く選ぶ Smart Run、自動／手動トランザクション、Jupyter 風の Notebook モード、Local History を搭載。セッション稼働モニタ（Session Activity Monitor）で実行中クエリを確認しつつ、色タグ付き複数DBタブ・内蔵 SSH トンネル・Cmd/Ctrl+K で軽快に作業できます。",
  "features.nosql.title": "NoSQL もそのまま扱いやすく",
  "features.nosql.body":
    "MongoDB のツリー／表切り替え、Redis / Valkey の安全な SCAN 階層ブラウザと CLI、DynamoDB・Elasticsearch・CouchDB にも対応。",
  "features.updates.title": "アプリ内アップデートと完全オフライン",
  "features.updates.body":
    "新バージョンが出るとアプリ内で控えめに通知。通信を一切遮断する Air-Gapped モードにもワンクリックで切り替えられます。",
  "features.aiByok.title": "内蔵 MCP サーバーと権限ガード付き BYOK AI",
  "features.aiByok.body":
    "Antigravity・Gemini・Claude・ChatGPT など標準 MCP クライアントに stdio および 127.0.0.1 Streamable HTTP で接続（既定で読み取り専用を強制・テレメトリゼロ）。任意の BYOK インライン差分編集（Cmd/Ctrl+I）、Index Advisor、Migration Review も権限ガード付きで利用でき、送信はスキーマ構造のみ（データ行は 0 件送信）、キーは OS キーチェーンに保存されます。",

  "databases.title": "SQL から NoSQL まで、ネイティブ駆動。",
  "databases.subtitle":
    "Java ランタイムや JDBC ドライバの追加導入は不要。Cloud Spanner は独立サイドカーで動作します。",
  "databases.filterAll": "すべて",
  "databases.group.relational": "リレーショナル SQL",
  "databases.group.analytical": "分析・分散",
  "databases.group.document": "ドキュメント・検索",
  "databases.group.keyValue": "キーバリュー",
  "databases.note.spanner": "Cloud Spanner は分離された JSON-RPC + Arrow IPC サイドカーで動作します。",
  "databases.note.redis": "Redis / Valkey はカーソル SCAN を強制し、KEYS * の自動実行を防ぎます。",

  "security.title": "本番DBにつなぐための安全設計。",
  "security.subtitle": "誤操作と認証情報漏えいを、設定任せにせず仕組みで防ぎます。",
  "security.item.rustls.title": "Pure Rust の rustls TLS",
  "security.item.rustls.body":
    "全ドライバ・HTTP 通信・SSH トンネルで rustls を採用し、OpenSSL へ依存しません。",
  "security.item.keychain.title": "秘密情報は OS キーチェーン専用",
  "security.item.keychain.body":
    "パスワード・API トークン・SSH 鍵は OS 標準のキーチェーンにのみ保存し、ローカル SQLite には書きません。",
  "security.item.guardrails.title": "本番 Read-Only と実行前確認",
  "security.item.guardrails.body":
    "本番接続では DB セッション自体を読み取り専用にし、更新や破壊的 DDL の前に必ず確認を挟みます。",
  "security.item.offline.title": "テレメトリゼロ & Air-Gapped",
  "security.item.offline.body":
    "利用統計や外部送信は一切なし。ワンクリックの完全オフライン化と企業向け MDM ポリシーに対応します。",
  "security.verify.title": "ダウンロード後の SHA-256 検証",
  "security.verify.subtitle": "実行前にインストーラのハッシュ値を SHA256SUMS.txt と照合できます。",
  "security.verify.tabWindows": "Windows (PowerShell)",
  "security.verify.tabMacos": "macOS",
  "security.verify.tabLinux": "Linux",
  "security.verify.copyCommand": "コピー",
  "security.verify.unsignedNote":
    "未署名 OSS ビルドでは Windows SmartScreen で「詳細情報」→「実行」、macOS では Applications 移動後に xattr -dr com.apple.quarantine /Applications/cairn.app を実行してください。",

  "footer.license": "Apache-2.0",
  "footer.github": "GitHub",
  "footer.releaseNotes": "リリース一覧",
  "footer.checksums": "SHA256SUMS.txt",
  "footer.codeSigningPolicy": "コード署名ポリシー",
  "footer.privacyPolicy": "プライバシーポリシー",
  "footer.trademarks": "商標について",
  "footer.trademarkNotice":
    "記載されている各データベース・クラウド・AI プロバイダの名称は各社の商標または登録商標です。cairn は独立した Apache-2.0 オープンソースプロジェクトであり、これら各社と提携・承認関係にはありません。",
};
