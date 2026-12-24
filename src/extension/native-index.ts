/**
 * MR-3: run native `champ index` mutate paths (execution in Rust, orchestration in TS).
 */
import { execFile } from "node:child_process";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);

export interface NativeIndexRebuildOptions {
  clear?: boolean;
  signal?: AbortSignal;
}

/** Run `champ index --rebuild` (and optional `--clear`) in the workspace root. */
export async function runNativeIndexRebuild(
  binary: string,
  workspaceRoot: string,
  options: NativeIndexRebuildOptions = {},
): Promise<void> {
  const { clear = false, signal } = options;
  if (signal?.aborted) {
    throw new DOMException("Aborted", "AbortError");
  }

  const run = async (args: string[]): Promise<void> => {
    try {
      await execFileAsync(binary, args, {
        cwd: workspaceRoot,
        maxBuffer: 4 * 1024 * 1024,
        signal,
      });
    } catch (err) {
      if (signal?.aborted) {
        throw new DOMException("Aborted", "AbortError");
      }
      const stderr =
        err &&
        typeof err === "object" &&
        "stderr" in err &&
        typeof (err as { stderr?: unknown }).stderr === "string"
          ? (err as { stderr: string }).stderr.trim()
          : "";
      const base = err instanceof Error ? err.message : String(err);
      throw new Error(stderr ? `${base}\n${stderr}` : base);
    }
  };

  if (clear) {
    await run(["index", "--clear"]);
  }
  await run(["index", "--rebuild"]);
}
