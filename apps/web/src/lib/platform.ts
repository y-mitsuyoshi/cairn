export type DetectedOs = "windows" | "macos" | "linux";

interface NavigatorWithUAData extends Navigator {
  readonly userAgentData?: {
    readonly platform?: string;
  };
}

export interface OsDetectionInput {
  readonly userAgentDataPlatform?: string | undefined;
  readonly userAgent?: string | undefined;
  readonly platform?: string | undefined;
}

function classifyOsToken(token: string | undefined): DetectedOs | null {
  if (!token) return null;
  const lower = token.toLowerCase();
  if (lower.includes("win")) return "windows";
  if (lower.includes("mac") || lower.includes("darwin")) return "macos";
  if (
    lower.includes("linux") ||
    lower.includes("x11") ||
    lower.includes("ubuntu") ||
    lower.includes("debian") ||
    lower.includes("fedora") ||
    lower.includes("cros")
  ) {
    return "linux";
  }
  return null;
}

/**
 * Detect visitor desktop OS (`windows` | `macos` | `linux`), preferring
 * `navigator.userAgentData.platform` and falling back to `navigator.userAgent`,
 * `navigator.platform`, and finally `"linux"`.
 */
export function detectUserOs(input?: OsDetectionInput): DetectedOs {
  if (input) {
    return (
      classifyOsToken(input.userAgentDataPlatform) ??
      classifyOsToken(input.userAgent) ??
      classifyOsToken(input.platform) ??
      "linux"
    );
  }

  if (typeof navigator === "undefined") {
    return "linux";
  }

  const nav = navigator as NavigatorWithUAData;
  return (
    classifyOsToken(nav.userAgentData?.platform) ??
    classifyOsToken(nav.userAgent) ??
    classifyOsToken(nav.platform) ??
    "linux"
  );
}

export function osDisplayName(os: DetectedOs): string {
  switch (os) {
    case "windows":
      return "Windows";
    case "macos":
      return "macOS";
    case "linux":
      return "Linux";
  }
}
