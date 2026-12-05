/** Shared, secret-free formatting for model metadata in all frontends. */
import { capabilityState } from "./model-router";
import type { DiscoveredModel } from "./provider-model";
import type { RuntimeState } from "./runtime-status";

export function modelEvidenceSummary(model: DiscoveredModel): string {
  const parts: string[] = [];
  for (const capability of [
    "chat",
    "tools",
    "embeddings",
    "images",
    "structuredOutput",
  ] as const) {
    if (capabilityState(model, capability) !== "yes") continue;
    const source =
      model.capabilityEvidence?.[capability]?.source ??
      (model.overrides?.capabilityOverrides?.[capability]
        ? "user"
        : model.capabilitySet?.[capability]
          ? "catalog"
          : "unknown");
    parts.push(`${capability}:${source}`);
  }
  return parts.length > 0 ? parts.join(",") : "none";
}

export function runtimeStatusSummary(
  runtime: RuntimeState,
  target: { endpointId: string; modelId: string },
): string {
  if (!runtime.isAvailable(target)) return "circuit-open";
  if (runtime.shouldAvoid(target)) return "avoid";
  if ((runtime.get(target)?.inFlight ?? 0) > 0) return "busy";
  return runtime.get(target)?.lastSuccessAt ? "ok" : "unknown";
}

/**
 * Derive a readable short label when a model ID is a raw local cache path
 * (e.g. HuggingFace `models--org--repo/snapshots/<hash>` or a GGUF file path).
 */
export function friendlyModelLabel(model: DiscoveredModel): string | undefined {
  if (model.displayName && model.displayName.trim() !== model.id) {
    return model.displayName.trim();
  }
  const id = model.id;
  const looksLikePath =
    id.startsWith("/") ||
    id.startsWith("~/") ||
    /^[A-Za-z]:[\\/]/.test(id) ||
    id.includes("models--");
  if (!looksLikePath) return undefined;

  const hfMatch = id.match(/models--([^/\\]+)/);
  if (hfMatch) {
    return hfMatch[1].replace(/--/g, "/");
  }

  const segments = id.split(/[\\/]+/).filter(Boolean);
  if (segments.length === 0) return undefined;
  const last = segments[segments.length - 1];
  if (
    segments.length >= 2 &&
    (/^snapshots?$/i.test(segments[segments.length - 2]) ||
      /^model\./i.test(last))
  ) {
    return segments[segments.length - 2];
  }
  return last;
}
