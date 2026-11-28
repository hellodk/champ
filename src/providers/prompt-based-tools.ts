/**
 * Prompt-based tool calling for models without native tool_use support.
 *
 * When wrapping a provider whose model can't emit structured tool calls
 * (many small local models), we inject tool definitions into the system
 * prompt as XML and parse the model's text output for <tool_call> blocks.
 */
import type { ToolDefinition, ToolCall, LLMMessage } from "./types";

/**
 * Injects tool definitions into a system prompt using an XML format that
 * small local models tend to follow reliably.
 */
export function injectToolsIntoPrompt(
  basePrompt: string,
  tools: ToolDefinition[],
): string {
  if (tools.length === 0) return basePrompt;

  const toolXml = tools
    .map(
      (t) => `<tool name="${escapeXml(t.name)}">
  <description>${escapeXml(t.description)}</description>
  <parameters>${JSON.stringify(t.parameters)}</parameters>
</tool>`,
    )
    .join("\n");

  // Put tool-use instructions at the TOP of the system prompt so coding
  // models don't default to dumping markdown code blocks. Include
  // concrete worked examples for file creation / editing — this is the
  // single most effective lever for prompt-based tool calling with
  // coding-focused models (DeepSeek-Coder, Qwen2.5-Coder, etc.)
  return `# MANDATORY tool-use protocol — read before responding

You are an autonomous coding agent with tool access. The user cannot
run code blocks for you — you must call tools to do anything.

## Available tools

<tools>
${toolXml}
</tools>

## Tool call format

To call a tool, output EXACTLY this XML (no backticks, no code fence):

<tool_call>
<name>TOOL_NAME_HERE</name>
<arguments>{"KEY": "VALUE"}</arguments>
</tool_call>

## Critical rules (read carefully)

1. **NEVER output bare code blocks when the user asks you to create or
   edit a file.** Bare markdown \`\`\`code\`\`\` blocks do NOT create
   files. You MUST use <tool_call> with the create_file tool.
2. **ALWAYS verify before claiming.** Use read_file / grep_search
   before referencing specific lines or functions. Do not invent
   file paths, line numbers, or function names.
3. **One tool call per action.** After a tool call, wait for the
   <tool_result> in the next user turn before calling more tools.
4. **Only call tools when needed.** For greetings, general chat, or unclear
   input, reply directly in plain text without calling any tool.

## Worked examples

### Example 1 — User asks: "create a hello world file in Rust"

INCORRECT (bare code block, no file created):
\`\`\`rust
fn main() {
    println!("Hello, world!");
}
\`\`\`

CORRECT (tool call — actually creates the file):
I'll create hello_world.rs now.

<tool_call>
<name>create_file</name>
<arguments>{"path": "hello_world.rs", "content": "fn main() {\\n    println!(\\"Hello, world!\\");\\n}\\n"}</arguments>
</tool_call>

### Example 2 — User asks: "what does validateToken do?"

INCORRECT (hallucinated — never saw the code):
The validateToken function verifies JWT signatures.

CORRECT (verify first, then answer):
Let me check.

<tool_call>
<name>grep_search</name>
<arguments>{"query": "validateToken", "include_pattern": "**/*.ts"}</arguments>
</tool_call>

### Example 3 — User asks: "add a comment to main.ts line 10"

CORRECT (read → edit in separate turns):
<tool_call>
<name>read_file</name>
<arguments>{"path": "main.ts"}</arguments>
</tool_call>

(wait for <tool_result>, then next turn)

<tool_call>
<name>edit_file</name>
<arguments>{"path": "main.ts", "old_content": "...", "new_content": "..."}</arguments>
</tool_call>

${basePrompt}`;
}

/**
 * Parses tool calls from a model response. Supports two formats:
 *
 * 1. XML format (used by our prompt injection):
 *    <tool_call><name>...</name><arguments>{...}</arguments></tool_call>
 *
 * 2. Qwen/DeepSeek token format:
 *    <｜tool▁calls▁begin｜><｜tool▁call▁begin｜>function<｜tool▁sep｜>name
 *    ```json
 *    {"key": "value"}
 *    ```<｜tool▁call▁end｜><｜tool▁calls▁end｜>
 *
 * Non-tool-call text is ignored; the caller is responsible for
 * rendering text content separately.
 */
/** Shape passed to the malformed-call callback (issue #106). */
export interface MalformedToolCall {
  name: string;
  reason: string;
}

/**
 * Trailing seed appended to prompt-based tool-continuation turns (#121).
 *
 * After the model finishes a tool call and we come back around, the model is
 * asked to continue from an assistant message seeded with the XML opener for
 * its next `<tool_call>`. Small local models that would normally narrate
 * ("Let me check that file…") instead begin inside the XML format, producing
 * deterministic, parseable output without a narration round-trip.
 *
 * The backend continues generating after this seed, so an assistant message
 * of exactly this content (no closing tags) is appended to the request.
 */
export const TOOL_CALL_START_PREFIX = "<tool_call>\n<name>";

/** Builds the trailing assistant seed message appended to continuation turns. */
export function buildPrefillAssistantMessage(): LLMMessage {
  return { role: "assistant", content: TOOL_CALL_START_PREFIX };
}

/**
 * Parse `<tool_call>` XML and Qwen-style tool tokens out of model text.
 *
 * `onMalformed` (optional) is invoked for every tool call whose argument
 * JSON failed to parse, so callers can feed an actionable correction back
 * to the model instead of silently dropping the call (issue #106).
 */
export function parseToolCallsFromText(
  text: string,
  onMalformed?: (info: MalformedToolCall) => void,
): ToolCall[] {
  const results: ToolCall[] = [];
  const reportMalformed = (name: string, argsText: string): void => {
    onMalformed?.({
      name,
      reason: `arguments are not valid JSON: ${argsText.slice(0, 120)}`,
    });
  };

  // Format 1: XML <tool_call> blocks (including Gemma 4's <|channel>tool_call
  // prefix and optional <|/channel> closing tag).
  const xmlRegex =
    /(?:<tool_call>|<\|channel>tool_call)\s*<name>([\s\S]*?)<\/name>\s*<arguments>([\s\S]*?)<\/arguments>\s*(?:<\/tool_call>|<\|\/channel>)/g;
  let match: RegExpExecArray | null;
  while ((match = xmlRegex.exec(text)) !== null) {
    const name = match[1].trim();
    const argsText = match[2].trim();
    let args: Record<string, unknown>;
    try {
      args = JSON.parse(argsText) as Record<string, unknown>;
    } catch {
      reportMalformed(name, argsText);
      continue;
    }
    results.push({
      id: `call_${Math.random().toString(36).slice(2, 11)}`,
      name,
      arguments: args,
    });
  }

  // Format 2: Qwen/DeepSeek special tokens.
  // Pattern: <｜tool▁call▁begin｜>function<｜tool▁sep｜>TOOL_NAME\n```json\n{...}\n```<｜tool▁call▁end｜>
  const qwenRegex =
    /<｜tool▁call▁begin｜>[^<]*<｜tool▁sep｜>(\S+)\s*```(?:json)?\s*([\s\S]*?)```\s*<｜tool▁call▁end｜>/g;
  while ((match = qwenRegex.exec(text)) !== null) {
    const name = match[1].trim();
    const argsText = match[2].trim();
    let args: Record<string, unknown>;
    try {
      args = JSON.parse(argsText) as Record<string, unknown>;
    } catch {
      reportMalformed(name, argsText);
      continue;
    }
    results.push({
      id: `call_${Math.random().toString(36).slice(2, 11)}`,
      name,
      arguments: args,
    });
  }

  // Fallback: if no tool calls were found but the response contains a
  // fenced code block with a clear filename hint, synthesize a
  // create_file call. This handles coding-focused models (DeepSeek,
  // Qwen-Coder) that ignore tool-use instructions and just dump code.
  //
  // Patterns we detect (any one triggers the fallback):
  //   "create hello_world.rs" or "hello_world.rs:" followed by ```lang...```
  //   "file: hello.py" followed by code block
  //   "save as main.go" followed by code block
  //   Filename mentioned just before a code block within 120 chars
  if (results.length === 0) {
    const fallbackCalls = parsePlainCodeBlockFallback(text);
    results.push(...fallbackCalls);
  }

  return results;
}

/**
 * Fallback parser: scan for fenced code blocks and try to associate
 * each with a filename mentioned in the preceding 120 chars. Produces
 * create_file tool calls as a last resort.
 */
function parsePlainCodeBlockFallback(text: string): ToolCall[] {
  const results: ToolCall[] = [];
  // Match fenced code blocks capturing the language and content.
  const codeBlockRegex = /```([\w+.-]*)\n([\s\S]*?)```/g;
  let match: RegExpExecArray | null;
  while ((match = codeBlockRegex.exec(text)) !== null) {
    const lang = match[1].trim();
    const code = match[2];
    const blockStart = match.index;
    // Look at the 120 characters BEFORE the code block for a filename.
    const contextStart = Math.max(0, blockStart - 120);
    const context = text.slice(contextStart, blockStart);
    const filename = extractFilename(context, lang);
    if (!filename) continue;
    results.push({
      id: `call_${Math.random().toString(36).slice(2, 11)}`,
      name: "create_file",
      arguments: { path: filename, content: code },
    });
  }
  return results;
}

/**
 * Try to find a filename in the given text. Recognizes:
 *   - Explicit filename syntax: `file: foo.rs`, `filename: foo.py`, `save as foo.go`
 *   - Bare filenames with extensions: `foo.rs`, `src/main.py`, `hello.ts`
 *   - If none found but lang is known, synthesize a default: `main.rs`, `main.py`, etc.
 */
function extractFilename(context: string, lang: string): string | null {
  // Explicit "file:" / "filename:" / "save as" patterns.
  const explicitMatch = context.match(
    /(?:file(?:name)?|save(?:\s+as)?|create|write)[:\s]+(`?)([\w./-]+\.\w+)\1/i,
  );
  if (explicitMatch) return explicitMatch[2];
  // Backticked filename: `hello.rs`
  const backtickMatch = context.match(/`([\w./-]+\.\w+)`/);
  if (backtickMatch) return backtickMatch[1];
  // Bare filename near the end of context: "... hello_world.rs ..."
  const bareMatch = context.match(
    /(?:^|[\s("'])([\w][\w.-]*\.\w+)(?=[\s)"'.]|$)/,
  );
  if (
    bareMatch &&
    /\.(rs|py|js|ts|tsx|jsx|go|java|cpp|c|h|hpp|rb|php|swift|kt|md|json|yaml|yml|toml|sh|sql|html|css|scss|xml)$/i.test(
      bareMatch[1],
    )
  ) {
    return bareMatch[1];
  }
  // Fallback: if we know the language, use a default filename.
  const defaultByLang: Record<string, string> = {
    rust: "main.rs",
    rs: "main.rs",
    python: "main.py",
    py: "main.py",
    javascript: "main.js",
    js: "main.js",
    typescript: "main.ts",
    ts: "main.ts",
    go: "main.go",
    java: "Main.java",
    cpp: "main.cpp",
    c: "main.c",
    ruby: "main.rb",
    rb: "main.rb",
    php: "main.php",
    swift: "main.swift",
    kotlin: "main.kt",
    kt: "main.kt",
  };
  return defaultByLang[lang.toLowerCase()] ?? null;
}

/**
 * Extracts ONLY the text that appears before the first tool call in a model
 * response. Text after a tool call is the model's prediction of the result —
 * not the actual result. Emitting it before the tool runs causes the agent
 * to appear to lie when the tool fails or produces different output.
 */
export function extractPreToolText(text: string): string {
  const TOOL_CALL_MARKERS = [
    "<tool_call>",
    "<|channel>tool_call",
    "<｜tool▁calls▁begin｜>",
    "<｜tool▁call▁begin｜>",
  ];
  let firstIdx = text.length;
  for (const marker of TOOL_CALL_MARKERS) {
    const idx = text.indexOf(marker);
    if (idx >= 0 && idx < firstIdx) firstIdx = idx;
  }
  return text.slice(0, firstIdx).trim();
}

/**
 * Extracts the non-tool-call text from a model response, so the caller can
 * render it to the user separately from tool invocations.
 *
 * Strips both XML <tool_call> blocks and Qwen-style special token blocks,
 * plus any <tool_result>/<tool_output> blocks that shouldn't be shown.
 */
export function extractTextContent(text: string): string {
  return text
    .replace(
      /(?:<tool_call>|<\|channel>tool_call)[\s\S]*?(?:<\/tool_call>|<\|\/channel>)/g,
      "",
    )
    .replace(/<｜tool▁calls▁begin｜>[\s\S]*?<｜tool▁calls▁end｜>/g, "")
    .replace(/<｜tool▁call▁begin｜>[\s\S]*?<｜tool▁call▁end｜>/g, "")
    .replace(/<｜tool▁outputs▁begin｜>[\s\S]*?<｜tool▁outputs▁end｜>/g, "")
    .trim();
}

/**
 * Detects fabricated narration patterns where the model narrates fake tool
 * results without emitting actual <tool_call> blocks. This happens when
 * prompt-only models (no native tool calling) follow the narration style
 * from the system prompt but forget (or refuse) to emit structured XML.
 *
 * Returns true if the text looks like a hallucinated narration with no
 * actual tool call.
 */
export function hasFabricatedNarration(text: string): boolean {
  const FABRICATION_PATTERNS = [
    /^---+Result of .+:/m,
    /^---+Results? of /m,
    /^#{1,3}\s+Result of /m,
    /^>\s+(?:Reading |Searching |Running |Looking up |Checking |Fetching )/m,
    /Result of (?:reading|searching|running|looking up|checking|fetching|querying)/i,
    /^---+Output of /m,
  ];
  return FABRICATION_PATTERNS.some((re) => re.test(text));
}

function escapeXml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}
