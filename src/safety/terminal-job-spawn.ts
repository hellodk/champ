import { execFileSync } from "child_process";

const ENV_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;

export function shellArgvForJob(
  command: string,
  platform: NodeJS.Platform,
): string[] {
  if (platform === "win32") {
    return ["powershell", "-NoProfile", "-NonInteractive", "-Command", command];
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
): Record<string, string> {
  const env: Record<string, string> = {};
  for (const name of allowlist) {
    if (!ENV_NAME.test(name)) continue;
    const value = process.env[name];
    if (value !== undefined) env[name] = value;
  }
  for (const [name, value] of Object.entries(extra ?? {})) {
    if (ENV_NAME.test(name)) env[name] = value;
  }
  return env;
}
