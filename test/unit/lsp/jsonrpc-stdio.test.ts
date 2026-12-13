import { describe, expect, it } from "vitest";
import { encodeLspMessage, parseLspBuffer } from "@/lsp/jsonrpc-stdio";

describe("LSP stdio framing", () => {
  it("round-trips a single message", () => {
    const payload = { jsonrpc: "2.0", id: 1, result: { ok: true } };
    const encoded = encodeLspMessage(payload);
    const { messages, rest } = parseLspBuffer(encoded);
    expect(rest.length).toBe(0);
    expect(messages).toHaveLength(1);
    expect(messages[0]).toMatchObject({ id: 1, result: { ok: true } });
  });

  it("parses multiple back-to-back frames", () => {
    const a = encodeLspMessage({ jsonrpc: "2.0", id: 1, result: null });
    const b = encodeLspMessage({
      jsonrpc: "2.0",
      method: "textDocument/publishDiagnostics",
      params: {},
    });
    const combined = Buffer.concat([a, b]);
    const { messages } = parseLspBuffer(combined);
    expect(messages).toHaveLength(2);
  });
});
