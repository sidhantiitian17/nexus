//! ADBLOCK-02: Brave-style filter patterns, Nexus-sized engine.
//!
//! Credit: Brave's adblock-rust / the EasyList filter syntax showed
//! the pattern shape (`||host^`, `@@` exceptions, `$third-party`,
//! `$script`, `$domain=`). No Brave/EasyList code or lists are used:
//! the parser, matcher and curated rules below are Nexus's own,
//! modified for a negligible-cost single binary (see ADBLOCK-01 in
//! docs/ADBLOCK.md for why the crate itself was rejected).
//!
//! What changed vs ADBLOCK-01 (Brave's blocking pattern in our own way,
//! without costing speed):
//! 1. Rules are written/parsed in Brave-style syntax, so coverage
//!    can grow safely: `@@` exceptions win over blocks (a wrong
//!    block can be carved out), `$third-party`/`$~third-party`
//!    distinguishes tracker-on-someone-else's-page from a site's
//!    own `/track/`, resource-type options (`$script,image`,
//!    `$~image`) and `$domain=` page restrictions scope a rule.
//!    Unknown options drop the rule (never invent a block);
//!    cosmetic rules (`##`) are ignored by design.
//! 2. Speed: the old matcher allocated a `format!` string per host
//!    rule per request; pure host rules now live in a hash set
//!    probed by host suffix (O(labels)), and the URL is split by
//!    hand instead of a full parse on the hot path.
//! 3. Every mode pauses every request (`cdp::answer_paused`), because
//!    the rule that a page may not send without a permission needs it
//!    (docs/BUNDLE.md). The matcher runs on those same pauses. The
//!    earlier way, a list of Fetch patterns that paused only likely
//!    ads, would have let sends through and is gone.
//!
//! NETWORK ONLY, deliberately no cosmetic filtering: a rule can
//! stop a request, it can never hide a DOM element, so discover
//! can never be lied to about a real control. Main-frame documents
//! are never blocked. Default ON; `NEXUS_ADBLOCK=off` opts out.
//! Extra user rules: `NEXUS_ADBLOCK_RULES` file, one Brave-style
//! rule per line, same syntax as the built-ins.

use std::collections::HashSet;
use std::hash::{BuildHasherDefault, Hasher};

/// FNV-1a: pure-host lookups are short strings on a hot path;
/// SipHash's DoS resistance buys nothing for our own rule set.
#[derive(Default)]
struct FnvHasher(u64);

impl Hasher for FnvHasher {
    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 {
            0xcbf29ce484222325
        } else {
            self.0
        };
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x100000001b3);
        }
        self.0 = h;
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

type FastSet<T> = HashSet<T, BuildHasherDefault<FnvHasher>>;
use std::sync::OnceLock;

/// Built-in rules, Brave-style syntax, Nexus-curated list.
/// Conservative: pure ad/tracker infrastructure, no dual-use CDNs
/// whose blocking breaks content (googletagmanager deliberately
/// absent). Generic path words are `$third-party`-scoped so a
/// site's own `/track/` or `/pixel/` keeps working.
const BUILTIN_RULES: &[&str] = &[
    // --- ad networks / exchanges ---
    "||doubleclick.net^",
    "||googlesyndication.com^",
    "||googleadservices.com^",
    "||adnxs.com^",
    "||adsrvr.org^",
    "||amazon-adsystem.com^",
    "||adservice.google.com^",
    "||adroll.com^",
    "||media.net^",
    "||propellerads.com^",
    "||popads.net^",
    "||popcash.net^",
    "||exoclick.com^",
    "||juicyads.com^",
    "||trafficjunky.net^",
    "||adcash.com^",
    "||hilltopads.com^",
    "||outbrain.com^",
    "||taboola.com^",
    "||criteo.com^",
    "||criteo.net^",
    "||pubmatic.com^",
    "||rubiconproject.com^",
    "||magnite.com^",
    "||openx.net^",
    "||smartadserver.com^",
    "||adform.net^",
    "||yieldmo.com^",
    "||sharethrough.com^",
    "||teads.tv^",
    "||gumgum.com^",
    "||triplelift.com^",
    "||indexww.com^",
    "||sovrn.com^",
    "||lijit.com^",
    "||districtm.io^",
    "||33across.com^",
    "||kargo.com^",
    "||nativo.com^",
    "||revcontent.com^",
    "||mgid.com^",
    "||adblade.com^",
    "||content.ad^",
    "||zergnet.com^",
    "||spotx.tv^",
    "||spotxchange.com^",
    "||telaria.com^",
    "||pulsepoint.com^",
    "||casalemedia.com^",
    "||contextweb.com^",
    "||advertising.com^",
    "||adtech.de^",
    "||zedo.com^",
    "||undertone.com^",
    "||turn.com^",
    "||fastclick.net^",
    "||valueclick.com^",
    "||serving-sys.com^",
    "||flashtalking.com^",
    "||sizmek.com^",
    "||bidswitch.net^",
    "||everesttech.net^",
    "||mathtag.com^",
    "||ads.yahoo.com^",
    "||gemini.yahoo.com^",
    // --- measurement / verification / data brokers ---
    "||moatads.com^",
    "||doubleverify.com^",
    "||adsafeprotected.com^",
    "||iasds01.com^",
    "||krxd.net^",
    "||bluekai.com^",
    "||demdex.net^",
    "||eyeota.net^",
    "||lotame.com^",
    "||crwdcntrl.net^",
    "||peer39.net^",
    "||rlcdn.com^",
    "||agkn.com^",
    "||exelator.com^",
    "||tribalfusion.com^",
    "||quantserve.com^",
    "||scorecardresearch.com^",
    "||comscore.com^",
    "||imrworldwide.com^",
    "||2o7.net^",
    "||omtrdc.net^",
    // --- analytics / session tracking ---
    "||google-analytics.com^",
    "||analytics.google.com^",
    "||googletagservices.com^",
    "||connect.facebook.net^",
    "||analytics.twitter.com^",
    "||ads.twitter.com^",
    "||ads.linkedin.com^",
    "||snap.licdn.com^",
    "||bat.bing.com^",
    "||clarity.ms^",
    "||hotjar.com^",
    "||mixpanel.com^",
    "||segment.io^",
    "||fullstory.com^",
    "||mouseflow.com^",
    "||crazyegg.com^",
    "||chartbeat.com^",
    "||parsely.com^",
    "||heapanalytics.com^",
    "||amplitude.com^",
    "||logrocket.com^",
    "||smartlook.com^",
    "||inspectlet.com^",
    "||luckyorange.com^",
    "||analytics.tiktok.com^",
    "||ads.tiktok.com^",
    "||sc-static.net^",
    "||tr.snapchat.com^",
    "||ads.pinterest.com^",
    "||ct.pinterest.com^",
    "||analytics.yahoo.com^",
    // --- ad-serving paths (any party: these exist to serve ads) ---
    "/ads/",
    "/adserver/",
    "/pagead/",
    "/adsbygoogle",
    "/doubleclick/",
    "/googlesyndication/",
    "/amazon-adsystem/",
    "/adnxs/",
    "/adclick",
    "/adtag",
    "/adx/",
    "/prebid",
    "/header-bidding",
    "/bidder/",
    "/adsense",
    "/adchoices",
    "/gtag/js",
    "/analytics.js",
    "/ga.js",
    "/fbevents.js",
    "/tr?id=",
    // --- generic tracker paths, third-party only ---
    "/track/$third-party",
    "/tracker/$third-party",
    "/pixel/$third-party",
    "/beacon/$third-party",
    "/collect?$third-party",
    "/sponsored/$third-party",
    // --- exceptions: never block these, whatever else matches ---
    "@@/ads.txt",
    "@@/app-ads.txt",
    "@@/.well-known/",
    // Facebook SDK powers social login; the pixel path above stays
    // blocked. Brave-style carve-out, functionality over purity.
    "@@||connect.facebook.net^/en_US/sdk.js",
];

#[derive(Debug, Clone, PartialEq)]
enum RuleKind {
    /// `||host^` optionally with a path prefix `||host/path`.
    Host { host: String, path: Option<String> },
    /// `/path` substring with `*` wildcard and `^` separator.
    Path { pattern: String },
    /// `|prefix` anchored at URL start, `*` wildcard.
    Anchored { pattern: String },
}

#[derive(Debug, Clone, PartialEq)]
struct Rule {
    exception: bool,
    kind: RuleKind,
    third_party: Option<bool>,
    /// (brave type name, negated)
    types: Vec<(String, bool)>,
    /// (page host suffix, negated) from $domain=
    domains: Vec<(String, bool)>,
}

impl Rule {
    fn is_pure_host(&self) -> bool {
        !self.exception
            && matches!(&self.kind, RuleKind::Host { path: None, .. })
            && self.third_party.is_none()
            && self.types.is_empty()
            && self.domains.is_empty()
    }
}

const KNOWN_TYPES: &[&str] = &[
    "script",
    "image",
    "stylesheet",
    "xmlhttprequest",
    "subdocument",
    "document",
    "media",
    "font",
    "websocket",
    "ping",
    "other",
    "object",
    "popup",
];

/// Parse one Brave-style rule line. `None` = comment, cosmetic
/// rule, or unsupported syntax/option (dropped, never guessed).
fn parse_rule(line: &str) -> Option<Rule> {
    let line = line.trim();
    if line.is_empty()
        || line.starts_with('!')
        || line.starts_with('#')
        || line.contains("##")
        || line.contains("#@#")
        || line.contains("#$#")
    {
        return None;
    }
    let (exception, rest) = match line.strip_prefix("@@") {
        Some(r) => (true, r),
        None => (false, line),
    };
    // Options after the last '$' that starts an option list. A '$'
    // inside a path pattern is rare; Brave treats the first '$'
    // followed by known option names as the delimiter. We require
    // the tail to parse fully as options, else the rule is dropped
    // only if it looks like options (contains '=' or a known name).
    let (body, opts) = match rest.rsplit_once('$') {
        Some((b, o)) if !b.is_empty() && looks_like_options(o) => (b, Some(o)),
        _ => (rest, None),
    };
    let mut rule = Rule {
        exception,
        kind: parse_body(body)?,
        third_party: None,
        types: Vec::new(),
        domains: Vec::new(),
    };
    if let Some(opts) = opts {
        for opt in opts.split(',') {
            let opt = opt.trim();
            if opt.is_empty() {
                continue;
            }
            let (negated, name) = match opt.strip_prefix('~') {
                Some(n) => (true, n),
                None => (false, opt),
            };
            match name {
                "third-party" | "3p" => rule.third_party = Some(!negated),
                "first-party" | "1p" => rule.third_party = Some(negated),
                _ if KNOWN_TYPES.contains(&name) => {
                    rule.types.push((name.to_string(), negated));
                }
                _ if name.starts_with("domain=") && !negated => {
                    for d in name["domain=".len()..].split('|') {
                        let d = d.trim();
                        let (dneg, dhost) = match d.strip_prefix('~') {
                            Some(h) => (true, h),
                            None => (false, d),
                        };
                        if dhost.is_empty() {
                            return None;
                        }
                        rule.domains.push((dhost.to_ascii_lowercase(), dneg));
                    }
                }
                // important / match-case / csp / redirect / removeparam
                // etc: unsupported -> drop the whole rule rather than
                // apply it with different meaning than its author wrote.
                _ => return None,
            }
        }
    }
    Some(rule)
}

fn looks_like_options(tail: &str) -> bool {
    // Option tails are comma lists of names, ~names, domain=a|b.
    !tail.is_empty()
        && tail.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '~' | ',' | '=' | '|' | '.' | '_')
        })
        && tail
            .split(',')
            .next()
            .map(|first| {
                let f = first.trim_start_matches('~');
                f == "third-party"
                    || f == "first-party"
                    || f == "3p"
                    || f == "1p"
                    || f.starts_with("domain=")
                    || KNOWN_TYPES.contains(&f)
                    || f == "important"
                    || f == "match-case"
            })
            .unwrap_or(false)
}

fn parse_body(body: &str) -> Option<RuleKind> {
    if let Some(rest) = body.strip_prefix("||") {
        // ||host^, ||host/path, ||host^/path, ||host*
        let rest = rest.to_ascii_lowercase();
        let (host, path) = match rest.find(['^', '/']) {
            Some(i) => {
                let (h, tail) = rest.split_at(i);
                let tail = tail.strip_prefix('^').unwrap_or(tail);
                let path = if tail.is_empty() {
                    None
                } else if tail.starts_with('/') {
                    Some(tail.to_string())
                } else {
                    return None;
                };
                (h.trim_end_matches('*').to_string(), path)
            }
            None => (rest.trim_end_matches('*').to_string(), None),
        };
        if host.is_empty() || host.contains(['*', ' ', ':']) {
            return None;
        }
        Some(RuleKind::Host { host, path })
    } else if let Some(rest) = body.strip_prefix('|') {
        if rest.is_empty() {
            return None;
        }
        Some(RuleKind::Anchored {
            pattern: rest.to_ascii_lowercase(),
        })
    } else if body.starts_with('/') || body.contains('*') || body.contains('^') {
        Some(RuleKind::Path {
            pattern: body.to_ascii_lowercase(),
        })
    } else {
        // Bare words are not rules in our subset.
        None
    }
}

struct Engine {
    /// Pure `||host^` block rules: suffix-probed hash set.
    pure_hosts: FastSet<String>,
    /// Block rules with conditions (path/options).
    conditional: Vec<Rule>,
    /// Exception rules; any match allows.
    exceptions: Vec<Rule>,
}

fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut rules: Vec<Rule> = BUILTIN_RULES.iter().filter_map(|l| parse_rule(l)).collect();
        if let Ok(file) = std::env::var("NEXUS_ADBLOCK_RULES") {
            if let Ok(text) = std::fs::read_to_string(&file) {
                rules.extend(text.lines().filter_map(parse_rule));
            }
        }
        let mut pure_hosts = FastSet::default();
        let mut conditional = Vec::new();
        let mut exceptions = Vec::new();
        for rule in rules {
            if rule.exception {
                exceptions.push(rule);
            } else {
                if rule.is_pure_host() {
                    if let RuleKind::Host { host, .. } = &rule.kind {
                        pure_hosts.insert(host.clone());
                    }
                } else {
                    conditional.push(rule);
                }
            }
        }
        Engine {
            pure_hosts,
            conditional,
            exceptions,
        }
    })
}

/// Adblock on unless explicitly opted out (`NEXUS_ADBLOCK=off|0|false`).
pub fn enabled() -> bool {
    match std::env::var("NEXUS_ADBLOCK") {
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "off" | "0" | "false" | "no"
        ),
        Err(_) => true,
    }
}

/// Request context for option-aware matching. `resource_type` is
/// the CDP type ("Script", "Image", ...); `page_host` is the host
/// of the page that issued the request (from Referer), used for
/// `$third-party` / `$domain=`. Unknown context never satisfies a
/// positive option — the rule simply does not apply.
pub struct RequestCtx<'a> {
    pub url: &'a str,
    pub is_main_document: bool,
    pub resource_type: Option<&'a str>,
    pub page_host: Option<&'a str>,
}

struct SplitUrl<'a> {
    host: std::borrow::Cow<'a, str>,
    /// path + optional ?query, lowercased only if needed
    path: std::borrow::Cow<'a, str>,
    full_lower: std::borrow::Cow<'a, str>,
}

/// Hand split for http(s)/ws(s) URLs; None for anything else
/// (data:, blob:, about:, unparseable — never blocked).
fn split_url(url: &str) -> Option<SplitUrl<'_>> {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(
        scheme.to_ascii_lowercase().as_str(),
        "http" | "https" | "ws" | "wss"
    ) {
        return None;
    }
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(v6) = hostport.strip_prefix('[') {
        v6.split(']').next().unwrap_or(v6)
    } else {
        hostport.split(':').next().unwrap_or(hostport)
    };
    if host.is_empty() {
        return None;
    }
    let tail = &rest[auth_end..];
    let path = if tail.starts_with('/') || tail.starts_with('?') {
        tail.split('#').next().unwrap_or(tail)
    } else {
        "/"
    };
    fn lower<'a>(s: &'a str) -> std::borrow::Cow<'a, str> {
        if s.bytes().any(|b| b.is_ascii_uppercase()) {
            std::borrow::Cow::Owned(s.to_ascii_lowercase())
        } else {
            std::borrow::Cow::Borrowed(s)
        }
    }
    Some(SplitUrl {
        host: lower(host),
        path: lower(path),
        full_lower: lower(url),
    })
}

fn host_matches(host: &str, rule_host: &str) -> bool {
    host == rule_host
        || (host.len() > rule_host.len()
            && host.ends_with(rule_host)
            && host.as_bytes()[host.len() - rule_host.len() - 1] == b'.')
}

fn same_site(host: &str, page_host: &str) -> bool {
    host_matches(host, page_host) || host_matches(page_host, host)
}

fn brave_type(cdp_type: &str, is_main_document: bool) -> &'static str {
    match cdp_type {
        "Script" => "script",
        "Image" => "image",
        "Stylesheet" => "stylesheet",
        "XMLHttpRequest" | "Fetch" => "xmlhttprequest",
        "Document" => {
            if is_main_document {
                "document"
            } else {
                "subdocument"
            }
        }
        "Media" => "media",
        "Font" => "font",
        "WebSocket" => "websocket",
        "Ping" => "ping",
        _ => "other",
    }
}

/// Glob match: `*` = any run, `^` = one separator char
/// (not [a-z0-9_\-.%]) or end-of-string. Everything else literal.
/// Iterative with backtracking on the last `*`.
fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_match_chars(&p, &t)
}

fn glob_match_chars(p: &[char], t: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (usize::MAX, 0usize);
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star_pi = pi;
            star_ti = ti;
            pi += 1;
        } else if pi < p.len()
            && (p[pi] == t[ti]
                || (p[pi] == '^'
                    && !(t[ti].is_ascii_alphanumeric() || matches!(t[ti], '_' | '-' | '.' | '%'))))
        {
            pi += 1;
            ti += 1;
        } else if star_pi != usize::MAX {
            pi = star_pi + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    // Trailing ^ matches end-of-string (separator-or-end), even
    // when only * wildcards follow it (glob_contains appends one).
    if pi < p.len() && p[pi] == '^' && p[pi + 1..].iter().all(|c| *c == '*') {
        return true;
    }
    pi == p.len()
}

/// Substring glob: pattern may match anywhere in text.
fn glob_contains(pattern: &str, text: &str) -> bool {
    if !pattern.contains(['*', '^']) {
        return text.contains(pattern);
    }
    // Prefilter on the longest literal chunk, then full glob on
    // candidate windows via a leading-* pattern.
    let longest = pattern
        .split(['*', '^'])
        .max_by_key(|c| c.len())
        .unwrap_or("");
    if !longest.is_empty() && !text.contains(longest) {
        return false;
    }
    glob_match(&format!("*{pattern}*"), text)
}

fn rule_matches(rule: &Rule, split: &SplitUrl, ctx: &RequestCtx) -> bool {
    // $domain= page restriction
    if !rule.domains.is_empty() {
        let page = ctx.page_host.map(|h| h.to_ascii_lowercase());
        let mut has_positive = false;
        let mut positive_hit = false;
        for (dhost, negated) in &rule.domains {
            let hit = page
                .as_deref()
                .map(|p| host_matches(p, dhost))
                .unwrap_or(false);
            if *negated {
                if hit {
                    return false;
                }
            } else {
                has_positive = true;
                positive_hit |= hit;
            }
        }
        if has_positive && !positive_hit {
            return false;
        }
    }
    // $third-party / $~third-party
    if let Some(want_third) = rule.third_party {
        let is_third = match ctx.page_host {
            Some(page) => !same_site(&split.host, &page.to_ascii_lowercase()),
            None => return false, // unknown party: option unsatisfied
        };
        if is_third != want_third {
            return false;
        }
    }
    // resource types
    if !rule.types.is_empty() {
        let actual = ctx
            .resource_type
            .map(|t| brave_type(t, ctx.is_main_document));
        let mut has_positive = false;
        let mut positive_hit = false;
        for (name, negated) in &rule.types {
            let hit = actual == Some(name.as_str());
            if *negated {
                if hit {
                    return false;
                }
            } else {
                has_positive = true;
                positive_hit |= hit;
            }
        }
        if has_positive && !positive_hit {
            return false;
        }
    }
    match &rule.kind {
        RuleKind::Host { host, path } => {
            host_matches(&split.host, host)
                && path
                    .as_ref()
                    .map(|p| glob_match(&format!("{p}*"), &split.path))
                    .unwrap_or(true)
        }
        RuleKind::Path { pattern } => glob_contains(pattern, &split.path),
        RuleKind::Anchored { pattern } => glob_match(&format!("{pattern}*"), &split.full_lower),
    }
}

/// Pure matcher with full context. Main documents and
/// non-network schemes are never blocked; exceptions win.
pub fn is_ad_request_ctx(ctx: &RequestCtx) -> bool {
    if ctx.is_main_document {
        return false;
    }
    let Some(split) = split_url(ctx.url) else {
        return false;
    };
    let eng = engine();
    if eng.exceptions.iter().any(|r| rule_matches(r, &split, ctx)) {
        return false;
    }
    // Pure host rules: probe every suffix of the host.
    let host: &str = &split.host;
    let mut suffix = host;
    loop {
        if eng.pure_hosts.contains(suffix) {
            return true;
        }
        match suffix.find('.') {
            Some(i) => suffix = &suffix[i + 1..],
            None => break,
        }
    }
    eng.conditional.iter().any(|r| rule_matches(r, &split, ctx))
}

/// Compat wrapper (ADBLOCK-01 signature): no type/page context,
/// so option-scoped rules do not apply through this path.
#[cfg(test)]
pub fn is_ad_request(url: &str, is_main_document: bool) -> bool {
    is_ad_request_ctx(&RequestCtx {
        url,
        is_main_document,
        resource_type: None,
        page_host: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx<'a>(url: &'a str, ty: Option<&'a str>, page: Option<&'a str>) -> RequestCtx<'a> {
        RequestCtx {
            url,
            is_main_document: false,
            resource_type: ty,
            page_host: page,
        }
    }

    #[test]
    fn host_suffix_rules_block_ads_not_lookalikes() {
        assert!(is_ad_request("https://ads.doubleclick.net/x.js", false));
        assert!(is_ad_request("https://doubleclick.net/x.js", false));
        assert!(is_ad_request(
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            false
        ));
        assert!(is_ad_request(
            "https://www.google-analytics.com/analytics.js",
            false
        ));
        assert!(!is_ad_request("https://notdoubleclick.net/x.js", false));
        assert!(!is_ad_request(
            "https://doubleclick.net.example.com/x.js",
            false
        ));
        assert!(!is_ad_request("https://example.com/app.js", false));
        // Expanded coverage (ADBLOCK-02 additions).
        assert!(is_ad_request("https://cdn.adroll.com/x.js", false));
        assert!(is_ad_request("https://api.amplitude.com/2/httpapi", false));
        assert!(is_ad_request(
            "https://analytics.tiktok.com/i18n/pixel",
            false
        ));
    }

    #[test]
    fn path_rules_block_ad_paths_not_content() {
        assert!(is_ad_request("http://127.0.0.1:9/ads/banner.js?i=1", false));
        assert!(is_ad_request("http://127.0.0.1:9/pagead/show.js", false));
        assert!(is_ad_request("http://127.0.0.1:9/adsbygoogle.js", false));
        assert!(is_ad_request("http://127.0.0.1:9/prebid/header.js", false));
        assert!(is_ad_request("http://127.0.0.1:9/adclick/go.js", false));
        assert!(!is_ad_request("http://127.0.0.1:9/static/app0.js", false));
        assert!(!is_ad_request(
            "https://example.com/reading/ads-history",
            false
        ));
        assert!(!is_ad_request("https://example.com/products/banner", false));
    }

    #[test]
    fn main_document_and_non_network_never_blocked() {
        assert!(!is_ad_request("https://doubleclick.net/landing", true));
        assert!(is_ad_request("https://doubleclick.net/iframe.html", false));
        assert!(!is_ad_request("data:image/gif;base64,R0lGOD", false));
        assert!(!is_ad_request("blob:https://example.com/1234", false));
        assert!(!is_ad_request("about:blank", false));
        assert!(!is_ad_request("::not a url::", false));
    }

    #[test]
    fn exceptions_win_over_blocks() {
        // Built-in carve-outs.
        assert!(!is_ad_request("https://example.com/ads.txt", false));
        assert!(!is_ad_request(
            "https://connect.facebook.net/en_US/sdk.js",
            false
        ));
        // ...but the pixel on the same host stays blocked.
        assert!(is_ad_request(
            "https://connect.facebook.net/en_US/fbevents.js",
            false
        ));
    }

    #[test]
    fn third_party_option_distinguishes_party() {
        // Third-party /track/ blocked, first-party passes,
        // unknown party does not satisfy the option.
        assert!(is_ad_request_ctx(&ctx(
            "http://localhost:9/track/pixel.gif",
            Some("Image"),
            Some("127.0.0.1")
        )));
        assert!(!is_ad_request_ctx(&ctx(
            "http://127.0.0.1:9/track/own.gif",
            Some("Image"),
            Some("127.0.0.1")
        )));
        assert!(!is_ad_request_ctx(&ctx(
            "http://localhost:9/track/pixel.gif",
            Some("Image"),
            None
        )));
        // Subdomain of the page host is first-party.
        assert!(!is_ad_request_ctx(&ctx(
            "https://static.example.com/track/x.gif",
            Some("Image"),
            Some("example.com")
        )));
    }

    #[test]
    fn parser_brave_syntax_and_drops() {
        let r = parse_rule("@@||example.com/ads/allowed.js").unwrap();
        assert!(r.exception);
        let r = parse_rule("||example.com/promo/$script").unwrap();
        assert_eq!(r.types, vec![("script".to_string(), false)]);
        let r = parse_rule("/track/$third-party").unwrap();
        assert_eq!(r.third_party, Some(true));
        let r = parse_rule("||a.com^$~third-party,~image,domain=x.com|~y.x.com").unwrap();
        assert_eq!(r.third_party, Some(false));
        assert_eq!(r.domains.len(), 2);
        // Cosmetic + comments + unsupported options dropped.
        assert!(parse_rule("example.com##.ad-banner").is_none());
        assert!(parse_rule("! comment").is_none());
        assert!(parse_rule("||a.com^$csp=script-src 'none'").is_none());
        assert!(parse_rule("||a.com^$important").is_none());
        assert!(parse_rule("bareword").is_none());
    }

    #[test]
    fn host_path_type_rule_matches() {
        let rule = parse_rule("||127.0.0.1/promo/$script").unwrap();
        let c = ctx(
            "http://127.0.0.1:9/promo/slot.js",
            Some("Script"),
            Some("127.0.0.1"),
        );
        let split = split_url(c.url).unwrap();
        assert!(rule_matches(&rule, &split, &c), "rule={rule:?}");
        let exc = parse_rule("@@||127.0.0.1/ads/allowed.js").unwrap();
        assert!(!rule_matches(&exc, &split, &c), "exc={exc:?}");
    }

    #[test]
    fn glob_wildcard_and_separator() {
        assert!(glob_contains("/ad/*/banner", "/ad/123/banner.js"));
        assert!(glob_contains("/ads^", "/ads/banner"));
        assert!(glob_contains("/ads^", "/ads"));
        assert!(!glob_contains("/ads^", "/adsx/banner"));
        assert!(!glob_contains("/ad/*/banner", "/ad/banner"));
    }

    #[test]
    #[ignore = "benchmark: run with --ignored --nocapture"]
    fn bench_matcher() {
        let urls = [
            "https://example.com/static/app.js",
            "https://ads.doubleclick.net/x.js",
            "https://cdn.example.com/track/pixel.gif",
            "https://news.example.com/article/123",
        ];
        let n = 200_000;
        let t0 = std::time::Instant::now();
        let mut hits = 0u64;
        for i in 0..n {
            let c = ctx(urls[i % urls.len()], Some("Script"), Some("example.com"));
            if is_ad_request_ctx(&c) {
                hits += 1;
            }
        }
        let el = t0.elapsed();
        println!(
            "matcher: {} checks in {:?} = {:.0} ns/check, hits={}",
            n,
            el,
            el.as_nanos() as f64 / n as f64,
            hits
        );
    }
}
