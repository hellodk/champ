import { defineConfig } from "vitest/config";
import path from "path";

export default defineConfig({
  test: {
    include: ["test/e2e/**/*.test.ts"],
    environment: "node",
    // cli-packaging runs multi-minute global installs; avoid worker RPC timeouts on Windows CI.
    testTimeout: 120_000,
    hookTimeout: 180_000,
    teardownTimeout: 60_000,
    // Pre-build dist/cli.js once in globalSetup so E2E files can safely run in parallel.
    globalSetup: ["test/e2e/global-setup.ts"],
    fileParallelism: true,
    reporters: ["verbose", "json", "html"],
    outputFile: {
      json: "test-reports/e2e/results.json",
      html: "test-reports/e2e/index.html",
    },
    globals: true,
    setupFiles: ["test/setup.ts"],
  },
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "src"),
      vscode: path.resolve(__dirname, "test/__mocks__/vscode.ts"),
    },
  },
});
