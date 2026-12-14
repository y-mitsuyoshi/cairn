import type { Messages } from "./types";

export const es: Messages = {
  "meta.title": "cairn — Cliente de escritorio rápido para SQL y NoSQL",
  "meta.description":
    "Cliente de escritorio de código abierto (Apache-2.0) en Rust para PostgreSQL, MySQL, SQLite, MongoDB, Redis, Cloud Spanner y más motores SQL y NoSQL.",
  "a11y.skipToContent": "Ir al contenido principal",
  "a11y.primaryNav": "Navegación principal",
  "a11y.languageSelect": "Seleccionar idioma",
  "a11y.toggleTheme": "Cambiar tema de color",
  "a11y.switchToDark": "Cambiar a tema oscuro",
  "a11y.switchToLight": "Cambiar a tema claro",

  "nav.features": "Funciones",
  "nav.databases": "Motores",
  "nav.security": "Seguridad",
  "nav.downloads": "Descargar",
  "nav.github": "GitHub",

  "hero.eyebrow": "v{version} · Apache-2.0 · Código abierto",
  "hero.headline": "Un solo cliente rápido y seguro para todas tus bases de datos.",
  "hero.subtitle":
    "PostgreSQL, MySQL, SQLite, MongoDB, Redis, Cloud Spanner y más. Hecho en Rust, sin telemetría, seguro en producción.",
  "hero.downloadFor": "Descargar para {os} (.{format})",
  "hero.getFromMicrosoftStore": "Obtener en Microsoft Store",
  "hero.directDownloadExe": "Descarga directa .exe",
  "hero.directDownloadDmg": "Descargar .dmg directamente",
  "hero.viewAllPlatforms": "Todas las plataformas",
  "hero.homebrew.label": "Instalar con Homebrew",
  "hero.homebrew.copy": "Copiar",
  "hero.homebrew.copied": "Copiado",
  "hero.homebrew.macUnsignedTip":
    "Homebrew elimina automáticamente la cuarentena para abrir cairn al instante. Si descargas el .dmg directamente, arrastra cairn.app a Aplicaciones y ejecuta: xattr -dr com.apple.quarantine /Applications/cairn.app (o Ajustes del Sistema → Privacidad y seguridad → Abrir de todos modos).",
  "hero.macosInstall.tabHomebrew": "Homebrew",
  "hero.macosInstall.tabCurl": "curl (Sin Homebrew)",
  "hero.macosInstall.recommendedBadge": "Recomendado",
  "hero.macosInstall.homebrewNote":
    "Elimina la cuarentena automáticamente para abrir cairn al instante sin avisos.",
  "hero.macosInstall.curlNote":
    "Descarga, verifica SHA-256, instala en Aplicaciones y elimina la cuarentena (sin sudo).",
  "hero.macosInstall.inspectScript": "Ver install.sh",
  "hero.macosInstall.firstLaunchLink": "Guía de primer inicio (.dmg)",
  "dmgGuide.title": "Cómo abrir cairn desde .dmg en macOS",
  "dmgGuide.subtitle":
    "Como cairn es una compilación open-source gratuita sin notarización paga de Apple, macOS pausa las apps .dmg descargadas desde el navegador solo la primera vez.",
  "dmgGuide.step1Title": "1. Mueve cairn.app a Aplicaciones",
  "dmgGuide.step1Body":
    "Abre cairn-macos-arm64.dmg y arrastra cairn.app a tu carpeta Aplicaciones.",
  "dmgGuide.step2Title": "2. Permite el inicio una sola vez (elige una opción)",
  "dmgGuide.optionGuiLabel": "Sin Terminal (Ajustes del Sistema)",
  "dmgGuide.optionGuiBody":
    "Intenta abrir cairn una vez, luego abre Ajustes del Sistema → Privacidad y seguridad, baja y haz clic en Abrir de todos modos.",
  "dmgGuide.optionCliLabel": "O desde Terminal (1 comando)",
  "dmgGuide.footerNote":
    "Este paso es solo una vez; después cairn abrirá normalmente. Para evitarlo, usa Homebrew o el instalador curl.",
  "dmgGuide.close": "Cerrar",
  "hero.recommended": "Para tu sistema",
  "hero.versionLabel": "Versión {version}",
  "hero.sizePending": "Disponible al publicar",
  "hero.copySha256": "Copiar SHA-256",
  "hero.copied": "Copiado",
  "hero.checksumsLink": "SHA256SUMS.txt",
  "hero.checksumsPending": "Verificable con SHA256SUMS.txt",
  "hero.allPlatformsTitle": "Descargas",
  "hero.downloadsSubtitle": "Instaladores directos para Windows, macOS y Linux con sumas SHA-256.",
  "hero.platform.winStore": "Windows (Microsoft Store)",
  "hero.platform.winStoreSub": "Windows 10 / 11 · Firmado por Microsoft y actualizaciones automáticas",
  "hero.platform.winStoreAction": "Abrir Store",
  "hero.platform.winExe": "Instalador Windows (.exe)",
  "hero.platform.winMsi": "Windows Empresarial (.msi)",
  "hero.platform.macDmg": "macOS Apple Silicon (.dmg)",
  "hero.platform.linuxDeb": "Debian / Ubuntu (.deb)",
  "hero.platform.linuxAppImage": "Linux portátil (.AppImage)",
  "hero.platform.checksums": "SHA256SUMS.txt",
  "hero.platform.winExeSub": "x64 NSIS · Por usuario, sin UAC",
  "hero.platform.winMsiSub": "x64 MSI · Despliegue corporativo",
  "hero.platform.macDmgSub": "arm64 · macOS 12+",
  "hero.platform.linuxDebSub": "x64 · Ubuntu 22.04+ / Debian 12+",
  "hero.platform.linuxAppImageSub": "x64 · Binario único portátil",
  "hero.platform.checksumsSub": "Lista completa SHA-256",

  "preview.tabSql": "SQL y Tabla",
  "preview.tabEr": "Diagrama ER",
  "preview.tabNosql": "Document / KV",
  "preview.badgeProd": "PROD",
  "preview.badgeReadOnly": "SOLO LECTURA",
  "preview.schemaTitle": "public",
  "preview.explainTitle": "Plan EXPLAIN",
  "preview.explainNode": "Index Scan · orders_created_at_idx",
  "preview.explainMeta": "cost 0.42..18.60 · 500 filas",
  "preview.erSummary": "4 tablas · 3 claves foráneas · Arrastra, haz zoom y exporta SVG / Mermaid",
  "preview.nosqlScanNote": "Cursor SCAN (COUNT 100) · KEYS * automático deshabilitado",
  "preview.statusRows": "500 filas · 4.2 ms · Arrow IPC",
  "preview.statusEngine": "PostgreSQL 16 · rustls",

  "features.title": "Todo lo que usas a diario, sin peso extra.",
  "features.subtitle":
    "Explora esquemas, edita filas con seguridad, inspecciona planes y alterna entre SQL y NoSQL en una sola ventana.",
  "features.stageEdit.title": "Prepara cambios y revisa el diff SQL antes",
  "features.stageEdit.body":
    "Edita en la cuadrícula o en formulario vertical. Nada se envía hasta que revises el diff SQL o JSON exacto y confirmes en una transacción.",
  "features.stageEdit.badge": "Diff transaccional",
  "features.queryExplain.title": "Diagramas ER interactivos y EXPLAIN visual",
  "features.queryExplain.body":
    "Explora relaciones con notación pata de gallo arrastrable, exporta a SVG o Mermaid y detecta escaneos completos en Visual EXPLAIN.",
  "features.queryExplain.badge": "Esquema y plan",
  "features.cloudIam.title": "IAM nativo en la nube y Cloud Explorer",
  "features.cloudIam.body":
    "Descubre y conéctate en un clic a instancias gestionadas sin contraseñas estáticas. Compatible con AWS (~/.aws/config, AWS SSO y tokens IAM de RDS/Aurora), GCP (renovación automática de ADC y Cloud SQL IAM) y Azure (Microsoft Entra ID OAuth2 / Device Code), bloqueado estrictamente en modo Air-Gapped.",
  "features.cloudIam.badge": "Cloud IAM y Explorer",
  "features.gridInsights.title": "Cuadrícula de datos e insights",
  "features.gridInsights.body":
    "Salta por claves foráneas, transpone filas anchas, revisa registros con el inspector individual y consulta Sum/Avg/Min/Max en vivo o Result Set Diff. Usa Visual Query Builder, asistente de importación y generador de datos de prueba, gráficos rápidos y exportación a .xlsx o Markdown.",
  "features.schemaSql.title": "Schema Diff e inteligencia SQL",
  "features.schemaSql.body":
    "Compara esquemas para generar DDL de migración e inspecciona vistas, rutinas y triggers. Incluye diagnósticos SQL en tiempo real (Expand *, enlace :param, Ctrl+Click), Live Templates, búsqueda global y exportación nativa a .xlsx, Markdown, CSV o SQL.",
  "features.multiTab.title": "Flujo de consola, Notebook e historial local",
  "features.multiTab.body":
    "Ejecuta el alcance exacto con Smart Run, alterna Auto y Manual Tx, trabaja en modo Notebook y recupera cambios con Local History. Supervisa sesiones activas en el monitor de actividad entre pestañas multi-DB, túneles SSH y Cmd/Ctrl+K.",
  "features.nosql.title": "Herramientas reales para NoSQL",
  "features.nosql.body":
    "Alterna MongoDB entre árbol JSON y tabla plana, navega Redis/Valkey con SCAN seguro y consulta DynamoDB, Elasticsearch o CouchDB.",
  "features.updates.title": "Actualizaciones integradas y modo offline",
  "features.updates.body":
    "Recibe avisos discretos dentro de la app con verificación Ed25519, o corta todo tráfico externo en un clic con el modo Air-Gapped.",
  "features.aiByok.title": "Servidor MCP integrado e IA BYOK opcional",
  "features.aiByok.body":
    "Conecta Antigravity, Gemini, Claude, ChatGPT o cualquier cliente MCP estándar vía stdio o Streamable HTTP en 127.0.0.1 (solo lectura forzada por defecto, cero telemetría). Incluye además edición diff en línea BYOK opcional (Cmd/Ctrl+I), Index Advisor y Migration Review con controles de permiso (0 filas enviadas; claves en el llavero del sistema).",

  "databases.title": "SQL y NoSQL con controladores nativos en Rust.",
  "databases.subtitle":
    "Sin runtime de Java ni descargas de JDBC. Cloud Spanner corre en un sidecar aislado.",
  "databases.filterAll": "Todos",
  "databases.group.relational": "SQL relacional",
  "databases.group.analytical": "Analíticas",
  "databases.group.document": "Documentales y búsqueda",
  "databases.group.keyValue": "Clave-valor",
  "databases.note.spanner": "Cloud Spanner opera mediante un sidecar aislado por JSON-RPC + Arrow IPC.",
  "databases.note.redis": "Redis y Valkey usan siempre SCAN por cursor; KEYS * automático está bloqueado.",

  "security.title": "Pensado para producción desde el inicio.",
  "security.subtitle": "Evita escrituras accidentales y fugas de credenciales por diseño.",
  "security.item.rustls.title": "TLS puro en Rust (rustls)",
  "security.item.rustls.body":
    "Cada controlador, cliente HTTP y túnel SSH usa rustls sin depender de OpenSSL.",
  "security.item.keychain.title": "Solo llavero del sistema",
  "security.item.keychain.body":
    "Contraseñas, tokens y claves SSH viven en el llavero del sistema operativo, nunca en SQLite.",
  "security.item.guardrails.title": "Solo lectura real y confirmación previa",
  "security.item.guardrails.body":
    "Las conexiones de producción aplican sesiones de solo lectura reales y confirman cambios destructivos.",
  "security.item.offline.title": "Cero telemetría y MDM Air-Gapped",
  "security.item.offline.body":
    "Sin analítica ni balizas, modo sin conexión en un clic y políticas empresariales de solo lectura.",
  "security.verify.title": "Verificar SHA-256",
  "security.verify.subtitle": "Compara el archivo descargado contra SHA256SUMS.txt antes de abrirlo.",
  "security.verify.tabWindows": "Windows (PowerShell)",
  "security.verify.tabMacos": "macOS",
  "security.verify.tabLinux": "Linux",
  "security.verify.copyCommand": "Copiar",
  "security.verify.unsignedNote":
    "Compilaciones abiertas sin firma comercial: en Windows SmartScreen elige Más información -> Ejecutar de todas formas; en macOS ejecuta xattr -dr com.apple.quarantine /Applications/cairn.app.",

  "footer.license": "Apache-2.0",
  "footer.github": "GitHub",
  "footer.releaseNotes": "Versiones",
  "footer.checksums": "SHA256SUMS.txt",
  "footer.codeSigningPolicy": "Política de firma de código",
  "footer.privacyPolicy": "Política de privacidad",
  "footer.trademarks": "Marcas",
  "footer.trademarkNotice":
    "Todos los nombres de bases de datos, plataformas en la nube y proveedores de IA de terceros son marcas comerciales de sus respectivos propietarios. cairn es un proyecto independiente de código abierto Apache-2.0 y no está afiliado ni respaldado por ellos.",
};
