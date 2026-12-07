# Champ TUI UX Refresh

**Audit date:** 2026-12-07  
**Reference:** `hellodk/champ` `master` at `201bc92d16f24d60f93f7b0279fb21468a80f226`  
**Scope:** full-screen Ink TUI (`src/tui/`), compared against the interaction patterns documented by Charmbracelet Crush.  
**Non-goal:** adding providers, changing provider configuration, or expanding model support.

## Executive direction

Champ should become a conversation-first developer workspace: the transcript and composer remain the primary surface; project/runtime context is glanceable when terminal width permits; tool work is legible without flooding the conversation; and every secondary screen remains navigable at small terminal sizes.

This is an interaction-pattern comparison, not a request to copy Crush's implementation or visual identity. Crush's current UI development notes describe a rectangle-based layout, a chat list with follow/scroll behavior, a contextual sidebar, layered dialogs, and dedicated renderers for different tool families. Champ already has several of the underlying capabilities, so the work should reuse them rather than introduce parallel state or new provider abstractions.

Reference: https://github.com/charmbracelet/crush/blob/main/internal/ui/AGENTS.md

## What Champ already has — preserve it

- Four primary navigation groups (Chat, Agents, Models, Settings) with secondary screens.
- A fuzzy command palette (`Ctrl-P`) that combines screens and runtime commands.
- A multiline composer, prompt history, command suggestions, and optional external-editor handoff.
- Transcript virtualization by visible line window, scroll controls, unseen-message indication, selection, and copy.
- Low/medium/high transcript verbosity and collapsible activity groups.
- Structured tool records, redaction helpers, tool-detail inspection, and operational diagnostics on demand.
- Responsive header/footer behavior, dark/light palette detection, and `NO_COLOR` support.
- Explicit permission/approval presentation and status/error feedback.

These are strengths. The goal is to improve hierarchy and presentation rather than replace working behavior.

## Source-verified friction points

1. **Transcript hierarchy is already improved in current master.** PR #352 removed the `┃` marker from user transcript rows and the `Agent ·` footer prefix while preserving the composer rail, and updated selection/copy geometry plus regression tests. Keep that improvement; do not reapply it or regress the composer.
2. **Generated identifiers leak into default orientation.** `formatHeaderLine` receives `runtime.header.sessionId`; `SessionsScreen` prints session IDs and parent IDs; `AgentsScreen` prints session execution keys and team run IDs; `ReviewScreen` prints review IDs. These values are useful as internal keys, not primary labels. The immediate patch removes them from default summaries while keeping IDs in component keys and action calls.
3. **The context view is mostly modal/screen-driven.** Chat exposes provider/model/footer context and a `Ctrl-E` detail surface, while context, MCP, usage, and tasks have separate screens. There is no persistent workspace context rail in the chat composition. This is a feature opportunity, not a missing provider capability.
4. **Secondary collections are not consistently viewport-aware.** `SessionsScreen`, `AgentsScreen`, `ModelsScreen`, `McpScreen`, and several secondary views render collection rows directly. The transcript has a measured viewport; list screens need an equally explicit visible-window and cursor model so long collections do not push selected items off-screen.
5. **Terminal geometry is measured in JavaScript characters.** `truncateWithEllipsis` and `truncateSingleLine` use `.length` and `.slice`. Those are not terminal-cell measurements and can split surrogate pairs or mis-budget wide glyphs. A dedicated display-cell helper should be introduced with test coverage before applying width logic broadly.
6. **Activity summaries are strong but still mostly generic.** `activity.ts` already categorizes tools and summarizes file/search/edit/command/test/git/delegate/MCP work. The transcript then renders compact rows and a generic detail view. The next step is typed, category-specific expanded presentation, not adding a second event pipeline.
7. **The orchestration surface remains concentrated.** `src/tui/app.tsx` is the top-level interaction/layout host and is approximately 3.9k lines; `src/tui/state.ts` is approximately 1.6k lines; `src/tui/transcript.ts` approximately 0.8k lines. Keep the root as an orchestrator, but extract stable view/layout responsibilities incrementally. Do not split files just to hit a line-count target.
8. **Mouse capture is intentionally opt-in.** `runTui` enables terminal mouse reporting only when `CHAMP_TUI_MOUSE=1`, preserving native terminal text selection/copy by default. Do not silently change that trade-off; a future setting should make the choice explicit and explain the behavior.

## Target interaction model

### Layout sketch (direction, not pixel-perfect specification)

Wide terminal (120+ columns): keep the transcript dominant and let context sit beside it.

```text
 champ  ·  repo-name  ·  Build  ·  Supervised  ·  Ready
 [Chat]  Agents  Models  Settings
┌─ Conversation (about 70%) ───────────────────┬─ Workspace (about 30%) ─┐
│ User task                                    │ PROJECT                 │
│                                              │ repo-name               │
│ Assistant response                           │                         │
│                                              │ SESSION                 │
│ ▸ Explored 8 files · edited 2 · 12s          │ Local model · qwen…     │
│   ✓ Tests passed · 42 passed                 │ Route · local           │
│                                              │ Permission · supervised│
│                                              │ Context · 36%           │
├──────────────────────────────────────────────┴─────────────────────────┤
│ > Describe a task...                                                   │
│ / commands  @ files  ? help                                  Ctrl+C    │
└───────────────────────────────────────────────────────────────────────┘
```

Standard terminal (80–119 columns): no permanent rail; `Ctrl-E` or the existing details surface reveals the same context. Compact terminal (<80 columns): no squeezed sidebar; retain the composer and a short status/footer hint. These are target proportions to validate against actual Ink layout, not fixed column allocations.

### 1. Conversation-first shell

- Header: workspace identity, current mode, busy/ready state, and selected model. Never show generated session IDs in the persistent header.
- Main area: transcript takes the available width and height; composer remains anchored at the bottom.
- Wide terminals (target breakpoint: 120+ columns): reserve a modest right rail for current workspace/runtime context. Keep the chat area dominant; start with a measured 28–34 cell rail and validate rather than hard-coding a visually heavy sidebar.
- Standard terminals (80–119 columns): keep the chat full-width; expose the same context through the existing details surface/shortcut.
- Compact terminals (<80 columns): simplify labels and hints; never allow navigation, composer, or approval controls to wrap into ambiguous layouts.

### 2. Context rail content

Render only values already available from the current TUI state/runtime, such as workspace basename, selected model/provider, routing mode, permission profile, context used/remaining, task activity, MCP health, and a concise changed-file summary when it can be derived reliably from structured tool records. No secrets, API keys, raw IDs, or duplicate provider controls. The rail must not perform I/O during render.

### 3. Activity presentation

Keep the current low-verbosity summary as the default. In expanded mode, use typed presentations for file reads/edits, shell commands, test runs, git actions, delegation, and MCP calls. Make status, duration, target, and failure information visually scannable. Redact secrets and bound output. Preserve the existing structured tool record as the source of truth; do not parse display strings back into state.

### 4. Secondary-screen lists

Give every collection screen a common viewport contract: available rows, selected index, scroll offset, visible slice, and clear empty/loading/error states. Up/down must keep the selected row visible; PageUp/PageDown should move by a page; Enter/actions must operate on the selected underlying ID without printing it as the label. Long labels and previews must be bounded to the actual terminal width.

### 5. Terminal-cell-safe layout

Add a tested display-cell utility that handles ANSI-stripped strings, Unicode grapheme boundaries, combining marks, and wide glyphs. Apply it to header, tab, footer, list-row, and composer budgets. Do not use `.length` as a substitute for terminal display width. Validate 60, 80, 100, 120, and 140 columns, and short heights (20, 28, 40 rows).

## Immediate changes in this patch

- Remove generated session IDs from header/session list/tab summaries and queued-status messages; replace visible identity with readable labels.
- Remove session execution keys and team run IDs from default Agents summaries; show aggregate running/queued session counts.
- Remove review IDs from default review rows while preserving action identity internally.
- Cap session list rows using the existing truncation helper and available row budget; Unicode display-cell correctness remains in the dedicated follow-up issue.
- Preserve the role-free transcript and composer rail already merged in PR #352.
- Add focused regressions and this design brief.

## Phased follow-up work

1. **Context rail:** responsive workspace/runtime sidebar and compact fallback. No new provider integrations.
2. **List viewport + display geometry:** shared list-window behavior and terminal-cell-safe truncation.
3. **Typed activity cards:** category-specific expanded tool output with redaction and bounded rendering.
4. **Design QA:** stable semantic tokens/glyph fallbacks, keyboard focus checks, and manual terminal captures at the supported sizes.

## Acceptance gates

- No raw generated session/run/review identifiers in default list/header summaries; explicit detail surfaces may show IDs when they materially help diagnosis.
- The transcript remains role-free as merged in PR #352; user prompt styling and message spacing remain clear; the composer rail remains intact.
- No horizontal overflow, clipped approval controls, or unreachable selected rows at 60/80/100/120/140 columns.
- Short terminal heights do not hide the composer or selected row.
- Tests cover empty, long, failed, running, Unicode, `NO_COLOR`, and narrow-width cases.
- Manual QA notes and actual terminal captures are attached to the implementation PR.
- No provider integration/configuration changes are bundled into UI work.
