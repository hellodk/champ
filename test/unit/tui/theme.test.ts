import { describe, expect, it } from "vitest";
import {
  CHAMP_DARK_HEX,
  CHAMP_LIGHT_HEX,
  contrastRatio,
  osc11ReplyComplete,
  osc11ReplyEnd,
  PALETTES,
  parseOsc11Response,
  PALETTE_PRESET_NAMES,
  PALETTE_PRESETS,
  paletteFor,
  resolvePalettePreset,
  resolveTheme,
  type ThemeName,
} from "@/tui/theme";

describe("TUI theme roles", () => {
  it("keeps canonical hex tokens as the palette source of truth", () => {
    expect(PALETTES.dark).toEqual(CHAMP_DARK_HEX);
    expect(PALETTES.light).toEqual(CHAMP_LIGHT_HEX);
  });

  it("parses an OSC 11 background reply", () => {
    expect(parseOsc11Response("\u001b]11;rgb:0000/0000/0000\u001b\\")).toBe(
      "dark",
    );
    expect(parseOsc11Response("\u001b]11;rgb:ffff/ffff/ffff\u001b\\")).toBe(
      "light",
    );
    expect(parseOsc11Response("not a terminal reply")).toBeNull();
  });

  it("detects BEL and ST terminated replies (#279)", () => {
    expect(osc11ReplyComplete("\u001b]11;rgb:0000/0000/0000\u0007")).toBe(true);
    expect(osc11ReplyComplete("\u001b]11;rgb:0000/0000/0000\u001b\\")).toBe(
      true,
    );
    expect(osc11ReplyComplete("\u001b]11;rgb:0000/0000/0000")).toBe(false);
  });

  it("finds the offset just past the first terminator (#279)", () => {
    const bel = "\u001b]11;rgb:0000/0000/0000\u0007trailing";
    expect(osc11ReplyEnd(bel)).toBe(bel.indexOf("\u0007") + 1);
    const st = "\u001b]11;rgb:ffff/ffff/ffff\u001b\\trailing";
    expect(osc11ReplyEnd(st)).toBe(st.indexOf("\u001b\\") + 2);
    expect(osc11ReplyEnd("partial reply")).toBe(-1);
  });

  it("honors explicit overrides before the probe", () => {
    expect(
      resolveTheme({ CHAMP_THEME: "light", NO_COLOR: "1" }, undefined, "dark"),
    ).toBe("light");
    expect(resolveTheme({ FORCE_COLOR: "0" }, undefined, "dark")).toBe("dark");
  });

  it("falls back through env, probe, then dark", () => {
    expect(resolveTheme({ COLORFGBG: "0;15" }, undefined)).toBe("light");
    expect(resolveTheme({ COLORFGBG: "15;0" }, undefined)).toBe("dark");
    expect(resolveTheme({ TERM_PROGRAM: "Apple_Terminal" }, undefined)).toBe(
      "dark",
    );
    expect(resolveTheme({}, "light")).toBe("light");
    expect(resolveTheme({}, undefined)).toBe("dark");
  });

  it("resolves CHAMP_PALETTE presets for paletteFor", () => {
    expect(resolvePalettePreset({ CHAMP_PALETTE: "violet" })).toBe("violet");
    expect(resolvePalettePreset({})).toBe("violet");
    expect(resolvePalettePreset({ CHAMP_PALETTE: "nope" })).toBe("violet");
    const violet = paletteFor("dark", { CHAMP_PALETTE: "violet" });
    expect(violet.accent).toBe(PALETTE_PRESETS.violet.dark.accent);
    expect(violet.accent).toBe("#D946EF");
  });

  it.each(PALETTE_PRESET_NAMES)(
    "keeps %s dark text legible on surface and userBlock",
    (preset) => {
      const palette = PALETTE_PRESETS[preset].dark;
      expect(
        contrastRatio(palette.text, palette.surface),
      ).toBeGreaterThanOrEqual(4.5);
      expect(
        contrastRatio(palette.text, palette.userBlock),
      ).toBeGreaterThanOrEqual(4.5);
    },
  );

  it.each(["dark", "light"] as ThemeName[])(
    "keeps %s role colours legible on its surface",
    (theme) => {
      const palette = PALETTES[theme];
      expect(
        contrastRatio(palette.text, palette.surface),
      ).toBeGreaterThanOrEqual(4.5);
      expect(
        contrastRatio(palette.muted, palette.surface),
      ).toBeGreaterThanOrEqual(3);
      expect(
        contrastRatio(palette.accent, palette.surface),
      ).toBeGreaterThanOrEqual(3);
      expect(
        contrastRatio(palette.error, palette.surface),
      ).toBeGreaterThanOrEqual(3);
      expect(
        contrastRatio(palette.text, palette.userBlock),
      ).toBeGreaterThanOrEqual(4.5);
    },
  );
});
