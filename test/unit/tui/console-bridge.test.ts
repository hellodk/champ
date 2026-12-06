import { describe, expect, it, afterEach, vi } from "vitest";
import {
  clearTuiDiagnosticsLogs,
  getTuiDiagnosticsLogs,
  installTuiConsoleInterceptor,
  subscribeTuiDiagnosticsLogs,
} from "@/tui/console-bridge";

describe("TUI console bridge", () => {
  let restore: (() => void) | undefined;

  afterEach(() => {
    restore?.();
    restore = undefined;
    clearTuiDiagnosticsLogs();
  });

  it("captures console.log/warn/error into diagnostics without writing to stdout/stderr", () => {
    const stdoutSpy = vi
      .spyOn(process.stdout, "write")
      .mockImplementation(() => true);
    const stderrSpy = vi
      .spyOn(process.stderr, "write")
      .mockImplementation(() => true);

    try {
      restore = installTuiConsoleInterceptor();
      console.log(
        "Champ SmartRouter: agent -> qwen3 [pinned endpoint/model pair selected exactly]",
      );
      console.warn(
        "Champ: context window — tool catalogue (~2756 tokens) compacted to fit the budget",
      );
      console.error("Champ: provider probe failed");

      expect(stdoutSpy).not.toHaveBeenCalled();
      expect(stderrSpy).not.toHaveBeenCalled();

      const logs = getTuiDiagnosticsLogs();
      expect(logs).toHaveLength(3);
      expect(logs[0]).toMatchObject({
        level: "log",
        message:
          "Champ SmartRouter: agent -> qwen3 [pinned endpoint/model pair selected exactly]",
      });
      expect(logs[1]).toMatchObject({
        level: "warn",
        message:
          "Champ: context window — tool catalogue (~2756 tokens) compacted to fit the budget",
      });
      expect(logs[2]).toMatchObject({
        level: "error",
        message: "Champ: provider probe failed",
      });
    } finally {
      stdoutSpy.mockRestore();
      stderrSpy.mockRestore();
    }
  });

  it("notifies subscribers and restores original console methods idempotently", () => {
    const origLog = console.log;
    const origWarn = console.warn;
    const onChange = vi.fn();
    const unsub = subscribeTuiDiagnosticsLogs(onChange);

    restore = installTuiConsoleInterceptor();
    expect(console.log).not.toBe(origLog);
    expect(console.warn).not.toBe(origWarn);

    console.log("Champ: using default context window 8192");
    expect(onChange).toHaveBeenCalledTimes(1);

    restore();
    restore();
    expect(console.log).toBe(origLog);
    expect(console.warn).toBe(origWarn);
    unsub();
  });
});
