import {
  formatSettingValue,
  getSettingDefinition,
  SETTINGS_CATEGORIES,
  settingsForCategory,
  type SettingsCategory,
} from "../../config/settings-registry";
import { CONFIG_KEYS } from "../../cli/config-editor";
import type { PermissionOperationalProfile } from "../../observability/operational-status";
import { truncateWithEllipsis } from "../chrome";
import { Box, Text } from "../ink-style";
import type { McpServerStatus } from "../mcp";
import type { TuiConfigEntry } from "../runtime";
import { allowTextStyle, type Palette } from "../theme";

export type SettingsCategoryFilter = "All" | SettingsCategory;

export const SETTINGS_FILTER_TABS: readonly SettingsCategoryFilter[] = [
  "All",
  ...SETTINGS_CATEGORIES,
] as const;

export function SettingsScreen({
  category,
  entries,
  mcpServers,
  workspace,
  routingMode,
  model,
  policyProfile,
  columns,
  palette,
  configDraft,
  configSegments,
  diagnostics,
  doctorLines,
}: {
  category: SettingsCategoryFilter;
  entries: readonly TuiConfigEntry[];
  mcpServers: readonly McpServerStatus[];
  workspace: string;
  routingMode: string;
  model: string;
  policyProfile: PermissionOperationalProfile;
  columns: number;
  palette: Palette;
  configDraft: { key: string; value: string; cursor: number; open: boolean };
  configSegments: { before: string; at: string; after: string };
  diagnostics: readonly string[];
  doctorLines: readonly string[];
}) {
  const budget = Math.max(32, columns - 6);
  const byKey = new Map(entries.map((entry) => [entry.key, entry.value]));
  const defs =
    category === "All"
      ? undefined
      : category === "MCP"
        ? []
        : settingsForCategory(category);

  return (
    <Box flexDirection="column">
      <Text color={palette.muted}>
        {truncateWithEllipsis(
          "←→ category · S set value · I open editor · V validate · D doctor · E export · Tab screen",
          budget,
        )}
      </Text>
      <Box marginTop={1}>
        <Text wrap="wrap">
          {SETTINGS_FILTER_TABS.map((tab, idx) => (
            <Text
              key={tab}
              bold={allowTextStyle() && tab === category}
              color={tab === category ? palette.accent : palette.muted}
            >
              {`${idx > 0 ? " · " : ""}${tab}`}
            </Text>
          ))}
        </Text>
      </Box>
      <Text color={palette.text}>
        {truncateWithEllipsis(
          `workspace: ${workspace} · routing: ${routingMode} · model: ${model}`,
          budget,
        )}
      </Text>
      <Text color={palette.accent}>
        {truncateWithEllipsis(
          `policy:    ${policyProfile} (effective: managed > user > project > session)`,
          budget,
        )}
      </Text>

      {category === "MCP" ? (
        <Box flexDirection="column" marginTop={1}>
          <Text bold={allowTextStyle()} color={palette.panelTitle}>
            MCP & Integrations
          </Text>
          {mcpServers.length === 0 ? (
            <Text color={palette.muted}>
              No MCP servers configured. Open MCP view (] or Ctrl-P → MCP) for
              server controls.
            </Text>
          ) : (
            mcpServers.map((server) => (
              <Text key={server.name} color={palette.text}>
                {truncateWithEllipsis(
                  `${server.name} · ${server.transport} · ${server.status} (${server.health}) · ${server.tools} tool(s)${server.authState ? ` · auth:${server.authState}` : ""}`,
                  budget,
                )}
              </Text>
            ))
          )}
          <Text color={palette.muted}>
            {truncateWithEllipsis(
              "MCP controls (] or Ctrl-P → MCP): Enter inspect tools · R restart · X disconnect",
              budget,
            )}
          </Text>
        </Box>
      ) : defs ? (
        <Box flexDirection="column" marginTop={1}>
          {defs.map((def) => {
            const raw = byKey.get(def.key) ?? "";
            const shown = formatSettingValue(def, raw);
            const restart = def.restartRequired ? " [restart]" : "";
            return (
              <Box key={def.key} flexDirection="column">
                <Text color={palette.text}>
                  {truncateWithEllipsis(
                    `${def.label} (${def.key}) = ${shown}${restart}`,
                    budget,
                  )}
                </Text>
                <Text color={palette.muted}>
                  {truncateWithEllipsis(
                    `  ${def.description} · store: ${def.store}`,
                    budget,
                  )}
                </Text>
              </Box>
            );
          })}
        </Box>
      ) : (
        <Box flexDirection="column" marginTop={1}>
          <Text color={palette.text}>
            {"registry:  ~/.champ/providers.json"}
          </Text>
          <Text color={palette.text}>{"yaml:      ~/.champ/config.yaml"}</Text>
          {entries.map((entry) => {
            const def = getSettingDefinition(entry.key);
            const restart = def?.restartRequired ? " [restart]" : "";
            const shown = def?.sensitive
              ? "••••••••"
              : entry.value || "(unset)";
            return (
              <Text key={entry.key} color={palette.muted}>
                {truncateWithEllipsis(
                  `${entry.key} = ${shown}${restart}  — ${entry.description}`,
                  budget,
                )}
              </Text>
            );
          })}
        </Box>
      )}

      {configDraft.open && (
        <Box
          flexDirection="column"
          marginTop={1}
          borderStyle="round"
          borderColor={palette.border}
          paddingX={1}
        >
          <Text bold={allowTextStyle()} color={palette.panelTitle}>
            Set config value ({CONFIG_KEYS.length} keys)
          </Text>
          {CONFIG_KEYS.map((entry) => (
            <Text
              key={entry.key}
              color={
                entry.key === configDraft.key ? palette.accent : palette.muted
              }
              bold={entry.key === configDraft.key}
            >
              {truncateWithEllipsis(
                `${entry.key === configDraft.key ? "▸" : " "} ${entry.key} — ${entry.description}`,
                Math.max(28, budget - 2),
              )}
            </Text>
          ))}
          <Text color={palette.text}>
            {"value: "}
            {configSegments.before}
            <Text inverse>{configSegments.at}</Text>
            {configSegments.after}
          </Text>
          <Text color={palette.muted}>
            ←→ move · Home/End · ↑↓/Tab key · Enter save · Esc cancel
          </Text>
        </Box>
      )}

      {diagnostics.length > 0 && (
        <Box flexDirection="column" marginTop={1}>
          {diagnostics.slice(-20).map((line, index) => (
            <Text key={`${index}-${line}`} color={palette.muted}>
              {truncateWithEllipsis(line, budget)}
            </Text>
          ))}
        </Box>
      )}
      {doctorLines.length > 0 && (
        <Text
          color={palette.muted}
        >{`doctor: ${doctorLines.length} checks`}</Text>
      )}
    </Box>
  );
}
