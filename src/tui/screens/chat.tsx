import { Box, Text } from "../ink-style";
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
}) {
  const first = lines[0] ?? "";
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
        <Box marginRight={1} flexShrink={0}>
          <Text color={railColor}>{"┃ "}</Text>
          <Text bold={allowTextStyle()} color={palette.accent}>
            {badge}
          </Text>
          <Text color={palette.muted}>{` · ${model} · ${verbosity}`}</Text>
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

export function chatHint(busy: boolean): string {
  return busy
    ? "Enter queue · Esc stop · ^E activity · ^T verbosity"
    : "Enter send · / commands · ^U/^D scroll · ^T verbosity";
}
