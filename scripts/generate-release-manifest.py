#!/usr/bin/env python3
"""Generate deterministic LP-ready release metadata (`SHA256SUMS.txt`, `downloads.json`,
and optional signed Tauri updater `latest.json`) from normalized cairn release assets.

Uses Python 3 standard library only so it runs identically in GitHub Actions and local tooling.
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import pathlib
import sys
from typing import Any

SCHEMA_VERSION = 1
SUPPORTED_CHANNELS = ("stable", "beta")

PLATFORM_SPECS: list[dict[str, Any]] = [
    {
        "key": "windows-x64-nsis",
        "os": "windows",
        "arch": "x64",
        "format": "exe",
        "installerType": "nsis",
        "label": "Windows (x64 Installer — Recommended)",
        "filename": "cairn-windows-x64-setup.exe",
        "osRequirement": "Windows 10 / 11 (64-bit)",
        "recommended": True,
        "updaterTarget": "windows-x86_64",
    },
    {
        "key": "windows-x64-msi",
        "os": "windows",
        "arch": "x64",
        "format": "msi",
        "installerType": "msi",
        "label": "Windows (x64 MSI — Enterprise)",
        "filename": "cairn-windows-x64.msi",
        "osRequirement": "Windows 10 / 11 (64-bit)",
        "recommended": False,
        "updaterTarget": None,
    },
    {
        "key": "macos-arm64-dmg",
        "os": "macos",
        "arch": "arm64",
        "format": "dmg",
        "installerType": "dmg",
        "label": "macOS (Apple Silicon)",
        "filename": "cairn-macos-arm64.dmg",
        "osRequirement": "macOS 12.0+ (Apple Silicon)",
        "recommended": True,
        "updaterTarget": "darwin-aarch64",
    },
    {
        "key": "linux-x64-deb",
        "os": "linux",
        "arch": "x64",
        "format": "deb",
        "installerType": "deb",
        "label": "Linux (Debian / Ubuntu .deb)",
        "filename": "cairn-linux-x64.deb",
        "osRequirement": "Ubuntu 22.04+ / Debian 12+ (x86_64)",
        "recommended": True,
        "updaterTarget": None,
    },
    {
        "key": "linux-x64-appimage",
        "os": "linux",
        "arch": "x64",
        "format": "AppImage",
        "installerType": "appimage",
        "label": "Linux (Portable AppImage)",
        "filename": "cairn-linux-x64.AppImage",
        "osRequirement": "Linux x86_64 (FUSE2)",
        "recommended": False,
        "updaterTarget": "linux-x86_64",
    },
]


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def normalize_release_date(raw: str | None) -> str:
    if raw and raw.strip():
        return raw.strip()
    return dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def normalize_channel(raw: str | None) -> str:
    if raw is None or not raw.strip():
        return "stable"
    clean = raw.strip().lower()
    if clean not in SUPPORTED_CHANNELS:
        raise ValueError(
            f"invalid release channel `{raw}` (expected one of: {', '.join(SUPPORTED_CHANNELS)})"
        )
    return clean


def normalize_base_url(raw: str | None) -> str | None:
    if raw is None or not raw.strip():
        return None
    clean = raw.strip().rstrip("/")
    if not clean.startswith("https://"):
        raise ValueError(f"invalid --base-url `{raw}` (must start with https://)")
    if any(ch.isspace() or ord(ch) < 32 for ch in clean) or "?" in clean or "#" in clean:
        raise ValueError(f"invalid --base-url `{raw}` (whitespace, query, or fragment not allowed)")
    authority = clean[len("https://") :].split("/", 1)[0]
    if not authority or "@" in authority:
        raise ValueError(f"invalid --base-url `{raw}` (invalid host authority)")
    return clean


def resolve_release_notes(
    notes: str | None,
    notes_file: pathlib.Path | None,
) -> str | None:
    if notes is not None and notes_file is not None:
        raise ValueError("--notes and --notes-file are mutually exclusive")
    if notes_file is not None:
        text = notes_file.read_text(encoding="utf-8").strip()
        return text or None
    if notes is not None:
        text = notes.strip()
        return text or None
    return None


def normalize_microsoft_store_url(raw: str | None) -> str | None:
    if raw is None or not raw.strip():
        return None
    cleaned = raw.strip()
    if not (
        cleaned.startswith("https://apps.microsoft.com/")
        or cleaned.startswith("https://www.microsoft.com/")
    ):
        raise ValueError(
            f"invalid --microsoft-store-url `{raw}`: must start with https://apps.microsoft.com/ or https://www.microsoft.com/"
        )
    if any(ch.isspace() for ch in cleaned):
        raise ValueError("invalid --microsoft-store-url: must not contain whitespace")
    return cleaned


def generate_manifests(
    assets_dir: pathlib.Path,
    out_dir: pathlib.Path,
    tag: str,
    repo: str,
    release_date: str | None = None,
    windows_authenticode: bool = False,
    macos_notarized: bool = False,
    allow_partial: bool = False,
    base_url: str | None = None,
    notes: str | None = None,
    notes_file: pathlib.Path | None = None,
    channel: str = "stable",
    microsoft_store_url: str | None = None,
) -> dict[str, Any]:
    clean_tag = tag.strip()
    if not clean_tag:
        raise ValueError("release tag must not be empty")
    version = clean_tag.lstrip("v")
    clean_repo = repo.strip().strip("/")
    if not clean_repo or "/" not in clean_repo:
        raise ValueError(f"invalid repository slug `{repo}` (expected owner/repo)")

    clean_channel = normalize_channel(channel)
    clean_base_url = normalize_base_url(base_url)
    resolved_notes = resolve_release_notes(notes, notes_file)
    iso_date = normalize_release_date(release_date)

    channel_query = "?channel=beta" if (clean_base_url and clean_channel == "beta") else ""
    if clean_base_url:
        latest_base = clean_base_url
        versioned_base = clean_base_url
        if clean_base_url.endswith("/download"):
            root_origin = clean_base_url[: -len("/download")]
            checksums_url = f"{root_origin}/SHA256SUMS.txt{channel_query}"
        else:
            checksums_url = f"{clean_base_url}/SHA256SUMS.txt{channel_query}"
    else:
        latest_base = f"https://github.com/{clean_repo}/releases/latest/download"
        versioned_base = f"https://github.com/{clean_repo}/releases/download/{clean_tag}"
        checksums_url = f"{latest_base}/SHA256SUMS.txt"

    platforms: dict[str, dict[str, Any]] = {}
    checksum_entries: list[tuple[str, str]] = []
    updater_platforms: dict[str, dict[str, str]] = {}
    missing: list[str] = []

    for spec in PLATFORM_SPECS:
        filename = spec["filename"]
        asset_path = assets_dir / filename
        if not asset_path.is_file():
            missing.append(filename)
            continue

        size_bytes = asset_path.stat().st_size
        if size_bytes <= 0:
            raise ValueError(f"release asset `{asset_path}` is empty (0 bytes)")

        digest = sha256_file(asset_path)
        checksum_entries.append((filename, digest))

        platforms[spec["key"]] = {
            "os": spec["os"],
            "arch": spec["arch"],
            "format": spec["format"],
            "installerType": spec["installerType"],
            "label": spec["label"],
            "filename": filename,
            "url": f"{latest_base}/{filename}{channel_query}",
            "versionedUrl": f"{versioned_base}/{filename}{channel_query}",
            "sizeBytes": size_bytes,
            "sha256": digest,
            "osRequirement": spec["osRequirement"],
            "recommended": spec["recommended"],
        }

        updater_target = spec.get("updaterTarget")
        if updater_target:
            sig_candidates = [
                assets_dir / f"{filename}.sig",
                assets_dir / f"{filename}.tar.gz.sig",
            ]
            for sig_path in sig_candidates:
                if sig_path.is_file():
                    sig_text = sig_path.read_text(encoding="utf-8").strip()
                    if sig_text:
                        artifact_name = sig_path.name[:-4]
                        updater_platforms[updater_target] = {
                            "signature": sig_text,
                            "url": f"{versioned_base}/{artifact_name}{channel_query}",
                        }
                        break

    if missing and not allow_partial:
        raise FileNotFoundError(
            f"missing required normalized release asset(s) in `{assets_dir}`: {', '.join(missing)}"
        )

    out_dir.mkdir(parents=True, exist_ok=True)

    # Emit sorted SHA256SUMS.txt compatible with `sha256sum -c` and PowerShell verification.
    checksum_entries.sort(key=lambda pair: pair[0])
    sums_lines = [f"{digest}  {name}" for name, digest in checksum_entries]
    sums_path = out_dir / "SHA256SUMS.txt"
    sums_path.write_text("\n".join(sums_lines) + ("\n" if sums_lines else ""), encoding="utf-8", newline="\n")

    downloads_manifest: dict[str, Any] = {
        "schemaVersion": SCHEMA_VERSION,
        "product": "cairn",
        "version": version,
        "tag": clean_tag,
        "channel": clean_channel,
        "releaseDate": iso_date,
        "repository": clean_repo,
        "releaseNotesUrl": f"https://github.com/{clean_repo}/releases/tag/{clean_tag}",
        "checksumsUrl": checksums_url,
        "signed": {
            "windowsAuthenticode": windows_authenticode,
            "macosNotarized": macos_notarized,
            "tauriUpdater": bool(updater_platforms),
        },
        "platforms": platforms,
    }
    if resolved_notes is not None:
        downloads_manifest["releaseNotes"] = resolved_notes
    resolved_store_url = normalize_microsoft_store_url(microsoft_store_url)
    if resolved_store_url is not None:
        downloads_manifest["microsoftStoreUrl"] = resolved_store_url

    downloads_path = out_dir / "downloads.json"
    downloads_path.write_text(
        json.dumps(downloads_manifest, indent=2) + "\n",
        encoding="utf-8",
        newline="\n",
    )

    if updater_platforms:
        default_notes = (
            f"cairn {clean_tag} — see https://github.com/{clean_repo}/releases/tag/{clean_tag}"
        )
        latest_manifest = {
            "version": version,
            "notes": resolved_notes if resolved_notes is not None else default_notes,
            "pub_date": iso_date,
            "platforms": updater_platforms,
        }
        latest_path = out_dir / "latest.json"
        latest_path.write_text(
            json.dumps(latest_manifest, indent=2) + "\n",
            encoding="utf-8",
            newline="\n",
        )

    return downloads_manifest


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Generate SHA256SUMS.txt, downloads.json, and optional latest.json for cairn."
    )
    parser.add_argument("--assets-dir", required=True, type=pathlib.Path)
    parser.add_argument("--out-dir", type=pathlib.Path, default=None)
    parser.add_argument("--tag", required=True, help="Release tag (e.g. v0.1.0)")
    parser.add_argument("--repo", default="y-mitsuyoshi/cairn", help="GitHub owner/repo")
    parser.add_argument("--release-date", default=None, help="ISO-8601 UTC timestamp override")
    parser.add_argument(
        "--base-url",
        default=None,
        help="Optional HTTPS download base URL (e.g. https://cairn.example.com/download)",
    )
    parser.add_argument(
        "--notes",
        default=None,
        help="Optional inline release notes string for latest.json / downloads.json",
    )
    parser.add_argument(
        "--notes-file",
        type=pathlib.Path,
        default=None,
        help="Optional path to UTF-8 release notes file for latest.json / downloads.json",
    )
    parser.add_argument(
        "--channel",
        choices=SUPPORTED_CHANNELS,
        default="stable",
        help="Release channel recorded in manifests (stable or beta)",
    )
    parser.add_argument("--windows-authenticode", action="store_true")
    parser.add_argument("--macos-notarized", action="store_true")
    parser.add_argument(
        "--microsoft-store-url",
        default=None,
        help="Optional Microsoft Store product URL (https://apps.microsoft.com/detail/...)",
    )
    parser.add_argument(
        "--allow-partial",
        action="store_true",
        help="Allow generating manifests when only a subset of OS installers is present",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv if argv is not None else sys.argv[1:])
    out_dir = args.out_dir if args.out_dir is not None else args.assets_dir
    manifest = generate_manifests(
        assets_dir=args.assets_dir,
        out_dir=out_dir,
        tag=args.tag,
        repo=args.repo,
        release_date=args.release_date,
        windows_authenticode=args.windows_authenticode,
        macos_notarized=args.macos_notarized,
        allow_partial=args.allow_partial,
        base_url=args.base_url,
        notes=args.notes,
        notes_file=args.notes_file,
        channel=args.channel,
        microsoft_store_url=args.microsoft_store_url,
    )
    print(
        f"Generated SHA256SUMS.txt and downloads.json for {manifest['tag']} "
        f"(channel={manifest['channel']}, {len(manifest['platforms'])} platforms, "
        f"updater={manifest['signed']['tauriUpdater']})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
