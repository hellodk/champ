/**
 * CLI startup guard — issue #240.
 *
 * Some bundled dependencies call process.cwd() while their modules load. In CJS
 * those calls happen before cli.ts's own body runs, so a deleted cwd would
 * abort startup before any of our own fallbacks can help. Import this module
 * first from src/cli.ts: when cwd is gone, restore a usable one from PWD (or
 * the home directory) before the rest of the dependency graph evaluates.
 */
import { safeCwd } from "./safe-cwd";

try {
  process.cwd();
} catch {
  process.chdir(safeCwd());
}
