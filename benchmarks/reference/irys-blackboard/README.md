# Irys Blackboard MCP Golden Reference

Isolated, repeatable golden reference harness for `@iqidis/blackboard-mcp`
using synthetic data and real MCP stdio JSON-RPC 2.0 captures.

## Provenance and License

- **Repository:** `https://github.com/dl1683/irys-stateful-swarms.git`
- **Subdirectory:** `packages/blackboard-mcp`
- **Pinned commit SHA:** `df4904836f9132288ecc110192798d59ab00f943`
- **Package:** `@iqidis/blackboard-mcp` (`package.json`: `0.2.4`, `package-lock.json` root version field: `0.2.0`, MCP `initialize` `serverInfo.version`: `0.2.0`)
- **License:** MIT (`Copyright (c) 2026 Devansh`) — verbatim upstream license preserved in [LICENSE.upstream.txt](LICENSE.upstream.txt).
- **No vendoring:** Upstream source code, `dist/`, `node_modules/`, and raw HTML export templates are **not** vendored in Nexus. The harness verifies `HEAD` matches the pinned commit, validates that `packages/blackboard-mcp` contains only regular blobs, and extracts those 29 committed files directly from the pinned commit tree via `git archive` (ignoring modified or untracked working-tree files) into a fresh temporary directory per run, deleting it in `finally`.

Machine-readable provenance metadata lives in [provenance.json](provenance.json).

## Requirements

- **Node.js 24.x** (verified with `v24.22.3`, npm `10.8.3`). The runner enforces major version `24`.
- **`git` and `tar`** (used to extract `packages/blackboard-mcp` from pinned `HEAD` via `git archive`).
- Local checkout of `irys-stateful-swarms` pinned at commit `df4904836f9132288ecc110192798d59ab00f943`, supplied explicitly via `--source-repo <source-repo>`.
- Populated npm cache (for `--offline` / `--prefer-offline`) or registry access for `npm ci --ignore-scripts`.

### Clone and Pin

```bash
git clone https://github.com/dl1683/irys-stateful-swarms.git <source-repo>
git -C <source-repo> checkout --detach df4904836f9132288ecc110192798d59ab00f943
```

Because the harness extracts `df4904836f9132288ecc110192798d59ab00f943:packages/blackboard-mcp` via `git archive` after checking `HEAD`, uncommitted edits or untracked files in `<source-repo>` are never copied into the temp build.

## Install Script Inspection

Verified against commit `df4904836f9132288ecc110192798d59ab00f943`:

- Root `package.json` scripts: `build`, `prepublishOnly`, `start`, `test`, `dev` — no `preinstall`, `install`, or `postinstall` scripts.
- `package-lock.json` (`lockfileVersion: 3`, 97 entries including root): `hasInstallScript` entries = `0`, inline `scripts` entries = `0`, missing `integrity` entries = `0`.
- Installed `node_modules` after `npm ci --ignore-scripts --prefer-offline --no-audit --no-fund` (96 packages added):
  - `preinstall` / `install` / `postinstall` scripts: `0`
  - Native `binding.gyp` files: `0`
  - Other non-install lifecycle keys (`prepare`, `prepublish`, `prepublishOnly`): `48` entries (not executed during `npm ci --ignore-scripts`).

The runner re-checks root `package.json`, `package-lock.json`, and installed `node_modules` on every execution and fails if any install script or `binding.gyp` appears.

## Usage

Verify the saved golden fixtures across 3 isolated stdio sessions (default):

```bash
node benchmarks/reference/irys-blackboard/run-reference.mjs \
  --source-repo <source-repo> \
  --repeat 3
```

Common flags:

- `--source-repo DIR` (**required**) — path to a local `irys-stateful-swarms` checkout at commit `df4904836f9132288ecc110192798d59ab00f943`.
- `--repeat N` — number of isolated stdio captures to run and compare byte-for-byte (default `3`).
- `--offline` — pass `--offline` instead of `--prefer-offline` to `npm ci --ignore-scripts`.
- `--update-fixtures` — regenerate files under `fixtures/` after confirming 3x determinism.
- `--skip-upstream-test` — skip the upstream `npm test` suite when iterating on the harness.
- `--keep-temp` — keep the temp build/test directory for debugging.

## What Is Captured

Each run starts a fresh `node dist/index.js` process with `cwd` and `CLAUDE_PROJECT_DIR` set to an isolated temp directory, `TZ=UTC`, and `BLACKBOARD_MCP_OUTPUT=json`, over newline-delimited JSON-RPC 2.0 stdio.

1. `fixtures/initialize.json` — MCP `initialize` response (`protocolVersion`, `capabilities`, `serverInfo`, `instructions`).
2. `fixtures/tools-list.json` — MCP `tools/list` response for all 14 tools and their exact `inputSchema` definitions.
3. `fixtures/workflow.json` — 19 sequential synthetic calls exercising all 14 tools:
   - `bb_list` (empty), `bb_create`, `bb_add_document` (auto-detected headings and explicit sections),
   - `bb_add_entries` (structured array and legacy JSON-string formats; `opens_questions`, `supports_entries`, `contradicts_entries`, `addresses_signals`, labels),
   - `bb_add_signal` (new critical signal and case-insensitive dedupe),
   - `bb_mark_read` (partial section mark and full document mark),
   - `bb_search`, `bb_convergence`, `bb_get_state`, `bb_synthesis`, `bb_iterate`,
   - `bb_snapshot`, `bb_list` (populated), `bb_diagram`, `bb_export`.
4. `fixtures/snapshot-artifact.json` — normalized JSON snapshot read from disk at the path returned by `bb_snapshot`.
5. `fixtures/export-artifact.json` — normalized path, HTML byte length, SHA-256 of the full normalized exported HTML (`141320` bytes, `4b83f123c17928cfc12b2366de40f7667d1937f44dd3fa0c9d65c7f0264b5df1`), structural checks, and normalized embedded `#bb-state` JSON (avoiding vendoring the upstream HTML/CSS/JS template).

## Normalization Rules

Volatile values are replaced identically across all outputs before comparison:

| Pattern | Replacement |
|---|---|
| Generated 8-hex `blackboard_id` | `<BB_ID>` |
| Isolated temp `CLAUDE_PROJECT_DIR` | `<PROJECT_DIR>` |
| ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS.sssZ`) | `<ISO_TIMESTAMP>` |
| Filename-safe UTC timestamp (`YYYY-MM-DDTHH-MM-SS-sssZ`) | `<FILE_TIMESTAMP>` |

## Observed Upstream Details

- `package.json` reports `0.2.4`, while `package-lock.json` root and MCP `serverInfo.version` report `0.2.0`.
- `bb_diagram` counts documents, entries, and signals (`11` nodes, `8` edges for this fixture), while `bb_export` counts entries and entry-to-entry edges only (`7` nodes, `2` edges).
- `bb_export` embeds document metadata without full document `text`.
