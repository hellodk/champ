import { Box, Text } from "../ink-style";
import { layoutBreakpoint, truncateWithEllipsis } from "../chrome";
import { allowTextStyle, type Palette } from "../theme";

export function ChatComposer({
  palette,
  railColor,
  placeholder,
  lines,
  badge,
  model,
  verbosity,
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
  model: string;
  verbosity: string;
  busy: boolean;
  queuedCount: number;
  hint: string;
  columns?: number;
}) {
  const first = lines[0] ?? "";
  const compact = layoutBreakpoint(columns) === "compact";
  const maxMeta = Math.max(14, columns - hint.length - 6);
  const metaTail = compact ? ` · ${model}` : ` · ${model} · ${verbosity}`;
  return (
    <Box flexDirection="column" paddingX={1} marginTop={1}>
      <Text color={first === "" ? palette.muted : palette.text}>
        <Text bold={allowTextStyle()} color={railColor}>
          {"┃ "}
        </Text>
        <Text bold={allowTextStyle()} color={railColor}>
          {"› "}
        </Text>
        {first === "" ? placeholder : first}
      </Text>
      {lines.slice(1).map((line, index) => (
        <Text key={index} color={palette.text}>
          <Text bold={allowTextStyle()} color={railColor}>
            {"┃   "}
          </Text>
          {line}
        </Text>
      ))}
      <Box justifyContent="space-between">
        <Box marginRight={1}>
          <Text color={railColor}>{"┃ "}</Text>
          <Text bold={allowTextStyle()} color={palette.accent}>
            {badge}
          </Text>
          <Text color={palette.muted}>
            {truncateWithEllipsis(metaTail, maxMeta)}
          </Text>
          {busy && <Text color={palette.warning}>{" · working…"}</Text>}
          {queuedCount > 0 && (
            <Text color={palette.warning}>{` · queued: ${queuedCount}`}</Text>
          )}
        </Box>
        <Text color={palette.muted}>{hint}</Text>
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
