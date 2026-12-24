/**
 * Resolve the native `champ` binary for MR-2 extension RPC (E.1 bundling + dev fallback).
 */
import * as fs from "node:fs";
import * as path from "node:path";
import { execFile } from "node:child_process";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);

/** Rust target triple for the running VS Code / Node host (VSIX E.1 layout). */
export function hostTargetTriple(): string | undefined {
  const { platform, arch } = process;
  if (platform === "linux" && arch === "x64") {
    return "x86_64-unknown-linux-gnu";
  }
  if (platform === "darwin" && arch === "arm64") {
    return "aarch64-apple-darwin";
  }
  if (platform === "darwin" && arch === "x64") {
    return "x86_64-apple-darwin";
  }
  if (platform === "win32" && (arch === "x64" || arch === "ia32")) {
    return "x86_64-pc-windows-msvc";
  }
  return undefined;
}

export function resolveChampBinary(extensionRoot: string): string | undefined {
  const override = process.env.CHAMP_BIN?.trim();
  if (override && fs.existsSync(override)) return override;

  const triple = hostTargetTriple();
  if (triple) {
    const windows = triple.endsWith("-msvc");
    const staged = path.join(
      extensionRoot,
      "bin",
      windows ? `champ-${triple}.exe` : `champ-${triple}`,
    );
    if (fs.existsSync(staged)) return staged;
  }

  const name = process.platform === "win32" ? "champ.exe" : "champ";
  const candidates = [
    path.join(extensionRoot, "bin", name),
    path.join(extensionRoot, "cli-rs", "target", "release", name),
    path.join(extensionRoot, "cli-rs", "target", "debug", name),
  ];
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) return candidate;
  }
  return undefined;
}

export async function probeChampBinary(
  binary: string,
): Promise<{ ok: boolean; version?: string; error?: string }> {
  try {
    const { stdout } = await execFileAsync(binary, ["--version"], {
      timeout: 15_000,
    });
    const version = stdout.trim().split("\n")[0]?.trim();
    return { ok: true, version };
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    return { ok: false, error: message };
  }
}
