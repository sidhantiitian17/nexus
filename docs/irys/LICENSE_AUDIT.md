# License & Attribution Audit

All conclusions below are based on actual `LICENSE`/`NOTICE` files and manifest metadata inspected in the six trees. Legal review by a human maintainer is still required before any external release.

---

## 1. Repository License Matrix

| Repository | Commit SHA | Top-Level License | Notice / Third-Party Files | Manifest License Fields | Redistribution Status |
|---|---|---|---|---|---|
| `nexus` | `b7f1b6b9626c123dd88fbc8df9874ed68df435bb` | **Missing** (no root `LICENSE` or `NOTICE` file) | `THIRD_PARTY_NOTICES.md`, `ACKNOWLEDGMENTS.md`, `native/vendor/browse/LICENSE` (MIT, opencode 2025), `native/notices/browse-MIT.txt`, `native/notices/patchright/{LICENSE (Apache-2.0), NOTICE, ThirdPartyNotices.txt}` | `package.json`: `"license": "Apache-2.0"`; `native/Cargo.toml`: **omitted**; `bench/browse-driver/Cargo.toml`: `publish = false`, omitted | Fix gap before release: add root `LICENSE` (Apache-2.0) + `NOTICE`, and `license` field in `native/Cargo.toml`. |
| `irys-stateful-swarms` | `df4904836f9132288ecc110192798d59ab00f943` | `MIT` (`LICENSE`, Copyright 2026 Devansh) | `packages/blackboard-mcp/LICENSE` (`MIT`, Copyright 2026 Devansh) | `packages/blackboard-mcp/package.json`: `"MIT"`; `pyproject.toml`: **omitted** | Permissive (MIT). Retain copyright & license text if copying reference code. |
| `stateful-codex` | `4622dd39fa450914b14e3c16ee7638858d33e95b` | `Apache-2.0` (`LICENSE`, Copyright 2025 OpenAI) | `NOTICE` (OpenAI Codex 2025; Ratatui MIT); `codex-rs/vendor/bubblewrap/{COPYING,LICENSE}` (**LGPL-2.0**); `third_party/wezterm/LICENSE` (MIT); `third_party/voice/NOTICE.md`; sample skill licenses under `codex-rs/skills/src/assets/samples/*/LICENSE.txt` | Workspace-inherited `license.workspace = true` in inspected `codex-rs/*/Cargo.toml` | Apache-2.0 for first-party crates (requires license copy, modification notice, and `NOTICE` retention). **DO NOT COPY `codex-rs/vendor/bubblewrap/` (LGPL-2.0).** |
| `moonshot-fractal-embeddings` | `bab258f98c3d8c62376c35edd6a7ce3514ad54af` | `MIT` (`LICENSE`, Copyright 2026 AI Moonshots) | None | `requirements.txt` only (no license field) | Code is MIT. **Datasets (e.g., `ag_news`) & HuggingFace model weights are NOT covered by this MIT license** — do not redistribute weights or datasets without separate license audit. |
| `Latent-Space-Reasoning` | `a41fdc6320ffbe1df2185ad86203373992d7a4a0` | `MIT` (`LICENSE`, Copyright 2026 Devansh) | None | No manifest | Permissive (MIT). Retain copyright & permission notice for any adapted/ported code. |
| `ai-moonshots` | `38526c1759558f9fb331f509c6753e1d3fff2dce` | **None found** | None | No manifest | **Do not redistribute.** No license grant present in the repository. |

---

## 2. Vendored Assets Verified in Nexus

`native/vendor/browse/SHA256SUMS` was verified byte-for-byte (`sha256sum -c SHA256SUMS` → 6/6 `OK`):

- `LICENSE` (MIT, Copyright 2025 opencode) — `625f0f619133f89bbbb2abe37369613dfa1885eba1e50d02170deb62bb42cb6b`
- `src/scripts.rs` — `c13891767832a69ae3b76a9d232c6fbfdb284ea4d0b5cf898f52436613be9b0e`
- `js/capture.js` — `5ca00013d8dea8fe22113c2c0d7c86a75c3a1e1a2887db0838e088b184ab3e0b`
- `js/helpers.js` — `7e1501202e21f9f236cf897b20e39d0f04275acf9b6ad5894ca65cd4bb41090`
- `js/injected-script.js` (Playwright InjectedScript via Patchright 1.63.0, Apache-2.0) — `1dcc395160ba08374d275294b4df022fac05da5bfd403a395b69e0428ae31dc8`
- `js/naming.js` — `b80a4e7b2a055be4c94e61a54d11a879582ba63960a6095605d1e630fa4476cb`

As noted in `THIRD_PARTY_NOTICES.md`, distributions containing these helpers must retain `THIRD_PARTY_NOTICES.md`, `native/vendor/browse/LICENSE`, and `native/notices/**`.

---

## 3. Compliance Risks & Action Items

1. **Nexus missing root `LICENSE` / `NOTICE` and `native/Cargo.toml` license field** — clarify before public hackathon submission or external PRs.
2. **Copyleft boundary in `stateful-codex`** — `codex-rs/vendor/bubblewrap/` is **LGPL-2.0**. Never copy into Nexus. Keep `stateful-codex` limited to algorithmic adaptation (`ADAPT_ALGORITHM`) with Apache-2.0 attribution notes if any logic/structure is closely derived.
3. **Unlicensed `ai-moonshots`** — classify `DOCUMENT_ONLY`; do not copy text or redistribute `models/MODEL_DIRECTORY.md`.
4. **External datasets/weights in `moonshot-fractal-embeddings`** — `ag_news` and HF backbones (`Qwen/Qwen3-Embedding-0.6B`, `BAAI/bge-*`, `intfloat/e5-*`, `Alibaba-NLP/gte-*`, `nomic-ai/nomic-embed-*`) carry separate upstream licenses and `trust_remote_code=True` flags on GTE/Nomic. Never vendor weights or enable `trust_remote_code` unattended.
5. **No secrets / private profiles** — no API keys, `.env`, credentials, or browser profiles were found or copied in this audit.
6. **Per-file audit limitation** — `stateful-codex` (10,216 files), `irys-stateful-swarms` `examples/`/`demo/` (229 data files), and `moonshot-fractal-embeddings` `src/cti_*.py` (300 files) were not audited per-file for inline SPDX headers. Only root/package licenses and key vendored/third-party license files listed above were inspected.
