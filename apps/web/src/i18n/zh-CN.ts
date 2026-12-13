import type { Messages } from "./types";

export const zhCN: Messages = {
  "meta.title": "cairn — 支持 20 种数据库的原生桌面客户端",
  "meta.description":
    "开源原生 Rust 桌面数据库客户端，支持 20 种关系型、分析型、文档型和键值数据库。Apache-2.0 许可，支持 Windows、macOS 与 Linux。",
  "a11y.skipToContent": "跳至主要内容",
  "a11y.primaryNav": "主导航",
  "a11y.languageSelect": "选择语言",
  "a11y.toggleTheme": "切换色彩主题",
  "a11y.switchToDark": "切换到深色主题",
  "a11y.switchToLight": "切换到浅色主题",

  "nav.features": "功能",
  "nav.databases": "数据库",
  "nav.security": "安全",
  "nav.downloads": "下载",
  "nav.github": "GitHub",

  "hero.eyebrow": "v{version} · Apache-2.0 · Windows · macOS · Linux",
  "hero.headline": "一个沉静的桌面客户端，连接二十种数据库。",
  "hero.subtitle":
    "面向关系型、分析型、文档型与键值存储的原生 Rust 客户端，基于 Apache Arrow 构建，零遥测，并内置明确的生产环境防护。",
  "hero.downloadFor": "下载 {os} 版 (.{format})",
  "hero.viewAllPlatforms": "全部平台",
  "hero.recommended": "推荐",
  "hero.versionLabel": "版本 {version}",
  "hero.sizePending": "随发布版本提供安装包",
  "hero.copySha256": "复制 SHA-256",
  "hero.copied": "已复制",
  "hero.checksumsLink": "SHA256SUMS.txt",
  "hero.checksumsPending": "发布时附带校验文件",
  "hero.allPlatformsTitle": "全部平台",
  "hero.platform.winExe": "Windows .exe",
  "hero.platform.winMsi": "Windows .msi",
  "hero.platform.macDmg": "macOS .dmg",
  "hero.platform.linuxDeb": "Linux .deb",
  "hero.platform.linuxAppImage": "Linux .AppImage",
  "hero.platform.checksums": "SHA256SUMS.txt",
  "hero.platform.winExeSub": "x64 NSIS · 当前用户安装",
  "hero.platform.winMsiSub": "x64 MSI · 企业部署",
  "hero.platform.macDmgSub": "Apple Silicon (arm64)",
  "hero.platform.linuxDebSub": "Debian / Ubuntu x64",
  "hero.platform.linuxAppImageSub": "便携版 x64",
  "hero.platform.checksumsSub": "SHA-256 校验清单",

  "preview.badgeProd": "生产环境",
  "preview.badgeReadOnly": "只读",
  "preview.schemaTitle": "public",
  "preview.explainTitle": "可视化 EXPLAIN",
  "preview.explainNode": "Index Scan on orders_created_at_idx",
  "preview.explainMeta": "cost 0.42..18.60 · 预估 500 行",
  "preview.statusRows": "500 行 · 4.2 ms · Arrow IPC",
  "preview.statusEngine": "PostgreSQL 16 · TLS (rustls)",

  "features.eyebrow": "核心能力",
  "features.title": "为日常数据库工作而设计。",
  "features.subtitle":
    "在单一工作区内完成模式查看、安全记录编辑以及 SQL 与 NoSQL 查询，无需在多个工具间切换。",
  "features.multiTab.title": "多数据库标签页与快速切换",
  "features.multiTab.body":
    "同时打开 20 种引擎连接，支持环境颜色标签、收藏夹、文件夹分组与内置 russh SSH 隧道。",
  "features.stageEdit.title": "安全浏览、编辑与暂存变更",
  "features.stageEdit.body":
    "通过 Apache Arrow 虚拟表格或纵向行表单流畅浏览大结果集；内联修改会先暂存，提交前可预览事务 SQL 或 JSON 差异。",
  "features.queryExplain.title": "查询、执行计划与可视化",
  "features.queryExplain.body":
    "提供 CodeMirror 6 自动补全、实时诊断与 :param 参数绑定，支持可视化 EXPLAIN 树、交互式 ER 图以及结构和数据对比。",
  "features.nosql.title": "原生级 NoSQL 支持",
  "features.nosql.body":
    "支持 MongoDB 的 JSON 树、扁平表格和聚合管道；Redis / Valkey 强制使用安全的 SCAN 前缀树与 CLI，同时涵盖 DynamoDB、Elasticsearch、CouchDB 与 Memcached。",
  "features.updates.title": "内置更新通知与离线模式",
  "features.updates.body":
    "提供克制的应用内更新通知与 Ed25519 签名验证，也支持一键切换至 Air-Gapped 完全离线模式。",
  "features.native.title": "轻量原生 Rust 核心",
  "features.native.body":
    "纯 Rust 后端搭配 Apache Arrow 二进制 IPC 分页，零后台遥测，遵循 Apache-2.0 开源协议，适合个人与商业使用。",

  "databases.eyebrow": "支持引擎",
  "databases.title": "20 种数据库，一致的工作流。",
  "databases.subtitle":
    "直接编译于 Rust 的原生驱动，以及面向 Cloud Spanner 的独立 stdio Sidecar 进程。",
  "databases.group.relational": "关系型 SQL",
  "databases.group.analytical": "分析型与分布式",
  "databases.group.document": "文档型与检索",
  "databases.group.keyValue": "键值与缓存",
  "databases.note.spanner": "Cloud Spanner 通过隔离的 JSON-RPC + Arrow IPC Sidecar 运行。",
  "databases.note.redis":
    "Redis 与 Valkey 浏览强制采用基于游标的 SCAN，从结构上禁止自动执行 KEYS *。",

  "security.eyebrow": "安全与校验",
  "security.title": "从架构层面可验证。",
  "security.subtitle": "面向需要连接敏感生产环境与合规基础设施的工程师打造。",
  "security.item.rustls.title": "纯 Rust rustls TLS",
  "security.item.rustls.body":
    "所有数据库驱动、HTTP 客户端与 SSH 隧道统一使用 rustls，不依赖 OpenSSL。",
  "security.item.keychain.title": "操作系统钥匙串隔离凭据",
  "security.item.keychain.body":
    "密码、API 令牌与 SSH 密钥保存在 Windows 凭据管理器、macOS 钥匙串或 Linux Secret Service 中，绝不写入本地 SQLite。",
  "security.item.guardrails.title": "生产只读与执行前保护",
  "security.item.guardrails.body":
    "生产环境标签可强制开启真实只读连接，并在执行写入或破坏性 DDL 前通过 PreExecutionPolicy 要求显式确认。",
  "security.item.offline.title": "零遥测与 Air-Gapped MDM 策略",
  "security.item.offline.body":
    "不含任何统计上报或崩溃信标，支持一键离线隔离以及默认拒绝的只读企业 MDM 策略覆盖。",
  "security.verify.title": "校验安装包完整性",
  "security.verify.subtitle": "运行安装程序前，请将文件的 SHA-256 摘要与 SHA256SUMS.txt 对比。",
  "security.verify.tabWindows": "Windows (PowerShell)",
  "security.verify.tabMacos": "macOS",
  "security.verify.tabLinux": "Linux",
  "security.verify.copyCommand": "复制命令",
  "security.verify.unsignedNote":
    "未签名开源构建说明：Windows SmartScreen 请点击“更多信息”→“仍要运行”；macOS 拖入应用程序后请运行 xattr -cr /Applications/cairn.app。",

  "footer.license": "Apache-2.0",
  "footer.github": "GitHub",
  "footer.releaseNotes": "发布说明",
  "footer.checksums": "SHA256SUMS.txt",
  "footer.codeSigningPolicy": "代码签名政策",
  "footer.privacyPolicy": "隐私政策",
};
