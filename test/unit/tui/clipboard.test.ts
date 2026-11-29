import { describe, expect, it, vi } from "vitest";
import {
  buildOsc52Sequence,
  chooseClipboardTarget,
  isCopyShortcut,
  writeToClipboard,
  type ClipboardEnvironment,
} from "@/tui/clipboard";

function env(
  platform: NodeJS.Platform,
  extra: Record<string, string> = {},
): ClipboardEnvironment {
  return { platform, env: extra };
}

describe("TUI clipboard", () => {
  it("chooses a native helper for local sessions", () => {
    expect(chooseClipboardTarget(env("darwin"))).toEqual({
      kind: "native",
      command: "pbcopy",
      args: [],
    });
    expect(chooseClipboardTarget(env("win32"))).toEqual({
      kind: "native",
      command: "clip.exe",
      args: [],
    });
    expect(chooseClipboardTarget(env("linux", { DISPLAY: ":0" }))).toEqual({
      kind: "native",
      command: "xclip",
      args: ["-selection", "clipboard"],
    });
    expect(
      chooseClipboardTarget(env("linux", { WAYLAND_DISPLAY: "wayland-0" })),
    ).toEqual({
      kind: "native",
      command: "wl-copy",
      args: [],
    });
  });

  it("uses OSC 52 for remote, tmux and screen sessions", () => {
    expect(
      chooseClipboardTarget(env("linux", { SSH_TTY: "/dev/pts/1" })),
    ).toEqual({
      kind: "osc52",
      tmux: false,
      screen: false,
    });
    expect(
      chooseClipboardTarget(
        env("linux", { DISPLAY: ":0", TMUX: "/tmp/tmux-1000/default,1,0" }),
      ),
    ).toEqual({ kind: "osc52", tmux: true, screen: false });
    expect(
      chooseClipboardTarget(env("linux", { DISPLAY: ":0", STY: "123.pts" })),
    ).toEqual({
      kind: "osc52",
      tmux: false,
      screen: true,
    });
    expect(chooseClipboardTarget(env("linux"))).toEqual({
      kind: "osc52",
      tmux: false,
      screen: false,
    });
  });

  it("builds a base64 OSC 52 sequence with multiplexer passthrough", () => {
    expect(buildOsc52Sequence("hello")).toBe("\x1b]52;c;aGVsbG8=\x07");
    expect(buildOsc52Sequence("hello", { tmux: true })).toBe(
      "\x1bPtmux;\x1b\x1b]52;c;aGVsbG8=\x07\x1b\\",
    );
    expect(buildOsc52Sequence("hello", { screen: true })).toBe(
      "\x1bP\x1b]52;c;aGVsbG8=\x07\x1b\\",
    );
  });

  it("writes through one path only: native success skips OSC 52", async () => {
    const run = vi.fn(async () => true);
    const write = vi.fn();
    const used = await writeToClipboard("selected", {
      environment: env("darwin"),
      run,
      write,
    });
    expect(used).toBe("native");
    expect(run).toHaveBeenCalledOnce();
    expect(run).toHaveBeenCalledWith("pbcopy", [], "selected");
    expect(write).not.toHaveBeenCalled();
  });

  it("falls back to OSC 52 once when the native helper fails", async () => {
    const run = vi.fn(async () => false);
    const write = vi.fn();
    const used = await writeToClipboard("selected", {
      environment: env("linux", { DISPLAY: ":0" }),
      run,
      write,
    });
    expect(used).toBe("osc52");
    expect(run).toHaveBeenCalledOnce();
    expect(write).toHaveBeenCalledOnce();
    expect(write).toHaveBeenCalledWith("\x1b]52;c;c2VsZWN0ZWQ=\x07");
  });

  it("falls back from wl-copy to xclip on Wayland when wl-copy is unavailable", async () => {
    const run = vi.fn(async (cmd: string) => cmd === "xclip");
    const write = vi.fn();
    const used = await writeToClipboard("selected", {
      environment: env("linux", {
        WAYLAND_DISPLAY: "wayland-0",
        DISPLAY: ":0",
      }),
      run,
      write,
    });
    expect(used).toBe("native");
    expect(run).toHaveBeenCalledTimes(2);
    expect(run).toHaveBeenNthCalledWith(1, "wl-copy", [], "selected");
    expect(run).toHaveBeenNthCalledWith(
      2,
      "xclip",
      ["-selection", "clipboard"],
      "selected",
    );
    expect(write).not.toHaveBeenCalled();
  });

  it("never invokes a native helper for remote sessions", async () => {
    const run = vi.fn(async () => true);
    const write = vi.fn();
    const used = await writeToClipboard("selected", {
      environment: env("linux", { SSH_CONNECTION: "10.0.0.1 1 10.0.0.2 2" }),
      run,
      write,
    });
    expect(used).toBe("osc52");
    expect(run).not.toHaveBeenCalled();
    expect(write).toHaveBeenCalledOnce();
  });

  it("recognises Ctrl+Shift+C in its common terminal encodings", () => {
    expect(isCopyShortcut("[202;6u", true)).toBe(true);
    expect(isCopyShortcut("\x1b[202;6u", true)).toBe(true);
    expect(isCopyShortcut("[27;6;99~", true)).toBe(true);
    expect(isCopyShortcut("c", false, { ctrl: true, shift: true })).toBe(true);
    expect(isCopyShortcut("c", false, { ctrl: true })).toBe(false);
    expect(isCopyShortcut("c", false)).toBe(false);
  });
});
