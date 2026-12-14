import {
  filterSettings,
  formatSettingValue,
  getSettingControl,
  SETTINGS_CATEGORIES,
  type SettingDefinition,
  type SettingsCategory,
} from "../../config/settings-registry";
import type { PermissionOperationalProfile } from "../../observability/operational-status";
import { truncateWithEllipsis } from "../chrome";
import { Box, Text } from "../ink-style";
import {
  availableListRows,
  clampListCursor,
  computeListViewport,
  visibleSlice,
} from "../list-viewport";
import type { McpServerStatus } from "../mcp";
import type { TuiConfigEntry } from "../runtime";
import { allowTextStyle, type Palette } from "../theme";

export type SettingsCategoryFilter = SettingsCategory;

export const SETTINGS_FILTER_TABS: readonly SettingsCategoryFilter[] = [
  ...SETTINGS_CATEGORIES,
] as const;

/** TUI category labels (internal category ids stay stable for config keys). */
export function formatSettingsCategoryLabel(
  category: SettingsCategory,
): string {
  if (category === "Agent behavior") return "Behavior";
  return category;
}

export interface InlineSettingEdit {
  key: string;
  value: string;
  cursor: number;
  error: string | null;
}

export function getVisibleSettings(
  category: SettingsCategoryFilter,
  searchQuery: string,
  advanced: boolean,
): readonly SettingDefinition[] {
  const trimmed = searchQuery.trim();
  if (trimmed.length > 0) {
    return filterSettings(trimmed, { includeAdvanced: advanced });
  }
  if (category === "MCP") return [];
  return filterSettings("", { category, includeAdvanced: advanced });
}

function maskSegment(text: string): string {
  return "•".repeat(text.length);
}

function formatInlineDisplay(def: SettingDefinition, rawValue: string): string {
  const control = getSettingControl(def);
  const effective = rawValue !== "" ? rawValue : String(def.default ?? "");
  if (control === "toggle") {
    return effective === "true" ? "[✓ On]" : "[○ Off]";
  }
  if (control === "select") {
    return `‹ ${formatSettingValue(def, rawValue)} ›`;
  }
  return formatSettingValue(def, rawValue);
}

export function SettingsScreen({
  category,
  entries,
  mcpServers,
  workspace,
  routingMode,
  model,
  policyProfile,
  columns,
  rows,
  palette,
  selectedIndex,
  searchQuery,
  searchActive,
  advanced,
  inlineEdit,
  inlineEditSegments,
}: {
  category: SettingsCategoryFilter;
  entries: readonly TuiConfigEntry[];
  mcpServers: readonly McpServerStatus[];
  workspace: string;
  routingMode: string;
  model: string;
  policyProfile: PermissionOperationalProfile;
  columns: number;
  rows?: number;
  palette: Palette;
  selectedIndex: number;
  searchQuery: string;
  searchActive: boolean;
  advanced: boolean;
  inlineEdit: InlineSettingEdit | null;
  inlineEditSegments: { before: string; at: string; after: string };
}) {
  const budget = Math.max(32, columns - 6);
  const byKey = new Map(entries.map((entry) => [entry.key, entry.value]));
  const hasSearch = searchQuery.trim().length > 0;
  const defs = getVisibleSettings(category, searchQuery, advanced);
  const clampedIndex = clampListCursor(selectedIndex, defs.length);
  const reservedRows =
    11 +
    (searchActive || hasSearch ? 2 : 0) +
    (advanced ? 1 : 0) +
    (inlineEdit ? 3 : 0);
  const viewport = computeListViewport({
    totalItems: defs.length,
    selectedIndex: clampedIndex,
    availableRows: availableListRows(rows, reservedRows, 4),
  });
  const visibleDefs = visibleSlice(defs, viewport);

  return (
    <Box flexDirection="column">
      <Text color={palette.muted}>
        {truncateWithEllipsis(
          "←→ category · ↑↓ select · Space/Enter edit · / search · A advanced · D diagnostics · I editor · E export",
          budget,
        )}
      </Text>
      <Box marginTop={1}>
        <Text wrap="wrap">
          {SETTINGS_FILTER_TABS.map((tab, idx) => (
            <Text
              key={tab}
              bold={allowTextStyle() && tab === category && !hasSearch}
              color={
                tab === category && !hasSearch ? palette.accent : palette.muted
              }
            >
              {`${idx > 0 ? " · " : ""}${formatSettingsCategoryLabel(tab)}`}
            </Text>
          ))}
        </Text>
      </Box>
      {(searchActive || hasSearch) && (
        <Box marginTop={1}>
          <Text color={palette.accent}>
            {truncateWithEllipsis(
              `Search: ${searchQuery}${searchActive ? "▌" : ""} (${defs.length} match${defs.length === 1 ? "" : "es"} · Esc clear)`,
              budget,
            )}
          </Text>
        </Box>
      )}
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
      {advanced && (
        <Text color={palette.muted}>
          {truncateWithEllipsis(
            "advanced:  ON · stores: ~/.champ/config.yaml, ~/.champ/providers.json",
            budget,
          )}
        </Text>
      )}

      {category === "MCP" && !hasSearch ? (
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
      ) : defs.length === 0 ? (
        <Box flexDirection="column" marginTop={1}>
          <Text color={palette.warning}>
            No settings match the current filter.
          </Text>
        </Box>
      ) : (
        <Box flexDirection="column" marginTop={1}>
          {viewport.hasAbove && (
            <Text color={palette.muted}>
              {`↑ ${viewport.aboveCount} more above`}
            </Text>
          )}
          {visibleDefs.map(({ item: def, index: idx }) => {
            const isSelected = idx === clampedIndex;
            const isEditing = inlineEdit?.key === def.key;
            const control = getSettingControl(def);
            const raw = byKey.get(def.key) ?? "";
            const shown = formatInlineDisplay(def, raw);
            const restart = def.restartRequired ? " [restart]" : "";
            const categoryBadge = hasSearch
              ? ` · ${formatSettingsCategoryLabel(def.category)}`
              : "";
            const keySuffix = advanced ? ` (${def.key})` : "";
            const scopeSuffix = def.scope ? ` · scope: ${def.scope}` : "";
            const consequence = def.help ?? def.description;

            return (
              <Box key={def.key} flexDirection="column">
                <Text
                  bold={allowTextStyle() && isSelected}
                  color={isSelected ? palette.accent : palette.text}
                >
                  {truncateWithEllipsis(
                    `${isSelected ? "▸" : " "} ${def.label}${keySuffix} = ${shown}${restart}${categoryBadge}`,
                    budget,
                  )}
                </Text>
                {isSelected && (
                  <Text color={palette.muted}>
                    {truncateWithEllipsis(
                      `  ${advanced ? `store: ${def.store} · ` : ""}${consequence}${scopeSuffix}`,
                      budget,
                    )}
                  </Text>
                )}
                {isEditing && control === "select" && def.options && (
                  <Text color={palette.accent}>
                    {truncateWithEllipsis(
                      `  options: ${def.options
                        .map((opt) =>
                          opt === inlineEdit.value ? `[${opt}]` : opt,
                        )
                        .join(" · ")} · ←→ choose · Enter save · Esc cancel`,
                      budget,
                    )}
                  </Text>
                )}
                {isEditing && control !== "select" && (
                  <Box flexDirection="column">
                    <Text color={palette.text}>
                      {"  value: "}
                      {control === "secret"
                        ? maskSegment(inlineEditSegments.before)
                        : inlineEditSegments.before}
                      <Text inverse>
                        {control === "secret" && inlineEditSegments.at !== " "
                          ? "•"
                          : inlineEditSegments.at}
                      </Text>
                      {control === "secret"
                        ? maskSegment(inlineEditSegments.after)
                        : inlineEditSegments.after}
                      {"  (Enter save · Esc cancel)"}
                    </Text>
                  </Box>
                )}
                {isEditing && inlineEdit.error && (
                  <Text color={palette.error}>
                    {truncateWithEllipsis(`  ${inlineEdit.error}`, budget)}
                  </Text>
                )}
              </Box>
            );
          })}
          {viewport.hasBelow && (
            <Text color={palette.muted}>
              {`↓ ${viewport.belowCount} more below`}
            </Text>
          )}
        </Box>
      )}
    </Box>
  );
}
