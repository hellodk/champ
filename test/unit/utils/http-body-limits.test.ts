import { describe, it, expect } from "vitest";
import { appendCappedText, readCappedText } from "@/utils/http-body-limits";

describe("readCappedText", () => {
  it("reads a body within the cap without truncation", async () => {
    const res = new Response("hello world");

    const result = await readCappedText(res, 20);

    expect(result).toEqual({ text: "hello world", truncated: false });
  });

  it("stops reading once the cap is reached", async () => {
    const res = new Response("x".repeat(100));

    const result = await readCappedText(res, 10);

    expect(result.text).toBe("x".repeat(10));
    expect(result.truncated).toBe(true);
  });
});

describe("appendCappedText", () => {
  it("appends text while the combined value stays under the cap", () => {
    expect(appendCappedText("12345", "67890", 10)).toBe("1234567890");
  });

  it("throws before buffering an oversized partial line", () => {
    expect(() => appendCappedText("12345", "678901", 10)).toThrow(
      "exceeds the 10 byte limit",
    );
  });
});
