/**
 * Read the published package version from the manifest beside the compiled
 * bundle (dist/cli.js → ../package.json). Used by CLI --version and the TUI
 * chrome so the on-screen label always matches the installed artifact.
 */
import * as fs from "fs";
import * as path from "path";

export function readPackageVersion(bundleDirname: string): string {
  try {
    const manifestPath = path.join(bundleDirname, "..", "package.json");
    const raw = fs.readFileSync(manifestPath, "utf8");
    const parsed: unknown = JSON.parse(raw);
    const version =
      parsed && typeof parsed === "object"
        ? (parsed as { version?: unknown }).version
        : undefined;
    return typeof version === "string" && version.length > 0
      ? version
      : "unknown";
  } catch {
    return "unknown";
  }
}
