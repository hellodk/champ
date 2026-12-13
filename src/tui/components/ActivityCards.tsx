/**
 * Typed expandable tool-activity cards (#358).
 *
 * Driven by structured `ToolRecord` (+ optional `ToolPreview`) events via
 * `src/tui/tool-renderers/`. Enforces secret redaction and terminal-cell width
 * clamping while keeping low-verbosity summaries concise.
 */
import type { ToolPreview } from "../../tools/types";
import { displayWidth, truncateToDisplayWidth } from "../display-width";
import { Box, Text } from "../ink-style";
import type { ToolRecord } from "../tool-events";
import {
  renderToolCardData,
  type RenderedToolCardData,
  type ToolRendererField,
} from "../tool-renderers";
import { allowTextStyle, type Palette } from "../theme";

export type ActivityCardField = ToolRendererField;
export type ActivityCardData = RenderedToolCardData;

/** Build typed card metadata and bounded, redacted fields from a ToolRecord. */
export function buildActivityCardData(
  record: ToolRecord,
  maxOutputChars = 800,
  preview?: ToolPreview,
): ActivityCardData {
  return renderToolCardData({ record, preview, maxOutputChars });
}

export interface ActivityCardProps {
  record: ToolRecord;
  preview?: ToolPreview;
  palette: Palette;
  columns: number;
  maxOutputChars?: number;
}

/** Expanded typed tool-activity card for Ctrl-E / high-verbosity inspection. */
export function ActivityCard({
  record,
  preview,
  palette,
  columns,
  maxOutputChars = 800,
}: ActivityCardProps) {
  const card = buildActivityCardData(record, maxOutputChars, preview);
  const innerWidth = Math.max(24, columns - 8);
  const statusColor =
    card.status === "failed"
      ? palette.error
      : card.status === "running" || card.status === "interrupted"
        ? palette.warning
        : palette.success;
  const metaParts = [
    card.statusLabel,
    card.durationLabel,
    card.approvalLabel ? `approval:${card.approvalLabel}` : undefined,
  ].filter(Boolean);

  const metaText = truncateToDisplayWidth(
    metaParts.join(" · "),
    Math.max(16, Math.floor(innerWidth * 0.45)),
  );
  const titleBudget = Math.max(12, innerWidth - displayWidth(metaText) - 2);

  return (
    <Box
      flexDirection="column"
      borderStyle="round"
      borderColor={card.status === "failed" ? palette.error : palette.border}
      paddingX={1}
    >
      <Box justifyContent="space-between">
        <Text bold={allowTextStyle()} color={palette.panelTitle}>
          {truncateToDisplayWidth(
            `${card.title} · ${card.toolName}${card.target ? ` (${card.target})` : ""}`,
            titleBudget,
          )}
        </Text>
        <Text bold={allowTextStyle()} color={statusColor}>
          {metaText}
        </Text>
      </Box>
      {card.fields.map((field) => (
        <Box key={field.label} flexDirection="column">
          <Text bold={allowTextStyle()} color={palette.accent}>
            {field.label}
          </Text>
          {field.value.split("\n").map((line, idx) => (
            <Text key={`${field.label}:${idx}`} color={palette.text}>
              {truncateToDisplayWidth(line, innerWidth)}
            </Text>
          ))}
        </Box>
      ))}
      {card.outputPreview && (
        <Box flexDirection="column">
          <Text bold={allowTextStyle()} color={palette.accent}>
            output
          </Text>
          {card.outputPreview.split("\n").map((line, idx) => (
            <Text key={`out:${idx}`} color={palette.text}>
              {truncateToDisplayWidth(line, innerWidth)}
            </Text>
          ))}
        </Box>
      )}
    </Box>
  );
}
