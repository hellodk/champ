import { describe, expect, it } from "vitest";
import {
  redactToolText,
  toolDetailLines,
  toolSummary,
  type ToolRecord,
} from "@/tui/tool-events";

const record: ToolRecord = {
  start: {
    id: "t1",
    name: "read_file",
    args: '{"path":"/repo/a.ts","token":"sk-abcdefghijklmnop"}',
    startedAt: "2026-01-01T00:00:00.000Z",
  },
  result: {
    id: "t1",
    name: "read_file",
    success: true,
    output: "line one\nline two\nline three".repeat(20),
    stderr: "warning: deprecated",
    exitCode: 0,
    durationMs: 321,
    approval: "approved",
  },
};

describe("structured tool events", () => {
  it("redacts credentials from arguments and output", () => {
    expect(redactToolText("Bearer abcdefghijklmnop")).toContain("[redacted]");
    expect(redactToolText("api_key=sk-abcdefghijklmnop")).not.toContain(
      "sk-abcdef",
    );
    expect(redactToolText("password: hunter2")).toContain("[redacted]");
  });

  it("redacts environment-style, quoted, URL, and legacy secrets (#222)", () => {
    expect(redactToolText("AWS_SECRET_ACCESS_KEY=supersecret")).not.toContain(
      "supersecret",
    );
    expect(redactToolText('MY_API_KEY="quoted-secret"')).not.toContain(
      "quoted-secret",
    );
    expect(redactToolText("https://alice:hunter2@example.com")).not.toContain(
      "hunter2",
    );
    expect(redactToolText("Bearer abcdefghijklmnop")).toContain("[redacted]");
    expect(redactToolText("api_key=sk-abcdefghijklmnop")).not.toContain(
      "sk-abcdef",
    );
    expect(redactToolText("password: hunter2")).toContain("[redacted]");
  });

  it("redacts JSON-quoted credential properties in structured payloads (#358)", () => {
    const json = '{"apiKey":"json-secret","refreshToken":"token-secret","credentials":{"nested":{"value":"nested-secret"}}}';
    expect(redactToolText(json)).not.toContain("json-secret");
    expect(redactToolText(json)).not.toContain("token-secret");
    expect(redactToolText(json)).not.toContain("nested-secret");
  });

  it("redacts secrets from tool summaries (#222)", () => {
    const withSecret: ToolRecord = {
      ...record,
      result: {
        ...record.result!,
        output: "Authorization: Bearer abcdefghijklmnop\nline two",
      },
    };
    expect(toolSummary(withSecret, 120)).not.toContain("abcdefghijklmnop");
  });

  it("retains full output in the record while the summary stays short", () => {
    expect(record.result?.output.length).toBeGreaterThan(80);
    expect(toolSummary(record, 80).length).toBeLessThanOrEqual(80);
    expect(toolSummary(record, 80)).not.toContain("line three".repeat(3));
  });

  it("exposes stderr, exit code, duration, approval and redacted arguments", () => {
    const detail = Object.fromEntries(
      toolDetailLines(record).map((line) => [line.label, line.value]),
    );
    expect(detail.stderr).toBe("warning: deprecated");
    expect(detail["exit code"]).toBe("0");
    expect(detail.duration).toBe("321ms");
    expect(detail.approval).toBe("approved");
    expect(detail.arguments).not.toContain("sk-abcdef");
  });

  it("shows the file edit as a diff, not only the path", () => {
    const edited: ToolRecord = {
      ...record,
      start: { ...record.start, name: "edit_file" },
      result: {
        ...record.result!,
        fileEditDiff: {
          path: "src/a.ts",
          oldContent: "const old = 1;\n",
          newContent: "const next = 2;\n",
        },
      },
    };
    const detail = toolDetailLines(edited);
    const diff = detail.find((line) => line.label === "diff")?.value ?? "";
    expect(detail.find((line) => line.label === "file")?.value).toBe(
      "src/a.ts",
    );
    expect(diff).toContain("-const old = 1;");
    expect(diff).toContain("+const next = 2;");
  });

  it("reports errors from a failed tool", () => {
    const failed: ToolRecord = {
      ...record,
      result: {
        ...record.result!,
        success: false,
        error: "ENOENT",
        output: "",
      },
    };
    const detail = Object.fromEntries(
      toolDetailLines(failed).map((line) => [line.label, line.value]),
    );
    expect(detail.error).toBe("ENOENT");
  });

  it("caps oversized detail fields when maxFieldChars is given without mutating full record", () => {
    const detail = Object.fromEntries(
      toolDetailLines(record, 40).map((line) => [line.label, line.value]),
    );
    expect(detail.output).toContain("chars truncated");
    expect(detail.output.length).toBeLessThan(80);
    expect(record.result?.output.length).toBeGreaterThan(200);
  });
});
