#!/usr/bin/env bash
# Validate a cairn release directory, upload allowlisted installers & manifests to
# Cloudflare R2, and deploy the apps/web Cloudflare Worker (LP + instant download + updater).
#
# Usage:
#   ./scripts/publish-cloudflare-release.sh --release-dir ./release-stage
#   ./scripts/publish-cloudflare-release.sh --release-dir ./release-stage --bucket cairn-releases --channel stable
#   ./scripts/publish-cloudflare-release.sh --release-dir ./release-stage --dry-run

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

RELEASE_DIR=""
BUCKET="${CAIRN_R2_BUCKET:-cairn-releases}"
CHANNEL="stable"
SKIP_DEPLOY=0
SYNC_PUBLIC_FALLBACK=0
DRY_RUN=0

usage() {
  cat <<'EOF'
Usage: publish-cloudflare-release.sh --release-dir <dir> [options]

Options:
  --release-dir <dir>     Directory containing SHA256SUMS.txt, downloads.json,
                          installers, and optional latest.json / .sig bundles.
  --bucket <name>         Cloudflare R2 bucket name (default: cairn-releases or $CAIRN_R2_BUCKET).
  --channel <stable|beta> Release channel prefix in R2 (stable -> latest/, beta -> beta/).
  --sync-public-fallback  Copy downloads.json & SHA256SUMS.txt into apps/web/public/
                          before building and deploying apps/web (stable channel only).
  --skip-deploy           Upload assets to R2 only; skip building/deploying apps/web.
  --dry-run               Validate release files and print wrangler commands without uploading.
  -h, --help              Show this help message.
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --release-dir)
      [[ $# -ge 2 ]] || { echo "Error: --release-dir requires a value" >&2; exit 2; }
      RELEASE_DIR="$2"
      shift 2
      ;;
    --bucket)
      [[ $# -ge 2 ]] || { echo "Error: --bucket requires a value" >&2; exit 2; }
      BUCKET="$2"
      shift 2
      ;;
    --channel)
      [[ $# -ge 2 ]] || { echo "Error: --channel requires a value" >&2; exit 2; }
      CHANNEL="$2"
      shift 2
      ;;
    --sync-public-fallback)
      SYNC_PUBLIC_FALLBACK=1
      shift
      ;;
    --skip-deploy)
      SKIP_DEPLOY=1
      shift
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Error: unknown argument '$1'" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ -z "${RELEASE_DIR}" ]]; then
  echo "Error: --release-dir is required." >&2
  usage >&2
  exit 2
fi

if [[ ! -d "${RELEASE_DIR}" ]]; then
  echo "Error: release directory not found: ${RELEASE_DIR}" >&2
  exit 1
fi

case "${CHANNEL}" in
  stable) R2_PREFIX="latest" ;;
  beta)   R2_PREFIX="beta" ;;
  *)
    echo "Error: invalid --channel '${CHANNEL}' (expected 'stable' or 'beta')." >&2
    exit 2
    ;;
esac

if [[ "${SYNC_PUBLIC_FALLBACK}" -eq 1 && "${CHANNEL}" != "stable" ]]; then
  echo "Error: --sync-public-fallback is only allowed with --channel stable (got '${CHANNEL}'); refusing to overwrite stable fallback files in apps/web/public/." >&2
  exit 2
fi

if [[ ! "${BUCKET}" =~ ^[a-z0-9][a-z0-9-]{1,62}$ ]]; then
  echo "Error: invalid R2 bucket name '${BUCKET}'." >&2
  exit 2
fi

RELEASE_DIR="$(cd "${RELEASE_DIR}" && pwd)"
SUMS_FILE="${RELEASE_DIR}/SHA256SUMS.txt"
DOWNLOADS_FILE="${RELEASE_DIR}/downloads.json"
LATEST_FILE="${RELEASE_DIR}/latest.json"

for required in "${SUMS_FILE}" "${DOWNLOADS_FILE}"; do
  if [[ ! -s "${required}" ]]; then
    echo "Error: missing or empty required release metadata file: ${required}" >&2
    exit 1
  fi
done

echo "==> Validating downloads.json schema and SHA-256 checksums in ${RELEASE_DIR}"
python3 - "${RELEASE_DIR}" "${DOWNLOADS_FILE}" "${SUMS_FILE}" "${LATEST_FILE}" "${CHANNEL}" "${SYNC_PUBLIC_FALLBACK}" <<'PY'
import hashlib
import json
import pathlib
import sys

release_dir = pathlib.Path(sys.argv[1])
downloads_path = pathlib.Path(sys.argv[2])
sums_path = pathlib.Path(sys.argv[3])
latest_path = pathlib.Path(sys.argv[4])
expected_channel = sys.argv[5]
sync_public_fallback = sys.argv[6] == "1"

manifest = json.loads(downloads_path.read_text(encoding="utf-8"))
if manifest.get("schemaVersion") != 1 or manifest.get("product") != "cairn":
    raise SystemExit("Error: downloads.json must have schemaVersion=1 and product='cairn'")
raw_manifest_channel = manifest.get("channel")
manifest_channel = (
    raw_manifest_channel.strip().lower()
    if isinstance(raw_manifest_channel, str) and raw_manifest_channel.strip()
    else "stable"
)
if manifest_channel != expected_channel:
    raise SystemExit(
        f"Error: downloads.json channel '{manifest_channel}' does not match --channel '{expected_channel}'"
    )
if sync_public_fallback and manifest_channel != "stable":
    raise SystemExit(
        f"Error: refusing --sync-public-fallback for non-stable manifest channel '{manifest_channel}'"
    )
platforms = manifest.get("platforms")
if not isinstance(platforms, dict) or not platforms:
    raise SystemExit("Error: downloads.json contains no platforms")

# Verify every file listed in SHA256SUMS.txt exists and matches its SHA-256 digest.
verified_count = 0
for lineno, raw_line in enumerate(sums_path.read_text(encoding="utf-8").splitlines(), start=1):
    line = raw_line.strip()
    if not line or line.startswith("#"):
        continue
    parts = line.split()
    if len(parts) != 2:
        raise SystemExit(f"Error: malformed SHA256SUMS.txt line {lineno}: {raw_line}")
    expected_hash, filename = parts[0].lower(), parts[1]
    if "/" in filename or "\\" in filename or ".." in filename:
        raise SystemExit(f"Error: unsafe filename in SHA256SUMS.txt: {filename}")
    target = release_dir / filename
    if not target.is_file():
        raise SystemExit(f"Error: binary referenced in SHA256SUMS.txt is missing: {target}")
    h = hashlib.sha256()
    with target.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            h.update(chunk)
    actual_hash = h.hexdigest().lower()
    if actual_hash != expected_hash:
        raise SystemExit(
            f"Error: SHA-256 mismatch for {filename} (expected {expected_hash}, got {actual_hash})"
        )
    verified_count += 1

if verified_count == 0:
    raise SystemExit("Error: SHA256SUMS.txt contains zero verifiable release binaries")

if latest_path.is_file():
    latest = json.loads(latest_path.read_text(encoding="utf-8"))
    if not isinstance(latest.get("version"), str) or not isinstance(latest.get("platforms"), dict):
        raise SystemExit("Error: latest.json is malformed")

print(
    f"Verified cairn {manifest.get('tag', manifest.get('version'))}: "
    f"{verified_count} installer checksum(s) OK, "
    f"signed_updater={latest_path.is_file()}"
)
PY

# Strict allowlist matching apps/web/worker/index.ts so no stray or secret files are uploaded.
is_allowlisted_asset() {
  local name="$1"
  case "${name}" in
    downloads.json|latest.json|SHA256SUMS.txt)
      return 0
      ;;
  esac
  if [[ "${name}" =~ ^cairn-[a-z0-9._-]+\.(exe|msi|dmg|deb|AppImage|tar\.gz|nsis\.zip)(\.sig)?$ ]] \
     && [[ "${name}" != *".."* ]]; then
    return 0
  fi
  return 1
}

content_type_for() {
  local name="$1"
  case "${name}" in
    *.json) echo "application/json; charset=utf-8" ;;
    *.txt|*.sig) echo "text/plain; charset=utf-8" ;;
    *.exe) echo "application/vnd.microsoft.portable-executable" ;;
    *.msi) echo "application/x-msi" ;;
    *.dmg) echo "application/x-apple-diskimage" ;;
    *.deb) echo "application/vnd.debian.binary-package" ;;
    *.tar.gz) echo "application/gzip" ;;
    *.zip) echo "application/zip" ;;
    *) echo "application/octet-stream" ;;
  esac
}

# Upload ALL binary installers/archives/.sig files FIRST, and metadata manifests LAST
# (SHA256SUMS.txt -> downloads.json -> latest.json) so clients never observe a checksum
# or updater mismatch window during R2 deployment.
BINARY_FILES=()
MANIFEST_SEEN_SUMS=0
MANIFEST_SEEN_DOWNLOADS=0
MANIFEST_SEEN_LATEST=0

while IFS= read -r -d '' file_path; do
  base="$(basename "${file_path}")"
  if ! is_allowlisted_asset "${base}"; then
    echo "Skipping non-allowlisted file: ${base}"
    continue
  fi
  case "${base}" in
    SHA256SUMS.txt) MANIFEST_SEEN_SUMS=1 ;;
    downloads.json) MANIFEST_SEEN_DOWNLOADS=1 ;;
    latest.json)    MANIFEST_SEEN_LATEST=1 ;;
    *)              BINARY_FILES+=("${base}") ;;
  esac
done < <(find "${RELEASE_DIR}" -maxdepth 1 -type f -print0 | LC_ALL=C sort -z)

MANIFEST_FILES=()
if [[ "${MANIFEST_SEEN_SUMS}" -eq 1 ]]; then
  MANIFEST_FILES+=("SHA256SUMS.txt")
fi
if [[ "${MANIFEST_SEEN_DOWNLOADS}" -eq 1 ]]; then
  MANIFEST_FILES+=("downloads.json")
fi
if [[ "${MANIFEST_SEEN_LATEST}" -eq 1 ]]; then
  MANIFEST_FILES+=("latest.json")
fi

if [[ ${#BINARY_FILES[@]} -eq 0 ]]; then
  echo "Error: no allowlisted release binary files found in ${RELEASE_DIR}" >&2
  exit 1
fi

UPLOAD_FILES=("${BINARY_FILES[@]}" "${MANIFEST_FILES[@]}")

run_cmd() {
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    printf '[dry-run]'
    printf ' %q' "$@"
    printf '\n'
  else
    "$@"
  fi
}

echo "==> Uploading ${#BINARY_FILES[@]} binary/signature asset(s) followed by ${#MANIFEST_FILES[@]} manifest(s) to r2://${BUCKET}/${R2_PREFIX}/"
for filename in "${UPLOAD_FILES[@]}"; do
  full_path="${RELEASE_DIR}/${filename}"
  mime="$(content_type_for "${filename}")"
  run_cmd npx wrangler r2 object put \
    "${BUCKET}/${R2_PREFIX}/${filename}" \
    --file "${full_path}" \
    --content-type "${mime}" \
    --remote
done

if [[ "${SYNC_PUBLIC_FALLBACK}" -eq 1 && "${CHANNEL}" == "stable" ]]; then
  echo "==> Syncing stable static fallback metadata into apps/web/public/"
  run_cmd cp "${DOWNLOADS_FILE}" "${REPO_ROOT}/apps/web/public/downloads.json"
  run_cmd cp "${SUMS_FILE}" "${REPO_ROOT}/apps/web/public/SHA256SUMS.txt"
fi

if [[ "${SKIP_DEPLOY}" -eq 0 ]]; then
  echo "==> Building and deploying @cairn/web to Cloudflare Workers"
  run_cmd pnpm --dir "${REPO_ROOT}" --filter @cairn/web build
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    echo "[dry-run] (cd ${REPO_ROOT}/apps/web && npx wrangler deploy)"
  else
    (cd "${REPO_ROOT}/apps/web" && npx wrangler deploy)
  fi
fi

echo "==> Done. Release assets published under r2://${BUCKET}/${R2_PREFIX}/"
