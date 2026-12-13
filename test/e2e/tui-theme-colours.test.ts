/**
 * E2E for #164: the full Ink TUI must render semantic role colours that adapt
 * to the active palette. FORCE_COLOR makes Ink emit the ANSI sequences so the
 * raw frames can be asserted, and symbols keep meaning available without colour.
 */
// Set before importing Ink/App so chalk captures color level at module load.
// Level 3 forces truecolor, so hex role colours are emitted even on CI runners
// (supports-color@7 used by Ink downgrades GITHUB_ACTIONS to level 1 on Linux/macOS
// even when FORCE_COLOR=3, unless `--color=truecolor` is present in argv).
process.env.FORCE_COLOR = "3";
delete process.env.NO_COLOR;
if (!process.argv.includes("--color=truecolor")) {
  const terminator = process.argv.indexOf("--");
  const insertAt = terminator === -1 ? process.argv.length : terminator;
  process.argv.splice(insertAt, 0, "--color=truecolor");
}

const React = (await import("react")).default;
const { render } = await import("ink-testing-library");
const { App } = await import("@/tui/app");
const { CHAMP_DARK_HEX, CHAMP_LIGHT_HEX, PALETTES, PALETTE_PRESETS } =
  await import("@/tui/theme");
import { describe, expect, it, vi } from "vitest";
import type { TuiRuntime } from "@/tui/runtime";

function runtime(theme: "dark" | "light", stale = false): TuiRuntime {
  return {
    header: { version: "test", model: "active-model", workspace: "/repo" },
    initialEndpoints: [
      {
        id: "ep_a",
        name: "Local",
        provider: "ollama",
        baseUrl: "http://localhost:11434",
        hasCredential: false,
        models: ["active-model"],
      },
    ],
    initialSelection: stale
      ? { endpointId: "ep_a", model: "missing-model" }
      : undefined,
    initialScreen: "chat",
    theme,
    submit: vi.fn(async () => ({ text: "", aborted: false })),
    abort: vi.fn(),
    refreshEndpoints: vi.fn(async () => []),
    addEndpoint: vi.fn(async () => "ok"),
    updateEndpoint: vi.fn(async () => "ok"),
    selectModel: vi.fn(async () => "ok"),
    testEndpoint: vi.fn(async () => "ok"),
    validate: vi.fn(async () => []),
    doctor: vi.fn(async () => ({ healthy: true, lines: [] })),
    exportRedacted: vi.fn(async () => "{}"),
    exit: vi.fn(),
  };
}

/** Extract the truecolor sequence ink emitted immediately before the brand label. */
function accentSequence(frame: string): string {
  const match = /((?:\u001b\[[0-9;]+m)+)champ/i.exec(frame);
  if (!match) throw new Error("no colour sequence found for the accent role");
  const colorMatch = /\u001b\[(38;[0-9;]+|3[0-7]|9[0-7])m/.exec(match[1]);
  if (!colorMatch) {
    throw new Error("no foreground colour SGR found for the accent role");
  }
  return colorMatch[1];
}

async function frameFor(
  theme: "dark" | "light",
  stale = false,
): Promise<string> {
  const view = render(
    React.createElement(App, { runtime: runtime(theme, stale) }),
  );
  await vi.waitFor(() => {
    const frame = view.lastFrame() ?? "";
    expect(frame.toLowerCase()).toContain("champ");
  });
  await new Promise((resolve) => setTimeout(resolve, 50));
  const frame = view.lastFrame() ?? "";
  view.unmount();
  return frame;
}

function hexToTruecolorFg(hex: string): string {
  const value = hex.replace("#", "");
  const r = Number.parseInt(value.slice(0, 2), 16);
  const g = Number.parseInt(value.slice(2, 4), 16);
  const b = Number.parseInt(value.slice(4, 6), 16);
  return `38;2;${r};${g};${b}`;
}

function hexToTruecolorBg(hex: string): string {
  const value = hex.replace("#", "");
  const r = Number.parseInt(value.slice(0, 2), 16);
  const g = Number.parseInt(value.slice(2, 4), 16);
  const b = Number.parseInt(value.slice(4, 6), 16);
  return `48;2;${r};${g};${b}`;
}

describe("TUI theme colours end to end (#164)", () => {
  it("emits canonical truecolor sequences from the semantic palettes", async () => {
    const darkFrame = await frameFor("dark");
    const lightFrame = await frameFor("light");
    expect(accentSequence(darkFrame)).toBe(
      hexToTruecolorFg(PALETTE_PRESETS.violet.dark.accent),
    );
    expect(accentSequence(lightFrame)).toBe(
      hexToTruecolorFg(PALETTE_PRESETS.violet.light.accent),
    );
    expect(hexToTruecolorFg(PALETTE_PRESETS.violet.dark.accent)).toBe(
      "38;2;217;70;239",
    );
    expect(hexToTruecolorBg(PALETTE_PRESETS.violet.dark.surface)).toBe(
      "48;2;15;10;20",
    );
  });

  it("derives those colours from the semantic palettes", () => {
    expect(PALETTES.dark.surface).not.toBe(PALETTES.light.surface);
    expect(PALETTES.dark.error).not.toBe(PALETTES.light.error);
    expect(PALETTES.dark.success).not.toBe(PALETTES.light.success);
    expect(PALETTES.dark.text).not.toBe(PALETTES.light.text);
  });

  it("keeps semantic symbols in the rendered frame", async () => {
    const frame = await frameFor("dark", true);
    expect(frame).toContain("⚠");
  });
});
