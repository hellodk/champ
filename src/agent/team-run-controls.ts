/**
 * Fields every team-run entry point must forward into TeamRunner.
 * The runner denies approval-gated tools when these are missing.
 */
import type { TeamRunOptions } from "./team-runner";
import type { TeamExecutionContext } from "./team-agent";

export interface TeamRunControlInput {
  permissionProfile?: TeamRunOptions["permissionProfile"];
  /** When set, tool approval is granted without a prompt. */
  yoloMode?: boolean;
  policy?: TeamExecutionContext["policy"];
  auditLog?: TeamRunOptions["auditLog"];
  onBeforeMutation?: TeamExecutionContext["onBeforeMutation"];
  requestApproval?: TeamRunOptions["requestApproval"];
}

export function teamRunControls(
  input: TeamRunControlInput,
): Pick<
  TeamRunOptions,
  "permissionProfile" | "requestApproval" | "auditLog" | "executionContext"
> {
  return {
    permissionProfile: input.permissionProfile,
    auditLog: input.auditLog,
    requestApproval: input.yoloMode ? async () => true : input.requestApproval,
    executionContext: {
      policy: input.policy,
      auditLog: input.auditLog,
      onBeforeMutation: input.onBeforeMutation,
    },
  };
}
