/**
 * Phase A0 — LSP tool contracts (metadata only; execution wired in A1/A2).
 *
 * Indexed retrieval (`codebase_search`) answers “where might this live?”
 * LSP tools answer “what does the language server believe right now?”
 */
import type { ToolParameterSchema } from "../providers/types";

export interface LspToolContract {
  name: string;
  description: string;
  parameters: ToolParameterSchema;
  requiresApproval: false;
}

const LOCATION_SCHEMA: ToolParameterSchema = {
  type: "object",
  properties: {
    path: {
      type: "string",
      description: "Workspace-relative file path.",
    },
    line: {
      type: "number",
      description: "1-based line number.",
    },
    character: {
      type: "number",
      description: "0-based UTF-16 column offset.",
    },
  },
  required: ["path", "line", "character"],
};

/** When to prefer LSP tools over `codebase_search` (agent-facing summary). */
export const LSP_VS_RETRIEVAL_GUIDANCE = [
  "Use `codebase_search` / `grep_search` for exploratory lookup, stale-tolerant discovery, and natural-language questions.",
  "Use `lsp_*` for authoritative navigation (definition, references), live diagnostics, and document/workspace symbol lists tied to the current buffer.",
  "After edits, prefer `lsp_diagnostics` (or `wait_for_diagnostics` in A3) over re-grepping for type errors.",
].join("\n");

export const LSP_TOOL_CONTRACTS: readonly LspToolContract[] = [
  {
    name: "lsp_diagnostics",
    description:
      "Return current language-server diagnostics for one file or the whole workspace. Authoritative for type/lint errors after edits.",
    parameters: {
      type: "object",
      properties: {
        path: {
          type: "string",
          description:
            "Workspace-relative file path. Omit to return workspace-wide diagnostics (may be large).",
        },
        severity: {
          type: "string",
          description: "Optional filter: error | warning | information | hint.",
        },
      },
      required: [],
    },
    requiresApproval: false,
  },
  {
    name: "wait_for_diagnostics",
    description:
      "Wait until language-server diagnostics for a file stop changing (or timeout), then return current diagnostics. Use after edits before claiming the file is clean.",
    parameters: {
      type: "object",
      properties: {
        path: {
          type: "string",
          description: "Workspace-relative file path.",
        },
        timeoutMs: {
          type: "number",
          description: "Maximum wait in milliseconds (default 5000).",
        },
        stableMs: {
          type: "number",
          description:
            "Treat diagnostics as settled after unchanged for this many ms (default 400).",
        },
      },
      required: ["path"],
    },
    requiresApproval: false,
  },
  {
    name: "lsp_definition",
    description:
      "Go to definition for a symbol at a position. Prefer over grep when jumping to the real declaration.",
    parameters: LOCATION_SCHEMA,
    requiresApproval: false,
  },
  {
    name: "lsp_references",
    description:
      "Find references for a symbol at a position. Returns file/line/column hits from the language server.",
    parameters: {
      type: "object",
      properties: {
        path: {
          type: "string",
          description: "Workspace-relative file path.",
        },
        line: {
          type: "number",
          description: "1-based line number.",
        },
        character: {
          type: "number",
          description: "0-based UTF-16 column offset.",
        },
        includeDeclaration: {
          type: "boolean",
          description: "Include the definition site in results (default true).",
        },
      },
      required: ["path", "line", "character"],
    },
    requiresApproval: false,
  },
  {
    name: "lsp_document_symbols",
    description:
      "Outline symbols in a single file (functions, classes, imports) as reported by the language server.",
    parameters: {
      type: "object",
      properties: {
        path: {
          type: "string",
          description: "Workspace-relative file path.",
        },
      },
      required: ["path"],
    },
    requiresApproval: false,
  },
  {
    name: "lsp_workspace_symbols",
    description:
      "Search workspace symbols by query string (LSP workspace/symbol). Narrower than hybrid retrieval but live.",
    parameters: {
      type: "object",
      properties: {
        query: {
          type: "string",
          description: "Symbol name or prefix to search for.",
        },
        limit: {
          type: "number",
          description: "Maximum symbols to return (default 50).",
        },
      },
      required: ["query"],
    },
    requiresApproval: false,
  },
] as const;

export const LSP_TOOL_NAMES = LSP_TOOL_CONTRACTS.map((t) => t.name);
