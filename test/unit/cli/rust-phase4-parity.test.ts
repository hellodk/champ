import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const root = resolve(process.cwd());

describe("Rust CLI Phase 4 (ratatui TUI)", () => {
  it("deprecation plan documents ratatui preview TUI", () => {
    const plan = readFileSync(
      resolve(root, "docs/DEPRECATE_TS_CLI.md"),
      "utf8",
    );
    expect(plan).toMatch(/Phase 4 — Optional Rust TUI[\s\S]*tui_app\.rs/);
    expect(plan).toMatch(/ratatui/i);
    expect(plan).toMatch(/champ-ts/);
  });

  it("cli-rs ships tui_app behind the tui feature", () => {
    const cargo = readFileSync(resolve(root, "cli-rs/Cargo.toml"), "utf8");
    const tui = readFileSync(resolve(root, "cli-rs/src/tui_app.rs"), "utf8");
    expect(cargo).toMatch(/default = \["tui"\]/);
    expect(cargo).toMatch(/ratatui/);
    expect(tui).toMatch(/run_interactive/);
    expect(tui).toMatch(/CHAMP_DISABLE_RUST_TUI/);
  });
});
