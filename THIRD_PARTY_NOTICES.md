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

## Onlook

`native/src/builder/guest.js` holds four small functions from
[Onlook](https://github.com/onlook-dev/onlook), commit
`82402817babd73d42ae4ad4e7f1184424c708bb6`: the margin and padding shading
(`spacingBands`, `hatchTile`, `paintSpacing`) and the reading of a React
component's name (`nameOf`). Copyright 2024 On Off, Inc., Apache License,
Version 2.0. They were changed: TypeScript to JavaScript, canvas zoom removed.

- [Apache License, Version 2.0](native/notices/onlook/LICENSE)

Onlook's NOTICE lists the third-party packages that it ships; none of those is
in the parts taken here. Its icons, name, logo, sounds and images are outside
its open-source licence (its ASSETS.md) and none was taken.

## Oxc

The builder reads JavaScript and TypeScript with the
[Oxc](https://github.com/oxc-project/oxc) parser crates 0.158 (MIT).

## Distribution

Include this file, the Browse MIT text and the files under
native/notices with any release containing these helpers. Keep the headers
in source distributions. The research-only Browse executable, Rust driver
harness, npm and tokenizer tooling are separate builds and are excluded from
this runtime inventory. The Browse and
Patchright helpers added no Cargo dependency; the builder added the Oxc parser
crates and what they need (43 crates: MIT, Apache-2.0 or Unicode-3.0).
