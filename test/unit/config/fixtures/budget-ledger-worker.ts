/**
 * Helper process for the cross-process budget-ledger concurrency test.
 * Invoked by vitest via vite-node; never collected as a test itself.
 */
import { FileBudgetLedger } from "../../../../src/config/budget-ledger";

const file = process.env.LEDGER_FILE;
if (!file) throw new Error("LEDGER_FILE is required");

const ledger = new FileBudgetLedger(file);
const iterations = Number(process.env.ITERATIONS ?? "25");
for (let i = 0; i < iterations; i++) {
  ledger.update("2026-01-01|default", (current) => ({
    inputTokens: current.inputTokens + 1,
    outputTokens: current.outputTokens,
    usd: current.usd,
  }));
}
