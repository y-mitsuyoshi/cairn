export interface ParsedSemVer {
  readonly major: number;
  readonly minor: number;
  readonly patch: number;
  readonly prerelease: readonly string[];
}

const DIGITS_ONLY = /^[0-9]+$/;
const PRERELEASE_SEGMENT = /^[0-9A-Za-z-]+$/;

/**
 * Parse a SemVer 2.0.0 version string (with optional leading `v`/`V` and `+build` metadata).
 * Returns `null` for malformed inputs so callers always fail closed.
 */
export function parseSemVer(raw: string): ParsedSemVer | null {
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > 64) {
    return null;
  }
  const withoutPrefix =
    trimmed.startsWith("v") || trimmed.startsWith("V") ? trimmed.slice(1) : trimmed;
  const plusIndex = withoutPrefix.indexOf("+");
  const withoutBuild = plusIndex >= 0 ? withoutPrefix.slice(0, plusIndex) : withoutPrefix;

  const dashIndex = withoutBuild.indexOf("-");
  const core = dashIndex >= 0 ? withoutBuild.slice(0, dashIndex) : withoutBuild;
  const prereleaseRaw = dashIndex >= 0 ? withoutBuild.slice(dashIndex + 1) : null;

  const parts = core.split(".");
  if (parts.length !== 3) {
    return null;
  }
  const [majorStr, minorStr, patchStr] = parts;
  if (
    !majorStr ||
    !minorStr ||
    !patchStr ||
    !DIGITS_ONLY.test(majorStr) ||
    !DIGITS_ONLY.test(minorStr) ||
    !DIGITS_ONLY.test(patchStr)
  ) {
    return null;
  }

  const major = Number(majorStr);
  const minor = Number(minorStr);
  const patch = Number(patchStr);
  if (!Number.isSafeInteger(major) || !Number.isSafeInteger(minor) || !Number.isSafeInteger(patch)) {
    return null;
  }

  const prerelease: string[] = [];
  if (prereleaseRaw !== null) {
    if (!prereleaseRaw) {
      return null;
    }
    for (const seg of prereleaseRaw.split(".")) {
      if (!seg || !PRERELEASE_SEGMENT.test(seg)) {
        return null;
      }
      prerelease.push(seg);
    }
  }

  return { major, minor, patch, prerelease };
}

function comparePrerelease(a: readonly string[], b: readonly string[]): -1 | 0 | 1 {
  if (a.length === 0 && b.length === 0) return 0;
  if (a.length === 0) return 1;
  if (b.length === 0) return -1;

  const len = Math.min(a.length, b.length);
  for (let i = 0; i < len; i += 1) {
    const segA = a[i];
    const segB = b[i];
    if (segA === undefined || segB === undefined) break;
    if (segA === segB) continue;

    const aIsNum = DIGITS_ONLY.test(segA);
    const bIsNum = DIGITS_ONLY.test(segB);
    if (aIsNum && bIsNum) {
      const numA = Number(segA);
      const numB = Number(segB);
      if (numA !== numB) {
        return numA > numB ? 1 : -1;
      }
      continue;
    }
    if (aIsNum && !bIsNum) return -1;
    if (!aIsNum && bIsNum) return 1;
    return segA > segB ? 1 : -1;
  }

  if (a.length === b.length) return 0;
  return a.length > b.length ? 1 : -1;
}

/**
 * Compare two parsed SemVer 2.0.0 versions.
 * Returns `1` when `a > b`, `-1` when `a < b`, and `0` when equal.
 */
export function compareSemVer(a: ParsedSemVer, b: ParsedSemVer): -1 | 0 | 1 {
  if (a.major !== b.major) return a.major > b.major ? 1 : -1;
  if (a.minor !== b.minor) return a.minor > b.minor ? 1 : -1;
  if (a.patch !== b.patch) return a.patch > b.patch ? 1 : -1;
  return comparePrerelease(a.prerelease, b.prerelease);
}

/**
 * Returns `true` strictly when both versions parse cleanly and `latest > current`.
 */
export function isSemVerNewer(latest: string, current: string): boolean {
  const parsedLatest = parseSemVer(latest);
  const parsedCurrent = parseSemVer(current);
  if (!parsedLatest || !parsedCurrent) {
    return false;
  }
  return compareSemVer(parsedLatest, parsedCurrent) === 1;
}
