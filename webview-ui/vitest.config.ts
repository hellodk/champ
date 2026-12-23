import path from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vitest/config";

const repoRoot = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
);

export default defineConfig({
  esbuild: {
    jsx: "automatic",
    jsxImportSource: "preact",
  },
  resolve: {
    alias: {
      react: "preact/compat",
      "react-dom/test-utils": "preact/test-utils",
      "react-dom": "preact/compat",
      "@champ/session/search": path.join(repoRoot, "src/session/search.ts"),
    },
  },
  test: {
    environment: "jsdom",
    globals: true,
    include: ["webview-ui/src/test/**/*.test.tsx"],
  },
});
