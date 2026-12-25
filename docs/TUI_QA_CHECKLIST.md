# Native TUI Manual QA Checklist

Run this checklist against a real terminal before releasing native CLI/TUI changes.

## 1. Light & Dark Theme Consistency (#481)
- [ ] Start `champ --tui` in **Light** theme (`Ctrl+T` or `/theme light`).
- [ ] Verify every modal/popup renders with Light card background and dark readable text (no dark flash or low-contrast text):
  - [ ] Model Picker (`/model`)
  - [ ] Settings (`/settings`)
  - [ ] Sessions (`/sessions`)
  - [ ] Integrations (`/mcp` / `/lsp`)
  - [ ] Plan (`/plan`)
  - [ ] Details (`/details`)
  - [ ] Jobs (`/jobs` / `Ctrl+J`)
  - [ ] Doctor (`/doctor` / `?` then Doctor; `F12` optional alias smoke test)
  - [ ] Audit (`/audit`; `F9` optional alias smoke test)
  - [ ] Logs (`/logs`)
  - [ ] Policy (`/policy`; `F10` optional alias smoke test)
  - [ ] Routing Explain (`/routing`; `F8` optional alias smoke test)
  - [ ] Onboarding (`/onboard`)
  - [ ] Endpoints (`/endpoints`) — List, Edit, Confirm Delete
  - [ ] Action Palette (`Ctrl+P`)
  - [ ] Keybindings Help (`?`)
  - [ ] Autocomplete popup (type `/`)
  - [ ] Approval Required modal & Pending Question modal
  - [ ] Expanded Tool details modal (`Ctrl+E`)
- [ ] Verify primary keyboard controls: `Ctrl+P` action palette, `Ctrl+B` rail,
  `Ctrl+T` theme, `Ctrl+J` jobs, `Ctrl+E` tool details, `?` help, and
  `Shift+Tab` permission mode. F-key bindings are optional alias smoke tests only.
- [ ] Toggle to **Dark** theme (`Ctrl+T` or `/theme dark`) and spot-check the same modals.

## 2. FIFO Prompt Queueing (#483)
- [ ] Submit prompt A, then while busy submit prompt B and prompt C.
- [ ] Confirm prompts B and C are queued (`Queued prompt #1`, `Queued prompt #2`) instead of rejected.
- [ ] Confirm cockpit status line displays `queued: 2`.
- [ ] Confirm prompt B runs automatically after A finishes, then C after B.
- [ ] While busy with queued prompts, run `/queue` to inspect and `/queue clear` to empty.
- [ ] While busy with queued prompts, press `Ctrl+C` and confirm the turn aborts and queued prompts do not auto-dispatch.

## 3. Endpoint Management Modal
- [ ] Open `/endpoints` (and via Settings → Manage Endpoints and Action Palette).
- [ ] Edit name, base URL, enabled flag, and credential; save and confirm `providers.json` updates.
- [ ] Toggle enabled/disabled with `t`.
- [ ] Delete a disposable endpoint with `d` → `y` and confirm it is removed from both `providers.json` and the OS keyring.
- [ ] Cancel delete with `n` / `Esc` and confirm nothing changes.

## 4. Background Job Isolation
- [ ] Start a long-running background job in the parent agent.
- [ ] Launch a subagent in the same workspace and let it complete.
- [ ] Confirm the parent's background job is still running.
- [ ] Stop the parent job cleanly with `/jobs` → `x`.

## 5. Diagnostic Logs (#484)
- [ ] Trigger a recoverable error (e.g. unreachable endpoint).
- [ ] Confirm `~/.champ/logs/champ.log` records the event without leaking API keys.
- [ ] Inspect recent lines via `/logs` in the TUI and `champ logs --tail 20` in the shell.
- [ ] Run `champ logs --clear` and confirm the file is removed.

## 6. Opt-In Post-Edit Verification (#485)
- [ ] Leave `CHAMP_VERIFY_AFTER_EDIT` unset and confirm no automatic check runs after edits.
- [ ] Set `CHAMP_VERIFY_AFTER_EDIT="echo verify-pass"` and confirm edits trigger the check and record an `auto_verify` audit entry.

## 7. Clipboard (`OSC 52`) & Mouse Controls (#496, #497)
- [ ] Run `/mouse off` (or press `Alt+M`, or launch with `CHAMP_TUI_MOUSE=0`) and verify native terminal drag-selection works without Shift/Option.
- [ ] Run `/mouse on` and verify mouse wheel scrolling works inside `ModelPicker`, `Sessions`, `Endpoints`, `Settings`, `ActionPalette`, `Jobs`, and `/logs`.
- [ ] Run `/copy` and `/copy code` and confirm the pasted clipboard contents match the last assistant response / fenced code block.
- [ ] Press `y` or `c` inside Expanded Tool details (`Ctrl+E`) and `/logs` to copy output.
