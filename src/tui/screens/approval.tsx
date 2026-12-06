import { Box, Text } from "../ink-style";
import type { PermissionOperationalProfile } from "../../observability/operational-status";
import type { ToolPreview } from "../../tools/types";
import { approvalPolicySummary, truncateWithEllipsis } from "../chrome";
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
  policyProfile,
  columns = 80,
}: {
  description: string;
  hint: string;
  palette: Palette;
  preview?: ToolPreview;
  policyProfile?: PermissionOperationalProfile;
  columns?: number;
}) {
  const lines = preview?.content.split("\n").slice(0, 40) ?? [];
  const lineBudget = Math.max(24, columns - 6);
  const policyText = approvalPolicySummary(policyProfile);
  return (
    <Box
      flexDirection="column"
      borderStyle="round"
      borderColor={
        policyProfile === "read-only" ? palette.error : palette.warning
      }
      paddingX={1}
      marginTop={1}
    >
      <Text bold={allowTextStyle()} color={palette.warning}>
        Approval Required
      </Text>
      <Text color={palette.text}>{description}</Text>
      <Text
        color={policyProfile === "read-only" ? palette.error : palette.muted}
      >
        {`Policy: ${policyText}`}
      </Text>
      {preview?.label && (
        <Text bold={allowTextStyle()} color={palette.accent}>
          {truncateWithEllipsis(preview.label, lineBudget)}
        </Text>
      )}
      {preview?.warning && (
        <Text bold={allowTextStyle()} color={palette.warning}>
          {`⚠ ${preview.warning}`}
        </Text>
      )}
      {preview?.targetPaths && preview.targetPaths.length > 0 && (
        <Text color={palette.muted}>
          {truncateWithEllipsis(
            `Target: ${preview.targetPaths.join(", ")}`,
            lineBudget,
          )}
        </Text>
      )}
      {preview?.cwd && (
        <Text color={palette.muted}>
          {truncateWithEllipsis(`Working dir: ${preview.cwd}`, lineBudget)}
        </Text>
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
