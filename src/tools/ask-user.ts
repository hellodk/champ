/**
 * ask_user tool: allows the agent to pause and ask the operator a clarifying
 * question (optionally with multiple-choice options) before committing to an
 * ambiguous or irreversible decision.
 */
import type { Tool, ToolExecutionContext, ToolResult } from "./types";

export const askUserTool: Tool = {
  name: "ask_user",
  description:
    "Ask the user a clarifying question (optionally with candidate choices) when requirements are ambiguous. In non-interactive/headless runs, reports that no interactive user prompt is attached.",
  parameters: {
    type: "object",
    properties: {
      question: {
        type: "string",
        description: "Clear, concise question for the user.",
      },
      choices: {
        type: "array",
        description: "Optional list of suggested answer choices.",
        items: { type: "string" },
      },
    },
    required: ["question"],
  },
  requiresApproval: false,

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const question =
      typeof args.question === "string" ? args.question.trim() : "";
    if (!question) {
      return {
        success: false,
        output: 'ask_user: "question" must be a non-empty string.',
      };
    }
    const choices = Array.isArray(args.choices)
      ? args.choices.filter(
          (c): c is string => typeof c === "string" && c.trim().length > 0,
        )
      : undefined;

    if (context.headless || !context.askUser) {
      return {
        success: false,
        output:
          "ask_user is unavailable in this non-interactive session. Proceed with the safest explicit assumption and note it clearly, or ask the user in your final response.",
      };
    }

    try {
      const answer = await context.askUser(question, choices);
      if (answer === null || answer.trim() === "") {
        return {
          success: false,
          output: "User dismissed or left the question unanswered.",
        };
      }
      return {
        success: true,
        output: `User answered: ${answer}`,
      };
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      return {
        success: false,
        output: `ask_user failed: ${message}`,
      };
    }
  },
};
