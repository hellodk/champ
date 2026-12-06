/**
 * Console bridge for the Ink full-screen TUI.
 *
 * While Ink is mounted in the alternate screen buffer, raw writes to stdout or
 * stderr from `console.log`/`warn`/`error` (e.g. SmartRouter routing traces,
 * context-window probes, or compaction notices) corrupt the terminal layout.
 * Installing this bridge suppresses raw console output and routes entries to a
 * bounded in-memory diagnostics buffer that TUI views can inspect on demand.
 */
import { format } from "node:util";

export type TuiDiagnosticLevel = "log" | "info" | "warn" | "error" | "debug";

export interface TuiDiagnosticLogEntry {
  id: number;
  timestamp: string;
  level: TuiDiagnosticLevel;
  message: string;
}

const MAX_DIAGNOSTIC_LOGS = 200;

let nextLogId = 1;
const diagnosticLogs: TuiDiagnosticLogEntry[] = [];
const listeners = new Set<() => void>();

function notifyListeners(): void {
  for (const listener of listeners) {
    listener();
  }
}

export function pushTuiDiagnosticLog(
  level: TuiDiagnosticLevel,
  message: string,
): void {
  const trimmed = message.replace(/\r?\n$/, "");
  if (!trimmed) return;
  diagnosticLogs.push({
    id: nextLogId++,
    timestamp: new Date().toISOString(),
    level,
    message: trimmed,
  });
  if (diagnosticLogs.length > MAX_DIAGNOSTIC_LOGS) {
    diagnosticLogs.splice(0, diagnosticLogs.length - MAX_DIAGNOSTIC_LOGS);
  }
  notifyListeners();
}

export function getTuiDiagnosticsLogs(): readonly TuiDiagnosticLogEntry[] {
  return diagnosticLogs;
}

export function clearTuiDiagnosticsLogs(): void {
  diagnosticLogs.length = 0;
  notifyListeners();
}

export function subscribeTuiDiagnosticsLogs(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * Intercept `console.{log,info,warn,error,debug}` while the TUI is running so
 * library diagnostics do not write to stdout/stderr and corrupt the Ink frame.
 * Returns an idempotent restore function.
 */
export function installTuiConsoleInterceptor(): () => void {
  const origLog = console.log;
  const origInfo = console.info;
  const origWarn = console.warn;
  const origError = console.error;
  const origDebug = console.debug;

  const capture =
    (level: TuiDiagnosticLevel) =>
    (...args: unknown[]) => {
      pushTuiDiagnosticLog(level, format(...args));
    };

  console.log = capture("log");
  console.info = capture("info");
  console.warn = capture("warn");
  console.error = capture("error");
  console.debug = capture("debug");

  let restored = false;
  return () => {
    if (restored) return;
    restored = true;
    console.log = origLog;
    console.info = origInfo;
    console.warn = origWarn;
    console.error = origError;
    console.debug = origDebug;
  };
}
