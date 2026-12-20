import { describe, expect, it } from "vitest";
import {
  flattenDocumentSymbols,
  flattenLocations,
  flattenWorkspaceSymbols,
} from "@/lsp/headless-lsp-tools";

describe("headless-lsp-tools URI & path normalization", () => {
  const workspaceRoot = "/tmp/ws-root";

  it("converts sym.location.uri to workspace-relative path in flattenDocumentSymbols", () => {
    const raw = [
      {
        name: "MyClass",
        kind: 5,
        location: {
          uri: "file:///tmp/ws-root/src/space%20dir/my%20file.ts",
          range: { start: { line: 3, character: 0 } },
        },
        children: [
          {
            name: "myMethod",
            kind: 6,
            range: { start: { line: 5, character: 2 } },
          },
        ],
      },
    ];
    const hits = flattenDocumentSymbols(
      workspaceRoot,
      "src/space dir/my file.ts",
      raw,
    );
    expect(hits).toEqual([
      {
        name: "MyClass",
        kind: "Class",
        path: "src/space dir/my file.ts",
        line: 4,
        detail: undefined,
      },
      {
        name: "myMethod",
        kind: "Method",
        path: "src/space dir/my file.ts",
        line: 6,
        detail: undefined,
      },
    ]);
  });

  it("safely decodes URIs containing malformed % literals without throwing URIError", () => {
    const symRaw = [
      {
        name: "percentFn",
        kind: 12,
        location: {
          uri: "file:///tmp/ws-root/src/100%done%20file%2Gname.ts",
          range: { start: { line: 0, character: 0 } },
        },
      },
    ];
    const symHits = flattenDocumentSymbols(
      workspaceRoot,
      "src/100%done file%2Gname.ts",
      symRaw,
    );
    expect(symHits[0].path).toBe("src/100%done file%2Gname.ts");

    const locHits = flattenLocations(workspaceRoot, [
      {
        uri: "file:///tmp/ws-root/src/a%20b%ZZc.ts",
        range: { start: { line: 9, character: 4 } },
      },
    ]);
    expect(locHits).toEqual([
      { path: "src/a b%ZZc.ts", line: 10, character: 4 },
    ]);

    const wsHits = flattenWorkspaceSymbols(
      workspaceRoot,
      [
        {
          name: "GlobalSym",
          kind: 12,
          containerName: "mod",
          location: {
            uri: "file:///tmp/ws-root/lib/99%ok%C3%A9.ts",
            range: { start: { line: 1, character: 0 } },
          },
        },
      ],
      50,
    );
    expect(wsHits).toEqual([
      {
        name: "GlobalSym",
        kind: "Function",
        path: "lib/99%oké.ts",
        line: 2,
        detail: "mod",
      },
    ]);
  });
});
