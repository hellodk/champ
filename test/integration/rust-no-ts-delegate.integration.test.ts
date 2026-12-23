/**
 * Documents the rust-zero-delegate gate for maintainers.
 * Heavy lifting runs in `cli-rs/tests/zero_ts_delegate_gate.rs` via `cargo test`.
 */
import { describe, expect, it } from "vitest";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";

const ROOT = path.resolve(__dirname, "../..");

describe("rust-no-ts-delegate gate (#rust-zero-delegate)", () => {
  it("ships a Rust integration test for native hot paths", () => {
    const gate = path.join(ROOT, "cli-rs/tests/zero_ts_delegate_gate.rs");
    expect(existsSync(gate)).toBe(true);
    const src = readFileSync(gate, "utf8");
    expect(src).toContain("index_status_and_lsp_list_run_without_ts_delegate");
    expect(src).toContain("CARGO_BIN_EXE_champ");
  });

  it("install.sh defaults to Rust-only with deprecation notice for champ-ts", () => {
    const installer = readFileSync(
      path.join(ROOT, "scripts/install.sh"),
      "utf8",
    );
    expect(installer).toMatch(/CHAMP_INSTALL_TS="\$\{CHAMP_INSTALL_TS:-0\}"/);
    expect(installer).toMatch(/deprecated/);
    expect(installer).toMatch(/v3\.0\.0/);
  });
});
