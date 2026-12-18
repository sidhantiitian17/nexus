# Third-party notices

## OpenCode Browse

Copyright (c) 2025 opencode. OpenCode Browse and its contributors provide
the Rust source assembler and browser helpers under the MIT License. See
[the complete notice](native/vendor/browse/LICENSE) and
[the imported file inventory](UPSTREAM.md). The earlier DocumentId adaptation
in native/src/ir.rs is covered by [the same license](native/notices/browse-MIT.txt).
Keep the copyright, permission and warranty notice in distributions.

## Playwright InjectedScript via Patchright

Copyright (c) Microsoft Corporation. Modifications copyright (c) Patchright
contributors. The copy in native/vendor/browse/js/injected-script.js retains
the Apache-2.0 header from Browse and identifies patchright-core 1.63.0.
Nexus has made no changes to that file.

- [Apache License, Version 2.0](native/notices/patchright/LICENSE)
- [Playwright NOTICE, including the Puppeteer attribution](native/notices/patchright/NOTICE)
- [Third-party information from patchright-core 1.63.0](native/notices/patchright/ThirdPartyNotices.txt)

The full upstream source checkout remains separate. The embedded script
contains the generated browser implementation. The npm server registry,
utility and WebP bundles and their dependencies are not embedded. The
Apache license text and Playwright NOTICE are from the local playwright-core
distribution. No trademarks or endorsements are implied.

## Distribution

Include this file, the Browse MIT text and the files under
native/notices with any release containing these helpers. Keep the headers
in source distributions. The research-only Browse executable, Rust driver
harness, npm and tokenizer tooling are separate builds and are excluded from
this runtime inventory. The Phase 4 import did not add a Cargo dependency.

## Phase 5 native dependencies

The Phase 5 draft adds ring for artifact hashes and authenticated encryption,
and zeroize for temporary secret buffers. See the locked versions in
native/Cargo.lock. Distribution notices include the full ring and BoringSSL
texts and nested license files in native/notices/ring-0.17.14, plus
native/notices/zeroize-1.9.1, native/notices/getrandom-0.2.17 and
native/notices/untrusted-0.9.0.
