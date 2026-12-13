import { ActivityCard } from "../components/ActivityCards";
import { Box, Text } from "../ink-style";
import type { Palette } from "../theme";
import { buildToolCardModel } from "../tool-card-model";
import type { ToolRecord } from "../tool-events";

/** Tool detail surface for Ctrl-E inspection — expanded typed card per tool family (#358). */
export function ToolActivityCard({
  record,
  palette,
  maxFieldChars = 1200,
  expanded = false,
  columns = 100,
}: {
  record: ToolRecord;
  palette: Palette;
  maxFieldChars?: number;
  expanded?: boolean;
  columns?: number;
}) {
  if (expanded) {
    return (
      <ActivityCard
        record={record}
        palette={palette}
        columns={columns}
        maxOutputChars={maxFieldChars}
      />
    );
  }
  const card = buildToolCardModel(record, maxFieldChars);
  const statusColor =
    card.status === "failed"
      ? palette.error
      : card.status === "interrupted" || card.status === "running"
        ? palette.warning
        : palette.success;
  return (
    <Box
      flexDirection="column"
      borderStyle="round"
      borderColor={palette.border}
      paddingX={1}
    >
      <Text
        bold
        color={palette.panelTitle}
      >{`▸ ${card.family.toUpperCase()} · ${card.title} · ${card.status}${card.duration ? ` · ${card.duration}` : ""}${card.exitCode ? ` · exit ${card.exitCode}` : ""}`}</Text>
      <Text color={statusColor}>{card.summary}</Text>
      <Text color={palette.muted}>Ctrl-E expand details</Text>
    </Box>
  );
}
