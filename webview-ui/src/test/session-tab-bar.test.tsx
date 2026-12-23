/** @vitest-environment jsdom */
import { describe, expect, it } from "vitest";
import { render } from "preact";
import { SessionTabBar } from "../components/SessionTabBar";

describe("SessionTabBar", () => {
  it("renders session search input in overflow menu", () => {
    const host = document.createElement("div");
    render(
      <SessionTabBar
        sessions={[
          {
            id: "a",
            label: "Alpha chat",
            preview: "hello world",
            lastActivityAt: 1,
          },
        ]}
        activeSessionId="a"
        recentlyDeleted={[]}
        onDismissTrash={() => {}}
        onRestoreTrash={() => {}}
        onSoftDelete={() => {}}
        onSwitchSession={() => {}}
        onDeleteSession={() => {}}
        onNewSession={() => {}}
        onRestoreDeleted={() => {}}
        menuOpenNonce={1}
      />,
      host,
    );
    expect(host.querySelector(".session-search-input")).not.toBeNull();
    expect(host.textContent).toContain("Alpha chat");
  });
});
