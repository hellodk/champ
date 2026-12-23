/**
 * AuditLog: append-only tamper-evident log of all agent actions.
 *
 * Each entry contains:
 *   - ISO timestamp
 *   - Action type (file_edit, terminal_run, llm_call, tool_call, session_start, session_end)
 *   - Details (truncated at 500 chars)
 *   - SHA256 of (previous hash + this entry's JSON) — hash chain
 *
 * Stored at: <workspaceRoot>/.champ/audit.log (one JSON line per entry)
 */
import * as fs from "fs";
import * as path from "path";
import * as crypto from "crypto";
import * as readline from "readline";
import { SecretScanner } from "../safety/secret-scanner";

export type AuditActionType =
  | "file_edit"
  | "terminal_run"
  | "llm_call"
  | "tool_call"
  | "agent_spawn"
  | "agent_spawn_rejected"
  | "session_start"
  | "session_end";

export interface AuditEntry {
  timestamp: string;
  action: AuditActionType;
  details: string;
  sessionId?: string;
  /** W3C trace id linking this entry to the originating span. */
  traceId?: string;
  hash: string; // SHA256(prevHash + JSON of this entry without the hash field)
}

export interface AuditVerification {
  valid: boolean;
  totalEntries: number;
  firstBrokenAt?: number;
  tooLarge?: boolean;
  /** Final chain hash, used as the genesis after rotation. */
  lastHash?: string;
}

const LOG_FILE_MODE = 0o600;
const LOG_DIR_MODE = 0o700;
const LOCK_STALE_MS = 10_000;
const LOCK_TIMEOUT_MS = 5_000;
const TAIL_READ_BYTES = 8 * 1024;
const MAX_TAIL_READ_BYTES = 256 * 1024;
const SLEEP_BUF = new Int32Array(new SharedArrayBuffer(4));

const O_NOFOLLOW = fs.constants.O_NOFOLLOW ?? 0;

/**
 * Reject symlinks anywhere along `<workspaceRoot>/.champ/<file>` and verify that
 * `.champ` resolves strictly inside the canonical workspace root.
 */
function assertNoSymlinkUnderWorkspaceSync(
  workspaceRoot: string,
  targetPath: string,
): void {
  const canonicalRoot = fs.realpathSync(workspaceRoot);
  const champDir = path.dirname(targetPath);
  try {
    const dirStat = fs.lstatSync(champDir);
    if (dirStat.isSymbolicLink() || !dirStat.isDirectory()) {
      throw new Error(
        `Refusing to use symlink or non-directory audit directory: ${champDir}`,
      );
    }
    const canonicalDir = fs.realpathSync(champDir);
    const rel = path.relative(canonicalRoot, canonicalDir);
    if (rel.startsWith("..") || path.isAbsolute(rel)) {
      throw new Error(
        `Refusing audit directory outside workspace root: ${champDir}`,
      );
    }
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
  }

  try {
    const fileStat = fs.lstatSync(targetPath);
    if (fileStat.isSymbolicLink() || !fileStat.isFile()) {
      throw new Error(
        `Refusing to follow symlink or non-regular audit file: ${targetPath}`,
      );
    }
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
  }
}

function openAuditFileNoFollowSync(
  workspaceRoot: string,
  targetPath: string,
  flags: number,
  mode?: number,
): number {
  assertNoSymlinkUnderWorkspaceSync(workspaceRoot, targetPath);
  const fd =
    mode !== undefined
      ? fs.openSync(targetPath, flags | O_NOFOLLOW, mode)
      : fs.openSync(targetPath, flags | O_NOFOLLOW);
  try {
    const stat = fs.fstatSync(fd);
    if (!stat.isFile()) {
      throw new Error(`Audit path is not a regular file: ${targetPath}`);
    }
    return fd;
  } catch (err) {
    fs.closeSync(fd);
    throw err;
  }
}

/**
 * Read the hash from the last non-empty JSONL line of `logPath` using a
 * bounded tail read rather than loading the entire audit log into memory.
 */
function readLastAuditHashSync(logPath: string): string | null {
  const fd = fs.openSync(logPath, fs.constants.O_RDONLY | O_NOFOLLOW);
  try {
    const stat = fs.fstatSync(fd);
    if (!stat.isFile() || stat.size === 0) return null;

    let windowBytes = Math.min(stat.size, TAIL_READ_BYTES);
    while (true) {
      const start = Math.max(0, stat.size - windowBytes);
      const len = stat.size - start;
      const buf = Buffer.allocUnsafe(len);
      const bytesRead = fs.readSync(fd, buf, 0, len, start);
      const text = buf.subarray(0, bytesRead).toString("utf-8");

      // Trim trailing newlines so we inspect the last actual entry line.
      const trimmedEnd = text.replace(/[\r\n]+$/, "");
      const lastNewline = trimmedEnd.lastIndexOf("\n");
      if (
        lastNewline !== -1 ||
        start === 0 ||
        windowBytes >= MAX_TAIL_READ_BYTES
      ) {
        const lastLine =
          lastNewline !== -1 ? trimmedEnd.slice(lastNewline + 1) : trimmedEnd;
        if (!lastLine) return null;
        const parsed = JSON.parse(lastLine) as Partial<AuditEntry>;
        if (
          typeof parsed.hash === "string" &&
          /^[0-9a-f]{64}$/.test(parsed.hash)
        ) {
          return parsed.hash;
        }
        return null;
      }

      windowBytes = Math.min(stat.size, windowBytes * 2, MAX_TAIL_READ_BYTES);
    }
  } finally {
    fs.closeSync(fd);
  }
}

function sleepMsSync(ms: number): void {
  try {
    Atomics.wait(SLEEP_BUF, 0, 0, ms);
  } catch {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      // Fallback busy wait only if Atomics.wait is disallowed on main thread.
    }
  }
}

export class AuditLog {
  readonly logPath: string;
  private readonly lockPath: string;
  private readonly secretScanner = new SecretScanner();
  private readonly maxEntrySizeBytes = 500;
  /** Hard cap on the pre-init pending queue. Prevents unbounded growth if
   *  initialize() never completes (e.g. disk full or workspace root missing). */
  private readonly MAX_PENDING = 100;
  private readonly fsync: (fd: number) => void;
  private pendingQueue: Array<{
    action: AuditActionType;
    details: string;
    sessionId?: string;
    traceId?: string;
  }> = [];
  private initialized = false;
  private closed = false;
  /** Records that could not be made durable; exported as a ops counter. */
  private droppedRecordCount = 0;

  private readonly workspaceRoot: string;

  constructor(
    workspaceRoot: string,
    fsync: (fd: number) => void = fs.fsyncSync,
  ) {
    this.workspaceRoot = workspaceRoot;
    this.logPath = path.join(workspaceRoot, ".champ", "audit.log");
    this.lockPath = `${this.logPath}.lock`;
    this.fsync = fsync;
  }

  /** Number of audit records lost before they could be written durably. */
  get droppedRecords(): number {
    return this.droppedRecordCount;
  }

  /** Genesis of the current log file (carried forward from a rotation). */
  private async readGenesis(): Promise<string> {
    try {
      const raw = await fs.promises.readFile(
        `${this.logPath}.genesis`,
        "utf-8",
      );
      const value = raw.trim();
      return /^[0-9a-f]{64}$/.test(value) ? value : "0".repeat(64);
    } catch {
      return "0".repeat(64);
    }
  }

  private readGenesisSync(): string {
    try {
      const raw = fs.readFileSync(`${this.logPath}.genesis`, "utf-8");
      const value = raw.trim();
      return /^[0-9a-f]{64}$/.test(value) ? value : "0".repeat(64);
    } catch {
      return "0".repeat(64);
    }
  }

  private readTailHashSync(): string {
    try {
      const hash = readLastAuditHashSync(this.logPath);
      if (hash) return hash;
    } catch {
      // New or unreadable log — fall back to genesis hash.
    }
    return this.readGenesisSync();
  }

  private withFileLockSync<T>(fn: () => T): T {
    assertNoSymlinkUnderWorkspaceSync(this.workspaceRoot, this.lockPath);
    const deadline = Date.now() + LOCK_TIMEOUT_MS;
    let lockFd: number | null = null;
    while (lockFd === null) {
      try {
        lockFd = fs.openSync(
          this.lockPath,
          fs.constants.O_WRONLY |
            fs.constants.O_CREAT |
            fs.constants.O_EXCL |
            O_NOFOLLOW,
          LOG_FILE_MODE,
        );
      } catch (err) {
        const code = (err as NodeJS.ErrnoException).code;
        if (code !== "EEXIST") throw err;
        try {
          const stat = fs.lstatSync(this.lockPath);
          if (stat.isSymbolicLink()) {
            throw new Error(
              `Refusing to follow symlink audit lock: ${this.lockPath}`,
            );
          }
          if (Date.now() - stat.mtimeMs > LOCK_STALE_MS) {
            fs.unlinkSync(this.lockPath);
            continue;
          }
        } catch (statErr) {
          if (
            statErr instanceof Error &&
            statErr.message.startsWith("Refusing to follow symlink")
          ) {
            throw statErr;
          }
          // Lock disappeared between EEXIST and lstat; retry immediately.
          continue;
        }
        if (Date.now() >= deadline) {
          throw new Error(`Timed out waiting for audit lock ${this.lockPath}`);
        }
        sleepMsSync(5);
      }
    }

    try {
      fs.writeSync(lockFd, `${process.pid}\n`);
    } catch {
      // Lock ownership is the file's exclusive creation; pid content is advisory.
    } finally {
      try {
        fs.closeSync(lockFd);
      } catch {
        // ignore
      }
    }

    try {
      return fn();
    } finally {
      try {
        fs.unlinkSync(this.lockPath);
      } catch {
        // ignore cleanup failure
      }
    }
  }

  async initialize(): Promise<void> {
    assertNoSymlinkUnderWorkspaceSync(this.workspaceRoot, this.logPath);
    await fs.promises.mkdir(path.dirname(this.logPath), {
      recursive: true,
      mode: LOG_DIR_MODE,
    });
    this.closed = false;
    this.withFileLockSync(() => {
      const fd = openAuditFileNoFollowSync(
        this.workspaceRoot,
        this.logPath,
        fs.constants.O_WRONLY | fs.constants.O_CREAT | fs.constants.O_APPEND,
        LOG_FILE_MODE,
      );
      try {
        try {
          fs.fchmodSync(fd, LOG_FILE_MODE);
        } catch {
          // Platform/filesystem may not support POSIX modes.
        }
      } finally {
        fs.closeSync(fd);
      }
    });
    this.initialized = true;

    // Drain any records that arrived before initialization
    for (const pending of this.pendingQueue) {
      this._writeEntry(
        pending.action,
        pending.details,
        pending.sessionId,
        pending.traceId,
      );
    }
    this.pendingQueue = [];
  }

  record(
    action: AuditActionType,
    details: string,
    sessionId?: string,
    traceId?: string,
  ): void {
    // Sinks are the last line of defence: callers pass raw tool args, command
    // text and paths, so redact here rather than trusting every call site.
    details = this.secretScanner.scan(details).redacted;
    const validTraceId =
      traceId && /^[0-9a-f]{32}$/.test(traceId) ? traceId : undefined;
    if (!this.initialized) {
      // Queue until log is ready; count (rather than silently swallow)
      // drops once the cap is hit so operators can alert on audit loss.
      if (this.pendingQueue.length >= this.MAX_PENDING) {
        this.droppedRecordCount++;
        return;
      }
      this.pendingQueue.push({
        action,
        details,
        sessionId,
        traceId: validTraceId,
      });
      return;
    }
    if (this.closed) {
      this.droppedRecordCount++;
      return;
    }
    this._writeEntry(action, details, sessionId, validTraceId);
  }

  private _writeEntry(
    action: AuditActionType,
    details: string,
    sessionId?: string,
    traceId?: string,
  ): void {
    const truncated = details.slice(0, this.maxEntrySizeBytes);
    const timestamp = new Date().toISOString();
    const entryWithoutHash = {
      timestamp,
      action,
      details: truncated,
      sessionId,
      traceId,
    };

    try {
      this.withFileLockSync(() => {
        const currentPrev = this.readTailHashSync();
        const hash = crypto
          .createHash("sha256")
          .update(currentPrev + JSON.stringify(entryWithoutHash))
          .digest("hex");

        const entry: AuditEntry = { ...entryWithoutHash, hash };

        const fd = openAuditFileNoFollowSync(
          this.workspaceRoot,
          this.logPath,
          fs.constants.O_WRONLY | fs.constants.O_CREAT | fs.constants.O_APPEND,
          LOG_FILE_MODE,
        );
        try {
          try {
            fs.fchmodSync(fd, LOG_FILE_MODE);
          } catch {
            // Ignore on platforms without fchmod support.
          }
          fs.writeSync(fd, JSON.stringify(entry) + "\n", undefined, "utf-8");
          this.fsync(fd);
        } finally {
          fs.closeSync(fd);
        }
      });
    } catch {
      this.droppedRecordCount++;
    }
  }

  async verify(): Promise<AuditVerification> {
    return AuditLog.verifyFile(this.logPath, await this.readGenesis());
  }

  /**
   * Verify the hash chain of any audit log file. `genesisHash` must be set
   * when verifying a log that was created by rotating a previous one.
   */
  static async verifyFile(
    logPath: string,
    genesisHash = "0".repeat(64),
  ): Promise<AuditVerification> {
    try {
      const stat = await fs.promises.stat(logPath);
      if (stat.size > 50 * 1024 * 1024) {
        // 50MB limit — reading into memory would risk OOM
        return { valid: false, totalEntries: -1, tooLarge: true };
      }
      const stream = fs.createReadStream(logPath, { encoding: "utf-8" });
      const rl = readline.createInterface({
        input: stream,
        crlfDelay: Infinity,
      });
      let prevHash = genesisHash;
      let totalEntries = 0;
      let firstBrokenAt: number | undefined;
      try {
        for await (const line of rl) {
          if (!line.trim()) continue;
          totalEntries++;
          if (firstBrokenAt !== undefined) continue;
          let entry: AuditEntry;
          try {
            entry = JSON.parse(line) as AuditEntry;
          } catch {
            firstBrokenAt = totalEntries;
            continue;
          }
          const { hash, ...rest } = entry;
          const expected = crypto
            .createHash("sha256")
            .update(prevHash + JSON.stringify(rest))
            .digest("hex");
          if (expected !== hash) {
            firstBrokenAt = totalEntries;
            continue;
          }
          prevHash = hash;
        }
      } finally {
        rl.close();
        stream.destroy();
      }
      if (totalEntries === 0) {
        return { valid: true, totalEntries: 0, lastHash: genesisHash };
      }
      if (firstBrokenAt !== undefined) {
        return {
          valid: false,
          totalEntries,
          firstBrokenAt,
        };
      }
      return { valid: true, totalEntries, lastHash: prevHash };
    } catch (err: unknown) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") {
        // File doesn't exist — not tampered, just empty/new log
        return { valid: true, totalEntries: 0, lastHash: genesisHash };
      }
      return { valid: false, totalEntries: 0 };
    }
  }

  /**
   * Rotate the active log into a timestamped archive and start a fresh file.
   * The archived log's final hash is persisted as the new file's genesis, so
   * the chain remains continuous and verifiable across rotations. Callers
   * must close any active write stream first (e.g. `await log.close()`).
   */
  static async rotate(workspaceRoot: string): Promise<string | undefined> {
    const champDir = path.join(workspaceRoot, ".champ");
    const active = path.join(champDir, "audit.log");
    let lastHash = "0".repeat(64);
    try {
      lastHash = readLastAuditHashSync(active) ?? "0".repeat(64);
    } catch {
      return undefined; // no active log to rotate
    }
    const stamp = new Date().toISOString().replace(/[:.]/g, "-");
    const archive = path.join(champDir, `audit-${stamp}.log`);
    await fs.promises.rename(active, archive);
    await fs.promises.writeFile(`${active}.genesis`, `${lastHash}\n`, {
      encoding: "utf-8",
      mode: LOG_FILE_MODE,
    });
    return archive;
  }

  /** Synchronous close: marks the log closed without throwing. */
  closeSync(): void {
    this.closed = true;
    // Pending entries at close time are discarded, and counted as loss.
    this.droppedRecordCount += this.pendingQueue.length;
    this.pendingQueue = [];
  }

  close(): Promise<void> {
    this.closeSync();
    return Promise.resolve();
  }
}
