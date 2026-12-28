# Working on Big Repositories With Smaller Local Models

A common question when running Champ CLI with a local 7B–8B model is:

> *"I asked Champ to review a directory with 20 Terraform files, and it hit `max_iter` before finishing. Does that mean I can't use smaller models on bigger repositories?"*

**Short answer: no.** The bottleneck is rarely repository size itself — it's **context-window pressure and tool-planning habits**. Smaller models tend to read files one by one instead of searching first or batching reads, burning through the default 40 iterations before they ever start editing.

![Sequential Crawl vs Search-First Batching](./assets/search-first-vs-sequential.svg)

---

## 6 Practical Tricks That Work Today

### 1. Index once, search instead of wandering

```sh
champ index --rebuild
```

This builds a local hybrid vector + keyword index under `~/.champ/index/`. Instead of crawling directory by directory, the model calls `codebase_search` and jumps straight to the relevant files.

For fast-moving branches, keep it fresh with:

```sh
champ index --watch
```

### 2. Scope the prompt to a directory, symbol, or goal

Compare these two prompts on a large monorepo:

- **Too broad:** *"Audit the whole repo for security issues."*
- **Well-scoped:** *"Audit `infra/vpc/` for open `0.0.0.0/0` ingress rules and missing tags. Use `grep_search` first."*

Scoping cuts wasted exploration turns in half and keeps the context window clean for reasoning and edits.

### 3. Prefer `grep_search` and LSP tools over reading whole files

When you only need to locate a variable, resource, or caller:

- Use `grep_search` for exact text/regex patterns.
- Use `lsp_workspace_symbols`, `lsp_definition`, `lsp_references`, and `lsp_diagnostics` to navigate code graphs in 1 turn instead of reading 15 files.

### 4. Batch reads with `read_files`

Champ's `read_files` tool reads up to **25 files in a single call** (and runs up to **8 parallel read tools** per turn). If you have 20 `.tf` files, explicitly nudge smaller models:

```sh
champ "Use read_files to inspect all .tf files in infra/ in one batch, then list missing required_version or tags."
```

### 5. Bump `--max-iter` for intentionally wide audits

The default cap (`40`) protects against runaway loops. When you *want* a broad multi-file sweep:

```sh
champ --max-iter 80 "Review infra/ modules and summarize hardening gaps"
```

### 6. Split roles with SmartRouter (dual-model workflow)

You don't need a large model for every keystroke. Assign fast local models to routine work and escalate only complex multi-file coding/planning:

![Dual-Model Workflow With SmartRouter](./assets/dual-model-routing.svg)

```sh
champ model assign completion <endpoint>/qwen2.5-coder:1.5b
champ model assign chat       <endpoint>/qwen3:8b
champ model assign coding     <endpoint>/<larger-coding-model>
```

---

## Honest Limits

For deeply coupled architectural refactors spanning dozens of files at once, a stronger coding model will still make fewer mistakes than a small 7B–8B model — regardless of the CLI harness. For **targeted edits, Terraform/IaC audits, CI troubleshooting, log correlation, and day-to-day debugging**, a smaller local model paired with indexing, scoped prompts, and batched reads works remarkably well.
