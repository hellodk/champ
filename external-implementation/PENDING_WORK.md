# Pending work: stashes, worktrees, and milestone backlog

Living inventory for **Production UX milestone [#364](https://github.com/hellodk/champ/issues/364)**.  
Authoritative execution order: [`docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md`](../docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md).  
Issue sync script: [`scripts/create-production-ux-github-issues.sh`](../scripts/create-production-ux-github-issues.sh).

**Last reviewed:** 2026-12-14 (repo at `feat/production-ux-consolidation`, PR [#368](https://github.com/hellodk/champ/pull/368) open).

---

## 1. Active integration lane

| Item | State | Action |
|------|--------|--------|
| **PR [#368](https://github.com/hellodk/champ/pull/368)** `feat/production-ux-consolidation` | Open | Review, CI, merge to `master` |
| Primary clone | `/home/dk/Documents/git/vs-code-plugin` on `feat/production-ux-consolidation` @ `d4b127f` | After merge: `git checkout master && git pull` |
| Merged already on `master` | [#366](https://github.com/hellodk/champ/pull/366) — hygiene (#360/#361), partial #357–#358/#356/#336/#337/#341 | Do not reopen #360 / #361 |

---

## 2. Open GitHub issues (not fully closed)

| Issue | Phase | Done in #366 / #368 | Still required to close |
|-------|-------|---------------------|-------------------------|
| [#357](https://github.com/hellodk/champ/issues/357) | P1 | `list-viewport.ts`, scroll hints, 20/28/40 tests, display-width | Audit remaining `.length` layout in `chrome.ts`; PageUp/Down wired everywhere; manual matrix 60–140 × 20/28/40 |
| [#340](https://github.com/hellodk/champ/issues/340) | P2 | ID hiding largely in master; responsive tests | Manual QA captures (60/80/100/140 cols); transcript/footer polish per plan |
| [#358](https://github.com/hellodk/champ/issues/358) | P3 | `ActivityCards.tsx`, expanded Ctrl-E path | Per-family renderers in `tool-renderers/` (plan); full running/success/failure/missing matrix |
| [#356](https://github.com/hellodk/champ/issues/356) | P4 | `ContextRail`, `shouldShowContextRail` | Optional rich rail from worktree (`WorkspaceContextRail.tsx` ideas); short-height behavior; manual wide-terminal QA |
| [#341](https://github.com/hellodk/champ/issues/341) | P5 | `team-run-checkpoints.ts` only | `input-router.ts`, screen controllers, more `cli.ts` / `extension.ts` extractions — **one seam per PR** |
| [#336](https://github.com/hellodk/champ/issues/336) | P6 | Registry-backed `SettingsPanel`, YAML merge tests | Onboarding parity with CLI/TUI; docs (`USER_GUIDE`, `CONFIG`); secrets bridge audit |
| [#337](https://github.com/hellodk/champ/issues/337) | P7 | Composer, `ToolActivityCard`, `MessageEditor` in Preact | One bounded `main.js` slice per PR; delete dead DOM; optional harvest from webview worktree (below) |
| [#364](https://github.com/hellodk/champ/issues/364) | Epic | — | Close when all children + §5 manual QA in plan are signed off |

**Closed (verify only):** [#332](https://github.com/hellodk/champ/issues/332), [#339](https://github.com/hellodk/champ/issues/339), [#360](https://github.com/hellodk/champ/issues/360), [#361](https://github.com/hellodk/champ/issues/361).

---

## 3. Git worktrees

| Path | Branch | HEAD | Dirty? | Recommendation |
|------|--------|------|--------|----------------|
| `/home/dk/Documents/git/vs-code-plugin` | `feat/production-ux-consolidation` | `d4b127f` | Clean | **Canonical.** Merge via #368. |
| `~/.gemini/.../subagent-TUI-UX---Architecture-Engineer-self-842759b8` | `feat/tui-ux-complete` | `ccadec8` | **Yes** — TUI WIP | **Mostly merged into #368.** Before removal: diff vs `feat/production-ux-consolidation` for anything missing (`workspace-context-rail.test.tsx`, `chat.tsx` / `chrome.ts` tweaks, `WorkspaceContextRail.tsx` if not ported). Then `git worktree remove` or leave archived read-only. |
| `~/.gemini/.../subagent-Webview-Parity---Migration-Engineer-self-6fd0a6e2` | `feat/webview-parity-migration` | `5570feb` (pre-#366) | **Yes** — webview WIP | **Not merged.** Harvest for #336/#337: `ToolCallCard.tsx`, `MessageEditControls.tsx`, `settings-panel-registry.test.ts`, `SettingsPanel` / `chat-view-provider` diffs. Rebase onto `master` after #368 lands. |
| `/tmp/opencode/champ-364` | `fix/milestone-364-issue-fixes` | `db6d581` | Clean | **Obsolete** — superseded by merged #366. Safe to `git worktree remove /tmp/opencode/champ-364` after confirming no local-only commits. |

### Local-only branches (no active worktree)

| Branch | Notes |
|--------|--------|
| `chore/tui-ux-refresh-20261207-080026-IST` | Overlaps `feat/tui-ux-complete` / #359; remote exists — delete after TUI worktree reconciled |
| `subagent-TUI-UX---Architecture-Engineer-self-842759b8` | Agent alias of TUI worktree branch |
| `subagent-Webview-Parity---Migration-Engineer-self-6fd0a6e2` | Agent alias of webview worktree branch |
| `docs/install-fallback-and-gitignore` | Superseded by #366 |
| Remotes `fix/cleanup-20261207-074608`, `fix/role-free-transcript` | Historical; content on `master` via #352/#354 — candidates for branch cleanup |

---

## 4. Git stashes (`git stash list`)

Review before dropping; none are required for CI.

| Stash | Base | Summary | Suggested action |
|-------|------|---------|------------------|
| `stash@{0}` `local pre-pull` | `master` | `.gitignore` + `docs/README.md` (+1 line each) | **Pop or drop** after #368 merge — likely duplicated by #366 |
| `stash@{1}` `wip-tui-357` | `master` | Large TUI viewport/chrome/secondary/agents/state + `chrome.test.ts` | **Compare to #368** — if redundant, drop; else cherry-pick missing hunks |
| `stash@{2}` `wip issue 162` | `fix/review-followups-162` | Indexing/hybrid retrieval + extension + docs | **Separate track** (#162 / indexing); keep until that issue is active |
| `stash@{3}` | `feat/index-freshness` | Parked index freshness | Keep until Phase 0 review per stash message |
| `stash@{4}` | `fix/security-and-resilience` | `personal-config` | Inspect before drop (may contain local paths/secrets) |
| `stash@{5}`–`{7}` | Old `master` / feature branches | Legacy WIP (1.6.x era, issue-56/72) | Likely **stale** — verify with `git stash show -p stash@{N}` then drop if obsolete |

---

## 5. Archived scripts (`external-implementation/scripts/`)

| Script | Purpose | Still needed? |
|--------|---------|----------------|
| `champ-cleanup-20261207-074608-IST.sh` | One-shot cleanup patch bundle | Reference only; do not run blindly on current `master` |
| `champ-role-free-transcript.sh` | Role-free transcript TUI patch | **Superseded** by #352 — archive |
| `champ-ui-refresh-20261207-080026-IST.sh` | TUI UX refresh / issue scaffolding | Partially applied via #359, #366, #368 — use as design notes |

---

## 6. Suggested next steps (ordered)

1. **Merge [#368](https://github.com/hellodk/champ/pull/368)** → `master`.
2. **Webview worktree:** branch from `master`, port unmerged files (#337 / #336), run `pnpm run build:webview` + webview unit tests.
3. **TUI worktree:** diff once for gaps (rich context rail, `chat.tsx`), then remove worktree.
4. **Close issues incrementally** — one PR per plan row (§4), with manual QA notes for #340/#356.
5. **Stash hygiene:** drop `stash@{0}` / `stash@{1}` after step 1 if diffs are empty vs `master`.
6. **Epic [#364](https://github.com/hellodk/champ/issues/364):** complete §5 checklist in `PRODUCTION_UX_IMPLEMENTATION_PLAN.md`, then close children then epic.

---

## 7. Quick commands

```bash
# List worktrees and stashes
git worktree list && git stash list

# Diff TUI worktree vs master (after checkout master)
git diff master...feat/tui-ux-complete
git -C ~/.gemini/antigravity-cli/worktrees/81953f5b-b5ca-4925-a9cd-9a05e3ee6565/subagent-TUI-UX---Architecture-Engineer-self-842759b8 status

# Diff webview worktree (heavy WIP — compare to master)
git diff master...feat/webview-parity-migration  # may be huge/outdated; prefer worktree `git diff`

# Remove obsolete worktree when done
git worktree remove /tmp/opencode/champ-364
```

---

_Update this file when PRs merge, worktrees are removed, or stashes are dropped._