import { describe, expect, it } from "vitest";
import {
  parseLspConfigDocument,
  pickServerForPath,
  findProjectRoot,
} from "@/lsp/lsp-config";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

describe("lsp-config", () => {
  it("falls back to default TS/py servers", () => {
    const servers = parseLspConfigDocument({});
    expect(servers.map((s) => s.id).sort()).toEqual(["python", "typescript"]);
  });

  it("picks server by extension", () => {
    const servers = parseLspConfigDocument({});
    expect(pickServerForPath(servers, "src/foo.ts")?.id).toBe("typescript");
    expect(pickServerForPath(servers, "lib/bar.py")?.id).toBe("python");
  });

  it("finds project root via rootPatterns", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "lsp-root-"));
    const pkg = path.join(root, "package.json");
    fs.writeFileSync(pkg, "{}", "utf8");
    const nested = path.join(root, "src", "deep");
    fs.mkdirSync(nested, { recursive: true });
    expect(
      findProjectRoot(root, nested, ["tsconfig.json", "package.json"]),
    ).toBe(root);
    fs.rmSync(root, { recursive: true, force: true });
  });
});
