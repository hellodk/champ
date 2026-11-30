import { Box, Text } from "../ink-style";
import type { Palette } from "../theme";

export function ApprovalPanel({
  description,
  hint,
  palette,
}: {
  description: string;
  hint: string;
  palette: Palette;
}) {
  return (
    <Box
      flexDirection="column"
      borderStyle="round"
      borderColor={palette.warning}
      paddingX={1}
      marginTop={1}
    >
      <Text bold color={palette.warning}>
        Approval Required
      </Text>
      <Text color={palette.text}>{description}</Text>
      <Text bold color={palette.accent}>
        {hint}
      </Text>
    </Box>
  );
}
