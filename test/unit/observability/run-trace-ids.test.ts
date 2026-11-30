/**
 * TDD for P1-8: OTLP trace/span IDs must be random valid W3C identifiers,
 * not values padded out of runId. The runId→traceId mapping is explicit.
 */
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import {
  createRunId,
  getOrCreateTraceContextForRun,
  getTraceIdForRun,
  clearRunTraceMappings,
} from "@/observability/trace-context";
import { AnalyticsExporter } from "@/telemetry/analytics-exporter";
import type { TelemetryConfig } from "@/config/config-loader";
import type { TelemetryEvent } from "@/telemetry/analytics-exporter";

const VALID_TRACE = /^[0-9a-f]{32}$/;
const VALID_SPAN = /^[0-9a-f]{16}$/;
const NON_ZERO = /[1-9a-f]/;

describe("P1-8 run-scoped OTLP identifiers", () => {
  beforeEach(() => {
    clearRunTraceMappings();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("generates valid, non-zero random hex IDs distinct across runs", () => {
    const first = getOrCreateTraceContextForRun(createRunId());
    const second = getOrCreateTraceContextForRun(createRunId());

    expect(first.traceId).toMatch(VALID_TRACE);
    expect(first.spanId).toMatch(VALID_SPAN);
    expect(first.traceId).toMatch(NON_ZERO);
    expect(first.spanId).toMatch(NON_ZERO);
    expect(first.traceparent).toBe(`00-${first.traceId}-${first.spanId}-01`);
    expect(second.traceId).not.toBe(first.traceId);
    expect(second.spanId).not.toBe(first.spanId);
  });

  it("keeps a stable explicit runId to traceId mapping", () => {
    const runId = createRunId();
    const first = getOrCreateTraceContextForRun(runId);
    const second = getOrCreateTraceContextForRun(runId);

    expect(first.traceId).toBe(second.traceId);
    expect(getTraceIdForRun(runId)).toBe(first.traceId);
    expect(first.spanId).not.toBe(second.spanId);
  });

  it("exports the mapped IDs in the OTLP root span instead of derived runId text", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch");
    fetchSpy.mockResolvedValueOnce(new Response(null, { status: 200 }));

    const runId = createRunId();
    const expectedTraceId = getTraceIdForRun(runId);
    const event: TelemetryEvent = {
      runId,
      timestamp: "2026-04-22T00:00:00.000Z",
      userId: "user-abc",
      sessionId: "sess-1",
      workspaceId: "ws-abc",
      extensionVersion: "1.5.0",
      report: {
        runId,
        startTime: 0,
        totalDurationMs: 100,
        totalInputTokens: 10,
        totalOutputTokens: 20,
        success: true,
        agents: [],
      },
      spans: [
        {
          spanId: "child1234567890a",
          name: "tool.read_file",
          kind: 1,
          startTimeUnixNano: "1000000000",
          endTimeUnixNano: "2000000000",
          attributes: [],
        },
      ],
    };
    const config: TelemetryConfig = {
      endpoint: "http://localhost:4318/v1/traces",
      format: "otlp",
      bufferMaxEvents: 10,
      bufferMaxBytes: 100_000,
      timeoutMs: 1000,
    };
    const exporter = new AnalyticsExporter(config, "user-abc", "ws-abc");
    await exporter.export(event);
    exporter.dispose();

    const [, init] = fetchSpy.mock.calls[0] as [string, RequestInit];
    const body = JSON.parse(init.body as string) as {
      resourceSpans: Array<{
        scopeSpans: Array<{
          spans: Array<{
            traceId: string;
            spanId: string;
            parentSpanId?: string;
          }>;
        }>;
      }>;
    };
    const spans = body.resourceSpans[0].scopeSpans[0].spans;
    const root = spans[0];

    expect(root.traceId).toBe(expectedTraceId);
    expect(root.spanId).toMatch(VALID_SPAN);
    expect(root.spanId).toMatch(NON_ZERO);
    expect(spans[1].traceId).toBe(expectedTraceId);
    expect(spans[1].parentSpanId).toBe(root.spanId);
    expect(root.traceId).toMatch(VALID_TRACE);
  });
});
