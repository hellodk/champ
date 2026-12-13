import { Box, Text } from "../ink-style";
import { truncateSingleLine } from "../chrome";
import type { Palette } from "../theme";

export interface ContextRailProps {
  palette: Palette;
  workspace: string;
  model: string;
  provider: string;
  route: string;
  permissionProfile: string;
  contextPercent: number;
  runningTasks: number;
  queuedTasks: number;
  healthyMcp: number;
  totalMcp: number;
  changedFiles: string[];
  width?: number;
}

function workspaceName(value: string): string {
  const parts = value.replace(/\\/g, "/").split("/").filter(Boolean);
  return (parts[parts.length - 1] ?? value) || "(no workspace)";
}

export function ContextRail(props: ContextRailProps) {
  const width = Math.max(24, Math.min(36, props.width ?? 32));
  const changed = Array.from(new Set(props.changedFiles)).slice(-4);
  const line = (label: string, value: string) => (
    <Box flexDirection="column">
      <Text color={props.palette.muted}>{label}</Text>
      <Text color={props.palette.text}>{truncateSingleLine(value || "unknown", width - 4)}</Text>
    </Box>
  );
  return (
    <Box flexDirection="column" width={width} paddingX={1} borderStyle="round" borderColor={props.palette.border}>
      <Text bold color={props.palette.panelTitle}>WORKSPACE CONTEXT</Text>
      {line("PROJECT", workspaceName(props.workspace))}
      {line("MODEL", props.model)}
      {line("PROVIDER", props.provider)}
      {line("ROUTE", props.route)}
      {line("PERMISSIONS", props.permissionProfile)}
      {line("CONTEXT", `${Math.max(0, Math.min(100, Math.round(props.contextPercent)))}% used`)}
      {line("TASKS", `${props.runningTasks} running · ${props.queuedTasks} queued`)}
      {line("MCP", `${props.healthyMcp}/${props.totalMcp} healthy`)}
      <Text color={props.palette.muted}>CHANGED FILES</Text>
      {changed.length ? changed.map((file) => <Text key={file} color={props.palette.text}>{truncateSingleLine(file, width - 4)}</Text>) : <Text color={props.palette.muted}>None recorded</Text>}
    </Box>
  );
}
