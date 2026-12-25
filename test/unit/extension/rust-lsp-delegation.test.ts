import { describe, expect, it } from "vitest";
import { mapRpcLspStatuses } from "@/extension/rust-lsp-delegation";

describe("mapRpcLspStatuses", () => {
  it("maps snake_case fields from native list_lsp", () => {
    const servers = mapRpcLspStatuses([
      {
        id: "typescript",
        command: "typescript-language-server --stdio",
        running: true,
        root: "/workspace",
        diagnostics_files: 4,
        error: null,
      },
      {
        id: "rust",
        command: "rust-analyzer",
        running: false,
        root: null,
        diagnostics_files: 0,
        error: "spawn ENOENT",
      },
    ]);
    expect(servers).toEqual([
      {
        id: "typescript",
        command: "typescript-language-server --stdio",
        running: true,
        root: "/workspace",
        diagnosticsFiles: 4,
      },
      {
        id: "rust",
        command: "rust-analyzer",
        running: false,
        diagnosticsFiles: 0,
        error: "spawn ENOENT",
      },
    ]);
  });

  it("returns empty array for non-array input", () => {
    expect(mapRpcLspStatuses(null)).toEqual([]);
    expect(mapRpcLspStatuses({})).toEqual([]);
  });
});
