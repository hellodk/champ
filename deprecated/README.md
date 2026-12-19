# Deprecated / local-only workspace artifacts

This directory holds **non-shipping** trees that must not live at the repository root. Nothing here is required for builds, tests, CI, or releases.

| Path | Purpose |
|------|---------|
| `external-fixes/` | Scratch patches and one-off experiments |
| `external-implementation/` | Local implementation notes (symlink-friendly name) |
| `external_implementation/` | Legacy duplicate of the above |
| `nested-champ-checkout/` | **Do not commit** — accidental nested `git clone` of this repo; safe to delete locally |

Active product code lives in `src/`, `cli-rs/`, `webview-ui/`, and `scripts/`. Documentation lives in `docs/`.