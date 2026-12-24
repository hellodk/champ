/**
 * Long-lived `champ --rpc` child for the extension MR-2 path.
 */
import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { ChampClient } from "../sdk/client";
import type { RpcNotification } from "../sdk/contract";

export type ChampRpcProcessOptions = {
  binary: string;
  workspaceRoot: string;
  permissionProfile?: string;
  trustWorkspace?: boolean;
  extraArgs?: string[];
};

export class ChampRpcProcess {
  private readonly child: ChildProcessWithoutNullStreams;
  private readonly client: ChampClient;
  private readonly notificationListeners = new Set<
    (n: RpcNotification) => void
  >();
  private stdoutBuf = "";
  private disposed = false;

  constructor(options: ChampRpcProcessOptions) {
    const args = ["--rpc"];
    if (options.permissionProfile) {
      args.push("--permission-profile", options.permissionProfile);
    }
    if (options.extraArgs?.length) args.push(...options.extraArgs);

    this.child = spawn(options.binary, args, {
      cwd: options.workspaceRoot,
      stdio: ["pipe", "pipe", "pipe"],
      env: {
        ...process.env,
        CHAMP_TRUST_WORKSPACE: options.trustWorkspace ? "1" : "0",
      },
    });

    this.client = new ChampClient({
      write: (line) => {
        if (this.disposed) return;
        this.child.stdin.write(line);
      },
      onNotification: (n) => {
        for (const listener of this.notificationListeners) listener(n);
      },
    });

    this.child.stdout.setEncoding("utf8");
    this.child.stdout.on("data", (chunk: string) => {
      this.stdoutBuf += chunk;
      let nl = this.stdoutBuf.indexOf("\n");
      while (nl >= 0) {
        const line = this.stdoutBuf.slice(0, nl);
        this.stdoutBuf = this.stdoutBuf.slice(nl + 1);
        this.client.handleLine(line);
        nl = this.stdoutBuf.indexOf("\n");
      }
    });

    this.child.stderr.on("data", (chunk: Buffer | string) => {
      const text = typeof chunk === "string" ? chunk : chunk.toString("utf8");
      if (text.trim()) console.warn("[champ-rpc]", text.trim());
    });
  }

  getClient(): ChampClient {
    return this.client;
  }

  onNotification(listener: (n: RpcNotification) => void): () => void {
    this.notificationListeners.add(listener);
    return () => this.notificationListeners.delete(listener);
  }

  async connect(): Promise<void> {
    await this.client.getState();
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.child.stdin.end();
    this.child.kill();
  }
}
