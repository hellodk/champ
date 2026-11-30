import { describe, it, expect, vi, beforeEach } from "vitest";
import * as vscode from "vscode";
import { createTeamRunOptionsBuilder } from "@/extension";
import type { PolicyEngine } from "@/policy/engine";
import type { AuditLog } from "@/observability/audit-log";

describe("Team Run Options Builder (Issue #285)", () => {
  let fakePolicy: PolicyEngine;
  let fakeAudit: AuditLog;

  beforeEach(() => {
    fakePolicy = {} as unknown as PolicyEngine;
    fakeAudit = {} as unknown as AuditLog;
  });

  it("builds consistent default options across entry points", () => {
    const builder = createTeamRunOptionsBuilder(fakePolicy, fakeAudit);
    const options = builder({});

    expect(options.auditLog).toBe(fakeAudit);
    expect(options.executionContext?.policy).toBe(fakePolicy);
    expect(options.executionContext?.auditLog).toBe(fakeAudit);
    expect(typeof options.requestApproval).toBe("function");
  });

  it("preserves custom options and executionContext overrides", () => {
    const builder = createTeamRunOptionsBuilder(fakePolicy, fakeAudit);
    const customSignal = new AbortController().signal;
    const customApproval = vi.fn().mockResolvedValue(true);

    const options = builder({
      signal: customSignal,
      requestApproval: customApproval,
      permissionProfile: "read-only",
      executionContext: {
        workspaceRoot: "/custom/root",
      },
    });

    expect(options.signal).toBe(customSignal);
    expect(options.requestApproval).toBe(customApproval);
    expect(options.permissionProfile).toBe("read-only");
    expect(options.executionContext?.workspaceRoot).toBe("/custom/root");
    expect(options.executionContext?.policy).toBe(fakePolicy);
    expect(options.executionContext?.auditLog).toBe(fakeAudit);
  });
});
