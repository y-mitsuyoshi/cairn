import type { Messages } from "./types";

export const es: Messages = {
  "meta.title": "cairn — Cliente de escritorio nativo para 20 bases de datos",
  "meta.description":
    "Cliente de escritorio nativo en Rust y código abierto para 20 bases de datos relacionales, analíticas, documentales y clave-valor. Apache-2.0 para Windows, macOS y Linux.",
  "a11y.skipToContent": "Saltar al contenido principal",
  "a11y.primaryNav": "Navegación principal",
  "a11y.languageSelect": "Seleccionar idioma",
  "a11y.toggleTheme": "Cambiar tema de color",
  "a11y.switchToDark": "Cambiar a tema oscuro",
  "a11y.switchToLight": "Cambiar a tema claro",

  "nav.features": "Funciones",
  "nav.databases": "Bases de datos",
  "nav.security": "Seguridad",
  "nav.downloads": "Descargas",
  "nav.github": "GitHub",

  "hero.eyebrow": "v{version} · Apache-2.0 · Windows · macOS · Linux",
  "hero.headline": "Un cliente de escritorio sereno para veinte bases de datos.",
  "hero.subtitle":
    "Cliente nativo en Rust para motores relacionales, analíticos, documentales y clave-valor, construido con Apache Arrow, cero telemetría y protecciones claras para producción.",
  "hero.downloadFor": "Descargar para {os} (.{format})",
  "hero.viewAllPlatforms": "Todas las plataformas",
  "hero.recommended": "Recomendado",
  "hero.versionLabel": "Versión {version}",
  "hero.sizePending": "Instalador disponible al publicar",
  "hero.copySha256": "Copiar SHA-256",
  "hero.copied": "Copiado",
  "hero.checksumsLink": "SHA256SUMS.txt",
  "hero.checksumsPending": "Publicado junto con los hashes de versión",
  "hero.allPlatformsTitle": "Todas las plataformas",
  "hero.platform.winExe": "Windows .exe",
  "hero.platform.winMsi": "Windows .msi",
  "hero.platform.macDmg": "macOS .dmg",
  "hero.platform.linuxDeb": "Linux .deb",
  "hero.platform.linuxAppImage": "Linux .AppImage",
  "hero.platform.checksums": "SHA256SUMS.txt",
  "hero.platform.winExeSub": "x64 NSIS · Por usuario",
  "hero.platform.winMsiSub": "x64 MSI · Empresarial",
  "hero.platform.macDmgSub": "Apple Silicon (arm64)",
  "hero.platform.linuxDebSub": "Debian / Ubuntu x64",
  "hero.platform.linuxAppImageSub": "Portable x64",
  "hero.platform.checksumsSub": "Manifiesto SHA-256",

  "preview.badgeProd": "PRODUCCIÓN",
  "preview.badgeReadOnly": "SOLO LECTURA",
  "preview.schemaTitle": "public",
  "preview.explainTitle": "EXPLAIN visual",
  "preview.explainNode": "Index Scan on orders_created_at_idx",
  "preview.explainMeta": "cost 0.42..18.60 · est. 500 filas",
  "preview.statusRows": "500 filas · 4.2 ms · Arrow IPC",
  "preview.statusEngine": "PostgreSQL 16 · TLS (rustls)",

  "features.eyebrow": "Capacidades",
  "features.title": "Pensado para el trabajo diario con datos.",
  "features.subtitle":
    "Herramientas precisas para inspeccionar esquemas, editar registros con control y consultar SQL y NoSQL sin cambiar de aplicación.",
  "features.multiTab.title": "Pestañas multi-base y cambio rápido",
  "features.multiTab.body":
    "Trabaja con hasta 20 motores en paralelo usando etiquetas de color por entorno, favoritos, carpetas y túneles SSH russh integrados.",
  "features.stageEdit.title": "Explora, edita y prepara cambios con control",
  "features.stageEdit.body":
    "Desplázate con fluidez por tablas virtuales Apache Arrow o formularios verticales, agrupa ediciones en línea y revisa el diff transaccional SQL o JSON antes de confirmar.",
  "features.queryExplain.title": "Consulta, analiza planes y visualiza",
  "features.queryExplain.body":
    "Escribe SQL con autocompletado de CodeMirror 6, diagnósticos en vivo y parámetros :param. Inspecciona árboles Visual EXPLAIN, diagramas ER interactivos y diffs de esquema o datos.",
  "features.nosql.title": "NoSQL como ciudadano de primera clase",
  "features.nosql.body":
    "Trabaja con MongoDB mediante árbol JSON, tabla aplanada y agregaciones; navega Redis y Valkey con prefijos SCAN seguros y CLI, además de DynamoDB, Elasticsearch, CouchDB y Memcached.",
  "features.updates.title": "Actualizaciones integradas y modo sin conexión",
  "features.updates.body":
    "Recibe avisos discretos de actualización en la aplicación con verificación de firma Ed25519, o activa el modo Air-Gapped sin red con un clic.",
  "features.native.title": "Núcleo nativo ligero en Rust",
  "features.native.body":
    "Backend puro en Rust con paginación binaria Apache Arrow IPC y cero telemetría en segundo plano. Licencia Apache-2.0 para uso personal y comercial.",

  "databases.eyebrow": "Motores compatibles",
  "databases.title": "20 bases de datos, un mismo flujo.",
  "databases.subtitle":
    "Controladores nativos compilados en Rust y un sidecar stdio aislado para Cloud Spanner.",
  "databases.group.relational": "SQL relacional",
  "databases.group.analytical": "Analíticas y distribuidas",
  "databases.group.document": "Documentales y búsqueda",
  "databases.group.keyValue": "Clave-valor y caché",
  "databases.note.spanner":
    "Cloud Spanner opera mediante un sidecar aislado por JSON-RPC + Arrow IPC.",
  "databases.note.redis":
    "La navegación en Redis y Valkey exige SCAN por cursor; KEYS * automático está prohibido por diseño.",

  "security.eyebrow": "Seguridad y verificación",
  "security.title": "Verificable por diseño.",
  "security.subtitle":
    "Construido para equipos de ingeniería que operan sistemas de producción sensibles y entornos regulados.",
  "security.item.rustls.title": "TLS puro en Rust con rustls",
  "security.item.rustls.body":
    "Todos los controladores de bases de datos, clientes HTTP y túneles SSH usan rustls sin dependencia de OpenSSL.",
  "security.item.keychain.title": "Secretos aislados en el llavero del sistema",
  "security.item.keychain.body":
    "Contraseñas, tokens API y claves SSH se guardan en Windows Credential Manager, macOS Keychain o Linux Secret Service — nunca en SQLite local.",
  "security.item.guardrails.title": "Solo lectura y barreras en producción",
  "security.item.guardrails.body":
    "Las etiquetas de producción aplican modo de solo lectura real y confirmación PreExecutionPolicy antes de escrituras o DDL destructivos.",
  "security.item.offline.title": "Cero telemetría y políticas MDM Air-Gapped",
  "security.item.offline.body":
    "Sin analítica ni balizas de error, modo sin conexión Air-Gapped en un clic y archivos de política empresarial de solo lectura con fallo cerrado.",
  "security.verify.title": "Verifica tu descarga",
  "security.verify.subtitle":
    "Compara el resumen SHA-256 del instalador con SHA256SUMS.txt antes de ejecutarlo.",
  "security.verify.tabWindows": "Windows (PowerShell)",
  "security.verify.tabMacos": "macOS",
  "security.verify.tabLinux": "Linux",
  "security.verify.copyCommand": "Copiar comando",
  "security.verify.unsignedNote":
    "Compilaciones abiertas sin firma comercial: en Windows SmartScreen elige Más información -> Ejecutar de todas formas; en macOS ejecuta xattr -cr /Applications/cairn.app tras moverlo a Aplicaciones.",

  "footer.license": "Apache-2.0",
  "footer.github": "GitHub",
  "footer.releaseNotes": "Notas de versión",
  "footer.checksums": "SHA256SUMS.txt",
  "footer.codeSigningPolicy": "Política de firma de código",
  "footer.privacyPolicy": "Política de privacidad",
};
