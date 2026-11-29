/**
 * Write files via a temporary sibling and rename, so readers never observe a
 * partially written file and a failed write cannot truncate the original.
 */
import * as crypto from "crypto";
import * as fs from "fs/promises";
import * as path from "path";

export interface AtomicWriteOptions {
  /** Override rename for fault-injection tests. */
  rename?: (from: string, to: string) => Promise<void>;
  /** Explicit mode; defaults to the existing file's mode or the process umask. */
  mode?: number;
}

export async function atomicWriteFile(
  filePath: string,
  data: string | Uint8Array,
  options: AtomicWriteOptions = {},
): Promise<void> {
  const dir = path.dirname(filePath);
  await fs.mkdir(dir, { recursive: true });

  let mode = options.mode;
  if (mode === undefined) {
    try {
      mode = (await fs.stat(filePath)).mode & 0o777;
    } catch {
      // New file: let the process umask decide.
    }
  }

  const temp = path.join(
    dir,
    `.${path.basename(filePath)}.${process.pid}.${crypto.randomBytes(6).toString("hex")}.tmp`,
  );
  const writeOptions =
    mode === undefined
      ? { flag: "wx" as const }
      : { flag: "wx" as const, mode };

  try {
    await fs.writeFile(
      temp,
      data,
      typeof data === "string"
        ? { ...writeOptions, encoding: "utf8" }
        : writeOptions,
    );
    const rename = options.rename ?? fs.rename;
    await rename(temp, filePath);
  } catch (err) {
    await fs.unlink(temp).catch(() => {});
    throw err;
  }
}
