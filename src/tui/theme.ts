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

/** Default (aurora) palettes — kept for tests and backwards compatibility. */
export const PALETTES: Record<ThemeName, Palette> = {
  dark: { ...CHAMP_DARK_HEX },
  light: { ...CHAMP_LIGHT_HEX },
};

export const PALETTE_PRESET_NAMES = [
  "aurora",
  "ember",
  "violet",
  "frost",
  "slate",
  "rose",
  "copper",
  "forest",
  "indigo",
  "lime",
] as const;

export type PalettePresetName = (typeof PALETTE_PRESET_NAMES)[number];

const SHARED_DARK_STATUS = {
  success: CHAMP_DARK_HEX.success,
  warning: CHAMP_DARK_HEX.warning,
  error: CHAMP_DARK_HEX.error,
} as const;

const SHARED_LIGHT_STATUS = {
  success: CHAMP_LIGHT_HEX.success,
  warning: CHAMP_LIGHT_HEX.warning,
  error: CHAMP_LIGHT_HEX.error,
} as const;

/** Named accent families; set `CHAMP_PALETTE` to one of these names at launch. */
export const PALETTE_PRESETS: Record<
  PalettePresetName,
  Record<ThemeName, Palette>
> = {
  aurora: {
    dark: { ...CHAMP_DARK_HEX },
    light: { ...CHAMP_LIGHT_HEX },
  },
  ember: {
    dark: {
      ...SHARED_DARK_STATUS,
      accent: "#FF8F5C",
      muted: "#8A7A6E",
      highlight: "#FFD166",
      surface: "#14110F",
      userBlock: "#221C18",
      text: "#F4EDE6",
      border: "#3D342E",
      panelTitle: "#FFB380",
    },
    light: {
      ...SHARED_LIGHT_STATUS,
      accent: "#C44E12",
      muted: "#6B5E54",
      highlight: "#9A6A00",
      surface: "#FAF6F2",
      userBlock: "#F0E6DC",
      text: "#1A1410",
      border: "#D4C4B5",
      panelTitle: "#C44E12",
    },
  },
  violet: {
    dark: {
      ...SHARED_DARK_STATUS,
      accent: "#D946EF",
      muted: "#9D8BB0",
      highlight: "#F0ABFC",
      surface: "#0F0A14",
      userBlock: "#1A1224",
      text: "#EDE4F7",
      border: "#332544",
      panelTitle: "#E879F9",
    },
    light: {
      ...SHARED_LIGHT_STATUS,
      accent: "#A21CAF",
      muted: "#6B5C7A",
      highlight: "#86198F",
      surface: "#FAF5FF",
      userBlock: "#EDE4F7",
      text: "#1A1024",
      border: "#D8B4FE",
      panelTitle: "#A21CAF",
    },
  },
  frost: {
    dark: {
      ...SHARED_DARK_STATUS,
      accent: "#5EB3FF",
      muted: "#7A8FA6",
      highlight: "#FFB84D",
      surface: "#0E1419",
      userBlock: "#152028",
      text: "#E8F1FA",
      border: "#2A3A4D",
      panelTitle: "#7CC4FF",
    },
    light: {
      ...SHARED_LIGHT_STATUS,
      accent: "#2563EB",
      muted: "#5C6B7A",
      highlight: "#C47A00",
      surface: "#F3F8FF",
      userBlock: "#E0EDFF",
      text: "#0F172A",
      border: "#BFDBFE",
      panelTitle: "#2563EB",
    },
  },
  slate: {
    dark: {
      ...SHARED_DARK_STATUS,
      accent: "#8B9CB3",
      muted: "#6E7A88",
      highlight: "#E6C27A",
      surface: "#121416",
      userBlock: "#1C1F23",
      text: "#E6EAEF",
      border: "#2E3338",
      panelTitle: "#A8B8CC",
    },
    light: {
      ...SHARED_LIGHT_STATUS,
      accent: "#4B5563",
      muted: "#6B7280",
      highlight: "#92400E",
      surface: "#F4F5F6",
      userBlock: "#E8EAED",
      text: "#111827",
      border: "#C4C9D0",
      panelTitle: "#374151",
    },
  },
  rose: {
    dark: {
      ...SHARED_DARK_STATUS,
      accent: "#FB7185",
      muted: "#A88A94",
      highlight: "#FDA4AF",
      surface: "#140C10",
      userBlock: "#211018",
      text: "#FCE7F3",
      border: "#4A2834",
      panelTitle: "#F472B6",
    },
    light: {
      ...SHARED_LIGHT_STATUS,
      accent: "#BE123C",
      muted: "#7A5C68",
      highlight: "#9F1239",
      surface: "#FFF5F7",
      userBlock: "#FFE4E9",
      text: "#1F0A12",
      border: "#FECDD3",
      panelTitle: "#BE123C",
    },
  },
  copper: {
    dark: {
      ...SHARED_DARK_STATUS,
      accent: "#E39B5C",
      muted: "#9A846E",
      highlight: "#F5D0A0",
      surface: "#12100C",
      userBlock: "#1E1812",
      text: "#F2E8DC",
      border: "#3D3226",
      panelTitle: "#D4A574",
    },
    light: {
      ...SHARED_LIGHT_STATUS,
      accent: "#B45309",
      muted: "#6B5A48",
      highlight: "#92400E",
      surface: "#FAF6F0",
      userBlock: "#F0E4D4",
      text: "#1C1408",
      border: "#D6C4A8",
      panelTitle: "#B45309",
    },
  },
  forest: {
    dark: {
      ...SHARED_DARK_STATUS,
      accent: "#4ADE80",
      muted: "#7A9A82",
      highlight: "#A3E635",
      surface: "#0A120E",
      userBlock: "#121F18",
      text: "#E4F5EA",
      border: "#243D2E",
      panelTitle: "#6EE7B7",
    },
    light: {
      ...SHARED_LIGHT_STATUS,
      accent: "#15803D",
      muted: "#5C7264",
      highlight: "#3F6212",
      surface: "#F2FAF5",
      userBlock: "#DCFCE7",
      text: "#0A1F14",
      border: "#BBF7D0",
      panelTitle: "#15803D",
    },
  },
  indigo: {
    dark: {
      ...SHARED_DARK_STATUS,
      accent: "#818CF8",
      muted: "#8B93B0",
      highlight: "#A5B4FC",
      surface: "#0C0E18",
      userBlock: "#141826",
      text: "#E8EAFF",
      border: "#2E3454",
      panelTitle: "#A5B4FC",
    },
    light: {
      ...SHARED_LIGHT_STATUS,
      accent: "#4338CA",
      muted: "#5C6280",
      highlight: "#3730A3",
      surface: "#F5F6FF",
      userBlock: "#E0E7FF",
      text: "#0F1028",
      border: "#C7D2FE",
      panelTitle: "#4338CA",
    },
  },
  lime: {
    dark: {
      ...SHARED_DARK_STATUS,
      accent: "#BEF264",
      muted: "#94A36E",
      highlight: "#D9F99D",
      surface: "#101208",
      userBlock: "#1A2010",
      text: "#EEF6E0",
      border: "#344022",
      panelTitle: "#D9F99D",
    },
    light: {
      ...SHARED_LIGHT_STATUS,
      accent: "#65A30D",
      muted: "#6B7354",
      highlight: "#4D7C0F",
      surface: "#F7FAEE",
      userBlock: "#ECFCCB",
      text: "#141A08",
      border: "#D9F99D",
      panelTitle: "#65A30D",
    },
  },
};

export function resolvePalettePreset(env: ThemeEnv): PalettePresetName {
  const raw = env.CHAMP_PALETTE?.trim().toLowerCase();
  const fallback: PalettePresetName = "violet";
  if (!raw) return fallback;
  return (PALETTE_PRESET_NAMES as readonly string[]).includes(raw)
    ? (raw as PalettePresetName)
    : fallback;
}

export function palettePresetLabel(name: PalettePresetName): string {
  switch (name) {
    case "aurora":
      return "Aurora (teal chrome)";
    case "ember":
      return "Ember (warm coral)";
    case "violet":
      return "Violet (magenta accent)";
    case "frost":
      return "Frost (cool blue)";
    case "slate":
      return "Slate (neutral)";
    case "rose":
      return "Rose (pink chrome)";
    case "copper":
      return "Copper (bronze chrome)";
    case "forest":
      return "Forest (green chrome)";
    case "indigo":
      return "Indigo (periwinkle chrome)";
    case "lime":
      return "Lime (chartreuse chrome)";
    default:
      return name;
  }
}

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
  const preset = resolvePalettePreset(env);
  return PALETTE_PRESETS[preset][theme];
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
