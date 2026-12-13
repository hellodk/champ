/**
 * Turn-based transcript line rendering — block-style user prompts and clean
 * assistant/system output separation.
 */
import type { ReactNode } from "react";
import { Box, Text } from "../ink-style";
import { highlightColor } from "./chat-controller";
import { allowTextStyle, type Palette } from "../theme";
import type { TurnTranscriptLine } from "../transcript";
import type { splitLineSelection } from "../selection";

function renderMarkdownSegments(
  line: TurnTranscriptLine,
  palette: Palette,
): ReactNode {
  const segments = line.segments ?? [{ text: line.text }];
  return segments.map((segment, index) => (
    <Text
      key={index}
      bold={segment.bold}
      italic={segment.italic}
      underline={segment.link}
      inverse={segment.code || segment.highlight !== undefined}
      color={
        segment.code
          ? palette.highlight
          : highlightColor(segment.highlight, palette)
      }
    >
      {segment.text}
    </Text>
  ));
}

function UserBlockLine({
  line,
  palette,
  leadAccent,
  children,
}: {
  line: TurnTranscriptLine;
  palette: Palette;
  leadAccent: boolean;
  children: ReactNode;
}) {
  const rail = leadAccent ? palette.accent : palette.userBlock;
  return (
    <Box key={line.id} flexDirection="row">
      <Box width={1}>
        <Text backgroundColor={rail}> </Text>
      </Box>
      <Box flexGrow={1} paddingX={1} paddingY={0}>
        {children}
      </Box>
    </Box>
  );
}

export function renderTurnLine(
  line: TurnTranscriptLine,
  palette: Palette,
  span?: ReturnType<typeof splitLineSelection>,
): ReactNode {
  if (span) {
    return (
      <Text key={line.id}>
        {span.before}
        <Text inverse>{span.selected}</Text>
        {span.after}
      </Text>
    );
  }
  const errorStatus = line.status === "failed" || line.status === "interrupted";
  switch (line.kind) {
    case "spacer":
      return <Text key={line.id}> </Text>;
    case "user_prompt":
      return (
        <UserBlockLine line={line} palette={palette} leadAccent>
          <Text
            bold={allowTextStyle()}
            color={palette.text}
            backgroundColor={palette.userBlock}
          >
            {line.text}
          </Text>
        </UserBlockLine>
      );
    case "user_continuation":
      return (
        <UserBlockLine line={line} palette={palette} leadAccent={false}>
          <Text color={palette.text} backgroundColor={palette.userBlock}>
            {line.text}
          </Text>
        </UserBlockLine>
      );
    case "assistant_first":
      return (
        <Box key={line.id} paddingX={1} flexDirection="column">
          <Text color={palette.text}>
            {renderMarkdownSegments(line, palette)}
          </Text>
        </Box>
      );
    case "activity_running":
      return (
        <Text key={line.id} color={palette.warning}>
          {`    ⠋ ${line.text}`}
          {line.meta ? (
            <Text dimColor color={palette.muted}>
              {`  ${line.meta}`}
            </Text>
          ) : null}
        </Text>
      );
    case "activity_summary":
      return (
        <Text
          key={line.id}
          dimColor
          color={errorStatus ? palette.error : palette.muted}
        >
          {`    ${line.expanded ? "▾" : "+"} ${line.text}`}
          {line.meta ? (
            <Text color={palette.muted}>{`  ${line.meta}`}</Text>
          ) : null}
        </Text>
      );
    case "activity_highlight":
      return (
        <Text
          key={line.id}
          bold={allowTextStyle()}
          color={errorStatus ? palette.error : palette.success}
        >
          {`      ${line.text}`}
        </Text>
      );
    case "activity_item":
      return (
        <Text
          key={line.id}
          color={
            errorStatus
              ? palette.error
              : line.status === "running" || line.status === "interrupted"
                ? palette.warning
                : palette.muted
          }
        >
          {`      ${line.text}`}
          {line.meta ? (
            <Text dimColor color={palette.muted}>{` (${line.meta})`}</Text>
          ) : null}
        </Text>
      );
    case "activity_detail":
      return (
        <Text
          key={line.id}
          dimColor
          color={errorStatus ? palette.error : palette.muted}
        >
          {`        ${line.text}`}
        </Text>
      );
    case "reasoning":
      return (
        <Text key={line.id} italic dimColor color={palette.muted}>
          {`        ${line.text}`}
        </Text>
      );
    case "turn_footer":
      return (
        <Text key={line.id} dimColor color={palette.muted}>
          {`    ${line.text}`}
        </Text>
      );
    case "error":
      return (
        <Text key={line.id} bold color={palette.error}>
          {`    ! ${line.text}`}
        </Text>
      );
    case "notice":
      return (
        <Text key={line.id} dimColor color={palette.muted}>
          {`    ${line.text}`}
        </Text>
      );
    default:
      return (
        <Box key={line.id} paddingX={1}>
          <Text
            bold={line.kind === "heading"}
            color={line.kind === "code" ? palette.muted : palette.text}
          >
            {renderMarkdownSegments(line, palette)}
          </Text>
        </Box>
      );
  }
}
