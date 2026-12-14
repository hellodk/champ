import { describe, expect, it } from "vitest";
import { followUpHintForCommand } from "@/safety/terminal-job-manager";

describe("followUpHintForCommand", () => {
  it("suggests diagnostics after test commands", () => {
    expect(followUpHintForCommand("npm test -- --watch")).toContain(
      "wait_for_diagnostics",
    );
    expect(followUpHintForCommand("echo hi")).toBeUndefined();
  });
});
