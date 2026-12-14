#!/bin/sh
# cairn macOS (Apple Silicon) official installer
# Source: https://github.com/y-mitsuyoshi/cairn (Apache-2.0)
# Usage:  curl -fsSL https://cairn-web.uma-core-edge.workers.dev/install.sh | sh
set -eu

BASE_URL="${CAIRN_BASE_URL:-https://cairn-web.uma-core-edge.workers.dev}"
DMG_NAME="cairn-macos-arm64.dmg"
DMG_URL="${BASE_URL}/download/${DMG_NAME}"
SUMS_URL="${BASE_URL}/SHA256SUMS.txt"

fail() {
  printf 'cairn installer error: %s\n' "$1" >&2
  exit 1
}

if [ "$(uname -s)" != "Darwin" ]; then
  fail "This installer is for macOS only. See ${BASE_URL}/#downloads for Windows and Linux installers."
fi

ARCH="$(uname -m)"
if [ "$ARCH" != "arm64" ]; then
  fail "cairn macOS builds currently require Apple Silicon (arm64); detected ${ARCH}."
fi

command -v curl >/dev/null 2>&1 || fail "curl is required."
command -v hdiutil >/dev/null 2>&1 || fail "hdiutil is required."
command -v shasum >/dev/null 2>&1 || fail "shasum is required."
command -v ditto >/dev/null 2>&1 || fail "ditto is required."

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/cairn-install.XXXXXX")"
MOUNT_DIR="${TMP_DIR}/mnt"
DMG_PATH="${TMP_DIR}/${DMG_NAME}"
SUMS_PATH="${TMP_DIR}/SHA256SUMS.txt"
MOUNTED=0

cleanup() {
  if [ "$MOUNTED" -eq 1 ] && [ -d "$MOUNT_DIR" ]; then
    hdiutil detach "$MOUNT_DIR" -quiet >/dev/null 2>&1 || true
  fi
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

mkdir -p "$MOUNT_DIR"

printf '==> Downloading %s...\n' "$DMG_NAME"
curl -fL --proto '=https' --tlsv1.2 --retry 3 --progress-bar "$DMG_URL" -o "$DMG_PATH"

printf '==> Verifying SHA-256 checksum...\n'
curl -fsSL --proto '=https' --tlsv1.2 --retry 3 "$SUMS_URL" -o "$SUMS_PATH"
EXPECTED_SHA="$(awk -v name="$DMG_NAME" '$2 == name || $2 == "*" name { print $1; exit }' "$SUMS_PATH")"
if [ -z "$EXPECTED_SHA" ]; then
  fail "Could not find ${DMG_NAME} in SHA256SUMS.txt."
fi
ACTUAL_SHA="$(shasum -a 256 "$DMG_PATH" | awk '{ print $1 }')"
if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
  fail "SHA-256 mismatch (expected ${EXPECTED_SHA}, got ${ACTUAL_SHA}). Aborting."
fi
printf '    SHA-256 verified (%s)\n' "$ACTUAL_SHA"

printf '==> Mounting disk image...\n'
hdiutil attach "$DMG_PATH" -nobrowse -readonly -mountpoint "$MOUNT_DIR" -quiet
MOUNTED=1

APP_SRC="${MOUNT_DIR}/cairn.app"
if [ ! -d "$APP_SRC" ]; then
  fail "cairn.app was not found inside ${DMG_NAME}."
fi

if [ -n "${CAIRN_APP_DIR:-}" ]; then
  TARGET_DIR="$CAIRN_APP_DIR"
elif [ -w "/Applications" ]; then
  TARGET_DIR="/Applications"
else
  TARGET_DIR="${HOME}/Applications"
fi
mkdir -p "$TARGET_DIR"
TARGET_APP="${TARGET_DIR}/cairn.app"

printf '==> Installing to %s...\n' "$TARGET_APP"
rm -rf "$TARGET_APP"
ditto "$APP_SRC" "$TARGET_APP"

hdiutil detach "$MOUNT_DIR" -quiet >/dev/null 2>&1 || true
MOUNTED=0

printf '==> Clearing macOS quarantine attribute...\n'
/usr/bin/xattr -dr com.apple.quarantine "$TARGET_APP" 2>/dev/null || true

printf '==> Verifying code signature...\n'
codesign --verify --deep --strict "$TARGET_APP"

printf '\n✔ cairn installed to %s\n' "$TARGET_APP"
printf '  Launch now: open -a "%s"\n' "$TARGET_APP"
