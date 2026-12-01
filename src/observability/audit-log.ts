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
const SLEEP_BUF = new Int32Array(new SharedArrayBuffer(4));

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

  constructor(
    workspaceRoot: string,
    fsync: (fd: number) => void = fs.fsyncSync,
  ) {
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
      const content = fs.readFileSync(this.logPath, "utf-8");
      const lines = content.trim().split("\n").filter(Boolean);
      if (lines.length > 0) {
        const last = JSON.parse(lines[lines.length - 1]) as AuditEntry;
        if (typeof last.hash === "string" && /^[0-9a-f]{64}$/.test(last.hash)) {
          return last.hash;
        }
      }
    } catch {
      // New or unreadable log — fall back to genesis hash.
    }
    return this.readGenesisSync();
  }

  private withFileLockSync<T>(fn: () => T): T {
    const deadline = Date.now() + LOCK_TIMEOUT_MS;
    let lockFd: number | null = null;
    while (lockFd === null) {
      try {
        lockFd = fs.openSync(this.lockPath, "wx", LOG_FILE_MODE);
      } catch (err) {
        const code = (err as NodeJS.ErrnoException).code;
        if (code !== "EEXIST") throw err;
        try {
          const stat = fs.statSync(this.lockPath);
          if (Date.now() - stat.mtimeMs > LOCK_STALE_MS) {
            fs.unlinkSync(this.lockPath);
            continue;
          }
        } catch {
          // Lock disappeared between EEXIST and stat; retry immediately.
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
    await fs.promises.mkdir(path.dirname(this.logPath), {
      recursive: true,
      mode: LOG_DIR_MODE,
    });
    this.closed = false;
    this.withFileLockSync(() => {
      if (!fs.existsSync(this.logPath)) {
        const fd = fs.openSync(this.logPath, "a", LOG_FILE_MODE);
        fs.closeSync(fd);
      } else {
        try {
          fs.chmodSync(this.logPath, LOG_FILE_MODE);
        } catch {
          // Platform/filesystem may not support POSIX modes.
        }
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

        const fd = fs.openSync(this.logPath, "a", LOG_FILE_MODE);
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
      const content = await fs.promises.readFile(logPath, "utf-8");
      const lines = content.trim().split("\n").filter(Boolean);
      if (lines.length === 0) {
        return { valid: true, totalEntries: 0, lastHash: genesisHash };
      }
      let prevHash = genesisHash;
      for (let i = 0; i < lines.length; i++) {
        let entry: AuditEntry;
        try {
          entry = JSON.parse(lines[i]) as AuditEntry;
        } catch {
          return {
            valid: false,
            totalEntries: lines.length,
            firstBrokenAt: i + 1,
          };
        }
        const { hash, ...rest } = entry;
        const expected = crypto
          .createHash("sha256")
          .update(prevHash + JSON.stringify(rest))
          .digest("hex");
        if (expected !== hash) {
          return {
            valid: false,
            totalEntries: lines.length,
            firstBrokenAt: i + 1,
          };
        }
        prevHash = hash;
      }
      return { valid: true, totalEntries: lines.length, lastHash: prevHash };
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
      const content = await fs.promises.readFile(active, "utf-8");
      const lines = content.trim().split("\n").filter(Boolean);
      if (lines.length > 0) {
        lastHash = (JSON.parse(lines[lines.length - 1]) as AuditEntry).hash;
      }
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
