/** VS Code chat default. The CLI still defaults to 25 unless `--max-iter` is set. */
export const CONFIGURED_MAX_ITERATIONS_DEFAULT = 50;
export const CONFIGURED_MAX_ITERATIONS_LIMIT = 100;

/**
 * Read `champ.maxIterations`. Missing or invalid values use the default.
 * Values above the setting maximum are clamped.
 */
export function normalizeConfiguredMaxIterations(value: unknown): number {
  if (typeof value !== "number" || !Number.isInteger(value) || value < 1) {
    return CONFIGURED_MAX_ITERATIONS_DEFAULT;
  }
  return Math.min(value, CONFIGURED_MAX_ITERATIONS_LIMIT);
}
