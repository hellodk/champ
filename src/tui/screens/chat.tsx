import { Box, Text } from "../ink-style";
import { layoutBreakpoint, truncateWithEllipsis } from "../chrome";
import { displayWidth } from "../display-width";
import { allowTextStyle, type Palette } from "../theme";

export function ChatComposer({
  palette,
  railColor,
  placeholder,
  lines,
  badge,
  busy,
  queuedCount,
  hint,
  columns = 80,
}: {
  palette: Palette;
  railColor: string;
  placeholder: string;
  lines: string[];
  badge: string;
  model?: string;
  verbosity?: string;
  busy: boolean;
  queuedCount: number;
  hint: string;
  columns?: number;
}) {
  const first = lines[0] ?? "";
  const usable = Math.max(20, columns - 4);
  const statusLeft = `${badge}${busy ? " · working…" : ""}${queuedCount > 0 ? ` · queued: ${queuedCount}` : ""}`;
  const hintBudget = Math.max(12, usable - displayWidth(statusLeft) - 4);
  const fittedHint = truncateWithEllipsis(hint, hintBudget);
  const lineBudget = Math.max(12, usable - 4);
  const fittedFirst =
    first === ""
      ? truncateWithEllipsis(placeholder, lineBudget)
      : truncateWithEllipsis(first, lineBudget);
  return (
    <Box flexDirection="column" paddingX={1} marginTop={1}>
      <Text color={first === "" ? palette.muted : palette.text}>
        <Text bold={allowTextStyle()} color={railColor}>
          {"▌ "}
        </Text>
        {fittedFirst}
      </Text>
      {lines.slice(1).map((line, index) => (
        <Text key={index} color={palette.text}>
          <Text bold={allowTextStyle()} color={palette.border}>
            {"  "}
          </Text>
          {truncateWithEllipsis(line, lineBudget)}
        </Text>
      ))}
      <Box justifyContent="space-between">
        <Box marginRight={1}>
          <Text color={palette.border}>{"  "}</Text>
          <Text bold={allowTextStyle()} color={palette.accent}>
            {badge}
          </Text>
          {busy && <Text color={palette.warning}>{" · working…"}</Text>}
          {queuedCount > 0 && (
            <Text color={palette.warning}>{` · queued: ${queuedCount}`}</Text>
          )}
        </Box>
        <Text color={palette.muted}>{fittedHint}</Text>
      </Box>
    </Box>
  );
}

export function chatPlaceholder(busy: boolean): string {
  return busy
    ? "working… type to queue next message (Esc to stop)"
    : "type a message";
}

export function chatHint(busy: boolean, columns = 80): string {
  const bp = layoutBreakpoint(columns);
  if (bp === "compact") {
    return busy ? "Enter queue · Esc stop" : "Enter send · / cmds · ? help";
  }
  if (bp === "standard") {
    return busy
      ? "Enter queue · Esc stop · ^E details"
      : "Enter send · / cmds · ^U/^D scroll · ^T verb";
  }
  return busy
    ? "Enter queue · Esc stop · ^E activity · ^T verbosity"
    : "Enter send · / commands · ^U/^D scroll · ^T verbosity";
}
