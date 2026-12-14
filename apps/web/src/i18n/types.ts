export type Locale = "en" | "ja" | "zh-CN" | "es";

export interface Messages {
  // Document / Accessibility
  readonly "meta.title": string;
  readonly "meta.description": string;
  readonly "a11y.skipToContent": string;
  readonly "a11y.primaryNav": string;
  readonly "a11y.languageSelect": string;
  readonly "a11y.toggleTheme": string;
  readonly "a11y.switchToDark": string;
  readonly "a11y.switchToLight": string;

  // Navigation
  readonly "nav.features": string;
  readonly "nav.databases": string;
  readonly "nav.security": string;
  readonly "nav.downloads": string;
  readonly "nav.github": string;

  // Hero & Instant Download
  readonly "hero.eyebrow": string;
  readonly "hero.headline": string;
  readonly "hero.subtitle": string;
  readonly "hero.downloadFor": string;
  readonly "hero.getFromMicrosoftStore": string;
  readonly "hero.directDownloadExe": string;
  readonly "hero.directDownloadDmg": string;
  readonly "hero.viewAllPlatforms": string;
  readonly "hero.homebrew.label": string;
  readonly "hero.homebrew.copy": string;
  readonly "hero.homebrew.copied": string;
  readonly "hero.homebrew.macUnsignedTip": string;
  readonly "hero.macosInstall.tabHomebrew": string;
  readonly "hero.macosInstall.tabCurl": string;
  readonly "hero.macosInstall.recommendedBadge": string;
  readonly "hero.macosInstall.homebrewNote": string;
  readonly "hero.macosInstall.curlNote": string;
  readonly "hero.macosInstall.inspectScript": string;
  readonly "hero.macosInstall.firstLaunchLink": string;
  readonly "dmgGuide.title": string;
  readonly "dmgGuide.subtitle": string;
  readonly "dmgGuide.step1Title": string;
  readonly "dmgGuide.step1Body": string;
  readonly "dmgGuide.step2Title": string;
  readonly "dmgGuide.optionGuiLabel": string;
  readonly "dmgGuide.optionGuiBody": string;
  readonly "dmgGuide.optionCliLabel": string;
  readonly "dmgGuide.footerNote": string;
  readonly "dmgGuide.close": string;
  readonly "hero.recommended": string;
  readonly "hero.versionLabel": string;
  readonly "hero.sizePending": string;
  readonly "hero.copySha256": string;
  readonly "hero.copied": string;
  readonly "hero.checksumsLink": string;
  readonly "hero.checksumsPending": string;
  readonly "hero.allPlatformsTitle": string;
  readonly "hero.downloadsSubtitle": string;
  readonly "hero.platform.winStore": string;
  readonly "hero.platform.winStoreSub": string;
  readonly "hero.platform.winStoreAction": string;
  readonly "hero.platform.winExe": string;
  readonly "hero.platform.winMsi": string;
  readonly "hero.platform.macDmg": string;
  readonly "hero.platform.linuxDeb": string;
  readonly "hero.platform.linuxAppImage": string;
  readonly "hero.platform.checksums": string;
  readonly "hero.platform.winExeSub": string;
  readonly "hero.platform.winMsiSub": string;
  readonly "hero.platform.macDmgSub": string;
  readonly "hero.platform.linuxDebSub": string;
  readonly "hero.platform.linuxAppImageSub": string;
  readonly "hero.platform.checksumsSub": string;

  // Interactive Workspace Showcase
  readonly "preview.tabSql": string;
  readonly "preview.tabEr": string;
  readonly "preview.tabNosql": string;
  readonly "preview.badgeProd": string;
  readonly "preview.badgeReadOnly": string;
  readonly "preview.schemaTitle": string;
  readonly "preview.explainTitle": string;
  readonly "preview.explainNode": string;
  readonly "preview.explainMeta": string;
  readonly "preview.erSummary": string;
  readonly "preview.nosqlScanNote": string;
  readonly "preview.statusRows": string;
  readonly "preview.statusEngine": string;

  // Features (Bento)
  readonly "features.title": string;
  readonly "features.subtitle": string;
  readonly "features.stageEdit.title": string;
  readonly "features.stageEdit.body": string;
  readonly "features.stageEdit.badge": string;
  readonly "features.queryExplain.title": string;
  readonly "features.queryExplain.body": string;
  readonly "features.queryExplain.badge": string;
  readonly "features.cloudIam.title": string;
  readonly "features.cloudIam.body": string;
  readonly "features.cloudIam.badge": string;
  readonly "features.gridInsights.title": string;
  readonly "features.gridInsights.body": string;
  readonly "features.schemaSql.title": string;
  readonly "features.schemaSql.body": string;
  readonly "features.multiTab.title": string;
  readonly "features.multiTab.body": string;
  readonly "features.nosql.title": string;
  readonly "features.nosql.body": string;
  readonly "features.updates.title": string;
  readonly "features.updates.body": string;
  readonly "features.aiByok.title": string;
  readonly "features.aiByok.body": string;

  // Supported Databases (dynamic engine catalog + filter)
  readonly "databases.title": string;
  readonly "databases.subtitle": string;
  readonly "databases.filterAll": string;
  readonly "databases.group.relational": string;
  readonly "databases.group.analytical": string;
  readonly "databases.group.document": string;
  readonly "databases.group.keyValue": string;
  readonly "databases.note.spanner": string;
  readonly "databases.note.redis": string;

  // Security & Verification
  readonly "security.title": string;
  readonly "security.subtitle": string;
  readonly "security.item.rustls.title": string;
  readonly "security.item.rustls.body": string;
  readonly "security.item.keychain.title": string;
  readonly "security.item.keychain.body": string;
  readonly "security.item.guardrails.title": string;
  readonly "security.item.guardrails.body": string;
  readonly "security.item.offline.title": string;
  readonly "security.item.offline.body": string;
  readonly "security.verify.title": string;
  readonly "security.verify.subtitle": string;
  readonly "security.verify.tabWindows": string;
  readonly "security.verify.tabMacos": string;
  readonly "security.verify.tabLinux": string;
  readonly "security.verify.copyCommand": string;
  readonly "security.verify.unsignedNote": string;

  // Footer
  readonly "footer.license": string;
  readonly "footer.github": string;
  readonly "footer.releaseNotes": string;
  readonly "footer.checksums": string;
  readonly "footer.codeSigningPolicy": string;
  readonly "footer.privacyPolicy": string;
  readonly "footer.trademarks": string;
  readonly "footer.trademarkNotice": string;
}

export type MessageKey = keyof Messages;
