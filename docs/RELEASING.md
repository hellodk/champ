# Releasing Champ

## Version source of truth

`package.json` has the only release version. Both delivered surfaces read it:

- the VS Code extension manifest is `package.json` itself;
- `src/cli.ts` reads the same file at runtime for `champ --version` and the REPL
  banner.

There is no second version file and no manual version edit.

## Automatic release flow

Every push to `master` runs `.github/workflows/release.yml`. The workflow has two
stages so the version committed to `master` is the version that gets published.

### Stage 1 — plan the version (feature merge)

1. Read the current version from `package.json`.
2. Find the newest reachable `v*` git tag.
3. Compute the next version from conventional commits since that tag
   (`feat` → minor, breaking change → major, otherwise patch), based on
   `max(current version, newest tag)`.
4. Skip if that tag already exists remotely.
5. Run `pnpm version <next> --no-git-tag-version`.
6. Commit `package.json` as `chore(release): <next>` with Husky hooks disabled
   (tests run in CI, not during an automated commit).
7. Push `release/v<next>`, open a pull request to `master`, and enable
   auto-merge with `--auto --squash`.

Branch protection requires lint, type check, unit/integration/e2e tests and the
supply-chain check, so the version PR cannot merge until CI is green. A push
whose HEAD subject starts with `chore(release):` skips this stage, which prevents
a version commit from planning another release. `concurrency` serialises
releases if several commits reach `master` close together.

The version PR must be opened with the `RELEASE_TOKEN` repository secret — a
fine-grained personal access token with `Contents: write` and `Pull requests:
write` on this repository. A PR created with the default `GITHUB_TOKEN` triggers
its `pull_request` workflows in approval-required state, so required checks never
run and auto-merge cannot complete. Create the secret in Settings → Secrets and
variables → Actions before enabling automated releases.

### Stage 2 — publish (version commit merged to master)

1. Read the version from the merged `package.json` on `master`.
2. Run `pnpm run compile` (extension and CLI from the same commit), package the
   VSIX, and run `pnpm pack --pack-destination .` for the CLI tarball.
3. Rename the tarball to `champ-cli-<version>.tgz`, write its `.sha256` file,
   and sign that file into `.sha256.sig` with the `RELEASE_SIGNING_KEY` secret.
4. Verify `node dist/cli.js --version` equals `champ <version>` and that
   `package.json` matches.
5. Tag the master commit `v<version>` (idempotently verifying it matches the
   target SHA), upload the assets to a draft GitHub release (`champ-<version>.vsix`,
   `champ-cli-<version>.tgz`, `champ-cli-<version>.tgz.sha256`,
   `champ-cli-<version>.tgz.sha256.sig`, and `install.sh`), and promote the
   release once all assets succeed.

Nothing is published from a release branch. Both artifacts come from the master
commit that contains the version bump.

### Publish triggers

Because `RELEASE_TOKEN` (a trusted PAT, not `GITHUB_TOKEN`) both pushes the
`release/v<next>` branch and enables auto-merge on the version PR, merging the
release PR reliably emits both a `master` `push` event and a `pull_request`
(`closed`, `merged: true`) event, either of which triggers Stage 2 (`publish`).
`workflow_dispatch` is available for manual recovery. Concurrency is split into
separate groups (`release-version-master` for planning, `release-publish-master`
for publishing, and unique per-run groups for non-release `pull_request` no-ops)
so back-to-back merges refresh the open release PR without cancelling an
in-flight publish. A release is skipped only once a non-draft GitHub release
exists with every required asset, so incomplete/failed uploads self-heal on
re-run.

To recover a missed publish, run the workflow manually from the Actions tab or:

```bash
gh workflow run release.yml --ref master
```

## Local commands

```bash
scripts/champ version              # champ 2.0.2
scripts/champ version next         # 2.0.3 (no feat/breaking commits)
CHAMP_VERSION_COMMITS="feat: add browser install" scripts/champ version next 2.0.2 v2.0.2  # 2.1.0
scripts/champ version next 2.0.2 v2.1.9  # 2.1.10
scripts/champ release              # push master; workflow does the rest
```

`scripts/champ release` no longer creates a GitHub release itself. Use it to
push `master`; the workflow is the single publisher.

## Installing a release

`scripts/champ install latest` downloads the VSIX asset from the GitHub release
marked latest. `champ update` picks the highest-semver stable release that
carries a `champ-cli-<version>.tgz` asset, so a stale GitHub "latest" marker
cannot hide a newer published CLI. If no published release is newer than the
installed CLI, `champ update` checks the default branch and builds it when it
contains a newer version or commit. `champ update --ref <branch-or-tag>` is the
edge channel: it always clones, builds, and installs locally.

## Commit convention

Use conventional commits for all changes, including release commits produced by
the workflow (`chore(release): <version>`). No GitHub issues are required.
