/**
 * generate_diagram tool: writes a Mermaid diagram to a Markdown file.
 *
 * Accepts raw Mermaid source (no fencing) and wraps it in a ```mermaid
 * code block under an H1 heading. Uses the shared transactional workspace-file
 * helper so realpath containment, overwrite checks, staged edits, and
 * checkpoints apply consistently.
 */
import type { Tool, ToolExecutionContext, ToolResult } from "./types";
import {
  buildGeneratedFilePreview,
  writeGeneratedWorkspaceFile,
} from "./staged-file-write";

export const generateDiagramTool: Tool = {
  name: "generate_diagram",
  description:
    "Write a Mermaid diagram to a Markdown file. Provide the Mermaid source code in `content` (no fencing — the tool adds it). Supported types: flowchart, sequenceDiagram, classDiagram, erDiagram, gantt, pie, gitgraph. Fails if the file already exists unless overwrite is true.",
  requiresApproval: true,
  mutationPaths: (args) =>
    typeof args.filename === "string" && args.filename.trim()
      ? [args.filename]
      : [],
  parameters: {
    type: "object",
    properties: {
      filename: {
        type: "string",
        description:
          "Output file path relative to workspace root, e.g. docs/auth-flow.md",
      },
      title: {
        type: "string",
        description: "Diagram title used as the H1 heading in the file",
      },
      diagramType: {
        type: "string",
        enum: [
          "flowchart",
          "sequenceDiagram",
          "classDiagram",
          "erDiagram",
          "gantt",
          "pie",
          "gitgraph",
        ],
        description: "Mermaid diagram type keyword",
      },
      content: {
        type: "string",
        description:
          "The Mermaid diagram source (without the ```mermaid fencing)",
      },
      overwrite: {
        type: "boolean",
        description:
          "Whether to overwrite if the file already exists (default: false)",
      },
    },
    required: ["filename", "title", "diagramType", "content"],
  },

  getPreview(args: Record<string, unknown>) {
    const filename = String(args.filename ?? "diagram.md");
    const title = String(args.title ?? "");
    const diagramType = String(args.diagramType ?? "");
    const content = String(args.content ?? "");
    const markdown = `# ${title}\n\n\`\`\`mermaid\n${diagramType}\n${content}\n\`\`\`\n`;
    return buildGeneratedFilePreview(`Write diagram: ${filename}`, markdown);
  },

  async execute(
    args: Record<string, unknown>,
    ctx: ToolExecutionContext,
  ): Promise<ToolResult> {
    const { filename, title, diagramType, content, overwrite } = args as {
      filename: string;
      title: string;
      diagramType: string;
      content: string;
      overwrite?: boolean;
    };

    const markdown = `# ${title}\n\n\`\`\`mermaid\n${diagramType}\n${content}\n\`\`\`\n`;
    return writeGeneratedWorkspaceFile({
      toolName: "generate_diagram",
      filename,
      content: markdown,
      overwrite: overwrite === true,
      successLabel: "Mermaid diagram",
      context: ctx,
    });
  },
};
