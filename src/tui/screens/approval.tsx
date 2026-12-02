import { Box, Text } from "../ink-style";
import type { ToolPreview } from "../../tools/types";
import { allowTextStyle, type Palette } from "../theme";

function lineColor(
  preview: ToolPreview,
  line: string,
  palette: Palette,
): string {
  if (preview.type !== "diff") return palette.text;
  if (line.startsWith("+")) return palette.success;
  if (line.startsWith("-")) return palette.error;
  return palette.muted;
}

export function ApprovalPanel({
  description,
  hint,
  palette,
  preview,
}: {
  description: string;
  hint: string;
  palette: Palette;
  preview?: ToolPreview;
}) {
  const lines = preview?.content.split("\n").slice(0, 40) ?? [];
  return (
    <Box
      flexDirection="column"
      borderStyle="round"
      borderColor={palette.warning}
      paddingX={1}
      marginTop={1}
    >
      <Text bold={allowTextStyle()} color={palette.warning}>
        Approval Required
      </Text>
      <Text color={palette.text}>{description}</Text>
      {preview?.label && (
        <Text bold={allowTextStyle()} color={palette.accent}>
          {preview.label}
        </Text>
      )}
      {preview?.warning && (
        <Text bold={allowTextStyle()} color={palette.warning}>
          {`⚠ ${preview.warning}`}
        </Text>
      )}
      {preview?.targetPaths && preview.targetPaths.length > 0 && (
        <Text color={palette.muted}>
          {`Target: ${preview.targetPaths.join(", ")}`}
        </Text>
      )}
      {preview?.cwd && (
        <Text color={palette.muted}>{`Working dir: ${preview.cwd}`}</Text>
      )}
      {preview?.isolation && (
        <Text color={palette.warning}>{`Isolation: ${preview.isolation}`}</Text>
      )}
      {lines.map((line, index) => (
        <Text
          key={`${index}-${line}`}
          color={preview ? lineColor(preview, line, palette) : palette.text}
        >
          {line.length > 0 ? line : " "}
        </Text>
      ))}
      <Text bold={allowTextStyle()} color={palette.accent}>
        {hint}
      </Text>
    </Box>
  );
}
