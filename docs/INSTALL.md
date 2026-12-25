# Installing Champ

Champ ships as a **native Rust CLI** (`champ`) for headless and terminal use, and a **VS Code extension** for full IDE integration. The default product path is **local-first**: install the Rust binary, run `champ setup` against Ollama (or another OpenAI-compatible server on your machine), and add the extension only if you want the sidebar, diff overlay, and LSP-rich agent.

For strategy and remaining gaps (narrow provider SKU in UI, Rust TUI polish), see [plans/LOCAL_FIRST_GAPS_IMPLEMENTATION.md](plans/LOCAL_FIRST_GAPS_IMPLEMENTATION.md).

---

## Choose your path

| Goal | Install method | Node required? |
|------|----------------|----------------|
| Terminal / CI / air-gapped agent | **Rust release** (recommended) | **No** |
| Build from git, Rust only | `CHAMP_RUST_ONLY=1 ./scripts/install-from-git.sh` | **No** (cargo only) |
| Extension / plugin development from git | `./scripts/install-from-git.sh` (Rust on PATH + local `dist/cli.js` in checkout) | Yes (20+) for build only |
| VS Code sidebar + inline completion | `.vsix` or `scripts/champ install` | No for runtime (extension bundles Node) |

**v3.0.0:** There is **no** published `champ-ts` global npm CLI. Legacy `CHAMP_INSTALL_TS=1` and signed npm tarball installs are **rejected** by `install.sh`. See [DEPRECATE_TS_CLI.md](DEPRECATE_TS_CLI.md) and [Migration from champ-ts](../README.md#migration-from-champ-ts).

---

## 1. Rust CLI — release install (recommended)

**Linux / macOS** (signed GitHub release asset, checksum verified when published):

```bash
curl -fsSL https://raw.githubusercontent.com/hellodk/champ/master/scripts/install.sh | bash
```

Or download the installer from the [latest release](https://github.com/hellodk/champ/releases/latest):

```bash
curl -fsSL https://github.com/hellodk/champ/releases/latest/download/install.sh | bash
```

The script installs into `~/.local` by default (`CHAMP_PREFIX` overrides). Add to your shell profile:

```bash
export PATH="$HOME/.local/bin:$PATH"
```

Verify:

```bash
file "$(command -v champ)"    # ELF executable, not a Node script
champ --version
```

**Terminal UI:** `champ` / `champ --tui` always use the **native Ratatui** UI in the Rust binary. Node is **not** spawned for TUI. Indexing is native: `champ index --rebuild` and `champ index --watch`.

**Post-install smoke (ops):** `CHAMP_BIN=champ ./scripts/release-install-smoke.sh` — version, `doctor`, `index --status` in a temp repo ([G.5](plans/TS_SUNSET_UX_README_PLAN.md)).

---

## 2. Rust CLI — build from git

### Rust only (no Node, no pnpm)

Best for restricted networks that allow `git clone` + `cargo`:

```bash
git clone https://github.com/hellodk/champ.git
cd champ
CHAMP_RUST_ONLY=1 ./scripts/install-from-git.sh
```

Requirements: `git`, `cargo`, `bash`. Installs `~/.local/bin/champ`.

### Full checkout (extension development)

Builds the Rust CLI **and** local `dist/cli.js` in the repo (for extension tests and dev). **Does not** install a global `champ-ts` binary (removed in v3):

```bash
git clone https://github.com/hellodk/champ.git
cd champ
./scripts/install-from-git.sh
```

Requirements: Node **20+**, `pnpm` or `corepack`, `git`, `cargo` (when `cli-rs/` is present). Produces `champ` on PATH and `dist/cli.js` in the checkout only.

**Update an existing clone:**

```bash
cd /path/to/champ
git pull --ff-only
CHAMP_RUST_ONLY=1 ./scripts/install-from-git.sh    # Rust-only refresh
# or
./scripts/install-from-git.sh                        # Rust + local dist/cli.js rebuild
```

Environment variables:

| Variable | Purpose |
|----------|---------|
| `CHAMP_PREFIX` | Install root (default `~/.local`) |
| `CHAMP_REF` | Branch or tag to checkout |
| `CHAMP_GIT_URL` | Clone URL (SSH or HTTPS) |
| `CHAMP_RUST_ONLY=1` | Skip pnpm build; install Rust binary only |

---

## 3. Rust CLI — manual cargo build

```bash
cd cli-rs
cargo build --release
install -m 0755 target/release/champ ~/.local/bin/champ
```

Then:

```bash
champ setup
champ doctor
```

Details: [RUST_CLI_USAGE.md](RUST_CLI_USAGE.md), [LOCAL_CHAMP.md](LOCAL_CHAMP.md).

---

## 4. First run (local, supervised)

1. Start a local inference server (example: Ollama).

   ```bash
   ollama serve
   ollama pull qwen3-coder:30b    # or your preferred coding model
   ollama pull nomic-embed-text   # embeddings for RAG (`champ index --rebuild`)
   ```

2. Configure Champ:

   ```bash
   cd /path/to/your/repo
   champ setup
   champ doctor
   ```

3. Optional — build a codebase index for `codebase_search`:

   ```bash
   champ index --rebuild
   champ index --status
   ```

4. Run a task:

   ```bash
   champ "summarize src and list risks"
   champ --yes "run unit tests"    # supervised shell when profile allows
   ```

Default permission profile is **supervised** (shell writes need `--yes` on native CLI). See [POLICY.md](POLICY.md).

---

## 5. VS Code extension

**From a release `.vsix`:**

```bash
code --install-extension champ-<version>.vsix
```

**From this repository:**

```bash
pnpm install
pnpm run compile
pnpm dlx @vscode/vsce package --no-dependencies
code --install-extension champ-<version>.vsix
```

Or: `scripts/champ install` (release) / `scripts/champ install build` (local).

The extension shares `~/.champ/providers.json` with the CLI. Run **`Champ: Configure Provider`** or reuse endpoints from `champ setup`.

---

## 6. Platform notes

| Platform | Rust `champ` | VS Code extension |
|----------|--------------|-------------------|
| Linux (glibc) | Primary CI target | Supported |
| macOS (arm64 / x64) | Supported | Supported |
| Windows | Supported (PowerShell/cmd) | Supported |
| WSL2 | Use Linux install inside WSL | Windows VS Code + WSL recommended |

Node **20+** is required only when **building** the extension or running `node dist/cli.js` from a git checkout — not for the release Rust CLI.

---

## 7. Troubleshooting

| Symptom | Fix |
|---------|-----|
| `champ` runs via Node | Wrong binary on PATH; reinstall Rust CLI per §1 or §2 |
| `champ doctor` cannot reach LLM | Start Ollama/vLLM; check `providers.json` base URL |
| `codebase_search` empty | Run `champ index --rebuild`; confirm embedding model with `champ doctor` |
| `CHAMP_INSTALL_TS=1` or tarball install fails | Expected in v3 — use Rust `champ` only ([DEPRECATE_TS_CLI.md](DEPRECATE_TS_CLI.md)) |

More: [USER_GUIDE.md — Troubleshooting](USER_GUIDE.md#troubleshooting).