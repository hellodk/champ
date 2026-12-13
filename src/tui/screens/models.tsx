import { Box, Text } from "../ink-style";
import type { OperationalStatusSnapshot } from "../../observability/operational-status";
import { formatSetupValue, truncateSingleLine } from "../chrome";
import { modelLabel } from "../model-picker";
import type { EndpointSummary, SetupDraft } from "../state";
import { cursorSegments } from "../text-edit";
import type { Palette } from "../theme";
import { OnboardingScreen, type OnboardingViewState } from "./onboarding";
import { computeListViewport } from "../list-viewport";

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
  availableRows?: number;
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
  availableRows = 12,
}: ModelsScreenProps) {
  const endpointViewport = computeListViewport(endpoints.length, cursor, Math.max(1, availableRows - 4));
  const pageEndpoints = endpoints.slice(endpointViewport.start, endpointViewport.end);
  const modelViewport = computeListViewport(filteredModels.length, modelPicker.cursor, Math.min(12, Math.max(1, availableRows - 4)));
  const pageModels = filteredModels.slice(modelViewport.start, modelViewport.end);
  const activeEp = endpoints.find((ep) => ep.id === selectedEndpointId);
  const activeModelText = selectedModel
    ? modelLabel(selectedModel)
    : (headerModel ?? "none");
  const activeEpSuffix = activeEp
    ? ` · ${activeEp.name} (${activeEp.provider})`
    : "";

  return (
    <>
      <Text color={palette.muted}>
        ↑↓ select · U pick model · W onboarding · R refresh · E edit · A add · T
        test · ? help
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
              {`Active model: ${activeModelText}${activeEpSuffix}`}
            </Text>
            <Text color={palette.accent}>
              {`Routing: ${routing.mode}${routing.reason ? ` (${routing.reason})` : ""}`}
            </Text>
          </Box>
          {endpoints.length === 0 ? (
            <Text color={palette.warning}>
              No providers configured. Press W for onboarding or A to add one.
            </Text>
          ) : (
            pageEndpoints.map((item: EndpointSummary, offset) => {
              const index = endpointViewport.start + offset;
              const active = index === cursor;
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
                    {`${active ? "▸" : " "} ${item.name} (${item.provider})`}
                  </Text>
                  <Text color={palette.muted}>
                    {`  ${truncateSingleLine(item.baseUrl, 54)} · ${itemModel ? modelLabel(itemModel) : "no models"}`}
                  </Text>
                  {item.id === selectedEndpointId &&
                    selectedModel &&
                    !item.models.includes(selectedModel) && (
                      <Text
                        color={palette.warning}
                      >{`  ⚠ assigned model missing: ${selectedModel}`}</Text>
                    )}
                </Box>
              );
            })
          )}
          {endpoints.length > pageEndpoints.length && <Text color={palette.muted}>{`Endpoints ${endpointViewport.start + 1}-${endpointViewport.end} of ${endpoints.length}`}</Text>}
          {modelPicker.open && endpoint && (
            <Box
              flexDirection="column"
              marginTop={1}
              borderStyle="round"
              borderColor={palette.border}
              paddingX={1}
            >
              <Text bold color={palette.panelTitle}>
                {`Select model — ${endpoint.name}`}
              </Text>
              <Text color={palette.muted}>
                {`filter: ${modelPicker.filter || "(type to filter)"} · 1-9 quick pick · ↑↓ · Enter select · I details · M manual · Esc clear`}
              </Text>
              {pageModels.map((model, offset) => {
                const index = modelViewport.start + offset;
                const selected = index === modelPicker.cursor;
                const active =
                  endpoint.id === selectedEndpointId && model === selectedModel;
                const detail = endpoint.modelDetails?.[model];
                return (
                  <Box key={model} flexDirection="column">
                    <Text
                      bold={selected}
                      color={selected ? palette.accent : palette.text}
                    >
                      {`${selected ? "▸" : " "} ${index + 1}. ${modelLabel(model)}${active ? " ✓" : ""}`}
                    </Text>
                    {modelDetailsInspect && detail && (
                      <Text color={palette.muted}>
                        {`    pinned=${detail.pinned ? "yes" : "no"} ctx=${detail.context ?? "unknown"} evidence=${detail.evidence ?? "none"} status=${detail.status ?? "unknown"}`}
                      </Text>
                    )}
                  </Box>
                );
              })}
              {filteredModels.length > pageModels.length && <Text color={palette.muted}>{`Models ${modelViewport.start + 1}-${modelViewport.end} of ${filteredModels.length}`}</Text>}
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
            <Text
              color={palette.muted}
            >{`Selected: ${endpoint.name} · ${selectedModel ?? "no model"}`}</Text>
          )}
        </>
      )}
    </>
  );
}
