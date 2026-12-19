import * as path from "path";
import { beforeEach, describe, expect, it, vi } from "vitest";

const callOrder: string[] = [];
const mockDiagnosticsByPath = new Map<
  string,
  Array<{
    range: { start: { line: number; character: number } };
    severity: number;
    message: string;
    source?: string;
  }>
>();
let openTextDocumentImpl: (uri: { fsPath: string }) => Promise<unknown>;

vi.mock("vscode", () => {
  class Position {
    constructor(
      public readonly line: number,
      public readonly character: number,
    ) {}
  }
  class Location {
    constructor(
      public readonly uri: { fsPath: string },
      public readonly range: { start: Position },
    ) {}
  }
  return {
    DiagnosticSeverity: {
      Error: 0,
      Warning: 1,
      Information: 2,
      Hint: 3,
    },
    SymbolKind: {
      5: "Class",
      6: "Method",
      12: "Function",
    },
    Position,
    Location,
    Uri: {
      file: (fsPath: string) => ({ fsPath }),
    },
    workspace: {
      openTextDocument: vi.fn(async (uri: { fsPath: string }) => {
        callOrder.push(`openTextDocument:${uri.fsPath}`);
        return openTextDocumentImpl(uri);
      }),
      asRelativePath: (uri: { fsPath: string }) =>
        path.relative("/tmp/vscode-ws", uri.fsPath),
    },
    languages: {
      getDiagnostics: vi.fn((uri?: { fsPath: string }) => {
        if (uri) {
          callOrder.push(`getDiagnostics:${uri.fsPath}`);
          return mockDiagnosticsByPath.get(uri.fsPath) ?? [];
        }
        return [];
      }),
    },
    commands: {
      executeCommand: vi.fn(),
    },
  };
});

import { createVscodeLspTools } from "@/lsp/vscode-lsp-tools";

describe("vscode-lsp-tools openTextDocument before diagnostics", () => {
  const ctx = {
    workspaceRoot: "/tmp/vscode-ws",
  };

  beforeEach(() => {
    callOrder.length = 0;
    mockDiagnosticsByPath.clear();
    openTextDocumentImpl = async (uri) => {
      mockDiagnosticsByPath.set(uri.fsPath, [
        {
          range: { start: { line: 2, character: 4 } },
          severity: 0,
          message: "type mismatch",
          source: "ts",
        },
      ]);
      return {};
    };
  });

  it("calls openTextDocument before getDiagnostics in lsp_diagnostics", async () => {
    const tools = createVscodeLspTools();
    const diagTool = tools.find((t) => t.name === "lsp_diagnostics")!;
    const expectedAbs = path.resolve(ctx.workspaceRoot, "src/app.ts");
    const expectedRel = path.relative(ctx.workspaceRoot, expectedAbs).replace(/\\/g, "/");
    const res = await diagTool.execute({ path: "src/app.ts" }, ctx);

    expect(res.success).toBe(true);
    expect(res.output).toContain(`error ${expectedRel}:3:4 [ts]: type mismatch`);
    expect(callOrder).toEqual([
      `openTextDocument:${expectedAbs}`,
      `getDiagnostics:${expectedAbs}`,
    ]);
  });

  it("calls openTextDocument before polling getDiagnostics in wait_for_diagnostics", async () => {
    const tools = createVscodeLspTools();
    const waitTool = tools.find((t) => t.name === "wait_for_diagnostics")!;
    const expectedAbs = path.resolve(ctx.workspaceRoot, "src/app.ts");
    const res = await waitTool.execute(
      { path: "src/app.ts", timeoutMs: 200, stableMs: 50 },
      ctx,
    );

    expect(res.success).toBe(true);
    expect(res.output).toContain("type mismatch");
    expect(callOrder[0]).toBe(`openTextDocument:${expectedAbs}`);
    const firstGetIdx = callOrder.findIndex((c) =>
      c.startsWith("getDiagnostics:"),
    );
    expect(firstGetIdx).toBeGreaterThan(0);
  });

  it("returns failure cleanly when openTextDocument rejects", async () => {
    openTextDocumentImpl = async () => {
      throw new Error("cannot open file");
    };
    const tools = createVscodeLspTools();
    const diagTool = tools.find((t) => t.name === "lsp_diagnostics")!;
    const res = await diagTool.execute({ path: "src/missing.ts" }, ctx);

    expect(res.success).toBe(false);
    expect(res.output).toContain("cannot open file");
  });
});
