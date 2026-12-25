import { describe, expect, it } from "vitest";
import { renderMarkdown } from "../../../webview-ui/src/markdown-render";

describe("webview markdown-render", () => {
  it("escapes HTML in plain text", () => {
    expect(renderMarkdown("<script>alert(1)</script>")).not.toContain(
      "<script>",
    );
    expect(renderMarkdown("<script>alert(1)</script>")).toContain(
      "&lt;script&gt;",
    );
  });

  it("renders fenced code blocks with data-raw-code", () => {
    const html = renderMarkdown("```ts\nconst x = 1;\n```");
    expect(html).toContain('data-lang="ts"');
    expect(html).toContain("const x = 1;");
    expect(html).toContain("code-copy-btn");
  });

  it("wraps inline code", () => {
    expect(renderMarkdown("use `foo` here")).toContain(
      '<code class="inline-code">foo</code>',
    );
  });
});
