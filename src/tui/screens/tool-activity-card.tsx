import { Box, Text } from "../ink-style";
import type { Palette } from "../theme";
import { buildToolCardModel } from "../tool-card-model";
import type { ToolRecord } from "../tool-events";

export function ToolActivityCard({ record, palette, maxFieldChars = 1200, expanded = false }: {
  record: ToolRecord;
  palette: Palette;
  maxFieldChars?: number;
  expanded?: boolean;
}) {
  const card = buildToolCardModel(record, maxFieldChars);
  const statusColor = card.status === "failed" ? palette.error : card.status === "interrupted" || card.status === "running" ? palette.warning : palette.success;
  return (
    <Box flexDirection="column" borderStyle="round" borderColor={palette.border} paddingX={1}>
      <Text bold color={palette.panelTitle}>{`${expanded ? "▾" : "▸"} ${card.family.toUpperCase()} · ${card.title} · ${card.status}${card.duration ? ` · ${card.duration}` : ""}${card.exitCode ? ` · exit ${card.exitCode}` : ""}`}</Text>
      <Text color={statusColor}>{card.summary}</Text>
      <Text color={palette.muted}>{expanded ? "Ctrl-E collapse details" : "Ctrl-E expand details"}</Text>
      {expanded && card.details.map((line) => (
        <Box key={line.label} flexDirection="column">
          <Text bold color={palette.accent}>{line.label}</Text>
          <Text color={palette.text}>{line.value || "(empty)"}</Text>
        </Box>
      ))}
    </Box>
  );
}
