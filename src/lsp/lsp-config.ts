/**
 * Headless LSP server definitions from `.champ/lsp.yaml` / `.champ/lsp.json`.
 */
import * as fs from "fs";
import * as path from "path";
import * as yaml from "js-yaml";

export interface LspServerDefinition {
  /** Map key / logical id (e.g. typescript). */
  id: string;
  command: string;
  args: string[];
  rootPatterns: string[];
  fileExtensions: string[];
}

export const DEFAULT_LSP_SERVERS: Record<
  string,
  Omit<LspServerDefinition, "id">
> = {
  typescript: {
    command: "typescript-language-server",
    args: ["--stdio"],
    rootPatterns: ["tsconfig.json", "package.json"],
    fileExtensions: [
      ".ts",
      ".tsx",
      ".js",
      ".jsx",
      ".mjs",
      ".cjs",
      ".mts",
      ".cts",
    ],
  },
  python: {
    command: "pyright-langserver",
    args: ["--stdio"],
    rootPatterns: ["pyproject.toml", "setup.py", "requirements.txt"],
    fileExtensions: [".py", ".pyi"],
  },
};

function normalizeServer(
  id: string,
  raw: Record<string, unknown>,
): LspServerDefinition | null {
  const command = typeof raw.command === "string" ? raw.command.trim() : "";
  if (!command) return null;
  const args = Array.isArray(raw.args) ? raw.args.map((a) => String(a)) : [];
  const rootPatterns = Array.isArray(raw.rootPatterns)
    ? raw.rootPatterns.map((p) => String(p))
    : (DEFAULT_LSP_SERVERS[id]?.rootPatterns ?? ["package.json"]);
  const fileExtensions = Array.isArray(raw.fileExtensions)
    ? raw.fileExtensions.map((e) => String(e))
    : (DEFAULT_LSP_SERVERS[id]?.fileExtensions ?? []);
  return { id, command, args, rootPatterns, fileExtensions };
}

export function parseLspConfigDocument(doc: unknown): LspServerDefinition[] {
  const servers: LspServerDefinition[] = [];
  const root =
    doc && typeof doc === "object"
      ? (doc as Record<string, unknown>).servers
      : undefined;
  if (root && typeof root === "object" && !Array.isArray(root)) {
    for (const [id, value] of Object.entries(root)) {
      if (!value || typeof value !== "object") continue;
      const normalized = normalizeServer(id, value as Record<string, unknown>);
      if (normalized) servers.push(normalized);
    }
  }
  if (servers.length === 0) {
    for (const [id, def] of Object.entries(DEFAULT_LSP_SERVERS)) {
      servers.push({ id, ...def });
    }
  }
  return servers;
}

export function loadLspConfig(workspaceRoot: string): LspServerDefinition[] {
  const candidates = [
    path.join(workspaceRoot, ".champ", "lsp.yaml"),
    path.join(workspaceRoot, ".champ", "lsp.yml"),
    path.join(workspaceRoot, ".champ", "lsp.json"),
  ];
  for (const filePath of candidates) {
    try {
      if (!fs.existsSync(filePath)) continue;
      const raw = fs.readFileSync(filePath, "utf8");
      const doc = filePath.endsWith(".json") ? JSON.parse(raw) : yaml.load(raw);
      return parseLspConfigDocument(doc);
    } catch {
      continue;
    }
  }
  return parseLspConfigDocument({});
}

export function findProjectRoot(
  workspaceRoot: string,
  fromDir: string,
  rootPatterns: string[],
): string {
  let dir = path.resolve(fromDir);
  const root = path.resolve(workspaceRoot);
  while (isInside(root, dir)) {
    for (const pattern of rootPatterns) {
      if (fs.existsSync(path.join(dir, pattern))) {
        return dir;
      }
    }
    const parent = path.dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  return root;
}

function isInside(root: string, target: string): boolean {
  const normRoot = path.normalize(root);
  const normTarget = path.normalize(target);
  return normTarget === normRoot || normTarget.startsWith(normRoot + path.sep);
}

export function pickServerForPath(
  servers: LspServerDefinition[],
  relPath: string,
): LspServerDefinition | undefined {
  const ext = path.extname(relPath).toLowerCase();
  return servers.find((s) =>
    s.fileExtensions.some((e) => e.toLowerCase() === ext),
  );
}

export function languageIdForPath(relPath: string): string {
  const ext = path.extname(relPath).toLowerCase();
  switch (ext) {
    case ".ts":
      return "typescript";
    case ".tsx":
      return "typescriptreact";
    case ".js":
    case ".mjs":
    case ".cjs":
      return "javascript";
    case ".jsx":
      return "javascriptreact";
    case ".mts":
    case ".cts":
      return "typescript";
    case ".py":
    case ".pyi":
      return "python";
    default:
      return "plaintext";
  }
}
