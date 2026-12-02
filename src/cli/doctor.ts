/**
 * Comprehensive diagnostics for `champ doctor`.
 *
 * Verifies every prerequisite needed for Champ to run reliably:
 *   1. Node and package-manager versions
 *   2. Configuration, credentials, and provider endpoint connectivity
 *   3. Model discovery and basic inference
 *   4. Embedding model availability
 *   5. Git availability and repository status
 *   6. Browser adapter availability
 *   7. OS isolation capability and actual execution mode
 *   8. Writable configuration, cache, and workspace paths
 */
import { execFile } from "child_process";
import * as fs from "fs/promises";
import * as path from "path";
import { promisify } from "util";
import type { EndpointRegistry } from "../config/endpoint-registry";
import { champConfigDir } from "../config/home";
import type { DiscoveredModel } from "../config/provider-model";
import type {
  DoctorReport,
  SettingsRepository,
} from "../config/settings-repository";
import {
  createExecutionBackend,
  executionBackendOptionsFromEnv,
  type ExecutionIsolation,
} from "../safety/execution-backend";
import {
  describeBrowserRuntime,
  readBrowserSettings,
  type BrowserRuntimeStatus,
  type BrowserSettings,
} from "../tools/browser-adapters";

const execFileAsync = promisify(execFile);

export type DoctorCheckStatus = "pass" | "warn" | "fail";

export interface DoctorDiagnosticCheck {
  id: string;
  name: string;
  status: DoctorCheckStatus;
  detail: string;
  remediation?: string;
}

export interface ComprehensiveDoctorReport {
  healthy: boolean;
  checks: DoctorDiagnosticCheck[];
  summary: {
    pass: number;
    warn: number;
    fail: number;
  };
}

export type ExecProbeFn = (
  file: string,
  args: string[],
  cwd: string,
) => Promise<{ ok: boolean; stdout: string; stderr: string }>;

export interface DoctorRunOptions {
  registry: Pick<EndpointRegistry, "discover" | "test">;
  settings: Pick<SettingsRepository, "doctor">;
  cwd: string;
  env?: NodeJS.ProcessEnv;
  nodeVersion?: string;
  execProbe?: ExecProbeFn;
  probeIsolation?: (env: NodeJS.ProcessEnv) => ExecutionIsolation;
  describeBrowser?: (
    settings: BrowserSettings,
  ) => Promise<BrowserRuntimeStatus>;
  checkWritableDir?: (dirPath: string) => Promise<boolean>;
}

const MIN_NODE_MAJOR = 20;

async function defaultExecProbe(
  file: string,
  args: string[],
  cwd: string,
): Promise<{ ok: boolean; stdout: string; stderr: string }> {
  try {
    const res = await execFileAsync(file, args, {
      cwd,
      timeout: 5000,
    });
    return {
      ok: true,
      stdout: String(res.stdout ?? "").trim(),
      stderr: String(res.stderr ?? "").trim(),
    };
  } catch (err) {
    const e = err as { stdout?: string; stderr?: string; message?: string };
    return {
      ok: false,
      stdout: String(e.stdout ?? "").trim(),
      stderr: String(e.stderr ?? e.message ?? "").trim(),
    };
  }
}

async function defaultCheckWritableDir(dirPath: string): Promise<boolean> {
  const probeName = `.champ-doctor-probe-${process.pid}-${Date.now()}`;
  try {
    await fs.mkdir(dirPath, { recursive: true });
    const target = path.join(dirPath, probeName);
    await fs.writeFile(target, "ok", "utf8");
    await fs.unlink(target);
    return true;
  } catch {
    return false;
  }
}

function parseNodeMajor(version: string): number {
  const match = /^v?(\d+)/.exec(version.trim());
  return match ? Number(match[1]) : 0;
}

function isEmbeddingModel(model: DiscoveredModel): boolean {
  if (model.capabilitySet?.embeddings === "yes") return true;
  if (model.capabilities?.includes("embedding")) return true;
  return /embed|nomic|bge-|minilm|e5-/i.test(model.id);
}

async function checkRuntime(
  nodeVersion: string,
  cwd: string,
  execProbe: ExecProbeFn,
): Promise<DoctorDiagnosticCheck> {
  const major = parseNodeMajor(nodeVersion);
  const pnpm = await execProbe("pnpm", ["--version"], cwd);
  const npm = await execProbe("npm", ["--version"], cwd);
  const pkgParts: string[] = [];
  if (pnpm.ok && pnpm.stdout) pkgParts.push(`pnpm ${pnpm.stdout}`);
  if (npm.ok && npm.stdout) pkgParts.push(`npm ${npm.stdout}`);

  if (major < MIN_NODE_MAJOR) {
    return {
      id: "runtime",
      name: "Node & package manager",
      status: "fail",
      detail: `Node ${nodeVersion} is below minimum v${MIN_NODE_MAJOR} (${pkgParts.join(", ") || "no package manager found"})`,
      remediation: `Upgrade Node.js to v${MIN_NODE_MAJOR}+ and ensure pnpm or npm is on PATH.`,
    };
  }
  if (pkgParts.length === 0) {
    return {
      id: "runtime",
      name: "Node & package manager",
      status: "fail",
      detail: `Node ${nodeVersion} ok, but neither pnpm nor npm was found on PATH`,
      remediation: "Install or enable pnpm (corepack enable) or npm on PATH.",
    };
  }
  return {
    id: "runtime",
    name: "Node & package manager",
    status: "pass",
    detail: `Node ${nodeVersion} · ${pkgParts.join(" · ")}`,
  };
}

function checkConfigAndCredentials(
  settingsReport: DoctorReport,
): DoctorDiagnosticCheck[] {
  const checks: DoctorDiagnosticCheck[] = [];
  const configNames = new Set(["yaml", "registry", "workspace", "assignments"]);
  const failedConfig = settingsReport.checks.filter(
    (c) => configNames.has(c.name) && !c.ok,
  );
  checks.push({
    id: "config",
    name: "Configuration files",
    status: failedConfig.length === 0 ? "pass" : "fail",
    detail:
      failedConfig.length === 0
        ? "config.yaml, providers.json, and task assignments are valid"
        : failedConfig.map((c) => `${c.name}: ${c.detail}`).join("; "),
    ...(failedConfig.length > 0
      ? {
          remediation:
            'Run "champ config validate" and fix errors in ~/.champ/config.yaml or ~/.champ/providers.json.',
        }
      : {}),
  });

  const credCheck = settingsReport.checks.find((c) => c.name === "credentials");
  const selectionCheck = settingsReport.checks.find(
    (c) => c.name === "selection",
  );
  if (credCheck && !credCheck.ok) {
    checks.push({
      id: "provider-credentials",
      name: "Provider credentials",
      status: "fail",
      detail: credCheck.detail,
      remediation:
        'Set the referenced API key env var or re-run "champ setup" / "champ provider edit <id>".',
    });
  } else if (selectionCheck && !selectionCheck.ok) {
    checks.push({
      id: "provider-credentials",
      name: "Provider credentials",
      status: "fail",
      detail: selectionCheck.detail,
      remediation:
        'Configure a provider with "champ setup" or "champ provider add".',
    });
  } else {
    checks.push({
      id: "provider-credentials",
      name: "Provider credentials",
      status: "pass",
      detail: credCheck?.detail ?? "provider selection & credentials valid",
    });
  }
  return checks;
}

async function checkProviderEndpointAndInference(
  settingsReport: DoctorReport,
  registry: Pick<EndpointRegistry, "discover" | "test">,
): Promise<DoctorDiagnosticCheck[]> {
  const endpoint = settingsReport.selection?.endpoint;
  if (!endpoint) {
    return [
      {
        id: "provider-connectivity",
        name: "Endpoint connectivity",
        status: "fail",
        detail: "No enabled endpoint or provider configured",
        remediation: 'Run "champ setup" or "champ provider add".',
      },
      {
        id: "model-inference",
        name: "Model discovery & inference",
        status: "fail",
        detail: "Cannot discover models or run inference without an endpoint",
        remediation:
          'Configure an endpoint and run "champ provider test <id> --inference".',
      },
    ];
  }

  let connCheck: DoctorDiagnosticCheck;
  try {
    const conn = await registry.test(endpoint.id);
    connCheck = conn.ok
      ? {
          id: "provider-connectivity",
          name: "Endpoint connectivity",
          status: "pass",
          detail: `${endpoint.name} (${endpoint.provider}) reachable (${conn.latencyMs ?? 0}ms)`,
        }
      : {
          id: "provider-connectivity",
          name: "Endpoint connectivity",
          status: "fail",
          detail: `${endpoint.name}: ${conn.error ?? "unreachable"}`,
          remediation: `Verify base URL (${endpoint.baseUrl ?? "default"}), network access, and credentials, then run "champ provider test ${endpoint.id}".`,
        };
  } catch (err) {
    connCheck = {
      id: "provider-connectivity",
      name: "Endpoint connectivity",
      status: "fail",
      detail: `${endpoint.name}: ${err instanceof Error ? err.message : String(err)}`,
      remediation: `Check provider service status and run "champ provider test ${endpoint.id}".`,
    };
  }

  if (connCheck.status === "fail") {
    return [
      connCheck,
      {
        id: "model-inference",
        name: "Model discovery & inference",
        status: "fail",
        detail: `Skipped inference check because endpoint ${endpoint.name} is unreachable`,
        remediation: connCheck.remediation,
      },
    ];
  }

  let discoveredCount = endpoint.models.length;
  try {
    const discovered = await registry.discover(endpoint.id);
    if (discovered.length > 0) discoveredCount = discovered.length;
  } catch {
    // Keep existing model count from registry when discovery probe fails
  }

  try {
    const inf = await registry.test(endpoint.id, { inference: true });
    if (inf.ok && discoveredCount > 0) {
      return [
        connCheck,
        {
          id: "model-inference",
          name: "Model discovery & inference",
          status: "pass",
          detail: `${discoveredCount} model(s) available; basic inference succeeded (${inf.latencyMs ?? 0}ms)`,
        },
      ];
    }
    return [
      connCheck,
      {
        id: "model-inference",
        name: "Model discovery & inference",
        status: "fail",
        detail: !inf.ok
          ? `Inference failed on ${endpoint.name}: ${inf.error ?? "unknown error"}`
          : `No models discovered on ${endpoint.name}`,
        remediation:
          discoveredCount === 0
            ? `Pull or configure a model on ${endpoint.name} and run "champ models refresh".`
            : `Check selected model & quotas, then run "champ provider test ${endpoint.id} --inference".`,
      },
    ];
  } catch (err) {
    return [
      connCheck,
      {
        id: "model-inference",
        name: "Model discovery & inference",
        status: "fail",
        detail: `Inference probe threw: ${err instanceof Error ? err.message : String(err)}`,
        remediation: `Run "champ provider test ${endpoint.id} --inference" to inspect full error details.`,
      },
    ];
  }
}

function checkEmbeddings(settingsReport: DoctorReport): DoctorDiagnosticCheck {
  const assigned = settingsReport.registry.assignments.embedding;
  if (assigned) {
    return {
      id: "embedding",
      name: "Embedding model",
      status: "pass",
      detail: `Assigned ${assigned.endpointId}/${assigned.model}`,
    };
  }
  const yamlModel = settingsReport.config.indexing?.embeddingModel;
  const yamlProvider = settingsReport.config.indexing?.embeddingProvider;
  if (yamlModel) {
    return {
      id: "embedding",
      name: "Embedding model",
      status: "pass",
      detail: `Configured ${yamlProvider ?? "provider"}/${yamlModel}`,
    };
  }

  for (const ep of settingsReport.registry.endpoints) {
    if (!ep.enabled) continue;
    const match = ep.models.find(isEmbeddingModel);
    if (match) {
      return {
        id: "embedding",
        name: "Embedding model",
        status: "pass",
        detail: `Discovered ${ep.id}/${match.id}`,
      };
    }
  }

  const indexingExplicitlyEnabled =
    settingsReport.config.indexing?.enabled === true;
  return {
    id: "embedding",
    name: "Embedding model",
    status: indexingExplicitlyEnabled ? "fail" : "warn",
    detail: indexingExplicitlyEnabled
      ? "Semantic indexing is enabled but no embedding model is assigned or discovered"
      : "No embedding model configured or discovered (semantic search will be unavailable)",
    remediation:
      'Pull an embedding model (e.g. "ollama pull nomic-embed-text") or assign one with "champ model assign embedding <endpoint>/<model>".',
  };
}

async function checkGit(
  cwd: string,
  execProbe: ExecProbeFn,
): Promise<DoctorDiagnosticCheck> {
  const version = await execProbe("git", ["--version"], cwd);
  if (!version.ok) {
    return {
      id: "git",
      name: "Git & repository",
      status: "fail",
      detail: version.stderr || "git binary not found on PATH",
      remediation: "Install Git and verify `git --version` works on PATH.",
    };
  }
  const inside = await execProbe(
    "git",
    ["rev-parse", "--is-inside-work-tree"],
    cwd,
  );
  if (!inside.ok || inside.stdout !== "true") {
    return {
      id: "git",
      name: "Git & repository",
      status: "warn",
      detail: `${version.stdout} · workspace ${cwd} is not inside a Git repository`,
      remediation:
        'Initialize git with "git init" or run Champ inside a repository directory.',
    };
  }
  const status = await execProbe("git", ["status", "--porcelain"], cwd);
  const dirtyCount =
    status.ok && status.stdout
      ? status.stdout.split("\n").filter(Boolean).length
      : 0;
  return {
    id: "git",
    name: "Git & repository",
    status: "pass",
    detail: `${version.stdout} · repository detected (${dirtyCount} uncommitted change${dirtyCount === 1 ? "" : "s"})`,
  };
}

async function checkBrowser(
  describeBrowser: (settings: BrowserSettings) => Promise<BrowserRuntimeStatus>,
): Promise<DoctorDiagnosticCheck> {
  const settings = readBrowserSettings();
  try {
    const status = await describeBrowser(settings);
    if (status.ok) {
      return {
        id: "browser",
        name: "Browser adapter",
        status: "pass",
        detail: `${status.protocol}: ${status.message}`,
      };
    }
    return {
      id: "browser",
      name: "Browser adapter",
      status: "warn",
      detail: status.message,
      remediation:
        'Run "champ browser install" for adapter instructions or start your WebDriver/CDP endpoint.',
    };
  } catch (err) {
    return {
      id: "browser",
      name: "Browser adapter",
      status: "warn",
      detail: err instanceof Error ? err.message : String(err),
      remediation:
        'Run "champ browser check" to inspect browser adapter configuration.',
    };
  }
}

function checkIsolation(
  env: NodeJS.ProcessEnv,
  probeIsolation: (e: NodeJS.ProcessEnv) => ExecutionIsolation,
): DoctorDiagnosticCheck {
  const isolation = probeIsolation(env);
  const required = env.CHAMP_REQUIRE_OS_ISOLATION === "1";
  if (isolation.level === "os" && isolation.verified) {
    const mechanism = isolation.mechanism ?? "OS sandbox";
    return {
      id: "execution-isolation",
      name: "Execution isolation",
      status: "pass",
      detail: `OS-isolated mode active via ${mechanism}${isolation.resourceLimits === "enforced" ? " with resource limits" : ""}`,
    };
  }
  return {
    id: "execution-isolation",
    name: "Execution isolation",
    status: required ? "fail" : "warn",
    detail: `Non-isolated host execution (level=${isolation.level}, ${isolation.reason ?? "OS sandbox unavailable"})`,
    remediation:
      "Install bubblewrap (e.g. `sudo apt install bubblewrap`) so shell commands run inside an OS sandbox.",
  };
}

async function checkWritablePaths(
  cwd: string,
  env: NodeJS.ProcessEnv,
  checkDir: (dirPath: string) => Promise<boolean>,
): Promise<DoctorDiagnosticCheck> {
  const configDir = champConfigDir(env);
  const cacheDir = path.join(configDir, "index");
  const workspaceDir = path.join(cwd, ".champ");
  const targets: Array<[string, string]> = [
    ["config", configDir],
    ["cache", cacheDir],
    ["workspace", workspaceDir],
  ];
  const failures: string[] = [];
  for (const [label, target] of targets) {
    const ok = await checkDir(target);
    if (!ok) failures.push(`${label} (${target})`);
  }
  if (failures.length > 0) {
    return {
      id: "writable-paths",
      name: "Writable paths",
      status: "fail",
      detail: `Not writable: ${failures.join(", ")}`,
      remediation:
        "Ensure permissions allow writing to CHAMP_HOME/.champ, its index cache, and <workspace>/.champ.",
    };
  }
  return {
    id: "writable-paths",
    name: "Writable paths",
    status: "pass",
    detail: `Writable: ${configDir}, ${cacheDir}, ${workspaceDir}`,
  };
}

function defaultProbeIsolation(env: NodeJS.ProcessEnv): ExecutionIsolation {
  return createExecutionBackend(executionBackendOptionsFromEnv(env)).isolation;
}

export async function runFullDoctor(
  options: DoctorRunOptions,
): Promise<ComprehensiveDoctorReport> {
  const env = options.env ?? process.env;
  const execProbe = options.execProbe ?? defaultExecProbe;
  const probeIsolation = options.probeIsolation ?? defaultProbeIsolation;
  const describeBrowser = options.describeBrowser ?? describeBrowserRuntime;
  const checkWritableDir = options.checkWritableDir ?? defaultCheckWritableDir;
  const nodeVersion = options.nodeVersion ?? process.version;

  const settingsReport = await options.settings.doctor();
  const checks: DoctorDiagnosticCheck[] = [];

  checks.push(await checkRuntime(nodeVersion, options.cwd, execProbe));
  checks.push(...checkConfigAndCredentials(settingsReport));
  checks.push(
    ...(await checkProviderEndpointAndInference(
      settingsReport,
      options.registry,
    )),
  );
  checks.push(checkEmbeddings(settingsReport));
  checks.push(await checkGit(options.cwd, execProbe));
  checks.push(await checkBrowser(describeBrowser));
  checks.push(checkIsolation(env, probeIsolation));
  checks.push(await checkWritablePaths(options.cwd, env, checkWritableDir));

  const summary = {
    pass: checks.filter((c) => c.status === "pass").length,
    warn: checks.filter((c) => c.status === "warn").length,
    fail: checks.filter((c) => c.status === "fail").length,
  };
  return {
    healthy: summary.fail === 0,
    checks,
    summary,
  };
}

export function formatDoctorLines(report: ComprehensiveDoctorReport): string[] {
  return report.checks.flatMap((check) => {
    const tag =
      check.status === "pass"
        ? "PASS"
        : check.status === "warn"
          ? "WARN"
          : "FAIL";
    const row = `${tag}\t${check.name}\t${check.detail}`;
    return check.remediation && check.status !== "pass"
      ? [row, `  Fix: ${check.remediation}`]
      : [row];
  });
}

export function formatDoctorReport(report: ComprehensiveDoctorReport): string {
  const lines: string[] = [
    "Champ Doctor Report",
    "===================",
    ...formatDoctorLines(report),
    `\nSummary: ${report.summary.pass} passed, ${report.summary.warn} warning(s), ${report.summary.fail} failed.`,
  ];
  return `${lines.join("\n")}\n`;
}
