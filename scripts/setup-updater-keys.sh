#!/usr/bin/env bash
# Safe helper to generate a Tauri v2 Ed25519 minisign updater keypair OUTSIDE the git
# working tree and print the exact GitHub Secrets & release configuration steps.
#
# Usage:
#   ./scripts/setup-updater-keys.sh                  # generate keypair in ~/.config/cairn/updater-keys
#   ./scripts/setup-updater-keys.sh --print-only     # print exact commands without creating keys
#   ./scripts/setup-updater-keys.sh --out-dir /safe/dir

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

OUT_DIR="${HOME}/.config/cairn/updater-keys"
KEY_NAME="cairn-updater.key"
PRINT_ONLY=0

usage() {
  cat <<'EOF'
Usage: setup-updater-keys.sh [options]

Options:
  --out-dir <dir>   Directory outside the git repository to store the private key
                    (default: ~/.config/cairn/updater-keys).
  --print-only      Print the exact tauri signer command and GitHub Secrets setup
                    instructions without generating files.
  -h, --help        Show this help message.
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out-dir)
      [[ $# -ge 2 ]] || { echo "Error: --out-dir requires a value" >&2; exit 2; }
      OUT_DIR="$2"
      shift 2
      ;;
    --print-only)
      PRINT_ONLY=1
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

KEY_PATH="${OUT_DIR}/${KEY_NAME}"
PUB_PATH="${KEY_PATH}.pub"

print_next_steps() {
  local key_file="$1"
  local pub_file="$2"
  cat <<EOF

========================================================================
cairn Signed Auto-Updater Setup (Tauri v2 Ed25519 / Minisign)
========================================================================

1. Private key location (NEVER commit this file to git!):
   ${key_file}

2. Public key location:
   ${pub_file}

3. Configure these 3 GitHub Repository Secrets
   (GitHub -> Settings -> Secrets and variables -> Actions):

   - TAURI_SIGNING_PRIVATE_KEY
       Full contents of: ${key_file}

   - TAURI_SIGNING_PRIVATE_KEY_PASSWORD
       The password you entered when generating the key (or empty if none)

   - CAIRN_UPDATER_PUBKEY
       Full single-line base64 contents of: ${pub_file}

   You can also upload them with GitHub CLI:
     gh secret set TAURI_SIGNING_PRIVATE_KEY < "${key_file}"
     gh secret set CAIRN_UPDATER_PUBKEY < "${pub_file}"
     gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD

4. Keep apps/desktop/src-tauri/tauri.conf.json unchanged in git:
   .github/workflows/release.yml automatically injects CAIRN_UPDATER_PUBKEY
   during tagged release builds while keeping the checked-in placeholder safe
   for unsigned local dev builds.

5. Optional Cloudflare Worker custom update feed:
   - In cairn Desktop -> Settings -> Updates -> Update Feed URL, enter your
     deployed Cloudflare Worker HTTPS URL (e.g. https://cairn.example.com).
   - Desktop apps check /api/updater/{{target}}/{{arch}}/{{current_version}}
     (signed builds) or /api/downloads.json (unsigned OSS notifications).
   - Air-Gapped offline mode and IT/MDM policy files always override & block
     all outbound update requests.
EOF
}

if [[ "${PRINT_ONLY}" -eq 1 ]]; then
  echo "Run the following command to generate an Ed25519 updater keypair outside the repository:"
  echo ""
  echo "  mkdir -p \"${OUT_DIR}\" && chmod 700 \"${OUT_DIR}\""
  echo "  pnpm --dir \"${REPO_ROOT}\" --filter @cairn/desktop exec tauri signer generate -w \"${KEY_PATH}\""
  echo "  chmod 600 \"${KEY_PATH}\""
  print_next_steps "${KEY_PATH}" "${PUB_PATH}"
  exit 0
fi

mkdir -p "${OUT_DIR}"
chmod 700 "${OUT_DIR}"
RESOLVED_OUT_DIR="$(cd "${OUT_DIR}" && pwd)"

# Refuse to write private keys anywhere inside the git repository working tree.
case "${RESOLVED_OUT_DIR}/" in
  "${REPO_ROOT}/"*)
    echo "Error: refusing to generate TAURI_SIGNING_PRIVATE_KEY inside the git repository (${REPO_ROOT})." >&2
    echo "Choose an output directory outside the repository, e.g. --out-dir \"\${HOME}/.config/cairn/updater-keys\"." >&2
    exit 1
    ;;
esac

KEY_PATH="${RESOLVED_OUT_DIR}/${KEY_NAME}"
PUB_PATH="${KEY_PATH}.pub"

if [[ -e "${KEY_PATH}" ]]; then
  echo "Error: key file already exists at ${KEY_PATH}. Refusing to overwrite an existing signing key." >&2
  exit 1
fi

echo "==> Generating Tauri v2 Ed25519 minisign keypair at ${KEY_PATH}"
pnpm --dir "${REPO_ROOT}" --filter @cairn/desktop exec tauri signer generate -w "${KEY_PATH}"

if [[ -f "${KEY_PATH}" ]]; then
  chmod 600 "${KEY_PATH}"
fi
if [[ -f "${PUB_PATH}" ]]; then
  chmod 644 "${PUB_PATH}"
fi

print_next_steps "${KEY_PATH}" "${PUB_PATH}"
