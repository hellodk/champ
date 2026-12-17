# champ Rust CLI (MVP)

Side-by-side Rust replacement for the Champ CLI (`dist/cli.js`). The TypeScript CLI remains the default and is unchanged.

## Build

```bash
cd cli-rs
cargo build --release
# binary: cli-rs/target/release/champ
```

The build reads the version from the repo `package.json` when present (`CHAMP_VERSION` build env).

## Smoke test

```bash
./cli-rs/target/release/champ --version
./cli-rs/target/release/champ --help
./cli-rs/target/release/champ --sessions --cwd /path/to/workspace
```

## Install (opt-in, no silent replacement)

Do **not** replace `dist/cli.js` or the `champ` bin installed by the TS package. Install the Rust binary under a separate name or an explicit path:

```bash
# Option A: copy with an explicit name
install -m 0755 cli-rs/target/release/champ ~/.local/bin/champ-rs

# Option B: run directly
/path/to/repo/cli-rs/target/release/champ --help
```

To use it as `champ`, only do so explicitly (e.g. a shell alias or a PATH entry you control):

```bash
alias champ-rs="$PWD/cli-rs/target/release/champ"
```

## Status (MVP)

Implemented:
- `--help`, `--version`
- core flag parsing: all TS CLI flags/options recognized (including `--cwd`, `--session`, `--provider`, `--model`, `--base-url`, `--api-key`, `--max-iter`, `--json`, `--yes`, `--sessions`, `--list-skills`, `--repl`, `--tui`, `--rpc`, index flags, `--` end-of-flags)
- `--sessions` reads the same `.champ/sessions/*.jsonl` store as the TS CLI (read-only)
- `policy`, `review`, and `config` subcommands (see `champ --help`)

Agent runs, REPL/TUI/RPC, and other subcommands not implemented in Rust automatically re-exec the TypeScript CLI (`dist/cli.js`) when it exists. Set `CHAMP_TS_CLI` to point at `cli.js` if auto-discovery fails.
