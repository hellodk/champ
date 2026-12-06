import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import * as esbuild from "esbuild";
import { describe, expect, it } from "vitest";

const FIXTURE = path.resolve(__dirname, "fixtures/theme-probe-child.ts");

function track(child: ChildProcessWithoutNullStreams) {
  let output = "";
  const append = (chunk: Buffer) => {
    output += chunk.toString("utf8");
  };
  child.stdout.on("data", append);
  child.stderr.on("data", append);
  return {
    get raw() {
      return output;
    },
    get normalized() {
      return output.replace(/\r/g, "");
    },
    waitFor(token: string, timeoutMs = 8000): Promise<void> {
      if (output.includes(token)) return Promise.resolve();
      return new Promise((resolve, reject) => {
        const check = () => {
          if (output.includes(token)) {
            cleanup();
            resolve();
          }
        };
        const timer = setTimeout(() => {
          cleanup();
          reject(
            new Error(
              `timed out waiting for ${JSON.stringify(token)}; output: ${JSON.stringify(output)}`,
            ),
          );
        }, timeoutMs);
        const cleanup = () => {
          clearTimeout(timer);
          child.stdout.off("data", check);
          child.stderr.off("data", check);
        };
        child.stdout.on("data", check);
        child.stderr.on("data", check);
      });
    },
  };
}

async function buildChild(): Promise<string> {
  const dir = mkdtempSync(path.join(tmpdir(), "champ-theme-pty-"));
  const outfile = path.join(dir, "child.cjs");
  await esbuild.build({
    entryPoints: [FIXTURE],
    bundle: true,
    platform: "node",
    format: "cjs",
    outfile,
    logLevel: "silent",
  });
  return outfile;
}

describe.skipIf(process.platform === "win32")(
  "OSC 11 probe over a real pseudo-terminal (#279)",
  () => {
    it("consumes a BEL-terminated reply, restores modes, and leaks no bytes", async () => {
      const childPath = await buildChild();
      const child = spawn(
        "script",
        [
          "-qec",
          `${process.execPath} ${JSON.stringify(childPath)}`,
          "/dev/null",
        ],
        {
          stdio: ["pipe", "pipe", "pipe"],
          env: { ...process.env, TERM: "xterm-256color" },
        },
      );
      const output = track(child);

      try {
        await output.waitFor("READY");
        // The query is written only after raw/no-echo mode is active. Waiting
        // for it avoids racing the line discipline's echo of injected input.
        await output.waitFor("\u001b]11;?\u001b\\");
        child.stdin.write("\u001b]11;rgb:0000/0000/0000\u0007");
        await output.waitFor("REPLY_NULL=");

        expect(output.normalized).toContain("THEME=dark");
        expect(output.normalized).toContain("\nMODES_EQUAL=true");
        expect(output.normalized).toContain("\nREPLY_NULL=false");
        expect(output.normalized).not.toContain("rgb:");
      } finally {
        child.kill("SIGKILL");
      }
    }, 20000);
  },
);
