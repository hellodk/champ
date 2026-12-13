/**
 * Semantic colour roles for the Ink TUI.
 *
 * Components never choose hex values. They choose a role, and the active
 * palette maps that role to a colour appropriate for the terminal background.
 */
import * as fs from "fs";
import * as tty from "tty";

export type ThemeName = "dark" | "light";

export type SemanticRole =
  | "accent"
  | "success"
  | "warning"
  | "error"
  | "muted"
  | "highlight"
  | "surface"
  | "userBlock"
  | "text"
  | "border"
  | "panelTitle";

export type Palette = Record<SemanticRole, string>;

/** Canonical dark-theme hex tokens (Champ aurora: teal chrome, gold prompts). */
export const CHAMP_DARK_HEX = {
  accent: "#2EE6C5",
  success: "#3DDC97",
  warning: "#FFCA28",
  error: "#FF6B7A",
  muted: "#7A8A9E",
  highlight: "#FFB84D",
  surface: "#121820",
  userBlock: "#1A2432",
  text: "#E8EDF4",
  border: "#2A3544",
  panelTitle: "#5CE1E6",
} as const satisfies Palette;

/** Canonical light-theme hex tokens. */
export const CHAMP_LIGHT_HEX = {
  accent: "#0D9B86",
  success: "#137A46",
  warning: "#8A6D00",
  error: "#C41E3A",
  muted: "#5C6778",
  highlight: "#C47A00",
  surface: "#F5F7FA",
  userBlock: "#E4EBF4",
  text: "#121820",
  border: "#C5CED9",
  panelTitle: "#0D9B86",
} as const satisfies Palette;

export const PALETTES: Record<ThemeName, Palette> = {
  dark: { ...CHAMP_DARK_HEX },
  light: { ...CHAMP_LIGHT_HEX },
};

/** Palette used when NO_COLOR is set: no SGR colour codes are emitted. */
export const NO_COLOR_PALETTE: Palette = {
  accent: "",
  success: "",
  warning: "",
  error: "",
  muted: "",
  highlight: "",
  surface: "",
  userBlock: "",
  text: "",
  border: "",
  panelTitle: "",
};

export type ThemeEnv = Record<string, string | undefined>;

/**
 * Ink emits bold SGR even when the colour is an empty string. Callers that
 * use Ink's `Text` directly must skip `bold` when this is false.
 */
export function allowTextStyle(env: ThemeEnv = process.env): boolean {
  return !(env.NO_COLOR && env.NO_COLOR !== "0");
}

/** Resolve the actual palette, honouring NO_COLOR at paint time. */
export function paletteFor(
  theme: ThemeName,
  env: ThemeEnv = process.env,
): Palette {
  if (env.NO_COLOR && env.NO_COLOR !== "0") return NO_COLOR_PALETTE;
  return PALETTES[theme];
}

/** Parse the reply to an OSC 11 terminal-background query. */
export function parseOsc11Response(input: string | null): ThemeName | null {
  if (!input) return null;
  const match = /\]11;rgb:([0-9a-f]{4})\/([0-9a-f]{4})\/([0-9a-f]{4})/i.exec(
    input,
  );
  if (!match) return null;
  const components = match.slice(1, 4).map((part) => {
    const value = Number.parseInt(part, 16) >> 8;
    return value;
  });
  const luminance =
    0.2126 * components[0] + 0.7152 * components[1] + 0.0722 * components[2];
  return luminance < 128 ? "dark" : "light";
}

function srgbChannel(value: number): number {
  const normalized = value / 255;
  return normalized <= 0.04045
    ? normalized / 12.92
    : ((normalized + 0.055) / 1.055) ** 2.4;
}

function relativeLuminance(hex: string): number {
  const value = hex.replace("#", "");
  const r = srgbChannel(Number.parseInt(value.slice(0, 2), 16));
  const g = srgbChannel(Number.parseInt(value.slice(2, 4), 16));
  const b = srgbChannel(Number.parseInt(value.slice(4, 6), 16));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** WCAG contrast ratio, used to keep every palette legible. */
export function contrastRatio(foreground: string, background: string): number {
  const a = relativeLuminance(foreground);
  const b = relativeLuminance(background);
  const light = Math.max(a, b);
  const dark = Math.min(a, b);
  return (light + 0.05) / (dark + 0.05);
}

/**
 * Resolve the theme synchronously. Explicit overrides win, then an OSC 11
 * reply, then environment fallbacks, then dark.
 */
export function resolveTheme(
  env: ThemeEnv,
  probeReply?: string | ThemeName | null,
  fallback: ThemeName = "dark",
): ThemeName {
  const explicit = env.CHAMP_THEME?.toLowerCase();
  if (explicit === "dark" || explicit === "light") return explicit;
  if (env.NO_COLOR && env.NO_COLOR !== "0") return "dark";
  if (env.FORCE_COLOR === "0") return "dark";

  const probed =
    probeReply === "dark" || probeReply === "light"
      ? probeReply
      : parseOsc11Response(probeReply ?? null);
  if (probed) return probed;

  const colorFgBg = env.COLORFGBG?.split(";");
  if (colorFgBg && colorFgBg.length >= 2) {
    const background = Number.parseInt(colorFgBg[1], 10);
    if (Number.isInteger(background))
      return background === 15 ? "light" : "dark";
  }
  if (env.TERM_PROGRAM) return "dark";
  return fallback;
}

/** Offset just past the first OSC 11 terminator (BEL or ST), or -1. */
export function osc11ReplyEnd(input: string): number {
  const bel = input.indexOf("\u0007");
  const st = input.indexOf("\u001b\\");
  if (bel < 0) return st < 0 ? -1 : st + 2;
  if (st < 0) return bel + 1;
  return Math.min(bel + 1, st + 2);
}

/** Whether a buffer contains a complete OSC 11 reply. */
export function osc11ReplyComplete(input: string): boolean {
  return osc11ReplyEnd(input) >= 0;
}

/**
 * Ask the terminal for its background colour. The query goes to /dev/tty (or
 * stdout) and the reply is read from process.stdin when it is a TTY, so the
 * response is consumed from the same stream Ink will later read. Falling back
 * to a dedicated /dev/tty fd when stdin is not a TTY keeps piped runs clean.
 *
 * The tty must be raw and no-echo before the query: the reply ends in BEL or
 * ST, not a newline, so in canonical mode it would never satisfy a read and
 * would be echoed into the visible TUI.
 */
export function probeTerminalBackground(
  timeoutMs = 150,
): Promise<string | null> {
  if (!process.stdout.isTTY || process.env.TERM === "dumb") {
    return Promise.resolve(null);
  }

  return new Promise((resolve) => {
    const stdinTty =
      process.stdin.isTTY && typeof process.stdin.setRawMode === "function"
        ? (process.stdin as tty.ReadStream)
        : null;
    let fd = -1;
    let stream: tty.ReadStream | undefined;
    let openedFd = false;
    let raw = false;
    let previousRawMode = false;
    let settled = false;
    let buffer = "";
    let timer: NodeJS.Timeout | undefined;

    const drainFd = () => {
      if (fd < 0) return;
      const scratch = Buffer.alloc(256);
      for (;;) {
        try {
          if (fs.readSync(fd, scratch, 0, scratch.length, null) <= 0) return;
        } catch {
          return; // EAGAIN: the queue is empty.
        }
      }
    };

    const onData = (chunk: Buffer) => {
      buffer += chunk.toString("utf8");
      const end = osc11ReplyEnd(buffer);
      if (end >= 0) {
        const reply = buffer.slice(0, end);
        const remainder = buffer.slice(end);
        if (openedFd) {
          drainFd();
        } else if (remainder.length > 0) {
          try {
            stream!.unshift(Buffer.from(remainder, "utf8"));
          } catch {
            // If unshift fails, remainder is lost; better than leaking OSC.
          }
        }
        finish(reply);
      }
    };
    const onError = () => finish(null);

    const finish = (value: string | null) => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      if (stream) {
        stream.off("data", onData);
        stream.off("error", onError);
        try {
          if (raw && stream.isRaw !== previousRawMode) {
            stream.setRawMode(previousRawMode);
          }
        } catch {
          // Terminal may already be gone.
        }
        if (openedFd) {
          try {
            stream.destroy();
          } catch {
            // Ignore teardown errors.
          }
        } else {
          // Borrowed process.stdin: pause so leftover bytes do not flow into
          // Ink before it attaches its own handlers.
          try {
            stream.pause();
          } catch {
            // Ignore pause errors.
          }
        }
      }
      if (openedFd && fd >= 0) {
        try {
          fs.closeSync(fd);
        } catch {
          // Ignore close errors from a terminal that already went away.
        }
      }
      resolve(value);
    };

    try {
      if (stdinTty) {
        stream = stdinTty;
        fd = (stdinTty as unknown as { fd?: number }).fd ?? -1;
        stream.resume();
      } else {
        fd = fs.openSync("/dev/tty", "r+");
        openedFd = true;
        stream = new tty.ReadStream(fd);
      }
      previousRawMode = stream.isRaw === true;
      stream.setRawMode(true);
      raw = true;
      stream.on("data", onData);
      stream.on("error", onError);
      timer = setTimeout(() => finish(null), timeoutMs);
      const query = "\u001b]11;?\u001b\\";
      if (openedFd) {
        fs.writeSync(fd, query);
      } else {
        process.stdout.write(query);
      }
    } catch {
      finish(null);
    }
  });
}

/** Async entry point used once, before the Ink renderer starts. */
export async function detectTheme(
  env: ThemeEnv = process.env,
): Promise<ThemeName> {
  const forced = env.CHAMP_THEME?.toLowerCase();
  if (forced === "dark" || forced === "light") return forced;
  return resolveTheme(env, await probeTerminalBackground());
}

/**
 * A `--theme` flag wins over CHAMP_THEME and terminal auto-detection. The CLI
 * adapter passes it through the runtime so the TUI stays free of argv parsing.
 */
export function resolveRuntimeTheme(
  runtime: { theme?: ThemeName },
  env: ThemeEnv = process.env,
): ThemeName {
  if (runtime.theme) return runtime.theme;
  return resolveTheme(env);
}

/** Build the environment used for async terminal-background detection. */
export function themeEnvForRuntime(
  runtime: { theme?: ThemeName },
  env: ThemeEnv = process.env,
): ThemeEnv {
  return runtime.theme ? { ...env, CHAMP_THEME: runtime.theme } : env;
}
