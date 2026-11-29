import * as fs from "node:fs";
import * as path from "node:path";
import yaml from "js-yaml";
import { describe, expect, it } from "vitest";

const root = path.resolve(__dirname, "../../..");

interface RuleGroup {
  rules: Array<{ alert?: string; expr?: string }>;
}

function loadRules(rel: string): RuleGroup[] {
  const doc = yaml.load(fs.readFileSync(path.join(root, rel), "utf8")) as {
    groups: RuleGroup[];
  };
  return doc.groups;
}

describe("ops artifacts", () => {
  it("ships portable alert rules with Watchdog, down, error-rate and p99 alerts", () => {
    const groups = loadRules("deploy/prometheus/rules.yml");
    const alerts = groups.flatMap((g) => g.rules.map((r) => r.alert));
    expect(alerts).toEqual(
      expect.arrayContaining([
        "Watchdog",
        "ChampDown",
        "ChampErrorRateHigh",
        "ChampLatencyP99High",
      ]),
    );
    for (const name of ["Watchdog", "ChampDown", "ChampErrorRateHigh"]) {
      const rule = groups.flatMap((g) => g.rules).find((r) => r.alert === name);
      expect(rule?.expr && rule.expr.length > 0).toBe(true);
    }
  });

  it("ships a ServiceMonitor and a PrometheusRule wrapper", () => {
    const monitor = yaml.load(
      fs.readFileSync(
        path.join(root, "deploy/k8s/servicemonitor.yaml"),
        "utf8",
      ),
    ) as { kind: string; metadata: { labels: Record<string, string> } };
    expect(monitor.kind).toBe("ServiceMonitor");
    expect(monitor.metadata.labels.release).toBe("monitoring");

    const rule = yaml.load(
      fs.readFileSync(
        path.join(root, "deploy/k8s/prometheusrule.yaml"),
        "utf8",
      ),
    ) as { kind: string; spec: { groups: RuleGroup[] } };
    expect(rule.kind).toBe("PrometheusRule");
    expect(
      rule.spec.groups.flatMap((g) => g.rules).map((r) => r.alert),
    ).toContain("Watchdog");
  });

  it("signs and attaches the CLI checksum in the release workflow", () => {
    const workflow = fs.readFileSync(
      path.join(root, ".github/workflows/release.yml"),
      "utf8",
    );
    expect(workflow).toContain("RELEASE_SIGNING_KEY");
    expect(workflow).toContain("openssl dgst -sha256 -sign");
    expect(workflow).toContain('"${TGZ}.sha256" "${TGZ}.sha256.sig"');
    expect(workflow).not.toMatch(/\bnpm pack\b/);
  });

  it("uses pnpm in install and release documentation", () => {
    const docs = [
      "README.md",
      "docs/USER_GUIDE.md",
      "docs/OPERATIONS.md",
      "docs/RELEASING.md",
      "docs/ARCHITECTURE.md",
    ];
    for (const rel of docs) {
      const text = fs.readFileSync(path.join(root, rel), "utf8");
      expect(text).not.toMatch(/(?:^|\s)npm (?:install|pack|link|i)\b/);
      expect(text).not.toMatch(/(?:^|\s)npx /);
    }
  });

  it("ships a fleet profile that fails closed without OS isolation", () => {
    const env = fs.readFileSync(
      path.join(root, "deploy/fleet.env.example"),
      "utf8",
    );
    expect(env).toContain("CHAMP_REQUIRE_OS_ISOLATION=1");
  });
});
