// Nexus compatibility layer. No caller-supplied source enters a declaration.
#[path = "../vendor/browse/src/scripts.rs"]
#[allow(dead_code)]
// Vendored upstream file, pinned byte-exact by vendor/browse/SHA256SUMS;
// rustfmt must not reformat it or the checksum gate breaks.
#[rustfmt::skip]
mod upstream;
use std::sync::LazyLock;

pub static BOOT: LazyLock<String> = LazyLock::new(|| {
    format!(
    "function(){{if(!globalThis.__nxPage) Object.defineProperty(globalThis,'__nxPage',{{value:({}\n)}});return true;}}",
    upstream::helpers().trim().trim_end_matches(';')
)
});
pub static INSTALL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "function(){{return ({}).call(globalThis.__nxPage)}}",
        upstream::install_injected(1)
    )
});

pub const DISCOVER: &str = include_str!("browse-discover.js");
pub const PREPARE: &str = include_str!("browse-fill.js");
pub const UNIQUE:&str="function(selector){const nodes=document.querySelectorAll(selector);return nodes.length===1 ? nodes[0] : nodes.length;}";
