import { describe, expect, it } from "vitest";
import {
  FALLBACK_MANIFEST,
  formatBytes,
  isValidSha256,
  selectPrimaryPlatform,
} from "../lib/downloads";
import { detectUserOs, osDisplayName } from "../lib/platform";

describe("OS detection and download metadata helpers", () => {
  it("detects Windows from userAgentData or userAgent", () => {
    expect(detectUserOs({ userAgentDataPlatform: "Windows" })).toBe("windows");
    expect(
      detectUserOs({
        userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
      }),
    ).toBe("windows");
    expect(osDisplayName("windows")).toBe("Windows");
  });

  it("detects macOS from userAgentData or userAgent", () => {
    expect(detectUserOs({ userAgentDataPlatform: "macOS" })).toBe("macos");
    expect(
      detectUserOs({
        userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_5) AppleWebKit/605.1.15",
      }),
    ).toBe("macos");
    expect(osDisplayName("macos")).toBe("macOS");
  });

  it("detects Linux and falls back to linux when unrecognized", () => {
    expect(detectUserOs({ userAgentDataPlatform: "Linux" })).toBe("linux");
    expect(
      detectUserOs({
        userAgent: "Mozilla/5.0 (X11; Ubuntu; Linux x86_64; rv:128.0) Gecko/20100101",
      }),
    ).toBe("linux");
    expect(detectUserOs({ userAgent: "UnknownBrowser/1.0", platform: "" })).toBe("linux");
    expect(osDisplayName("linux")).toBe("Linux");
  });

  it("selects recommended installer entry per detected OS", () => {
    expect(selectPrimaryPlatform(FALLBACK_MANIFEST, "windows").filename).toBe(
      "cairn-windows-x64-setup.exe",
    );
    expect(selectPrimaryPlatform(FALLBACK_MANIFEST, "macos").filename).toBe(
      "cairn-macos-arm64.dmg",
    );
    expect(selectPrimaryPlatform(FALLBACK_MANIFEST, "linux").filename).toBe(
      "cairn-linux-x64.deb",
    );
  });

  it("formats installer sizes and validates 64-hex SHA-256 digests", () => {
    expect(formatBytes(0)).toBeNull();
    expect(formatBytes(-10)).toBeNull();
    expect(formatBytes(512 * 1024)).toBe("512 KB");
    expect(formatBytes(28_400_000)).toBe("27.1 MB");

    expect(isValidSha256("a".repeat(64))).toBe(true);
    expect(isValidSha256("0123456789abcdef".repeat(4))).toBe(true);
    expect(isValidSha256("")).toBe(false);
    expect(isValidSha256("g".repeat(64))).toBe(false);
    expect(isValidSha256("a".repeat(63))).toBe(false);
  });
});
