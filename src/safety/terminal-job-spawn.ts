import { execFileSync } from "child_process";

const ENV_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** Minimum Windows process env so PowerShell/cmd can start under an allowlist. */
const WIN32_SPAWN_ENV_KEYS = [
  "SYSTEMROOT",
  "COMSPEC",
  "PATHEXT",
  "USERPROFILE",
  "APPDATA",
  "LOCALAPPDATA",
  "TEMP",
  "TMP",
  "WINDIR",
] as const;

export function shellArgvForJob(
  command: string,
  platform: NodeJS.Platform,
): string[] {
  if (platform === "win32") {
    const comspec = process.env.ComSpec ?? "cmd.exe";
    return [comspec, "/d", "/s", "/c", command];
  }
  return ["bash", "-c", command];
}

export function commandAvailable(
  name: string,
  platform: NodeJS.Platform,
): boolean {
  try {
    const locator = platform === "win32" ? "where" : "which";
    execFileSync(locator, [name], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}

export function buildEnvForJobs(
  allowlist: string[],
  extra?: Record<string, string>,
  platform: NodeJS.Platform = process.platform,
): Record<string, string> {
  const env: Record<string, string> = {};
  const names = new Set(allowlist);
  if (platform === "win32") {
    for (const name of WIN32_SPAWN_ENV_KEYS) names.add(name);
  }
  for (const name of names) {
    if (!ENV_NAME.test(name)) continue;
    const value = process.env[name];
    if (value !== undefined) env[name] = value;
  }
  for (const [name, value] of Object.entries(extra ?? {})) {
    if (ENV_NAME.test(name)) env[name] = value;
  }
  return env;
}
