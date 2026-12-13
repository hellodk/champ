import { describe, expect, it } from "vitest";
import {
  isEndKey,
  isHomeKey,
  routeMcpKey,
  routePaletteKey,
  routePlanKey,
  routeReviewKey,
  sanitizePaste,
} from "@/tui/input-router";
import {
  computeChangedFilesFromToolRecords,
  formatModeBadge,
  lineDisplayText,
  transcriptGeometry,
} from "@/tui/screens/chat-controller";

describe("TUI input-router & chat-controller (#341)", () => {
  it("normalizes home/end and pasted text", () => {
    expect(isHomeKey("[H")).toBe(true);
    expect(isHomeKey("OH")).toBe(true);
    expect(isEndKey("[F")).toBe(true);
    expect(isEndKey("OF")).toBe(true);
    expect(sanitizePaste("a\r\nb\x00c\x1fd")).toBe("a bcd");
  });

  it("routes palette keys including PageUp/PageDown and query typing", () => {
    const actions = [
      { id: "action:onboarding", label: "Onboarding", description: "setup" },
      {
        id: "screen:models",
        label: "Models",
        description: "providers",
        screen: "providers" as const,
      },
    ];
    expect(routePaletteKey("", { escape: true }, "mod", 0, actions, 5)).toEqual(
      { type: "close" },
    );
    expect(routePaletteKey("", { pageDown: true }, "", 0, actions, 5)).toEqual({
      type: "cursor",
      delta: 5,
      max: 1,
    });
    expect(routePaletteKey("", { return: true }, "", 1, actions, 5)).toEqual({
      type: "select",
      action: actions[1],
    });
    expect(routePaletteKey("m", {}, "", 0, actions, 5)).toEqual({
      type: "query",
      value: "m",
    });
    expect(
      routePaletteKey("", { backspace: true }, "mo", 0, actions, 5),
    ).toEqual({
      type: "query",
      value: "m",
    });
  });

  it("routes plan, mcp, and review actions", () => {
    const plan = [{ id: "s1", text: "Step 1", status: "active" as const }];
    expect(routePlanKey("", { return: true }, plan, 4)).toEqual({
      type: "advance",
    });
    expect(routePlanKey("1", {}, plan, 4)).toEqual({ type: "block", id: "s1" });

    const servers = [
      {
        name: "github",
        transport: "stdio",
        status: "connected",
        health: "healthy" as const,
        tools: 3,
      },
    ];
    expect(routeMcpKey("", { return: true }, servers, 0, 4)).toEqual({
      type: "action",
      action: "inspect",
      name: "github",
    });
    expect(routeMcpKey("r", {}, servers, 0, 4)).toEqual({
      type: "action",
      action: "restart",
      name: "github",
    });
    expect(routeMcpKey("x", {}, servers, 0, 4)).toEqual({
      type: "action",
      action: "disconnect",
      name: "github",
    });

    expect(routeReviewKey("f", {}, "rev-1", 4)).toEqual({
      type: "action",
      action: "force-accept",
      id: "rev-1",
    });
    expect(routeReviewKey("a", {}, undefined, 4)).toBeNull();
  });

  it("formats chat controller helpers and changed files", () => {
    expect(formatModeBadge("agent")).toBe("Agent");
    expect(formatModeBadge("")).toBe("Agent");
    expect(
      lineDisplayText({
        id: "1",
        turnId: "t1",
        kind: "error",
        text: "failed",
      }),
    ).toBe("    ! failed");
    expect(transcriptGeometry(["header", "1 Chat", "body"])).toEqual({
      startRow: 3,
      startColumn: 3,
    });
    expect(
      computeChangedFilesFromToolRecords({
        t1: {
          start: { id: "t1", name: "edit_file", args: "{}" },
          result: {
            id: "t1",
            name: "edit_file",
            output: "ok",
            success: true,
            fileEditDiff: {
              path: "src/a.ts",
              oldContent: "a",
              newContent: "b",
            },
          },
        },
      }),
    ).toEqual(["src/a.ts"]);
  });
});
