/**
 * RulesEngine: loads, classifies, and selects project + user + team rules.
 *
 * Rules are per-workspace instructions the agent should honor — coding
 * conventions, domain facts, testing requirements, etc. They ship in
 * three "activation modes":
 *
 *   - always: attached to every prompt
 *   - auto-attached: attached when the current file matches a glob
 *   - agent-requested: not auto-attached; the agent can fetch by name
 *
 * Rules come from three sources:
 *
 *   - project: `.champ/rules/*.md` in the workspace (committed, shared
 *     with the team)
 *   - user:    the `champ.userRules` setting in VS Code (personal)
 *   - team:    pushed via a team dashboard (enterprise feature)
 *
 * The engine merges all three and exposes getActiveRules() for the
 * system prompt builder.
 */

import * as fs from "fs/promises";
import * as path from "path";

function isWithinBoundary(target: string, base: string): boolean {
  const caseInsensitive =
    process.platform === "win32" || process.platform === "darwin";
  const normTarget = caseInsensitive
    ? path.normalize(target).toLowerCase()
    : path.normalize(target);
  const normBase = caseInsensitive
    ? path.normalize(base).toLowerCase()
    : path.normalize(base);
  const baseWithSep = normBase.endsWith(path.sep)
    ? normBase
    : normBase + path.sep;
  return normTarget === normBase || normTarget.startsWith(baseWithSep);
}

export type RuleType = "always" | "auto-attached" | "agent-requested";
export type RuleSource = "project" | "user" | "team";

export interface Rule {
  name: string;
  content: string;
  type: RuleType;
  source: RuleSource;
  /** Glob pattern for auto-attached rules. Required when type='auto-attached'. */
  glob?: string;
}

/** Context used to decide which rules are active for a given request. */
export interface RuleContext {
  /** Relative path of the file the user is currently editing. */
  currentFile?: string;
  /** Active agent mode (agent/ask/manual/plan/composer/custom). */
  mode: string;
}

export class RulesEngine {
  private rules = new Map<string, Rule>();
  private userRules: Rule | null = null;

  /** Workspace root. Retained for future loadRulesFromDirectory implementation. */
  public readonly workspaceRoot: string;

  constructor(workspaceRoot: string) {
    this.workspaceRoot = workspaceRoot;
  }

  /**
   * Register a single rule. Overwrites any prior rule with the same name.
   */
  addRule(rule: Rule): void {
    this.rules.set(rule.name, rule);
  }

  /**
   * Remove a rule by name.
   */
  removeRule(name: string): void {
    this.rules.delete(name);
  }

  /**
   * Remove all project-sourced rules. Called before reloading rules from
   * disk so that stale rules don't accumulate on every provider reload.
   */
  clearProjectRules(): void {
    for (const [name, rule] of this.rules) {
      if (rule.source === "project") this.rules.delete(name);
    }
  }

  /**
   * Fetch a rule by name. Used for agent-requested rules that aren't
   * auto-attached — the agent asks for them explicitly via a
   * fetch_rules tool.
   */
  getRule(name: string): Rule | undefined {
    return this.rules.get(name);
  }

  /**
   * List every registered rule (project + team; not including the user
   * rule which is a single opaque string).
   */
  listRules(): Rule[] {
    return Array.from(this.rules.values());
  }

  /**
   * Set the user's global rules (a single free-form string from VS Code
   * settings). This is wrapped in a synthetic Rule so the rest of the
   * pipeline can treat it uniformly.
   */
  setUserRules(content: string): void {
    if (!content.trim()) {
      this.userRules = null;
      return;
    }
    this.userRules = {
      name: "user-rules",
      content: content.trim(),
      type: "always",
      source: "user",
    };
  }

  /**
   * Load rules from a directory. Reads all .md files, parses optional
   * YAML frontmatter for {name, type, glob}, and registers each as a
   * project rule. Returns the array of loaded rules. Silently returns
   * [] if the directory doesn't exist (ENOENT).
   */
  async loadRulesFromDirectory(directory: string): Promise<Rule[]> {
    let entries: string[];
    try {
      entries = (await fs.readdir(directory)) as string[];
    } catch (err: unknown) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw err;
    }

    const resolvedBase = path.resolve(directory);
    let realBase: string;
    try {
      realBase = await fs.realpath(resolvedBase);
    } catch (err: unknown) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw err;
    }

    if (this.workspaceRoot) {
      try {
        const realWorkspace = await fs.realpath(
          path.resolve(this.workspaceRoot),
        );
        if (!isWithinBoundary(realBase, realWorkspace)) {
          return [];
        }
      } catch {
        // Ignore if workspaceRoot does not resolve (e.g. non-workspace temp dir)
      }
    }

    const loaded: Rule[] = [];
    for (const entry of entries) {
      if (!entry.endsWith(".md")) continue;
      const filePath = path.join(directory, entry);
      // Guard against path traversal (e.g. "../../../etc/passwd.md")
      const resolvedFile = path.resolve(filePath);
      if (!isWithinBoundary(resolvedFile, resolvedBase)) {
        continue;
      }
      // Reject symlinks and non-regular files so workspace rules cannot expose
      // host files or secrets outside the rules directory.
      try {
        const st = await fs.lstat(filePath);
        if (st.isSymbolicLink() || !st.isFile()) {
          continue;
        }
        const realFile = await fs.realpath(resolvedFile);
        if (!isWithinBoundary(realFile, realBase)) {
          continue;
        }
      } catch {
        continue;
      }
      let raw: string;
      try {
        raw = await fs.readFile(filePath, "utf-8");
      } catch {
        continue; // skip unreadable files
      }

      let name = entry.slice(0, -3);
      let type: RuleType = "always";
      let glob: string | undefined;
      let content = raw.trim();

      const fmMatch = raw.match(
        /^---\r?\n([\s\S]*?)\r?\n---(\r?\n|$)([\s\S]*)$/,
      );
      if (fmMatch) {
        const fm = fmMatch[1];
        content = (fmMatch[3] ?? "").trim();
        const nameMatch = fm.match(/^name:\s*['"]?([^'"\n]+?)['"]?\s*$/m);
        const typeMatch = fm.match(
          /^type:\s*['"]?(always|auto-attached|agent-requested)['"]?\s*$/m,
        );
        const globMatch = fm.match(/^glob:\s*['"]?([^'"\n]+?)['"]?\s*$/m);
        if (nameMatch) name = nameMatch[1].trim();
        if (typeMatch) type = typeMatch[1].trim() as RuleType;
        if (globMatch) glob = globMatch[1].trim();
      }

      const rule: Rule = { name, content, type, source: "project", glob };
      loaded.push(rule);
      this.addRule(rule);
    }
    return loaded;
  }

  /**
   * Load standard repository instruction files (`AGENTS.md`, `CLAUDE.md`,
   * `.cursorrules`) from the workspace root as `always` project rules.
   */
  async loadWorkspaceInstructionFiles(): Promise<Rule[]> {
    if (!this.workspaceRoot) return [];
    const candidates = ["AGENTS.md", "CLAUDE.md", ".cursorrules"] as const;
    const loaded: Rule[] = [];
    let realWorkspace: string;
    try {
      realWorkspace = await fs.realpath(path.resolve(this.workspaceRoot));
    } catch {
      return [];
    }
    for (const filename of candidates) {
      const filePath = path.join(this.workspaceRoot, filename);
      try {
        const st = await fs.lstat(filePath);
        if (st.isSymbolicLink() || !st.isFile()) continue;
        const realFile = await fs.realpath(filePath);
        if (!isWithinBoundary(realFile, realWorkspace)) continue;
        const raw = (await fs.readFile(filePath, "utf8")).trim();
        if (!raw) continue;
        const rule: Rule = {
          name: filename,
          content: raw,
          type: "always",
          source: "project",
        };
        this.addRule(rule);
        loaded.push(rule);
      } catch {
        // Missing or unreadable instruction file — skip cleanly.
      }
    }
    return loaded;
  }

  /**
   * Compute the set of rules that should be injected into the current
   * system prompt. Includes:
   *   - all `always` rules
   *   - auto-attached rules whose glob matches the current file
   *   - the user rule (if set)
   * Does NOT include agent-requested rules; those are fetched on demand.
   */
  getActiveRules(context: RuleContext): Rule[] {
    const active: Rule[] = [];

    for (const rule of this.rules.values()) {
      if (rule.type === "always") {
        active.push(rule);
      } else if (
        rule.type === "auto-attached" &&
        rule.glob &&
        context.currentFile
      ) {
        if (this.matchesGlob(context.currentFile, rule.glob)) {
          active.push(rule);
        }
      }
      // agent-requested rules are never auto-included
    }

    if (this.userRules) {
      active.push(this.userRules);
    }

    return active;
  }

  /**
   * Minimal glob matcher for auto-attached rule activation.
   * Supports: * (any non-separator chars), ** (any chars including /), ? (single char).
   * Does NOT support brace alternation {*.ts,*.js} or character classes [abc].
   * For complex patterns, use multiple rule files.
   */
  private matchesGlob(filePath: string, glob: string): boolean {
    // Normalize path separators for cross-platform matching.
    const normalized = filePath.replace(/\\/g, "/");
    const pattern = this.globToRegex(glob);
    return pattern.test(normalized);
  }

  private globToRegex(glob: string): RegExp {
    let regex = "";
    let i = 0;
    while (i < glob.length) {
      const ch = glob[i];
      if (ch === "*") {
        if (glob[i + 1] === "*") {
          regex += ".*";
          i += 2;
          // Consume an optional trailing slash so "src/**/x" matches
          // both "src/x" and "src/a/b/x".
          if (glob[i] === "/") i++;
        } else {
          regex += "[^/]*";
          i++;
        }
      } else if (ch === "?") {
        regex += "[^/]";
        i++;
      } else if (".+^$()|{}[]\\".includes(ch)) {
        regex += "\\" + ch;
        i++;
      } else {
        regex += ch;
        i++;
      }
    }
    // Anchor to end; allow match anywhere at start for simple patterns
    // like "*.ts" which should match "src/main.ts".
    return new RegExp(`(^|/)${regex}$`);
  }
}
