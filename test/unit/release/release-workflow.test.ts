import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

const ROOT = path.resolve(__dirname, "../../..");
const read = (rel: string): string =>
  readFileSync(path.join(ROOT, rel), "utf8");

describe("release automation", () => {
  const workflow = read(".github/workflows/release.yml");
  const setupAction = read(".github/actions/setup-node-pnpm/action.yml");
  const rustPackager = read("scripts/package-rust-release.sh");
  const script = read("scripts/champ");
  const docs = read("docs/RELEASING.md");

  it("runs on every push to master", () => {
    expect(workflow).toContain("name: Release");
    expect(workflow).toMatch(/on:\s*\n\s*push:\s*\n\s*branches: \[master\]/);
  });

  it("publishes on PR merge and on manual dispatch, not only on push", () => {
    expect(workflow).toMatch(/pull_request:\s*\n\s*types: \[closed\]/);
    expect(workflow).toMatch(/^\s*workflow_dispatch:[ \t]*$/m);
    expect(workflow).toContain("github.event.pull_request.merged");
    expect(workflow).toContain(
      "startsWith(github.event.pull_request.title, 'chore(release):')",
    );
    expect(workflow).toContain("github.event_name == 'workflow_dispatch'");
  });

  it("splits version planning from publishing", () => {
    expect(workflow).toMatch(
      /if: \$\{\{ github\.event_name == 'push' && !startsWith\(github\.event\.head_commit\.message, 'chore\(release\):'\) \}\}/,
    );
    expect(workflow).toContain(
      "ref: ${{ github.event.inputs.ref || github.event.pull_request.merge_commit_sha || github.sha }}",
    );
    expect(workflow).toContain("name: Plan next version");
    expect(workflow).toContain("name: Build and publish release");
  });

  it("skips publishing only when a non-draft release has every required asset", () => {
    expect(workflow).toContain(
      "name: Skip if this release is already published",
    );
    expect(workflow).toContain("gh release view");
    expect(workflow).toContain("isDraft,assets");
    expect(workflow).toContain("steps.publish_skip.outputs.skip != 'true'");
  });

  it("merges the version commit through an auto-merge PR with isolated concurrency groups", () => {
    expect(workflow).toContain("gh pr merge --auto --squash");
    expect(workflow).not.toContain("--json number --jq .number");
    expect(workflow).not.toContain("git push origin HEAD:master");
    expect(workflow).toContain("release-noop-");
    expect(workflow).toContain("'release-version-master'");
    expect(workflow).toContain("'release-publish-master'");
    const concurrencyStart = workflow.indexOf("\nconcurrency:");
    const jobsStart = workflow.indexOf("\njobs:");
    expect(concurrencyStart).toBeGreaterThan(-1);
    expect(jobsStart).toBeGreaterThan(concurrencyStart);
    const concurrencySection = workflow.slice(concurrencyStart, jobsStart);
    expect(concurrencySection).toContain(
      "!(github.event.pull_request.merged && startsWith(github.event.pull_request.title, 'chore(release):'))",
    );
  });

  it("checks out with RELEASE_TOKEN so force-pushes to existing release PRs do not stall in action_required", () => {
    const versionStart = workflow.indexOf("\n  version:");
    const checkStart = workflow.indexOf("\n  check-published:");
    expect(versionStart).toBeGreaterThan(-1);
    expect(checkStart).toBeGreaterThan(versionStart);
    const versionSection = workflow.slice(versionStart, checkStart);
    expect(versionSection).toContain("token: ${{ secrets.RELEASE_TOKEN }}");
    expect(versionSection).toContain("GH_TOKEN: ${{ secrets.RELEASE_TOKEN }}");
    expect(versionSection).toContain("Superseded by");
  });

  it("only enables pnpm cache in setup-node-pnpm when install is true", () => {
    expect(setupAction).toContain(
      "cache: ${{ inputs.install == 'true' && 'pnpm' || '' }}",
    );
  });

  it("verifies the built Rust CLI binary reports the expected version before packaging", () => {
    expect(rustPackager).toContain("--version");
    expect(rustPackager).toContain("champ ${VER}");
  });

  it("does not run Husky hooks for the automated version commit", () => {
    expect(workflow).toMatch(/HUSKY:\s*"0"/);
  });

  it("computes the next patch version through the unified script", () => {
    expect(workflow).toContain("scripts/champ version next");
    expect(script).toContain("cmd_version()");
    expect(script).toContain("_next_version()");
  });

  it("bumps package.json on a release branch, not on master directly", () => {
    expect(workflow).toMatch(/pnpm version "\$NEXT" --no-git-tag-version/);
    expect(workflow).toContain("git add package.json");
    expect(workflow).toContain('git commit -m "chore(release): ${NEXT}"');
    expect(workflow).toContain(
      'git push --force origin "HEAD:refs/heads/release/${TAG}"',
    );
  });

  it("builds CLI and extension from the same master version commit", () => {
    expect(workflow).toContain("pnpm run compile");
    expect(workflow).toContain("pnpm exec vsce package --no-dependencies");
    expect(workflow).toContain("pnpm pack --pack-destination .");
    expect(workflow).toContain(
      'mv "champ-${NEXT}.tgz" "champ-cli-${NEXT}.tgz"',
    );
    expect(workflow).toContain("node dist/cli.js --version");
    expect(workflow).toContain("p.version !== process.env.NEXT");
    expect(workflow).toContain("metadata-only (#525)");
    expect(workflow).toContain(
      "require('${tgz_verify_dir}/package/package.json').version",
    );
  });

  it("publishes both artifacts atomically from the master commit without duplicate asset basenames", () => {
    expect(workflow).toContain('git tag "$TAG" "$SHA"');
    expect(workflow).toContain('git push origin "$TAG"');
    expect(workflow).toContain(
      'gh release create "${TAG}" "$VSIX" "$TGZ" "${TGZ}.sha256" "${TGZ}.sha256.sig" install.sh',
    );
    expect(workflow).not.toMatch(
      /gh release (create|upload)[^\n]*scripts\/install\.sh/,
    );
    expect(workflow).toContain("--draft");
    expect(workflow).toContain(
      'gh release edit "${TAG}" --draft=false --latest',
    );
    expect(workflow).toContain("crypto.verify");
    expect(workflow).toContain("--generate-notes");
  });

  it("does not create a second release from the local script", () => {
    expect(script).not.toContain("gh release create");
    expect(script).toContain("Release workflow will publish");
  });

  it("documents the single version source and both release assets", () => {
    expect(docs).toContain("package.json` has the only release version");
    expect(docs).toContain("scripts/champ release");
    expect(docs).toContain("champ-cli-");
    expect(docs).toContain("workflow_dispatch");
    expect(docs).toContain("pull_request");
    expect(docs).toContain("release-publish-master");
  });

  it("uses a trusted token for the bot-authored version PR", () => {
    expect(workflow).toContain("GH_TOKEN: ${{ secrets.RELEASE_TOKEN }}");
    expect(docs).toContain("RELEASE_TOKEN");
  });

  it("marks the published release as latest explicitly", () => {
    expect(workflow).toContain("--latest");
  });

  it("gates publish on rust-binaries success without always() (#438)", () => {
    const publishStart = workflow.indexOf("\n  publish:");
    expect(publishStart).toBeGreaterThan(-1);
    const publishSection = workflow.slice(publishStart);
    const runsOnIdx = publishSection.indexOf("\n    runs-on:");
    expect(runsOnIdx).toBeGreaterThan(-1);
    const publishIf = publishSection.slice(0, runsOnIdx);
    expect(publishIf).toContain("!cancelled()");
    expect(publishIf).toContain("needs.rust-binaries.result == 'success'");
    expect(publishIf).not.toContain("always()");
  });

  it("checks Rust target tarballs, checksums, and signatures before skipping publish (#438)", () => {
    const skipStart = workflow.indexOf(
      "name: Skip if this release is already published",
    );
    const downloadStart = workflow.indexOf("name: Download Rust CLI artifacts");
    const skipSection = workflow.slice(skipStart, downloadStart);
    for (const triple of [
      "x86_64-unknown-linux-gnu",
      "aarch64-apple-darwin",
      "x86_64-apple-darwin",
      "x86_64-pc-windows-msvc",
    ]) {
      expect(skipSection).toContain(triple);
    }
    expect(skipSection).toContain(".tar.gz");
    expect(skipSection).toContain(".tar.gz.sha256");
    expect(skipSection).toContain(".tar.gz.sha256.sig");
  });

  it("signs and verifies every Rust release tarball checksum and uploads signatures (#438)", () => {
    const signStart = workflow.indexOf("name: Sign CLI and Rust checksums");
    const tagStart = workflow.indexOf("name: Tag and publish release");
    expect(signStart).toBeGreaterThan(-1);
    expect(tagStart).toBeGreaterThan(signStart);
    const signSection = workflow.slice(signStart, tagStart);
    expect(signSection).toContain('champ-"${NEXT}"-*.tar.gz');
    expect(signSection).toContain('openssl dgst -sha256 -sign "$signing_key"');
    expect(signSection).toContain(".sha256.sig");
    expect(signSection).toContain("crypto.verify");
    expect(signSection).toContain('"$TGZ" "${rust_tarballs[@]}"');

    const tagSection = workflow.slice(tagStart);
    expect(tagSection).toContain("shopt -s nullglob");
    expect(tagSection).toContain("champ-*-*.tar.gz.sha256.sig");
  });

  it("checks whether the release is already published before building Rust binaries", () => {
    const checkStart = workflow.indexOf("\n  check-published:");
    const rustStart = workflow.indexOf("\n  rust-binaries:");
    expect(checkStart).toBeGreaterThan(-1);
    expect(rustStart).toBeGreaterThan(checkStart);
    const rustSection = workflow.slice(
      rustStart,
      workflow.indexOf("\n  publish:"),
    );
    expect(rustSection).toContain("needs: [check-published]");
    expect(rustSection).toContain(
      "needs.check-published.outputs.skip != 'true'",
    );
    expect(rustSection).toContain("Swatinem/rust-cache@v2");
  });

  it("builds both macOS targets on a single macos-15-intel runner", () => {
    const rustStart = workflow.indexOf("\n  rust-binaries:");
    const publishStart = workflow.indexOf("\n  publish:");
    expect(rustStart).toBeGreaterThan(-1);
    expect(publishStart).toBeGreaterThan(rustStart);
    const rustSection = workflow.slice(rustStart, publishStart);
    const macosRunnerMatches =
      rustSection.match(/runner:\s*macos-15-intel/g) ?? [];
    expect(macosRunnerMatches).toHaveLength(1);
    expect(rustSection).toContain("aarch64-apple-darwin");
    expect(rustSection).toContain("x86_64-apple-darwin");
  });
});
