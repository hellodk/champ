/**
 * Clipboard writes for the terminal TUI (#231).
 *
 * A local session uses the platform clipboard helper. Remote, tmux and screen
 * sessions use OSC 52, wrapped in the multiplexer's passthrough sequence when
 * needed. Exactly one path is used per copy so the clipboard is never written
 * twice (and so a remote terminal does not race a local helper).
 */
import { spawn } from "node:child_process";

export interface ClipboardEnvironment {
  platform: NodeJS.Platform;
  env: Record<string, string | undefined>;
}

export type ClipboardTarget =
  | {
      kind: "native";
      command: string;
      args: string[];
      candidates?: Array<{ command: string; args: string[] }>;
    }
  | { kind: "osc52"; tmux: boolean; screen: boolean };

export interface ClipboardDeps {
  environment?: ClipboardEnvironment;
  run?: (command: string, args: string[], input: string) => Promise<boolean>;
  write?: (sequence: string) => void;
}

export type ClipboardPath = "native" | "osc52";

export function chooseClipboardTarget(
  environment: ClipboardEnvironment,
): ClipboardTarget {
  const { platform, env } = environment;
  const tmux = Boolean(env.TMUX);
  const screen = Boolean(env.STY);
  const remote =
    Boolean(env.SSH_TTY) ||
    Boolean(env.SSH_CONNECTION) ||
    Boolean(env.SSH_CLIENT);
  if (remote || tmux || screen) {
    return { kind: "osc52", tmux, screen };
  }
  if (platform === "darwin") {
    return { kind: "native", command: "pbcopy", args: [] };
  }
  if (platform === "win32") {
    return { kind: "native", command: "clip.exe", args: [] };
  }
  if (platform === "linux") {
    const candidates: Array<{ command: string; args: string[] }> = [];
    if (env.WAYLAND_DISPLAY) {
      candidates.push({ command: "wl-copy", args: [] });
    }
    if (env.DISPLAY) {
      candidates.push({
        command: "xclip",
        args: ["-selection", "clipboard"],
      });
    }
    if (candidates.length > 0) {
      const primary = candidates[0];
      return {
        kind: "native",
        command: primary.command,
        args: primary.args,
        ...(candidates.length > 1 ? { candidates } : {}),
      };
    }
  }
  return { kind: "osc52", tmux: false, screen: false };
}

export function buildOsc52Sequence(
  text: string,
  options: { tmux?: boolean; screen?: boolean } = {},
): string {
  const payload = Buffer.from(text, "utf8").toString("base64");
  const osc = `\x1b]52;c;${payload}\x07`;
  if (options.tmux) return `\x1bPtmux;\x1b${osc}\x1b\\`;
  if (options.screen) return `\x1bP${osc}\x1b\\`;
  return osc;
}

function defaultRun(
  command: string,
  args: string[],
  input: string,
): Promise<boolean> {
  return new Promise((resolve) => {
    const child = spawn(command, args, { stdio: ["pipe", "ignore", "ignore"] });
    let settled = false;
    const finish = (ok: boolean): void => {
      if (settled) return;
      settled = true;
      resolve(ok);
    };
    child.on("error", () => finish(false));
    child.on("close", (code) => finish(code === 0));
    child.stdin.on("error", () => finish(false));
    child.stdin.end(input, "utf8");
  });
}

/** Write text to the clipboard, falling back to OSC 52 if a helper fails. */
export async function writeToClipboard(
  text: string,
  deps: ClipboardDeps = {},
): Promise<ClipboardPath> {
  const environment =
    deps.environment ??
    ({
      platform: process.platform,
      env: process.env as Record<string, string | undefined>,
    } satisfies ClipboardEnvironment);
  const run = deps.run ?? defaultRun;
  const write =
    deps.write ?? ((sequence: string) => process.stdout.write(sequence));
  const target = chooseClipboardTarget(environment);
  if (target.kind === "native") {
    const helpers = target.candidates ?? [
      { command: target.command, args: target.args },
    ];
    for (const helper of helpers) {
      try {
        if (await run(helper.command, helper.args, text)) return "native";
      } catch {
        // Fall through to next candidate helper when not executable.
      }
    }
  }
  write(
    buildOsc52Sequence(
      text,
      target.kind === "osc52"
        ? { tmux: target.tmux, screen: target.screen }
        : {},
    ),
  );
  return "osc52";
}

/**
 * Detect Ctrl+Shift+C in terminals that send it through (CSI-u and
 * modifyOtherKeys). Terminals that consume the shortcut still get
 * copy-on-release from the TUI.
 */
export function isCopyShortcut(
  input: string,
  meta: boolean,
  key: { ctrl?: boolean; shift?: boolean } = {},
): boolean {
  const sequence = input.startsWith("\x1b") ? input.slice(1) : input;
  if (
    meta &&
    (sequence === "[202;6u" ||
      sequence === "[27;6;99~" ||
      sequence === "[27;6;67~")
  ) {
    return true;
  }
  return Boolean(key.ctrl && key.shift && (input === "c" || input === "C"));
}
