import { Box, Text } from "../ink-style";
import type { OperationalStatusSnapshot } from "../../observability/operational-status";
import { formatSetupValue, truncateSingleLine } from "../chrome";
import {
  availableListRows,
  clampListCursor,
  computeListViewport,
  visibleSlice,
} from "../list-viewport";
import { modelLabel } from "../model-picker";
import type { EndpointSummary, SetupDraft } from "../state";
import { cursorSegments } from "../text-edit";
import type { Palette } from "../theme";
import { OnboardingScreen, type OnboardingViewState } from "./onboarding";

export const SETUP_FIELDS = [
  "name",
  "provider",
  "baseUrl",
  "credentialId",
  "apiKey",
  "model",
] as const;

export type SetupField = (typeof SETUP_FIELDS)[number];

export interface ModelsScreenProps {
  palette: Palette;
  onboarding: OnboardingViewState;
  endpoints: EndpointSummary[];
  selectedEndpointId?: string;
  selectedModel?: string;
  headerModel?: string;
  routing: OperationalStatusSnapshot["routing"];
  providerStatus?: OperationalStatusSnapshot["provider"];
  cursor: number;
  endpoint?: EndpointSummary;
  modelPicker: {
    open: boolean;
    filter: string;
    cursor: number;
  };
  filteredModels: string[];
  modelDetailsInspect: boolean;
  setup: SetupDraft;
  editingEndpointId: string | null;
  setupField: SetupField;
  setupCursor: number;
  columns: number;
  rows?: number;
}

/** Models and provider endpoints screen, including model picker and endpoint setup. */
export function ModelsScreen({
  palette,
  onboarding,
  endpoints,
  selectedEndpointId,
  selectedModel,
  headerModel,
  routing,
  providerStatus,
  cursor,
  endpoint,
  modelPicker,
  filteredModels,
  modelDetailsInspect,
  setup,
  editingEndpointId,
  setupField,
  setupCursor,
  columns,
  rows,
}: ModelsScreenProps) {
  const rowBudget = Math.max(20, columns - 6);
  const clampedCursor = clampListCursor(cursor, endpoints.length);
  const endpointViewport = computeListViewport({
    totalItems: endpoints.length,
    selectedIndex: clampedCursor,
    availableRows: availableListRows(
      rows,
      modelPicker.open || setup.open ? 18 : 11,
      3,
    ),
  });
  const endpointSlice = visibleSlice(endpoints, endpointViewport);
  const clampedPickerCursor = clampListCursor(
    modelPicker.cursor,
    filteredModels.length,
  );
  const pickerViewport = computeListViewport({
    totalItems: filteredModels.length,
    selectedIndex: clampedPickerCursor,
    availableRows: Math.min(12, availableListRows(rows, 14, 4)),
  });
  const pickerSlice = visibleSlice(filteredModels, pickerViewport);
  const activeEp = endpoints.find((ep) => ep.id === selectedEndpointId);
  const activeModelText = selectedModel
    ? modelLabel(selectedModel)
    : (headerModel ?? "none");
  const activeEpSuffix = activeEp
    ? ` · ${activeEp.name} (${activeEp.provider})`
    : "";

  const healthText = providerStatus
    ? ` · Health: ${providerStatus.state}${providerStatus.detail ? ` (${providerStatus.detail})` : ""}`
    : "";

  return (
    <>
      <Text color={palette.muted}>
        {truncateSingleLine(
          "↑↓ select · PgUp/PgDn · U pick model · W onboarding · R refresh · E edit · A add · T test · ? help",
          rowBudget,
        )}
      </Text>
      {onboarding.open ? (
        <OnboardingScreen
          state={onboarding}
          hasExisting={endpoints.length > 0}
          columns={columns}
          palette={palette}
        />
      ) : (
        <>
          <Box flexDirection="column" marginTop={1}>
            <Text bold color={palette.text}>
              {truncateSingleLine(
                `Active model: ${activeModelText}${activeEpSuffix}`,
                rowBudget,
              )}
            </Text>
            <Text
              color={
                providerStatus?.state === "unavailable" ||
                providerStatus?.state === "auth_error"
                  ? palette.error
                  : palette.accent
              }
            >
              {truncateSingleLine(
                `Routing: ${routing.mode}${routing.reason ? ` (${routing.reason})` : ""}${healthText}`,
                rowBudget,
              )}
            </Text>
          </Box>
          {endpoints.length === 0 ? (
            <Text color={palette.warning}>
              No providers configured. Press W for onboarding or A to add one.
            </Text>
          ) : (
            <>
              {endpointViewport.hasAbove && (
                <Text color={palette.muted}>
                  {`↑ ${endpointViewport.aboveCount} more above`}
                </Text>
              )}
              {endpointSlice.map(({ item, index }) => {
                const active = index === clampedCursor;
                const itemModel =
                  item.id === selectedEndpointId
                    ? (selectedModel ?? item.models[0])
                    : item.models[0];
                return (
                  <Box key={item.id} flexDirection="column" marginTop={1}>
                    <Text
                      bold={active}
                      color={active ? palette.accent : palette.text}
                    >
                      {truncateSingleLine(
                        `${active ? "▸" : " "} ${item.name} (${item.provider})`,
                        rowBudget,
                      )}
                    </Text>
                    <Text color={palette.muted}>
                      {truncateSingleLine(
                        `  ${truncateSingleLine(item.baseUrl, Math.min(54, Math.max(16, rowBudget - 20)))} · ${itemModel ? modelLabel(itemModel) : "no models"}`,
                        rowBudget,
                      )}
                    </Text>
                    {item.id === selectedEndpointId &&
                      selectedModel &&
                      !item.models.includes(selectedModel) && (
                        <Text color={palette.warning}>
                          {truncateSingleLine(
                            `  ⚠ assigned model missing: ${selectedModel}`,
                            rowBudget,
                          )}
                        </Text>
                      )}
                  </Box>
                );
              })}
              {endpointViewport.hasBelow && (
                <Text color={palette.muted}>
                  {`↓ ${endpointViewport.belowCount} more below`}
                </Text>
              )}
            </>
          )}
          {modelPicker.open && endpoint && (
            <Box
              flexDirection="column"
              marginTop={1}
              borderStyle="round"
              borderColor={palette.border}
              paddingX={1}
            >
              <Text bold color={palette.panelTitle}>
                {truncateSingleLine(
                  `Select model — ${endpoint.name}`,
                  Math.max(18, rowBudget - 2),
                )}
              </Text>
              <Text color={palette.muted}>
                {truncateSingleLine(
                  `filter: ${modelPicker.filter || "(type to filter)"} · 1-9 quick pick · ↑↓ · PgUp/PgDn · Enter select · I details · M manual · Esc clear`,
                  Math.max(18, rowBudget - 2),
                )}
              </Text>
              {pickerViewport.hasAbove && (
                <Text color={palette.muted}>
                  {`↑ ${pickerViewport.aboveCount} more above`}
                </Text>
              )}
              {pickerSlice.map(({ item: model, index }) => {
                const selected = index === clampedPickerCursor;
                const active =
                  endpoint.id === selectedEndpointId && model === selectedModel;
                const detail = endpoint.modelDetails?.[model];
                return (
                  <Box key={model} flexDirection="column">
                    <Text
                      bold={selected}
                      color={selected ? palette.accent : palette.text}
                    >
                      {truncateSingleLine(
                        `${selected ? "▸" : " "} ${index + 1}. ${modelLabel(model)}${active ? " ✓" : ""}`,
                        Math.max(18, rowBudget - 2),
                      )}
                    </Text>
                    {modelDetailsInspect && detail && (
                      <Text color={palette.muted}>
                        {truncateSingleLine(
                          `    pinned=${detail.pinned ? "yes" : "no"} ctx=${detail.context ?? "unknown"} evidence=${detail.evidence ?? "none"} status=${detail.status ?? "unknown"}`,
                          Math.max(18, rowBudget - 2),
                        )}
                      </Text>
                    )}
                  </Box>
                );
              })}
              {pickerViewport.hasBelow && (
                <Text color={palette.muted}>
                  {`↓ ${pickerViewport.belowCount} more below`}
                </Text>
              )}
              {filteredModels.length === 0 && (
                <Text color={palette.warning}>No matching models.</Text>
              )}
            </Box>
          )}
          {!onboarding.open && setup.open && (
            <Box
              flexDirection="column"
              marginTop={1}
              borderStyle="round"
              borderColor={palette.border}
              paddingX={1}
            >
              <Text bold color={palette.panelTitle}>
                {editingEndpointId ? "Edit endpoint" : "New endpoint"}
              </Text>
              {SETUP_FIELDS.map((field) => {
                const prefix = `${field === setupField ? "▸" : " "} ${field}: `;
                if (field !== setupField) {
                  return (
                    <Text key={field} color={palette.muted}>
                      {`${prefix}${formatSetupValue(field, setup[field])}`}
                    </Text>
                  );
                }
                const segments = cursorSegments(
                  formatSetupValue(field, setup[field]),
                  setupCursor,
                );
                return (
                  <Text key={field} color={palette.accent}>
                    {prefix}
                    {segments.before}
                    <Text inverse>{segments.at}</Text>
                    {segments.after}
                  </Text>
                );
              })}
              {setup.error && <Text color={palette.error}>{setup.error}</Text>}
              <Text color={palette.muted}>
                ←→ move · Home/End · Tab next field · Enter next/save · Esc
                cancel
              </Text>
            </Box>
          )}
          {!onboarding.open && endpoint && (
            <Text color={palette.muted}>
              {truncateSingleLine(
                `Selected: ${endpoint.name} · ${selectedModel ? modelLabel(selectedModel) : "no model"}`,
                rowBudget,
              )}
            </Text>
          )}
        </>
      )}
    </>
  );
}
