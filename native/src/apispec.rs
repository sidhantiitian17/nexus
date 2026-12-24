//! Website-to-API compiler: discover snapshot + recorded flow -> typed API
//! spec whose `replay` steps run through the existing parameterized replay.
//!
//! APISPEC-04 fail-closed guard (lane07 probe: 22/24 bypass cases compiled
//! under the old passthrough compiler). The compiler is now an allowlist
//! boundary, not a clone-and-rewrite pass:
//! - Unknown fields fail closed everywhere they can reach replay: top
//!   level, `discover`/snapshot, `observed`, param declarations, and a
//!   per-op step field allowlist. Runtime aliases (`selector`, `ref`,
//!   `attr`, `browse`, target objects) can therefore never smuggle an
//!   unverified target past compile; `target` must be a string ref/`#id`
//!   bound to the current page snapshot. `secretRef` on `fill` is allowed
//!   only as a literal vault id (mutually exclusive with `value`) and is
//!   declared in `spec.secrets`.
//! - One placeholder syntax: exact `{{name}}`. `${...}` (which the runtime
//!   substitutes but the old compiler never saw), spaced names, unclosed
//!   or stray braces are rejected in every replay-bound string. Snapshot
//!   evidence strings are not replay-bound and are not scanned, so a
//!   param mentioned only inside evidence counts as unused.
//! - Origin scope: every page declares its origin (`discover.url`, and
//!   `snapshot.url` per page transition); the spec emits `origins`.
//!   Spec/navigate URLs must have a literal http(s) scheme+authority in a
//!   declared origin — params may appear only in path/query/fragment, so
//!   scheme/host/userinfo/port can never be caller-chosen. Cloud metadata
//!   hosts (`169.254.169.254`, `metadata.google.internal`) are rejected.
//!   A navigate after target ops (or to another origin) makes the page
//!   UNKNOWN: target ops are rejected until a `discover`+snapshot
//!   re-anchors it, so verified targets can never misbind against a stale
//!   snapshot.
//! - Snapshot integrity: duplicate ref/id rejected (no silent overwrite
//!   of a disabled element), ids are CSS-escaped into selectors (an id
//!   like `result,body` becomes `#result\,body`, never a selector list),
//!   id-less elements are unbindable and targeting one fails closed,
//!   observed evidence requires recorded text (its fingerprint is the
//!   evidence) and keeps the APISPEC-03 verified-extract semantics.
//! - Extract mode is a literal `text|value|html`; `asserted` is set only
//!   by a later value assert (equals/contains/matches), not visible-only.
//!   Param type conflicts and declared-type downgrade of an inferred
//!   `secret` are rejected; a secret param may only be used as the exact
//!   fill value, never in a URL or other sink.
//!
//! `validate_params` re-checks a (possibly hand-edited) spec the same
//! way: declared origins required, step allowlist, placeholder syntax,
//! typed values, and every URL re-parsed after substitution with its
//! origin checked against the spec's declared origins.
//!
//! Honest limits: click/press can navigate (link, form submit) in ways
//! the compiler cannot see; the recorder contract is to insert a
//! `discover`+snapshot after any page transition (APISPEC-02). Evidence
//! is still caller-supplied attestation, not a recording-bound proof.
//!
//! APISPEC-05 spec/replay binding: `compile` emits `replaySha256`, the
//! SHA-256 of the canonical replay steps (each step recursively
//! key-sorted canonical JSON, one line per step). `nexus replay
//! <file> --spec <spec.json>` verifies before executing anything that
//! the spec's own steps and the replay file's steps both hash to that
//! value (and validates caller params when given), fail-closed. The
//! hash is integrity, not authenticity: it binds replay steps to the
//! spec as presented, but a same-UID attacker who can rewrite both
//! files can recompute it. Replay without `--spec` stays unbound
//! (opt-in binding, backward compat).
//!
//! APISPEC-06 whole-spec binding: APISPEC-05 left every non-step spec
//! field outside the hash, so widening `origins`, downgrading a param
//! type, flipping `required`, or editing `url`/`secrets`/`returns`
//! after compile still reported `specBound:true` (`validate_params`
//! only caught tampers that were inconsistent with the tampered spec
//! itself, and only when params were given). `compile` now also emits
//! `specSha256`: SHA-256 of the canonical JSON of the whole spec
//! object minus the two hash fields. Verify refuses a missing or
//! malformed `specSha256` (APISPEC-05 specs recompile), any unknown
//! top-level field, and any field tamper, before the step checks.
//! Same honest limit: integrity, not a signature.
//!
//! APISPEC-07 signed spec: `api-spec --gen-sign-key <path>` creates an
//! Ed25519 key (pkcs8 hex, 0600, no overwrite); `api-spec <input>
//! --sign-key <path>` adds `signerPubkey` + `signature` over the
//! domain-separated material `nexus-apispec-v1\n<specSha256>\n
//! <replaySha256>` (both signature fields excluded from `specSha256`,
//! like the hash fields). `replay --spec <spec> --spec-pubkey <64hex>`
//! pins the trust anchor out-of-band and fail-closes both ways:
//! pin+unsigned, signed+no-pin, signer != pin, and malformed/invalid
//! signature all refuse before any step executes. Unsigned + no pin
//! keeps the APISPEC-06 behaviour. Honest limits: the pin is only as
//! trustworthy as its out-of-band delivery, a compromised sign key
//! makes signatures worthless, and replay without `--spec` stays
//! unbound.
//!
//! APISPEC-08 spec expiry binding: a bound/signed spec never expired,
//! so a stale spec (old origins/params) replayed forever with no
//! bound way to limit its lifetime. `api-spec <input>
//! --spec-ttl-secs <positive int>` now sets optional top-level
//! `expiresAtUnix` (integer unix seconds > 0) to now+ttl BEFORE the
//! `specSha256` recompute and any signing, so expiry sits inside the
//! whole-spec hash and, when signed, inside the signature material
//! (extending it breaks hash, and signature under a pin). Verify
//! enforces it fail-closed before any step executes, unsigned specs
//! included: malformed (string/float/bool/<=0/null) refuses, and
//! now >= expiresAtUnix refuses as expired with a recompile hint.
//! Absent field = no expiry, so old specs keep working (opt-in).
//! Signing an already-expired (or malformed-expiry) spec refuses.
//! Honest limits: expiry is only as good as the local clock (skew
//! shifts the boundary), there is no revocation, and an unsigned
//! spec's expiry can be extended by a hash-recompute attacker --
//! authenticity only on the signed + pinned path.
//!
//! APISPEC-10 signed revocation list: expiry alone cannot cut off a
//! spec (or a compromised signer) before `expiresAtUnix`. `api-spec
//! --make-revocations <input.json> --sign-key <key>` emits a list
//! {version, signerPubkey, issuedAtUnix, expiresAtUnix,
//! revokedSpecSha256, revokedSignerPubkeys, signature} signed over
//! domain-separated canonical JSON. `replay --spec-revocations
//! <file>` (requires --spec and the --spec-pubkey pin, which must
//! equal the list signer) fail-closes before any step: unknown
//! fields, malformed/unsorted/duplicate entries, future-issued,
//! expired or over-long-lived (>90d) lists, wrong-key lists and
//! tampered lists all refuse, as does a list naming the spec's
//! `specSha256` or its signer. `--allow-unsigned` never waives a
//! revocation check. Honest limits: supplying the list is still the
//! operator's job (no list = no revocation check, evidence says so
//! by absence), freshness is bounded by the list expiry + local
//! clock, and a compromised key can sign a list that omits entries
//! -- revocation only helps when the list reaches the runner over a
//! trusted channel, like the pin itself.
//!
//! APISPEC-11: library-bound specs are for public distribution, so
//! the revocation list is no longer optional for them -- replaying
//! a `libraryBound:true` spec without `--spec-revocations` refuses
//! fail-closed before any step (a revoked library spec must not
//! keep running until its default 30-day expiry just because the
//! runner omitted the list). Non-library specs are unchanged: the
//! list stays optional and is enforced when supplied. Honest
//! limits: distributing a fresh list to runners is still the
//! operator's job, and there is no public revocation authority.
//!
//! APISPEC-12: a supplied list could still be up to 90 days old
//! (the TTL cap), so replaying a stale empty list hid any later
//! revocation until expiry. Library-bound replay now also
//! requires freshness: `now - issuedAtUnix <= 7 days` (exactly
//! 7 days passes, older refuses as stale even when unexpired),
//! checked after signature verification. Evidence carries
//! `revocationIssuedAtUnix` alongside the expiry. Non-library
//! replay is unchanged (a stale-but-unexpired list still works
//! there). Honest limits: operators must refresh the list at
//! least weekly for library specs, and freshness trusts the
//! local clock.
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

fn err(msg: &str) -> String {
    msg.to_string()
}

fn sha256_hex(text: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Canonical JSON: object keys recursively sorted, array order kept,
/// primitives via serde_json. Two steps that differ only in key order
/// canonicalize identically; any value/order-of-steps change differs.
pub(crate) fn canonical_json(v: &Value) -> String {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).expect("string key serializes"),
                        canonical_json(&map[*k])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        other => serde_json::to_string(other).expect("primitive serializes"),
    }
}

/// APISPEC-05 binding hash over replay steps: canonical JSON per step,
/// each line terminated by "\n", SHA-256 hex of the concatenation.
pub(crate) fn replay_sha256(steps: &[Value]) -> String {
    let mut material = String::new();
    for step in steps {
        material.push_str(&canonical_json(step));
        material.push('\n');
    }
    sha256_hex(&material)
}

/// Top-level fields a compiled spec may carry (APISPEC-06). Anything
/// else refuses: an unlisted field must not ride along unbound.
const SPEC_FIELDS: &[&str] = &[
    "version",
    "name",
    "url",
    "origins",
    "replaySha256",
    "specSha256",
    "signerPubkey",
    "signature",
    "expiresAtUnix",
    "libraryBound",
    "pages",
    "params",
    "returns",
    "unverifiedExtracts",
    "unverifiedReads",
    "secrets",
    "replay",
];

fn is_sha256_hex(h: &str) -> bool {
    h.len() == 64
        && h.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// APISPEC-06 whole-spec hash: canonical JSON of the spec object with
/// both hash fields removed, SHA-256 hex. Covers origins, params,
/// url, secrets, returns and replay steps alike. APISPEC-07: the two
/// signature fields are excluded too, so signing never changes the
/// hash it signs (no chicken-and-egg).
pub(crate) fn spec_sha256(spec: &Value) -> String {
    let mut body = spec.clone();
    if let Some(obj) = body.as_object_mut() {
        obj.remove("replaySha256");
        obj.remove("specSha256");
        obj.remove("signerPubkey");
        obj.remove("signature");
    }
    sha256_hex(&canonical_json(&body))
}

/// APISPEC-07/08 binding evidence returned by `verify_spec_binding`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpecBinding {
    pub replay_sha256: String,
    pub spec_sha256: String,
    /// Some(pubkey) only when a pinned signature verified.
    pub signer_pubkey: Option<String>,
    /// Some(expiresAtUnix) only when the spec carries an expiry
    /// (APISPEC-08); absent field means no expiry.
    pub expires_at_unix: Option<i64>,
    /// APISPEC-09: spec was compiled for the library
    /// (`libraryBound:true`, hash/signature-bound).
    pub library_bound: bool,
    /// APISPEC-09: explicit local-dev opt-out actually waived a
    /// signature/pin/expiry requirement for this replay.
    pub unsigned_dev: bool,
    /// APISPEC-10: a signed revocation list was supplied and checked.
    pub revocations_checked: bool,
    /// APISPEC-10: expiry of the checked revocation list.
    pub revocation_expires_at_unix: Option<i64>,
    /// APISPEC-12: issue time of the checked revocation list, so
    /// freshness (library-bound: age <= 7 days) is auditable.
    pub revocation_issued_at_unix: Option<i64>,
}

pub(crate) const LIBRARY_DEFAULT_TTL_SECS: i64 = 30 * 24 * 60 * 60;
/// APISPEC-13: maximum remaining lifetime of a library-bound
/// spec at compile and at verify (90 days, aligned with
/// `REVOCATION_MAX_TTL_SECS`). Without a cap, `--library` plus an
/// explicit century `--spec-ttl-secs` (or a hand-crafted signed
/// far-future `expiresAtUnix`) would run for a century behind a
/// fresh revocation list, defeating the 30-day library default.
pub(crate) const LIBRARY_MAX_REMAINING_TTL_SECS: i64 = 90 * 24 * 60 * 60;

/// APISPEC-09: stamp `libraryBound:true` and recompute
/// `specSha256`, before TTL/signing so both bind the marker.
/// Refuses an already-signed spec (marker after signing would
/// break the signature) and a malformed existing marker.
pub(crate) fn mark_library_bound(spec: &mut Value) -> Result<(), String> {
    match spec.get("libraryBound") {
        None | Some(Value::Bool(false)) => {}
        Some(Value::Bool(true)) => return Ok(()),
        Some(_) => return Err(err("spec.libraryBound malformed (must be boolean)")),
    }
    if spec.get("signature").is_some() || spec.get("signerPubkey").is_some() {
        return Err(err(
            "refusing to mark libraryBound on an already-signed spec (mark before signing)",
        ));
    }
    spec["libraryBound"] = json!(true);
    let hash = spec_sha256(spec);
    spec["specSha256"] = json!(hash);
    Ok(())
}

fn check_library_bound(spec: &Value) -> Result<bool, String> {
    match spec.get("libraryBound") {
        None => Ok(false),
        Some(Value::Bool(v)) => Ok(*v),
        Some(_) => Err(err("spec.libraryBound malformed (must be boolean)")),
    }
}

/// Current unix time in whole seconds (APISPEC-08 expiry clock).
/// A pre-1970 clock reads as 0, which can only make expiry stricter
/// for malformed values, never extend a spec.
pub(crate) fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// APISPEC-08: parse + enforce the optional `expiresAtUnix` field
/// against an injected `now` (unit tests never depend on the wall
/// clock). Absent = Ok(None) (no expiry, old specs unchanged).
/// Present but not a positive integer (string/float/bool/null/<=0,
/// or beyond i64) refuses; now >= expiry refuses as expired, so the
/// boundary second itself is already dead. The field is inside
/// `specSha256` (never excluded), so this runs after the hash check:
/// an expiry edited without recomputing the hash has already
/// refused as a spec tamper.
fn check_spec_expiry(spec: &Value, now: i64) -> Result<Option<i64>, String> {
    let Some(raw) = spec.get("expiresAtUnix") else {
        return Ok(None);
    };
    let expires = raw.as_i64().filter(|v| *v > 0).ok_or_else(|| {
        err(
            "spec.expiresAtUnix malformed (must be a positive integer              unix seconds; recompile with `nexus api-spec --spec-ttl-secs <secs>`)",
        )
    })?;
    if now >= expires {
        return Err(format!(
            "spec expired at expiresAtUnix={expires} (now={now};              refusing: recompile with `nexus api-spec --spec-ttl-secs <secs>`)"
        ));
    }
    Ok(Some(expires))
}

/// APISPEC-08: stamp a freshly compiled spec with
/// `expiresAtUnix = now + ttl_secs` and recompute `specSha256`, so
/// expiry is hash-bound (and signature-bound when the caller signs
/// afterwards). Refuses a non-positive ttl, an overflowing expiry,
/// a spec that already carries an expiry, and an already-signed
/// spec (stamping after signing would silently break the signature
/// the signer vouched for). Returns the expiry.
pub(crate) fn apply_spec_ttl(spec: &mut Value, ttl_secs: i64, now: i64) -> Result<i64, String> {
    if ttl_secs <= 0 {
        return Err(err("--spec-ttl-secs must be a positive integer"));
    }
    // APISPEC-13: a library-bound spec may not be compiled with a
    // ttl beyond the 90-day remaining-lifetime cap; catch the
    // mistake at compile time. Non-library ttl is unchanged
    // (explicit local-dev choice). Verify enforces the same cap
    // on remaining lifetime, so hand-crafted specs cannot dodge it.
    if spec.get("libraryBound") == Some(&Value::Bool(true))
        && ttl_secs > LIBRARY_MAX_REMAINING_TTL_SECS
    {
        return Err(format!(
            "library-bound spec --spec-ttl-secs {ttl_secs} exceeds 90 din              (7776000s) cap (refusing: recompile with              `nexus api-spec --library --spec-ttl-secs <=7776000`)"
        ));
    }
    if spec.get("expiresAtUnix").is_some() {
        return Err(err(
            "spec already carries expiresAtUnix (refusing to restamp)",
        ));
    }
    if spec.get("signature").is_some() || spec.get("signerPubkey").is_some() {
        return Err(err(
            "refusing to stamp expiry on an already-signed spec              (stamp before signing)",
        ));
    }
    let expires = now
        .checked_add(ttl_secs)
        .filter(|v| *v > 0)
        .ok_or_else(|| err("--spec-ttl-secs expiry overflows unix seconds"))?;
    spec["expiresAtUnix"] = json!(expires);
    let hash = spec_sha256(spec);
    spec["specSha256"] = json!(hash);
    Ok(expires)
}

fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn hex_encode(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// Domain-separated signature material (APISPEC-07). Signing the two
/// hashes binds every spec field (via specSha256) and every replay
/// step (via replaySha256) without re-canonicalizing at verify time.
fn signature_material(spec_sha256: &str, replay_sha256: &str) -> String {
    format!("nexus-apispec-v1\n{spec_sha256}\n{replay_sha256}")
}

/// Generate a fresh Ed25519 sign key: (pkcs8 hex for the 0600 key
/// file, signerPubkey hex). The private half is never printed.
pub(crate) fn generate_sign_key() -> Result<(String, String), String> {
    use ring::signature::KeyPair;
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng)
        .map_err(|_| err("sign key generation failed"))?;
    let pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|_| err("sign key generation failed"))?;
    Ok((
        hex_encode(pkcs8.as_ref()),
        hex_encode(pair.public_key().as_ref()),
    ))
}

/// Sign a compiled spec in place with a pkcs8-hex Ed25519 key; returns
/// the signerPubkey. Refuses a malformed key and a spec whose stored
/// hashes do not match its contents (never sign a stale/tampered
/// spec). `specSha256` excludes the signature fields, so it is
/// unchanged by signing.
pub(crate) fn sign_spec(spec: &mut Value, pkcs8_hex: &str) -> Result<String, String> {
    sign_spec_at(spec, pkcs8_hex, now_unix())
}

/// `sign_spec` against an injected `now` (APISPEC-08 tests). An
/// already-expired or malformed-expiry spec is never signed:
/// signing it would vouch for a spec verify must refuse anyway.
pub(crate) fn sign_spec_at(spec: &mut Value, pkcs8_hex: &str, now: i64) -> Result<String, String> {
    use ring::signature::KeyPair;
    let raw = hex_decode(pkcs8_hex.trim())
        .ok_or_else(|| err("sign key is malformed (expected pkcs8 hex)"))?;
    let pair = ring::signature::Ed25519KeyPair::from_pkcs8(&raw)
        .map_err(|_| err("sign key is malformed (expected pkcs8 hex)"))?;
    let declared_spec = spec
        .get("specSha256")
        .and_then(Value::as_str)
        .filter(|h| is_sha256_hex(h))
        .ok_or_else(|| err("spec.specSha256 missing or invalid (recompile first)"))?
        .to_string();
    let declared_replay = spec
        .get("replaySha256")
        .and_then(Value::as_str)
        .filter(|h| is_sha256_hex(h))
        .ok_or_else(|| err("spec.replaySha256 missing or invalid (recompile first)"))?
        .to_string();
    if spec_sha256(spec) != declared_spec {
        return Err(err(
            "refusing to sign: spec fields do not match spec.specSha256",
        ));
    }
    let steps = spec
        .get("replay")
        .and_then(Value::as_array)
        .ok_or_else(|| err("spec.replay array required (recompile first)"))?;
    if replay_sha256(steps) != declared_replay {
        return Err(err(
            "refusing to sign: spec replay steps do not match spec.replaySha256",
        ));
    }
    check_spec_expiry(spec, now).map_err(|e| format!("refusing to sign: {e}"))?;
    let material = signature_material(&declared_spec, &declared_replay);
    let pubkey = hex_encode(pair.public_key().as_ref());
    spec["signerPubkey"] = json!(pubkey);
    spec["signature"] = json!(hex_encode(pair.sign(material.as_bytes()).as_ref()));
    Ok(pubkey)
}

/// APISPEC-07 signature gate, run inside `verify_spec_binding` after
/// the hash checks. Fail-closed both ways: a pin with an unsigned
/// spec refuses, a signed spec without a pin refuses (a signature
/// with no trust anchor proves nothing), signer != pin refuses, and
/// malformed/invalid signature material refuses. Returns the signer
/// pubkey when a pinned signature verified.
fn verify_spec_signature(
    spec: &Value,
    declared_spec: &str,
    declared_replay: &str,
    pin: Option<&str>,
) -> Result<Option<String>, String> {
    if let Some(pin) = pin {
        if !is_lower_hex(pin, 64) {
            return Err(err(
                "--spec-pubkey must be 64 lowercase hex chars (Ed25519 public key)",
            ));
        }
    }
    let signer = spec.get("signerPubkey");
    let signature = spec.get("signature");
    if signer.is_none() && signature.is_none() {
        if pin.is_some() {
            return Err(err(
                "spec is unsigned but --spec-pubkey pin given (refusing: \
                 pinned replay requires a signed spec)",
            ));
        }
        return Ok(None);
    }
    let Some(pin) = pin else {
        return Err(err(
            "spec is signed but no --spec-pubkey pin given (refusing: \
             signature without a pinned trust anchor proves nothing)",
        ));
    };
    let signer = signer
        .and_then(Value::as_str)
        .filter(|s| is_lower_hex(s, 64))
        .ok_or_else(|| err("spec.signerPubkey missing or malformed (64 lowercase hex)"))?;
    if signer != pin {
        return Err(err(
            "spec.signerPubkey does not match --spec-pubkey pin (refusing)",
        ));
    }
    let signature = signature
        .and_then(Value::as_str)
        .filter(|s| is_lower_hex(s, 128))
        .ok_or_else(|| err("spec.signature missing or malformed (128 lowercase hex)"))?;
    let (Some(pubkey_bytes), Some(sig_bytes)) = (hex_decode(signer), hex_decode(signature)) else {
        return Err(err("spec signature material is malformed"));
    };
    let material = signature_material(declared_spec, declared_replay);
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &pubkey_bytes)
        .verify(material.as_bytes(), &sig_bytes)
        .map_err(|_| {
            err("spec signature verification failed (spec/replay tampered \
                 after signing, hashes recomputed, or wrong key; refusing)")
        })?;
    Ok(Some(signer.to_string()))
}

/// APISPEC-10: maximum revocation-list lifetime. A list that never
/// expires could be replayed forever to hide a later revocation.
pub(crate) const REVOCATION_MAX_TTL_SECS: i64 = 90 * 24 * 60 * 60;
/// APISPEC-12: library-bound replay accepts a revocation list at
/// most this old (7 days); older is stale even if unexpired.
pub(crate) const REVOCATION_LIBRARY_MAX_AGE_SECS: i64 = 7 * 24 * 60 * 60;
const REVOCATION_MAX_ENTRIES: usize = 10_000;
const REVOCATION_FIELDS: &[&str] = &[
    "version",
    "signerPubkey",
    "issuedAtUnix",
    "expiresAtUnix",
    "revokedSpecSha256",
    "revokedSignerPubkeys",
    "signature",
];

fn revocation_material(list: &Value) -> String {
    let mut body = list.clone();
    if let Some(obj) = body.as_object_mut() {
        obj.remove("signature");
    }
    format!(
        "nexus-apispec-revocations-v1\n{}",
        sha256_hex(&canonical_json(&body))
    )
}

fn parse_revocation_entries(raw: Option<&Value>, field: &str) -> Result<Vec<String>, String> {
    let items = raw
        .and_then(Value::as_array)
        .ok_or_else(|| err(&format!("revocation list {field} must be an array")))?;
    if items.len() > REVOCATION_MAX_ENTRIES {
        return Err(err(&format!(
            "revocation list {field} has too many entries (max {REVOCATION_MAX_ENTRIES})"
        )));
    }
    let mut out: Vec<String> = Vec::with_capacity(items.len());
    for item in items {
        let v = item
            .as_str()
            .filter(|h| is_lower_hex(h, 64))
            .ok_or_else(|| {
                err(&format!(
                    "revocation list {field} entries must be 64 lowercase hex"
                ))
            })?;
        out.push(v.to_string());
    }
    let mut sorted = out.clone();
    sorted.sort();
    sorted.dedup();
    if sorted != out {
        return Err(err(&format!(
            "revocation list {field} must be sorted with no duplicates"
        )));
    }
    Ok(out)
}

/// APISPEC-10: build + sign a revocation list from operator input
/// {revokedSpecSha256, revokedSignerPubkeys, ttlSecs}. Strict:
/// unknown input fields, malformed/duplicate entries and a ttl
/// outside 1..=90d all refuse. Entries are sorted for canonical
/// signing. Returns the signed list value.
pub(crate) fn create_revocation_list(
    input: &Value,
    pkcs8_hex: &str,
    now: i64,
) -> Result<Value, String> {
    use ring::signature::KeyPair;
    let obj = input
        .as_object()
        .ok_or_else(|| err("revocations input must be a JSON object"))?;
    for k in obj.keys() {
        if !["revokedSpecSha256", "revokedSignerPubkeys", "ttlSecs"].contains(&k.as_str()) {
            return Err(err(&format!("unknown field in revocations input: {k}")));
        }
    }
    let ttl = obj
        .get("ttlSecs")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0 && *v <= REVOCATION_MAX_TTL_SECS)
        .ok_or_else(|| err("revocations input ttlSecs must be a positive integer (max 90 days)"))?;
    let mut specs = parse_revocation_entries(obj.get("revokedSpecSha256"), "revokedSpecSha256")
        .or_else(|_| -> Result<Vec<String>, String> {
            // Operator input may be unsorted; duplicates still refuse.
            let items = obj
                .get("revokedSpecSha256")
                .and_then(Value::as_array)
                .ok_or_else(|| err("revocations input revokedSpecSha256 must be an array"))?;
            let mut v: Vec<String> = Vec::new();
            for item in items {
                let h = item
                    .as_str()
                    .filter(|h| is_lower_hex(h, 64))
                    .ok_or_else(|| {
                        err("revocations input revokedSpecSha256 entries must be 64 lowercase hex")
                    })?;
                if v.iter().any(|x| x == h) {
                    return Err(err("revocations input revokedSpecSha256 has duplicates"));
                }
                v.push(h.to_string());
            }
            if v.len() > REVOCATION_MAX_ENTRIES {
                return Err(err(
                    "revocations input revokedSpecSha256 has too many entries",
                ));
            }
            v.sort();
            Ok(v)
        })?;
    specs.sort();
    let mut signers = parse_revocation_entries(
        obj.get("revokedSignerPubkeys"),
        "revokedSignerPubkeys",
    )
    .or_else(|_| -> Result<Vec<String>, String> {
        let items = obj
            .get("revokedSignerPubkeys")
            .and_then(Value::as_array)
            .ok_or_else(|| err("revocations input revokedSignerPubkeys must be an array"))?;
        let mut v: Vec<String> = Vec::new();
        for item in items {
            let h = item
                .as_str()
                .filter(|h| is_lower_hex(h, 64))
                .ok_or_else(|| {
                    err("revocations input revokedSignerPubkeys entries must be 64 lowercase hex")
                })?;
            if v.iter().any(|x| x == h) {
                return Err(err("revocations input revokedSignerPubkeys has duplicates"));
            }
            v.push(h.to_string());
        }
        if v.len() > REVOCATION_MAX_ENTRIES {
            return Err(err(
                "revocations input revokedSignerPubkeys has too many entries",
            ));
        }
        v.sort();
        Ok(v)
    })?;
    signers.sort();
    let raw = hex_decode(pkcs8_hex.trim())
        .ok_or_else(|| err("sign key is malformed (expected pkcs8 hex)"))?;
    let pair = ring::signature::Ed25519KeyPair::from_pkcs8(&raw)
        .map_err(|_| err("sign key is malformed (expected pkcs8 hex)"))?;
    let expires = now
        .checked_add(ttl)
        .filter(|v| *v > 0)
        .ok_or_else(|| err("revocation list expiry overflows unix seconds"))?;
    let mut list = json!({
        "version": 1,
        "signerPubkey": hex_encode(pair.public_key().as_ref()),
        "issuedAtUnix": now,
        "expiresAtUnix": expires,
        "revokedSpecSha256": specs,
        "revokedSignerPubkeys": signers,
    });
    let material = revocation_material(&list);
    list["signature"] = json!(hex_encode(pair.sign(material.as_bytes()).as_ref()));
    Ok(list)
}

/// APISPEC-10: verify a supplied revocation list and refuse when it
/// names this spec or its signer. The list signer must equal the
/// `--spec-pubkey` pin (no pin = no trust anchor = refuse); the
/// list must be fresh (issued <= now < expires, lifetime <= 90d)
/// and signature-valid. Returns (issued, expiry) as evidence.
/// APISPEC-12: `require_fresh` (library-bound replay) additionally
/// refuses a list issued more than 7 days ago, even when its
/// expiry is still future -- a stale empty list must not hide a
/// later revocation. Age exactly 7 days passes. Non-library
/// replay keeps the old rules (no freshness bound).
fn check_spec_not_revoked(
    list: &Value,
    spec_sha256: &str,
    signer_pubkey: Option<&str>,
    pin: Option<&str>,
    now: i64,
    require_fresh: bool,
) -> Result<(i64, i64), String> {
    let obj = list
        .as_object()
        .ok_or_else(|| err("revocation list must be a JSON object (refusing)"))?;
    for k in obj.keys() {
        if !REVOCATION_FIELDS.contains(&k.as_str()) {
            return Err(err(&format!(
                "revocation list has unknown field: {k} (refusing)"
            )));
        }
    }
    if list.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(err("revocation list version must be 1 (refusing)"));
    }
    let Some(pin) = pin else {
        return Err(err(
            "revocation list given but no --spec-pubkey pin (refusing:              revocation list has no pinned trust anchor)",
        ));
    };
    if !is_lower_hex(pin, 64) {
        return Err(err(
            "--spec-pubkey must be 64 lowercase hex chars (Ed25519 public key)",
        ));
    }
    let signer = list
        .get("signerPubkey")
        .and_then(Value::as_str)
        .filter(|s| is_lower_hex(s, 64))
        .ok_or_else(|| err("revocation list signerPubkey missing or malformed (refusing)"))?;
    if signer != pin {
        return Err(err(
            "revocation list signer does not match --spec-pubkey pin (refusing)",
        ));
    }
    let issued = list
        .get("issuedAtUnix")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0)
        .ok_or_else(|| err("revocation list issuedAtUnix malformed (refusing)"))?;
    let expires = list
        .get("expiresAtUnix")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0)
        .ok_or_else(|| err("revocation list expiresAtUnix malformed (refusing)"))?;
    if issued > now {
        return Err(err(
            "revocation list issued in the future (refusing: check clock / list freshness)",
        ));
    }
    if now >= expires {
        return Err(err(
            "revocation list expired (refusing: fetch a fresh signed revocation list)",
        ));
    }
    if expires - issued > REVOCATION_MAX_TTL_SECS {
        return Err(err("revocation list lifetime exceeds 90 days (refusing)"));
    }
    let revoked_specs =
        parse_revocation_entries(list.get("revokedSpecSha256"), "revokedSpecSha256")?;
    let revoked_signers =
        parse_revocation_entries(list.get("revokedSignerPubkeys"), "revokedSignerPubkeys")?;
    let signature = list
        .get("signature")
        .and_then(Value::as_str)
        .filter(|s| is_lower_hex(s, 128))
        .ok_or_else(|| err("revocation list signature missing or malformed (refusing)"))?;
    let (Some(pubkey_bytes), Some(sig_bytes)) = (hex_decode(signer), hex_decode(signature)) else {
        return Err(err(
            "revocation list signature material is malformed (refusing)",
        ));
    };
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &pubkey_bytes)
        .verify(revocation_material(list).as_bytes(), &sig_bytes)
        .map_err(|_| {
            err("revocation list signature verification failed (list tampered or wrong key; refusing)")
        })?;
    // APISPEC-12: freshness after signature verification, so only
    // an authentic list can refuse as stale; before the revoked
    // checks, so a stale list never clears a library spec.
    if require_fresh && now - issued > REVOCATION_LIBRARY_MAX_AGE_SECS {
        return Err(err(
            "revocation list stale for library-bound spec: issuedAtUnix is more than 7 days old (refusing: fetch a fresh signed revocation list issued within 7 din)",
        ));
    }
    if revoked_specs.iter().any(|h| h == spec_sha256) {
        return Err(err(
            "spec revoked: specSha256 is on the signed revocation list (refusing)",
        ));
    }
    if revoked_signers.iter().any(|h| h == pin)
        || signer_pubkey.is_some_and(|s| revoked_signers.iter().any(|h| h == s))
    {
        return Err(err(
            "spec signer revoked: signerPubkey is on the signed revocation list (refusing)",
        ));
    }
    Ok((issued, expires))
}

/// Verify a replay file's steps are bound to a compiled spec, before
/// any step executes (fail-closed). Checks, in order: the spec is an
/// object with only known top-level fields and well-formed
/// `replaySha256` + `specSha256` (old specs refuse with a recompile
/// hint), the whole spec hashes to `specSha256` (any field tamper:
/// origins/params/url/secrets/...), the spec's own `replay` steps
/// hash to `replaySha256`, the replay file's steps hash to it
/// (wrong/tampered replay file, even one extra or changed step), and
/// — when caller params are given — typed/origin param validation
/// against the spec. APISPEC-07: `pin` is the optional
/// `--spec-pubkey` trust anchor; the signature gate
/// (`verify_spec_signature`) runs after the hash checks and
/// fail-closes pin/signature mismatches both ways. Returns the
/// binding evidence (both hashes + verified signer, if any).
#[cfg(test)]
pub(crate) fn verify_spec_binding(
    spec: &Value,
    replay_steps: &[Value],
    params: Option<&Value>,
    pin: Option<&str>,
) -> Result<SpecBinding, String> {
    verify_spec_binding_policy_at(spec, replay_steps, params, pin, false, now_unix(), None)
}

/// APISPEC-10: default policy plus a signed revocation list check.
pub(crate) fn verify_spec_binding_with_revocations(
    spec: &Value,
    replay_steps: &[Value],
    params: Option<&Value>,
    pin: Option<&str>,
    revocations: Option<&Value>,
) -> Result<SpecBinding, String> {
    verify_spec_binding_policy_at(
        spec,
        replay_steps,
        params,
        pin,
        false,
        now_unix(),
        revocations,
    )
}

/// APISPEC-10: local-dev opt-out plus revocation check. The opt-out
/// waives signature/pin/expiry requirements for a non-library spec;
/// it never waives a supplied revocation list.
pub(crate) fn verify_spec_binding_allow_unsigned_dev_with_revocations(
    spec: &Value,
    replay_steps: &[Value],
    params: Option<&Value>,
    pin: Option<&str>,
    revocations: Option<&Value>,
) -> Result<SpecBinding, String> {
    verify_spec_binding_policy_at(
        spec,
        replay_steps,
        params,
        pin,
        true,
        now_unix(),
        revocations,
    )
}

/// APISPEC-09 explicit local-dev opt-out (`--allow-unsigned`):
/// signature/pin/expiry requirements may be waived for a
/// non-library spec; the returned evidence flags `unsigned_dev`
/// when a requirement was actually waived. A library-bound spec
/// refuses this path outright.
#[cfg(test)]
pub(crate) fn verify_spec_binding_allow_unsigned_dev(
    spec: &Value,
    replay_steps: &[Value],
    params: Option<&Value>,
    pin: Option<&str>,
) -> Result<SpecBinding, String> {
    verify_spec_binding_policy_at(spec, replay_steps, params, pin, true, now_unix(), None)
}

/// `verify_spec_binding` against an injected `now` (APISPEC-08:
/// expiry tests never depend on the wall clock).
#[cfg(test)]
pub(crate) fn verify_spec_binding_at(
    spec: &Value,
    replay_steps: &[Value],
    params: Option<&Value>,
    pin: Option<&str>,
    now: i64,
) -> Result<SpecBinding, String> {
    verify_spec_binding_policy_at(spec, replay_steps, params, pin, false, now, None)
}

#[cfg(test)]
pub(crate) fn verify_spec_binding_allow_unsigned_dev_at(
    spec: &Value,
    replay_steps: &[Value],
    params: Option<&Value>,
    pin: Option<&str>,
    now: i64,
) -> Result<SpecBinding, String> {
    verify_spec_binding_policy_at(spec, replay_steps, params, pin, true, now, None)
}

fn verify_spec_binding_policy_at(
    spec: &Value,
    replay_steps: &[Value],
    params: Option<&Value>,
    pin: Option<&str>,
    allow_unsigned_dev: bool,
    now: i64,
    revocations: Option<&Value>,
) -> Result<SpecBinding, String> {
    let spec_obj = spec
        .as_object()
        .ok_or_else(|| err("spec must be a JSON object (recompile with `nexus api-spec`)"))?;
    for k in spec_obj.keys() {
        if !SPEC_FIELDS.contains(&k.as_str()) {
            return Err(format!(
                "unknown top-level field in spec: {k} (recompile with `nexus api-spec`)"
            ));
        }
    }
    let declared = spec
        .get("replaySha256")
        .and_then(Value::as_str)
        .filter(|h| is_sha256_hex(h))
        .ok_or_else(|| {
            err(
                "spec.replaySha256 missing or invalid (old spec? recompile with                  `nexus api-spec` and re-emit the replay)",
            )
        })?;
    let declared_spec = spec
        .get("specSha256")
        .and_then(Value::as_str)
        .filter(|h| is_sha256_hex(h))
        .ok_or_else(|| {
            err(
                "spec.specSha256 missing or invalid (old spec? recompile with                  `nexus api-spec` and re-emit the replay)",
            )
        })?;
    if spec_sha256(spec) != declared_spec {
        return Err(err(
            "spec fields do not match spec.specSha256              (spec tampered or stale: origins/params/url/secrets/returns              or steps changed after compile; recompile with `nexus api-spec`)",
        ));
    }
    // APISPEC-08: expiry after the whole-spec hash (an edited expiry
    // without hash recompute already refused above), before the step
    // and signature checks, so an expired spec refuses as expired
    // even when signed. Unsigned specs enforce it too (hash-bound).
    let expires_at_unix = check_spec_expiry(spec, now)?;
    let library_bound = check_library_bound(spec)?;
    if library_bound && allow_unsigned_dev {
        return Err(err(
            "library-bound spec cannot use --allow-unsigned (library replay requires signature, --spec-pubkey pin and expiry)",
        ));
    }
    // APISPEC-13: library-bound remaining lifetime is capped at
    // 90 days at verify time, so a hand-crafted signed far-future
    // expiry (or a century ttl compiled before this cap) refuses
    // fail-closed even behind a fresh revocation list. Remaining
    // exactly 90d passes. Non-library expiry is unchanged.
    if library_bound {
        if let Some(expires) = expires_at_unix {
            let remaining = expires.checked_sub(now);
            if remaining.is_none_or(|r| r > LIBRARY_MAX_REMAINING_TTL_SECS) {
                return Err(format!(
                    "library-bound spec expiry too far in future:                      expiresAtUnix={expires} remaining exceeds 90 din                      (7776000s) cap (refusing: recompile with                      `nexus api-spec --library --spec-ttl-secs <=7776000`)"
                ));
            }
        }
    }
    // APISPEC-11: library-bound replay requires a signed revocation
    // list; without one a revoked library spec would run until
    // expiry. Non-library specs keep the list optional.
    if library_bound && revocations.is_none() {
        return Err(err(
            "--spec-revocations required for library-bound spec (signed fresh revocation list lazmi hai; bina list library replay refuse)",
        ));
    }
    let spec_steps = spec
        .get("replay")
        .and_then(Value::as_array)
        .ok_or_else(|| err("spec.replay array required (recompile with `nexus api-spec`)"))?;
    if replay_sha256(spec_steps) != declared {
        return Err(err(
            "spec replay steps do not match spec.replaySha256              (spec tampered or stale; recompile with `nexus api-spec`)",
        ));
    }
    if replay_sha256(replay_steps) != declared {
        return Err(err(
            "replay file is not bound to spec: steps do not match              spec.replaySha256 (tampered or wrong replay file; re-emit              with `nexus api-spec --emit-replay`)",
        ));
    }
    // APISPEC-09 default policy, after tamper checks so a tampered
    // replay still refuses as tampered, before signature/execution.
    if !allow_unsigned_dev {
        if pin.is_none() {
            return Err(err(
                "no --spec-pubkey pin given: spec replay requires a pinned signature by default (APISPEC-09 fail-closed; local dev may pass --allow-unsigned explicitly)",
            ));
        }
        if expires_at_unix.is_none() {
            return Err(err(
                "spec expiry required by default: spec has no expiresAtUnix (recompile with --spec-ttl-secs, or local dev may pass --allow-unsigned explicitly)",
            ));
        }
    }
    // APISPEC-10: revocation before signature/params/execution. The
    // list is authenticated against the pin inside the check, so an
    // authentic list naming this spec/signer refuses even when the
    // spec signature itself would also fail. A supplied list is
    // always enforced; --allow-unsigned cannot waive it, and a list
    // without a pin refuses inside the check.
    let (revocation_issued_at_unix, revocation_expires_at_unix) = match revocations {
        Some(list) => {
            let (issued, expires) = check_spec_not_revoked(
                list,
                declared_spec,
                spec.get("signerPubkey").and_then(Value::as_str),
                pin,
                now,
                library_bound,
            )?;
            (Some(issued), Some(expires))
        }
        None => (None, None),
    };
    let signer_pubkey = verify_spec_signature(spec, declared_spec, declared, pin)?;
    if let Some(params) = params {
        validate_params(spec, params).map_err(|e| format!("spec params validation failed: {e}"))?;
    }
    let unsigned_dev =
        allow_unsigned_dev && !(signer_pubkey.is_some() && expires_at_unix.is_some());
    Ok(SpecBinding {
        replay_sha256: declared.to_string(),
        spec_sha256: declared_spec.to_string(),
        signer_pubkey,
        expires_at_unix,
        library_bound,
        unsigned_dev,
        revocations_checked: revocations.is_some(),
        revocation_expires_at_unix,
        revocation_issued_at_unix,
    })
}

/// CSS.escape equivalent for an id, so `#<escaped>` always selects
/// exactly that id and can never become a descendant/class/list selector.
fn css_escape_id(id: &str) -> String {
    let mut out = String::new();
    for (i, c) in id.chars().enumerate() {
        match c {
            '\0' => out.push('\u{fffd}'),
            '\u{1}'..='\u{1f}' | '\u{7f}' => out.push_str(&format!("\\{:x} ", c as u32)),
            '0'..='9' if i == 0 => out.push_str(&format!("\\{:x} ", c as u32)),
            '0'..='9' if i == 1 && id.starts_with('-') => {
                out.push_str(&format!("\\{:x} ", c as u32))
            }
            '-' if i == 0 && id.len() == 1 => out.push_str("\\-"),
            c if (c as u32) >= 0x80 || c.is_ascii_alphanumeric() || c == '-' || c == '_' => {
                out.push(c)
            }
            c => {
                out.push('\\');
                out.push(c);
            }
        }
    }
    out
}

fn check_fields(obj: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), String> {
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("unknown field in {what}: {k}"));
        }
    }
    Ok(())
}

/// Scan one replay-bound string for placeholders. Exact `{{name}}` only;
/// `${...}`, spaced/invalid names, unclosed `{{` and stray `}}` reject.
fn scan_placeholders(s: &str, used: &mut Vec<String>) -> Result<(), String> {
    if s.contains("${") {
        return Err(format!(
            "${{...}} placeholder forbidden (runtime-only syntax): {s}"
        ));
    }
    let mut rest = s;
    loop {
        match (rest.find("{{"), rest.find("}}")) {
            (None, None) => return Ok(()),
            (None, Some(_)) => return Err(format!("stray }}}} in template: {s}")),
            (Some(i), Some(j)) if j < i => return Err(format!("stray }}}} in template: {s}")),
            (Some(i), _) => {
                let after = &rest[i + 2..];
                let j = after
                    .find("}}")
                    .ok_or_else(|| format!("unclosed param template: {s}"))?;
                let name = &after[..j];
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Err(format!(
                        "invalid placeholder {{{{{name}}}}} (exact {{{{name}}}} only)"
                    ));
                }
                used.push(name.to_string());
                rest = &after[j + 2..];
            }
        }
    }
}

fn scan_value_placeholders(v: &Value, used: &mut Vec<String>) -> Result<(), String> {
    match v {
        Value::String(s) => scan_placeholders(s, used),
        Value::Array(a) => a.iter().try_for_each(|x| scan_value_placeholders(x, used)),
        Value::Object(o) => o
            .values()
            .try_for_each(|x| scan_value_placeholders(x, used)),
        _ => Ok(()),
    }
}

/// Origin (`scheme://host[:port]`) of a literal URL, or None unless it is
/// http(s) with a host and no userinfo. Proper parse, never prefix checks.
fn origin_of(url: &str) -> Option<String> {
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !matches!(parsed.scheme(), "http" | "https")
        || host.is_empty()
        || host == "169.254.169.254"
        || host == "metadata.google.internal"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}

/// Validate a spec/navigate URL template: literal http(s) scheme and
/// authority (params only in path/query/fragment), no userinfo, and the
/// origin must be one of the declared page origins.
fn check_url_template(template: &str, origins: &[String], what: &str) -> Result<String, String> {
    let mut sink = Vec::new();
    scan_placeholders(template, &mut sink)?;
    let (scheme, rest) = template
        .split_once("://")
        .ok_or_else(|| format!("{what} url must be literal http(s)://...: {template}"))?;
    if !matches!(scheme, "http" | "https") {
        return Err(format!("{what} url scheme not allowed: {scheme}"));
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains("{{") || authority.contains('@') {
        return Err(format!(
            "{what} url host must be literal, non-empty, without userinfo: {template}"
        ));
    }
    // Parse with placeholders neutralised; authority is already literal.
    let mut probe = String::new();
    let mut r = template;
    while let Some(i) = r.find("{{") {
        probe.push_str(&r[..i]);
        probe.push('x');
        let after = &r[i + 2..];
        let j = after.find("}}").expect("scanned above");
        r = &after[j + 2..];
    }
    probe.push_str(r);
    let origin = origin_of(&probe)
        .ok_or_else(|| format!("{what} url is not a valid http(s) url: {template}"))?;
    if !origins.contains(&origin) {
        return Err(format!(
            "{what} url origin {origin} not in declared origins {origins:?}"
        ));
    }
    Ok(origin)
}

const STEP_FIELDS: &[(&str, &[&str])] = &[
    ("navigate", &["id", "op", "url", "waitUntil", "timeoutMs"]),
    (
        "discover",
        &[
            "id",
            "op",
            "snapshot",
            "limit",
            "delta",
            "includeHidden",
            "timeoutMs",
        ],
    ),
    (
        "fill",
        &["id", "op", "target", "value", "secretRef", "timeoutMs"],
    ),
    ("click", &["id", "op", "target", "timeoutMs"]),
    ("press", &["id", "op", "target", "key", "timeoutMs"]),
    (
        "select",
        &["id", "op", "target", "value", "label", "timeoutMs"],
    ),
    ("upload", &["id", "op", "target", "file", "timeoutMs"]),
    ("drag", &["id", "op", "target", "to", "by", "timeoutMs"]),
    ("scroll", &["id", "op", "target", "to", "by", "timeoutMs"]),
    (
        "extract",
        &["id", "op", "target", "mode", "maxBytes", "timeoutMs"],
    ),
    (
        "wait",
        &[
            "id",
            "op",
            "target",
            "event",
            "text",
            "state",
            "quietMs",
            "timeoutMs",
        ],
    ),
    (
        "assert",
        &[
            "id",
            "op",
            "target",
            "equals",
            "contains",
            "matches",
            "visible",
            "mode",
            "timeoutMs",
        ],
    ),
];

fn step_fields(op: &str) -> Option<&'static [&'static str]> {
    STEP_FIELDS.iter().find(|(o, _)| *o == op).map(|(_, f)| *f)
}

fn int_in(v: &Value, lo: u64, hi: u64) -> bool {
    v.as_u64().is_some_and(|n| (lo..=hi).contains(&n))
}

/// Shape/type validation for one step, shared by compile and by
/// validate_params (hand-edited spec re-check). `snapshot` is compile-time
/// evidence and is only allowed when `allow_snapshot` (compile input).
fn check_step_shape(step: &Value, allow_snapshot: bool) -> Result<String, String> {
    let obj = step
        .as_object()
        .ok_or_else(|| err("step must be an object"))?;
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| err("step.op required"))?;
    let fields = step_fields(op).ok_or_else(|| format!("op not allowed in api flow: {op}"))?;
    check_fields(obj, fields, &format!("{op} step"))?;
    match obj.get("id") {
        Some(Value::String(s)) if !s.is_empty() && s.len() <= 64 => {}
        _ => return Err(err("step.id must be a non-empty string (max 64 chars)")),
    }
    if let Some(t) = obj.get("timeoutMs") {
        if !int_in(t, 10, 60_000) {
            return Err(err("timeoutMs must be an integer 10..=60000"));
        }
    }
    if obj.contains_key("snapshot") && (op != "discover" || !allow_snapshot) {
        return Err(format!("snapshot only allowed on discover step, not {op}"));
    }
    let target_required = matches!(
        op,
        "fill" | "click" | "extract" | "assert" | "select" | "upload" | "drag"
    );
    match obj.get("target") {
        None if target_required => return Err(format!("{op}: target required")),
        Some(Value::String(s)) if !s.is_empty() && !s.contains("{{") && !s.contains("${") => {}
        Some(_) => {
            return Err(format!(
                "{op}: target must be a string ref/#id (no object/alias/param)"
            ))
        }
        None => {}
    }
    match op {
        "navigate" => {
            match obj.get("url") {
                Some(Value::String(s)) if !s.is_empty() && s.len() <= 2048 => {}
                _ => return Err(err("navigate: url must be a non-empty string")),
            }
            if let Some(w) = obj.get("waitUntil") {
                if !matches!(
                    w.as_str(),
                    Some("domcontentloaded" | "load" | "networkidle")
                ) {
                    return Err(err(
                        "navigate waitUntil must be literal domcontentloaded|load|networkidle",
                    ));
                }
            }
        }
        "discover" => {
            if let Some(l) = obj.get("limit") {
                if !int_in(l, 1, 250) {
                    return Err(err("discover limit must be an integer 1..=250"));
                }
            }
            for f in ["delta", "includeHidden"] {
                if let Some(v) = obj.get(f) {
                    if !v.is_boolean() {
                        return Err(format!("discover {f} must be a boolean"));
                    }
                }
            }
        }
        "fill" => {
            let has_value = obj.get("value").is_some_and(|v| !v.is_null());
            let has_secret = obj.get("secretRef").is_some_and(|v| !v.is_null());
            if has_value == has_secret {
                return Err(err("fill requires exactly one of value or secretRef"));
            }
            if has_secret {
                match obj.get("secretRef").and_then(Value::as_str) {
                    Some(r)
                        if !r.is_empty()
                            && r.len() <= 128
                            && r.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') => {}
                    _ => return Err(err("secretRef must be a literal vault id")),
                }
            } else if !obj.get("value").is_some_and(Value::is_string) {
                return Err(err("fill: value must be a string"));
            }
        }
        "select" | "upload" | "drag" | "scroll" => {
            if let Some((_, m)) = crate::engine::validate_replay_step(step) {
                return Err(m);
            }
            // What is chosen may be a parameter. Which file, and where a thing
            // goes, are part of the recorded flow.
            if op != "select" {
                for f in ["file", "to", "by"] {
                    let mut found = Vec::new();
                    if let Some(v) = obj.get(f) {
                        scan_value_placeholders(v, &mut found)?;
                    }
                    if !found.is_empty() {
                        return Err(format!("{op}: {f} must be literal (no param)"));
                    }
                }
            }
            if op == "drag" && obj.get("to").is_some_and(|t| !t.is_string()) {
                return Err(err("drag: to must be a string ref/#id"));
            }
        }
        "press" => match obj.get("key") {
            Some(Value::String(k))
                if !k.is_empty()
                    && k.len() <= 32
                    && !k.contains("{{")
                    && !k.contains("${")
                    && (k == " " || !k.chars().any(|c| c.is_whitespace() || c.is_control())) => {}
            _ => return Err(err("press: key must be a literal key name (no param)")),
        },
        "extract" => {
            if let Some(m) = obj.get("mode") {
                if !matches!(m.as_str(), Some("text" | "value" | "html")) {
                    return Err(err("extract mode must be literal text|value|html"));
                }
            }
            if let Some(m) = obj.get("maxBytes") {
                if !int_in(m, 16, 65_536) {
                    return Err(err("extract maxBytes must be an integer 16..=65536"));
                }
            }
        }
        "wait" => {
            let event = match obj.get("event") {
                None => "selector",
                Some(v) => v
                    .as_str()
                    .filter(|e| {
                        matches!(
                            *e,
                            "selector"
                                | "text"
                                | "load"
                                | "domcontentloaded"
                                | "networkidle"
                                | "dom_change"
                                | "settled"
                        )
                    })
                    .ok_or_else(|| err("wait event not allowed"))?,
            };
            if event == "selector" && !obj.contains_key("target") {
                return Err(err("wait event \"selector\" requires a target"));
            }
            if event == "text"
                && !obj
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| !t.is_empty())
            {
                return Err(err("wait event \"text\" requires non-empty text"));
            }
            if let Some(t) = obj.get("text") {
                if !t.is_string() {
                    return Err(err("wait text must be a string"));
                }
            }
            if let Some(s) = obj.get("state") {
                if !matches!(
                    s.as_str(),
                    Some("visible" | "hidden" | "attached" | "detached")
                ) {
                    return Err(err("wait state must be visible|hidden|attached|detached"));
                }
            }
            if let Some(q) = obj.get("quietMs") {
                if !int_in(q, 10, 5000) {
                    return Err(err("wait quietMs must be an integer 10..=5000"));
                }
            }
        }
        "assert" => {
            let has_value = ["equals", "contains", "matches"]
                .iter()
                .any(|f| obj.get(*f).is_some_and(|v| !v.is_null()));
            let has_visible = obj.get("visible").is_some();
            if !has_value && !has_visible {
                return Err(err(
                    "assert requires at least one of equals, contains, matches, or visible",
                ));
            }
            for f in ["equals", "contains", "matches"] {
                if let Some(v) = obj.get(f) {
                    if !(v.is_string() || v.is_number() || v.is_boolean()) {
                        return Err(format!("assert {f} must be a string/number/boolean"));
                    }
                }
            }
            if let Some(v) = obj.get("visible") {
                if !v.is_boolean() {
                    return Err(err("assert visible must be a boolean"));
                }
            }
            if let Some(m) = obj.get("mode") {
                if !matches!(m.as_str(), Some("text" | "value" | "html")) {
                    return Err(err("assert mode must be literal text|value|html"));
                }
            }
        }
        _ => {}
    }
    Ok(op.to_string())
}

struct PageMaps {
    ref_to_sel: BTreeMap<String, String>,
    by_sel: BTreeMap<String, Value>,
    observed: BTreeMap<String, Value>,
    /// raw `#<id>` -> escaped selector, for ids needing CSS escapes.
    raw_to_sel: BTreeMap<String, String>,
    /// refs whose element has no id: present but unbindable.
    unbindable_refs: Vec<String>,
    origin: String,
}

/// Parse one page (`discover` or a snapshot): declared origin, element
/// maps with duplicate ref/id rejected, observed evidence validated.
fn parse_page(page: &Value, what: &str) -> Result<PageMaps, String> {
    let obj = page
        .as_object()
        .ok_or_else(|| format!("{what} must be an object"))?;
    check_fields(obj, &["url", "elements", "observed"], what)?;
    let url = obj
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{what}.url required (declared page origin)"))?;
    let origin = origin_of(url)
        .ok_or_else(|| format!("{what}.url must be literal http(s) with host, no userinfo"))?;
    let elements = obj
        .get("elements")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{what}.elements array required"))?;
    if elements.len() > 2000 {
        return Err(format!("{what}.elements too many (max 2000)"));
    }
    let mut ref_to_sel: BTreeMap<String, String> = BTreeMap::new();
    let mut by_sel: BTreeMap<String, Value> = BTreeMap::new();
    let mut raw_to_sel: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_refs: Vec<String> = Vec::new();
    let mut unbindable_refs: Vec<String> = Vec::new();
    for el in elements {
        let el_obj = el
            .as_object()
            .ok_or_else(|| format!("{what} element must be an object"))?;
        let r = match el_obj.get("ref") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if !s.is_empty() && s.len() <= 64 => Some(s.clone()),
            Some(_) => return Err(format!("{what} element ref must be a non-empty string")),
        };
        if let Some(r) = &r {
            if seen_refs.contains(r) {
                return Err(format!("{what}: duplicate ref {r}"));
            }
            seen_refs.push(r.clone());
        }
        if let Some(d) = el_obj.get("disabled") {
            if !d.is_boolean() && !d.is_null() {
                return Err(format!("{what} element disabled must be a boolean"));
            }
        }
        if let Some(t) = el_obj.get("type") {
            if !t.is_string() && !t.is_null() {
                return Err(format!("{what} element type must be a string or null"));
            }
        }
        let id = match el_obj.get("id") {
            None | Some(Value::Null) => None,
            Some(Value::String(s))
                if !s.is_empty() && s.len() <= 256 && !s.chars().any(|c| c.is_control()) =>
            {
                Some(s.clone())
            }
            Some(_) => return Err(format!("{what} element id invalid")),
        };
        match id {
            None => {
                if let Some(r) = r {
                    unbindable_refs.push(r);
                }
            }
            Some(id) => {
                let sel = format!("#{}", css_escape_id(&id));
                if by_sel.insert(sel.clone(), el.clone()).is_some() {
                    return Err(format!("{what}: duplicate id #{id}"));
                }
                raw_to_sel.insert(format!("#{id}"), sel.clone());
                if let Some(r) = r {
                    ref_to_sel.insert(r, sel);
                }
            }
        }
    }
    let observed = parse_observed(obj.get("observed"), &by_sel, &mut raw_to_sel, what)?;
    if elements.is_empty() && observed.is_empty() {
        return Err(format!(
            "{what}: empty page (no elements, no observed evidence) cannot anchor verification"
        ));
    }
    Ok(PageMaps {
        ref_to_sel,
        by_sel,
        observed,
        raw_to_sel,
        unbindable_refs,
        origin,
    })
}

/// Observed evidence (APISPEC-03, hardened): unknown fields, duplicate
/// ids, ids duplicating a discover element, and entries without recorded
/// text (no fingerprint = no evidence) are all rejected.
fn parse_observed(
    observed: Option<&Value>,
    by_sel: &BTreeMap<String, Value>,
    raw_to_sel: &mut BTreeMap<String, String>,
    what: &str,
) -> Result<BTreeMap<String, Value>, String> {
    let mut map: BTreeMap<String, Value> = BTreeMap::new();
    let Some(observed) = observed else {
        return Ok(map);
    };
    let entries = observed
        .as_array()
        .ok_or_else(|| err("observed must be an array"))?;
    if entries.len() > 2000 {
        return Err(err("observed too many (max 2000)"));
    }
    for entry in entries {
        let obj = entry
            .as_object()
            .ok_or_else(|| err("observed entry must be an object"))?;
        check_fields(obj, &["id", "tag", "text"], "observed entry")?;
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(|c| c.is_control()))
            .ok_or_else(|| err("observed id invalid"))?;
        if let Some(tag) = obj.get("tag") {
            if !tag.is_string() {
                return Err(err("observed tag must be a string"));
            }
        }
        let text = obj
            .get("text")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                format!("observed #{id} without recorded text (no fingerprint evidence)")
            })?;
        if text.chars().count() > 4096 {
            return Err(err("observed text too long (max 4096 chars)"));
        }
        let sel = format!("#{}", css_escape_id(id));
        if by_sel.contains_key(&sel) {
            return Err(format!("observed id duplicates discover element: #{id}"));
        }
        if map.insert(sel.clone(), entry.clone()).is_some() {
            return Err(format!("duplicate observed id: #{id}"));
        }
        raw_to_sel.insert(format!("#{id}"), sel);
    }
    let _ = what;
    Ok(map)
}

fn type_of(el: &Value) -> &'static str {
    match el.get("type").and_then(Value::as_str).unwrap_or("") {
        "number" | "range" => "number",
        "email" => "email",
        "checkbox" | "radio" => "boolean",
        "date" => "date",
        "password" => "secret",
        _ => "string",
    }
}

const PARAM_TYPES: &[&str] = &["string", "number", "email", "boolean", "date", "secret"];

/// Input: {name, url, discover:{url, elements:[{ref,id,tag,type,disabled}],
///         observed?:[{id,tag,text}]}, flow:[replay steps],
///         params?: {name:{type?,required?,description?}},
///         allowUnverifiedExtract?: bool}
/// Output spec: {version:2,name,url,origins,pages,params,returns,
///               unverifiedExtracts,unverifiedReads,replay}
pub fn compile(input: &Value) -> Result<Value, String> {
    let input_obj = input
        .as_object()
        .ok_or_else(|| err("input must be an object"))?;
    check_fields(
        input_obj,
        &[
            "name",
            "url",
            "discover",
            "flow",
            "params",
            "allowUnverifiedExtract",
        ],
        "input",
    )?;
    let name = input
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .ok_or_else(|| err("name must be 1-64 chars [A-Za-z0-9_-]"))?;
    let url = input
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 2048)
        .ok_or_else(|| err("url must be a non-empty string"))?;
    let flow = input
        .get("flow")
        .and_then(Value::as_array)
        .filter(|f| !f.is_empty() && f.len() <= 128)
        .ok_or_else(|| err("flow must be 1-128 steps"))?;
    let allow_unverified = match input.get("allowUnverifiedExtract") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(err("allowUnverifiedExtract must be a boolean")),
    };

    // Declared params: strict shape, unknown fields/types fail closed.
    let declared = match input.get("params") {
        None => Map::new(),
        Some(Value::Object(o)) => o.clone(),
        Some(_) => return Err(err("params must be an object")),
    };
    for (pname, decl) in &declared {
        if pname.is_empty()
            || !pname
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(format!("invalid declared param name: {pname}"));
        }
        let d = decl
            .as_object()
            .ok_or_else(|| format!("param {pname} declaration must be an object"))?;
        check_fields(d, &["type", "required", "description"], "param declaration")?;
        if let Some(t) = d.get("type") {
            if !t.as_str().is_some_and(|t| PARAM_TYPES.contains(&t)) {
                return Err(format!("invalid type for param {pname}"));
            }
        }
        if let Some(r) = d.get("required") {
            if !r.is_boolean() {
                return Err(format!("param {pname} required must be a boolean"));
            }
        }
        if let Some(desc) = d.get("description") {
            if !desc.is_string() && !desc.is_null() {
                return Err(format!("param {pname} description must be a string"));
            }
        }
    }

    let discover = input
        .get("discover")
        .ok_or_else(|| err("discover required"))?;
    let mut page_maps = parse_page(discover, "discover")?;
    let page0_origin = page_maps.origin.clone();

    // Declared origins: page 0 plus every snapshot page, pre-scanned so a
    // navigate to a later-declared origin is allowed only when that page's
    // snapshot evidence is part of the recording.
    let mut origins: Vec<String> = vec![page0_origin.clone()];
    for step in flow {
        if let Some(snap) = step.get("snapshot") {
            if step.get("op").and_then(Value::as_str) != Some("discover") {
                return Err(err("snapshot only allowed on discover step"));
            }
            let snap_obj = snap
                .as_object()
                .ok_or_else(|| err("discover snapshot must be an object"))?;
            check_fields(snap_obj, &["url", "elements", "observed"], "snapshot")?;
            let snap_url = snap_obj
                .get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| err("snapshot.url required (declared page origin)"))?;
            let o = origin_of(snap_url).ok_or_else(|| {
                err("snapshot.url must be literal http(s) with host, no userinfo")
            })?;
            if !origins.contains(&o) {
                origins.push(o);
            }
        }
    }

    // Spec url: literal origin, and it must be the recorded page-0 origin.
    let spec_origin = check_url_template(url, &origins, "spec")?;
    if spec_origin != page0_origin {
        return Err(format!(
            "spec url origin {spec_origin} != discover page origin {page0_origin}"
        ));
    }

    // Placeholder scan over replay-bound strings only (snapshot evidence
    // excluded), tracking sink context for secret-param rules.
    let mut used: Vec<String> = Vec::new();
    let mut url_params: Vec<String> = Vec::new();
    let mut other_params: Vec<String> = Vec::new();
    scan_placeholders(url, &mut url_params)?;
    used.extend(url_params.iter().cloned());
    for step in flow {
        let op = check_step_shape(step, true)?;
        let obj = step.as_object().expect("checked");
        for (k, v) in obj {
            if k == "snapshot" {
                continue;
            }
            let mut found = Vec::new();
            scan_value_placeholders(v, &mut found)?;
            for p in &found {
                let exact_fill = op == "fill"
                    && k == "value"
                    && v.as_str() == Some(format!("{{{{{p}}}}}").as_str());
                if op == "navigate" && k == "url" {
                    url_params.push(p.clone());
                } else if !exact_fill {
                    other_params.push(p.clone());
                }
            }
            used.extend(found);
        }
    }

    let mut inferred: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut steps: Vec<Value> = Vec::new();
    let mut returns: Vec<Value> = Vec::new();
    let mut secrets: Vec<String> = Vec::new();
    let mut page: usize = 0;
    let mut unverified_extracts: usize = 0;
    let mut unverified_reads: usize = 0;
    let mut known_page = true;
    let mut seen_target_op = false;
    let mut seen_step_ids: Vec<String> = Vec::new();

    for step in flow {
        let op = step["op"].as_str().expect("checked").to_string();
        let step_id = step["id"].as_str().expect("checked").to_string();
        if seen_step_ids.contains(&step_id) {
            return Err(format!("duplicate step id: {step_id}"));
        }
        seen_step_ids.push(step_id);
        let mut s = step.clone();
        if op == "discover" {
            if let Some(snap) = s.get("snapshot").cloned() {
                page_maps = parse_page(&snap, "snapshot")?;
                page += 1;
                known_page = true;
                seen_target_op = false;
                if let Some(o) = s.as_object_mut() {
                    o.remove("snapshot");
                }
            }
            // Snapshot-less discover only observes the current page; it
            // neither navigates nor re-anchors verification.
            steps.push(s);
            continue;
        }
        if op == "navigate" {
            let nav_url = s["url"].as_str().expect("checked");
            let nav_origin = check_url_template(nav_url, &origins, "navigate")?;
            // First navigate to the recorded page-0 origin keeps the
            // anchor (that snapshot is its evidence). Any other navigate
            // lands on an unknown page until a snapshot re-anchors it.
            if seen_target_op || nav_origin != page0_origin || page != 0 {
                known_page = false;
            }
            steps.push(s);
            continue;
        }

        // Target ops (fill/click/press/extract/wait/assert).
        seen_target_op = true;
        let Some(target) = s.get("target").and_then(Value::as_str).map(str::to_string) else {
            // press/wait without target: key/event already literal-checked.
            if !known_page {
                return Err(format!(
                    "{op} without target on unknown page (navigate without snapshot re-anchor)"
                ));
            }
            steps.push(s);
            continue;
        };
        if !known_page {
            return Err(format!(
                "{op} {target}: page unknown after navigate without snapshot \
                 (stale-snapshot misbind)"
            ));
        }
        if page_maps.unbindable_refs.contains(&target) {
            return Err(format!(
                "{op}: target {target} has no id in discover snapshot (unbindable)"
            ));
        }
        let sel = if let Some(mapped) = page_maps.ref_to_sel.get(&target) {
            mapped.clone()
        } else if page_maps.by_sel.contains_key(&target) || page_maps.observed.contains_key(&target)
        {
            target.clone()
        } else if let Some(mapped) = page_maps.raw_to_sel.get(&target) {
            mapped.clone()
        } else if matches!(op.as_str(), "extract" | "wait" | "assert")
            && target.strip_prefix('#').is_some_and(|id| {
                !id.is_empty()
                    && id
                        .bytes()
                        .next()
                        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
        {
            // Read-only op on a plain #id with no evidence: reaches the
            // unverified check below (reject, or counted opt-in). Any
            // selector syntax beyond a plain id already rejected above.
            target.clone()
        } else {
            return Err(format!(
                "target not in discover snapshot (page {page}): {target}"
            ));
        };
        let in_discover = page_maps.by_sel.contains_key(&sel);
        let in_observed = page_maps.observed.contains_key(&sel);
        if matches!(
            op.as_str(),
            "fill" | "click" | "press" | "select" | "upload" | "drag" | "scroll"
        ) && !in_discover
            // What is dragged or scrolled is often no control.
            && !(in_observed && matches!(op.as_str(), "drag" | "scroll"))
        {
            return Err(format!("{op}: target {target} not in page {page} discover"));
        }
        if in_discover
            && page_maps.by_sel[&sel]
                .get("disabled")
                .and_then(Value::as_bool)
                == Some(true)
            && matches!(op.as_str(), "fill" | "click" | "select" | "upload" | "drag")
        {
            return Err(format!("target disabled in discover snapshot: {sel}"));
        }
        if op == "fill" {
            if let Some(secret_ref) = s.get("secretRef").and_then(Value::as_str) {
                if !secrets.iter().any(|x| x == secret_ref) {
                    secrets.push(secret_ref.to_string());
                }
            } else {
                let v = s["value"].as_str().expect("checked").to_string();
                let el_type = type_of(&page_maps.by_sel[&sel]);
                if el_type == "secret" && !(v.starts_with("{{") && v.ends_with("}}")) {
                    return Err(format!(
                        "fill: password target {sel} takes exactly one {{{{param}}}} value"
                    ));
                }
                if v.starts_with("{{") && v.ends_with("}}") && v.matches("{{").count() == 1 {
                    let p = &v[2..v.len() - 2];
                    if let Some(prev) = inferred.get(p) {
                        if *prev != el_type {
                            return Err(format!("param {p}: type conflict {prev} vs {el_type}"));
                        }
                    } else {
                        inferred.insert(p.to_string(), el_type);
                    }
                }
            }
        }
        if op == "extract" {
            let (verified, evidence) = if in_discover {
                (true, "discover")
            } else if in_observed {
                (true, "observed")
            } else if allow_unverified {
                unverified_extracts += 1;
                (false, "none")
            } else {
                return Err(format!(
                    "extract target not verified: {sel} \
                     (add observed evidence or set allowUnverifiedExtract)"
                ));
            };
            let mut ret = json!({"target": sel, "verified": verified,
                "evidence": evidence, "asserted": false,
                "page": page,
                "mode": s.get("mode").cloned().unwrap_or(json!("text"))});
            if let Some(text) = page_maps
                .observed
                .get(&sel)
                .and_then(|e| e.get("text"))
                .and_then(Value::as_str)
            {
                ret["observedTextSha256"] = json!(sha256_hex(text));
                ret["observedTextLen"] = json!(text.chars().count());
            }
            returns.push(ret);
        }
        if matches!(op.as_str(), "wait" | "assert") && !in_discover && !in_observed {
            if allow_unverified {
                unverified_reads += 1;
            } else {
                return Err(format!(
                    "{op}: target {sel} unverified on page {page} \
                     (add observed evidence or set allowUnverifiedExtract)"
                ));
            }
        }
        if op == "assert"
            && ["equals", "contains", "matches"]
                .iter()
                .any(|f| s.get(*f).is_some_and(|v| !v.is_null()))
        {
            for ret in returns.iter_mut() {
                if ret["page"].as_u64() == Some(page as u64)
                    && ret["target"].as_str() == Some(sel.as_str())
                {
                    ret["asserted"] = json!(true);
                }
            }
        }
        if let Some(to) = s.get("to").and_then(Value::as_str).filter(|_| op == "drag") {
            let known = page_maps
                .ref_to_sel
                .get(to)
                .or_else(|| page_maps.raw_to_sel.get(to))
                .cloned()
                .or_else(|| {
                    let known = page_maps.by_sel.contains_key(to);
                    (known || page_maps.observed.contains_key(to)).then(|| to.to_string())
                })
                .ok_or_else(|| format!("drag: to {to} not in page {page} discover"))?;
            s["to"] = json!(known);
        }
        s["target"] = json!(sel);
        steps.push(s);
    }

    // Params: declared override allowed except secret downgrade; secret
    // params may only flow into an exact fill value.
    let mut params: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for p in &used {
        if seen.contains(p) {
            continue;
        }
        seen.push(p.clone());
        let d = declared.get(p);
        let declared_ty = d.and_then(|x| x.get("type")).and_then(Value::as_str);
        let inferred_ty = inferred.get(p).copied();
        if inferred_ty == Some("secret") && declared_ty.is_some_and(|t| t != "secret") {
            return Err(format!(
                "param {p}: declared type {} downgrades inferred secret",
                declared_ty.expect("checked")
            ));
        }
        let ty = declared_ty.or(inferred_ty).unwrap_or("string");
        if ty == "secret" && (url_params.contains(p) || other_params.contains(p)) {
            return Err(format!(
                "secret param {p} may only be used as an exact fill value"
            ));
        }
        if inferred.get(p) == Some(&"secret") && ty != "secret" {
            return Err(format!(
                "param {p} fills a secret field; type cannot downgrade"
            ));
        }
        params.push(json!({"name": p, "type": ty,
            "required": d.and_then(|x| x.get("required")).and_then(Value::as_bool).unwrap_or(true),
            "description": d.and_then(|x| x.get("description")).cloned().unwrap_or(Value::Null)}));
    }
    for k in declared.keys() {
        if !seen.contains(k) {
            return Err(format!("declared param never used: {k}"));
        }
    }
    let replay_sha256 = replay_sha256(&steps);
    let mut spec = json!({"version":2,"name":name,"url":url,"origins":origins,
              "replaySha256":replay_sha256,
              "pages":page + 1,"params":params,
              "returns":returns,"unverifiedExtracts":unverified_extracts,
              "unverifiedReads":unverified_reads,
              "secrets":secrets,
              "replay":steps});
    // APISPEC-06: bind every field, not just the replay steps.
    let spec_sha256 = spec_sha256(&spec);
    spec["specSha256"] = json!(spec_sha256);
    Ok(spec)
}

pub fn replay_jsonl(spec: &Value) -> Result<String, String> {
    let steps = spec
        .get("replay")
        .and_then(Value::as_array)
        .ok_or_else(|| err("spec.replay array required"))?;
    let mut out = String::new();
    for s in steps {
        out.push_str(&serde_json::to_string(s).map_err(|e| e.to_string())?);
        out.push('\n');
    }
    Ok(out)
}

fn resolve_template(template: &str, obj: &Map<String, Value>) -> Result<String, String> {
    let mut sink = Vec::new();
    scan_placeholders(template, &mut sink)?;
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let j = after.find("}}").expect("scanned above");
        let name = &after[..j];
        match obj.get(name) {
            Some(Value::String(s)) => out.push_str(s),
            Some(Value::Number(n)) => out.push_str(&n.to_string()),
            Some(Value::Bool(b)) => out.push_str(&b.to_string()),
            _ => return Err(format!("url param not resolvable: {name}")),
        }
        rest = &after[j + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

fn check_resolved_url(
    template: &str,
    obj: &Map<String, Value>,
    origins: &[String],
) -> Result<(), String> {
    // Template itself must already be origin-bound; substitution can then
    // only change path/query/fragment, and the resolved origin is
    // re-parsed and re-checked anyway.
    check_url_template(template, origins, "resolved")?;
    let resolved = resolve_template(template, obj)?;
    let origin = origin_of(&resolved)
        .ok_or_else(|| err("resolved url must be http(s) with host, no userinfo"))?;
    if !origins.contains(&origin) {
        return Err(format!(
            "resolved url origin {origin} outside declared origins {origins:?}"
        ));
    }
    Ok(())
}

fn valid_email(s: &str) -> bool {
    let mut parts = s.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty()
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain.split('.').all(|label| !label.is_empty())
}

fn valid_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (
        s[0..4].parse::<u32>(),
        s[5..7].parse::<u32>(),
        s[8..10].parse::<u32>(),
    ) else {
        return false;
    };
    if !(1..=12).contains(&m) || d == 0 {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    d <= days[(m - 1) as usize]
}

/// Validate caller params against a spec before replay (fail-closed).
/// The spec itself is re-checked (declared origins, step allowlist,
/// placeholder syntax) so a hand-edited spec cannot widen what compile
/// allowed; undeclared extras are rejected and every URL is re-parsed
/// after substitution with its origin checked against `spec.origins`.
pub fn validate_params(spec: &Value, params: &Value) -> Result<(), String> {
    let obj = params
        .as_object()
        .ok_or_else(|| err("params must be object"))?;
    let origins: Vec<String> = spec
        .get("origins")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| err("spec.origins required (recompile with APISPEC-04)"))?
        .iter()
        .map(|o| {
            let s = o
                .as_str()
                .ok_or_else(|| err("spec.origins must be strings"))?;
            // An origin entry must be exactly an origin, not a URL.
            if origin_of(s).as_deref() != Some(s) {
                return Err(format!("spec origin invalid: {s}"));
            }
            Ok(s.to_string())
        })
        .collect::<Result<_, String>>()?;

    let spec_params = spec
        .get("params")
        .and_then(Value::as_array)
        .ok_or_else(|| err("spec.params array required"))?;
    let mut declared: Vec<String> = Vec::new();
    for p in spec_params {
        let p_obj = p
            .as_object()
            .ok_or_else(|| err("spec param must be an object"))?;
        check_fields(
            p_obj,
            &["name", "type", "required", "description"],
            "spec param",
        )?;
        let pname = p["name"]
            .as_str()
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            .ok_or_else(|| err("spec param name invalid"))?;
        if declared.contains(&pname.to_string()) {
            return Err(format!("duplicate spec param: {pname}"));
        }
        if !p["type"].as_str().is_some_and(|t| PARAM_TYPES.contains(&t)) {
            return Err(format!("spec param {pname} type invalid"));
        }
        if !p["required"].is_boolean() {
            return Err(format!("spec param {pname} required must be a boolean"));
        }
        declared.push(pname.to_string());
    }
    for k in obj.keys() {
        if !declared.contains(k) {
            return Err(format!("undeclared param: {k}"));
        }
    }
    for p in spec_params {
        let pname = p["name"].as_str().expect("checked");
        match obj.get(pname) {
            None if p["required"].as_bool() == Some(true) => {
                return Err(format!("missing required param: {pname}"))
            }
            None => {}
            Some(v) => {
                let ty = p["type"].as_str().expect("checked");
                let ok = match ty {
                    "number" => {
                        v.is_number()
                            || v.as_str().is_some_and(|s| {
                                !s.is_empty() && s.parse::<f64>().is_ok_and(|n| n.is_finite())
                            })
                    }
                    "boolean" => v.is_boolean(),
                    "email" => v.as_str().is_some_and(valid_email),
                    "date" => v.as_str().is_some_and(valid_date),
                    _ => v.is_string(),
                };
                if !ok {
                    return Err(format!("param {pname} fails type {ty}"));
                }
            }
        }
    }

    // Re-check spec url + replay steps exactly as compile would shape
    // them; placeholders must reference declared params only.
    let spec_url = spec
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| err("spec.url required"))?;
    check_resolved_url(spec_url, obj, &origins)?;
    let steps = spec
        .get("replay")
        .and_then(Value::as_array)
        .ok_or_else(|| err("spec.replay array required"))?;
    let mut seen_ids: Vec<String> = Vec::new();
    for step in steps {
        let op = check_step_shape(step, false)?;
        let sid = step["id"].as_str().expect("checked").to_string();
        if seen_ids.contains(&sid) {
            return Err(format!("duplicate step id in spec: {sid}"));
        }
        seen_ids.push(sid);
        let mut found = Vec::new();
        scan_value_placeholders(step, &mut found)?;
        for p in &found {
            if !declared.contains(p) {
                return Err(format!("spec replay uses undeclared param: {p}"));
            }
        }
        if op == "navigate" {
            check_resolved_url(step["url"].as_str().expect("checked"), obj, &origins)?;
        }
    }
    let mut url_found = Vec::new();
    scan_placeholders(spec_url, &mut url_found)?;
    for p in &url_found {
        if !declared.contains(p) {
            return Err(format!("spec url uses undeclared param: {p}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input() -> Value {
        json!({
        "name":"search","url":"https://example.com/search",
        "discover":{"url":"https://example.com/search","elements":[
            {"ref":"e1","id":"query-input","tag":"input","type":"text","label":"Query","disabled":false},
            {"ref":"e2","id":"age","tag":"input","type":"number","label":"Age","disabled":false},
            {"ref":"e3","id":"submit-btn","tag":"button","type":null,"label":"Go","disabled":false},
            {"ref":"e4","id":"result-value","tag":"div","type":null,"label":"","disabled":false}]},
        "flow":[
            {"id":"r1","op":"navigate","url":"https://example.com/search?q={{query}}"},
            {"id":"r2","op":"fill","target":"e1","value":"{{query}}"},
            {"id":"r3","op":"fill","target":"#age","value":"{{age}}"},
            {"id":"r4","op":"click","target":"e3"},
            {"id":"r5","op":"extract","target":"#result-value","mode":"text"}]})
    }
    #[test]
    fn compiles_typed_spec_and_rewrites_refs() {
        let s = compile(&input()).unwrap();
        assert_eq!(s["version"], 2);
        assert_eq!(s["origins"], json!(["https://example.com"]));
        assert_eq!(
            s["params"][0],
            json!({"name":"query","type":"string","required":true,"description":null})
        );
        assert_eq!(s["params"][1]["type"], "number");
        assert_eq!(s["replay"][1]["target"], "#query-input");
        assert_eq!(s["returns"][0]["target"], "#result-value");
        assert_eq!(s["returns"][0]["verified"], true);
        assert_eq!(replay_jsonl(&s).unwrap().lines().count(), 5);
    }
    #[test]
    fn rejects_unknown_target_and_unused_param() {
        let mut i = input();
        i["flow"][1]["target"] = json!("#nope");
        assert!(compile(&i).is_err());
        let mut i = input();
        i["params"] = json!({"ghost":{"type":"string"}});
        assert!(compile(&i).is_err());
    }
    fn multi_page_input() -> Value {
        json!({
        "name":"checkout","url":"https://shop.example/",
        "discover":{"url":"https://shop.example/","elements":[
            {"ref":"e1","id":"query","tag":"input","type":"text","disabled":false},
            {"ref":"e2","id":"go","tag":"button","type":null,"disabled":false}]},
        "flow":[
            {"id":"r1","op":"navigate","url":"https://shop.example/search?q={{query}}"},
            {"id":"r2","op":"fill","target":"e1","value":"{{query}}"},
            {"id":"r3","op":"click","target":"e2"},
            {"id":"r4","op":"discover","snapshot":{"url":"https://pay.example/confirm","elements":[
                {"ref":"e1","id":"confirm-code","tag":"input","type":"number","disabled":false},
                {"ref":"e2","id":"confirm-btn","tag":"button","type":null,"disabled":false},
                {"ref":"e3","id":"final-result","tag":"div","type":null,"disabled":false}]}},
            {"id":"r5","op":"fill","target":"e1","value":"{{code}}"},
            {"id":"r6","op":"click","target":"e2"},
            {"id":"r7","op":"extract","target":"#final-result","mode":"text"}]})
    }
    #[test]
    fn multi_page_flow_scopes_targets_per_page() {
        let s = compile(&multi_page_input()).unwrap();
        assert_eq!(s["pages"], 2);
        assert_eq!(
            s["origins"],
            json!(["https://shop.example", "https://pay.example"])
        );
        assert_eq!(s["replay"][1]["target"], "#query");
        assert_eq!(s["replay"][4]["target"], "#confirm-code");
        assert_eq!(s["replay"][5]["target"], "#confirm-btn");
        assert!(s["replay"][3].get("snapshot").is_none());
        let code = s["params"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "code")
            .unwrap();
        assert_eq!(code["type"], "number");
        assert_eq!(s["returns"][0]["target"], "#final-result");
        assert_eq!(s["returns"][0]["verified"], true);
        assert_eq!(s["returns"][0]["page"], 1);
    }
    #[test]
    fn stale_page_target_and_bad_snapshot_rejected() {
        let mut i = multi_page_input();
        i["flow"][4]["target"] = json!("#query");
        assert!(compile(&i).is_err());
        let mut i = multi_page_input();
        i["flow"][3]["snapshot"] = json!({});
        assert!(compile(&i).is_err());
        let mut i = multi_page_input();
        i["flow"][1]["snapshot"] = json!({"url":"https://shop.example/","elements":[]});
        assert!(compile(&i).is_err());
    }
    #[test]
    fn parameterized_scheme_host_and_whole_url_rejected_at_compile() {
        // APISPEC-04: scheme/host are never caller-chosen, so the old
        // validate-time scheme smuggle cannot even be expressed.
        for bad_url in [
            "{{scheme}}://example.com/",
            "https://{{host}}/",
            "{{url}}",
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
            "https://example.com@evil.example/",
            "https:///path",
            "https://evil.example/",
        ] {
            let mut i = input();
            i["url"] = json!(bad_url);
            i["flow"][0]["url"] = json!(bad_url);
            assert!(compile(&i).is_err(), "url {bad_url} must be rejected");
        }
    }
    #[test]
    fn validate_params_revalidates_resolved_url_scheme_and_rejects_extras() {
        // Antigravity swarm client finding (2026-12-19): a parameterized
        // scheme must not smuggle javascript:/data:/file: past the
        // http(s) check that a literal URL would fail.
        // APISPEC-04 strengthens this to compile-time refusal for
        // parameterized scheme/whole-url and validate-time re-check.
        let mut i = input();
        i["url"] = json!("{{scheme}}://example.com");
        i["flow"][0]["url"] = json!("{{scheme}}://example.com");
        assert!(
            compile(&i).is_err(),
            "parameterized scheme must be rejected at compile time"
        );
        let s = compile(&input()).unwrap();
        for bad in [
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
            "JaVaScRiPt:alert(1)",
            " javascript:alert(1)",
        ] {
            let mut t = s.clone();
            t["replay"][0]["url"] = json!(bad);
            assert!(
                validate_params(&t, &json!({"query":"a","age":42})).is_err(),
                "url {bad:?} must be rejected"
            );
        }
        assert!(validate_params(&s, &json!({"query":"a","age":42})).is_ok());
        // Undeclared extra params fail closed instead of being ignored.
        assert!(validate_params(&s, &json!({"query":"a","age":42,"foo":"bar"})).is_err());
    }
    #[test]
    fn validate_params_typed() {
        let s = compile(&input()).unwrap();
        assert!(validate_params(&s, &json!({"query":"a","age":42})).is_ok());
        assert!(validate_params(&s, &json!({"query":"a","age":"old"})).is_err());
        assert!(validate_params(&s, &json!({"age":42})).is_err());
    }
    #[test]
    fn validate_params_typed_and_origin_bound() {
        let s = compile(&input()).unwrap();
        assert!(validate_params(&s, &json!({"query":"a","age":42})).is_ok());
        assert!(validate_params(&s, &json!({"query":"a","age":"old"})).is_err());
        assert!(validate_params(&s, &json!({"age":42})).is_err());
        // Undeclared extra params fail closed instead of being ignored.
        assert!(validate_params(&s, &json!({"query":"a","age":42,"foo":"bar"})).is_err());
        // Query param cannot move the origin, even with ../ or @ tricks.
        assert!(validate_params(&s, &json!({"query":"@evil.example/","age":42})).is_ok());
        // Hand-edited spec: navigate widened to another origin/scheme.
        for bad in [
            "javascript:alert(1)",
            "https://evil.example/",
            "https://example.com@evil.example/",
            "https:///path",
            "http://169.254.169.254/latest/meta-data/",
        ] {
            let mut t = s.clone();
            t["replay"][0]["url"] = json!(bad);
            assert!(
                validate_params(&t, &json!({"query":"a","age":42})).is_err(),
                "hand-edited navigate {bad} must be rejected"
            );
        }
        // Old spec without declared origins must be recompiled.
        let mut t = s.clone();
        t.as_object_mut().unwrap().remove("origins");
        assert!(validate_params(&t, &json!({"query":"a","age":42})).is_err());
    }
    fn observed_input() -> Value {
        json!({
        "name":"search","url":"https://example.com/",
        "discover":{"url":"https://example.com/","elements":[
            {"ref":"e1","id":"query-input","tag":"input","type":"text","disabled":false},
            {"ref":"e3","id":"submit-btn","tag":"button","type":null,"disabled":false}],
            "observed":[{"id":"result-value","tag":"div","text":"RESULT:alpha-42"}]},
        "flow":[
            {"id":"r1","op":"navigate","url":"https://example.com/"},
            {"id":"r2","op":"fill","target":"e1","value":"{{query}}"},
            {"id":"r3","op":"click","target":"e3"},
            {"id":"r4","op":"extract","target":"#result-value","mode":"text"}]})
    }
    #[test]
    fn extract_verified_by_observed_evidence() {
        let s = compile(&observed_input()).unwrap();
        assert_eq!(s["returns"][0]["verified"], true);
        assert_eq!(s["returns"][0]["evidence"], "observed");
        assert_eq!(s["returns"][0]["observedTextLen"], 15);
        assert_eq!(
            s["returns"][0]["observedTextSha256"],
            "532e86ac8b77f3c4739fbacdb19962929fcae282dd0f3af45e703c7125f16413"
        );
        assert_eq!(s["unverifiedExtracts"], 0);
        // Page text itself is never embedded in the spec.
        assert!(!s.to_string().contains("RESULT:alpha-42"));
    }
    #[test]
    fn unverified_extract_rejected_without_explicit_allow() {
        let mut i = observed_input();
        i["discover"].as_object_mut().unwrap().remove("observed");
        let e = compile(&i).unwrap_err();
        assert!(e.contains("#result-value"), "error names target: {e}");
        i["allowUnverifiedExtract"] = json!(true);
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["verified"], false);
        assert_eq!(s["returns"][0]["evidence"], "none");
        assert_eq!(s["unverifiedExtracts"], 1);
        i["allowUnverifiedExtract"] = json!("yes");
        assert!(compile(&i).is_err());
    }
    #[test]
    fn extract_asserted_flag_tracks_following_assert() {
        let s = compile(&observed_input()).unwrap();
        assert_eq!(s["returns"][0]["asserted"], false);
        let mut i = observed_input();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r5","op":"assert","target":"#result-value","contains":"RESULT:"}));
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["asserted"], true);
        // An assert on a different target does not assert this extract.
        let mut i = observed_input();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r5","op":"assert","target":"#submit-btn","visible":true}));
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["asserted"], false);
    }
    #[test]
    fn extract_asserted_only_on_value_assert() {
        let s = compile(&observed_input()).unwrap();
        assert_eq!(s["returns"][0]["asserted"], false);
        // Visible-only assert does not assert the extracted value.
        let mut i = observed_input();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r5","op":"assert","target":"#result-value","visible":true}));
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["asserted"], false);
        let mut i = observed_input();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r5","op":"assert","target":"#result-value","contains":"RESULT:"}));
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["asserted"], true);
    }
    #[test]
    fn observed_validation_fails_closed() {
        for bad in [
            json!([{"tag":"div","text":"x"}]),                    // missing id
            json!([{"id":"","text":"x"}]),                        // empty id
            json!([{"id":"x","text":"a"},{"id":"x","text":"b"}]), // duplicate id
            json!([{"id":"query-input","text":"x"}]),             // dup of element
            json!([{"id":"x","text":42}]),                        // text not string
            json!([{"id":"x"}]),                                  // no text = no evidence
            json!([{"id":"x","text":""}]),                        // empty text
            json!([{"id":"x","text":"y".repeat(4097)}]),          // text too long
            json!([{"id":"x","text":"y","href":"https://evil.example/"}]), // unknown field
            json!({"id":"x","text":"y"}),                         // not an array
        ] {
            let mut i = observed_input();
            i["discover"]["observed"] = bad.clone();
            assert!(compile(&i).is_err(), "observed {bad} must be rejected");
        }
    }
    #[test]
    fn observed_evidence_is_page_scoped() {
        let mut i = multi_page_input();
        i["flow"][6]["target"] = json!("#page2-only-result");
        i["flow"][3]["snapshot"]["observed"] =
            json!([{"id":"page2-only-result","tag":"div","text":"FINAL:x:7"}]);
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["verified"], true);
        assert_eq!(s["returns"][0]["evidence"], "observed");
        assert_eq!(s["returns"][0]["page"], 1);
        let mut i = multi_page_input();
        i["flow"][6]["target"] = json!("#page2-only-result");
        i["discover"]["observed"] =
            json!([{"id":"page2-only-result","tag":"div","text":"FINAL:x:7"}]);
        assert!(compile(&i).is_err());
    }

    // APISPEC-04: compiler must be fail-closed. Lane-07 probe (2026-12-20)
    // compiled 22/24 bypass cases; each group below pins one family.
    #[test]
    fn target_alias_and_field_smuggling_rejected() {
        // extract via selector/ref/object-form bypassed verified-extract.
        for step in [
            json!({"id":"x1","op":"extract","selector":"body","mode":"html"}),
            json!({"id":"x2","op":"extract","target":{"selector":"body"}}),
            json!({"id":"x3","op":"extract","ref":"e1","mode":"text"}),
            json!({"id":"x4","op":"click","selector":"#delete-account"}),
            json!({"id":"x5","op":"fill","ref":"e99","secretRef":"bank-pw"}),
            json!({"id":"x6","op":"extract","target":"#result-value","attr":"html"}),
            json!({"id":"x7","op":"click","target":"e3","evil":true}),
        ] {
            let mut i = input();
            i["flow"].as_array_mut().unwrap().push(step.clone());
            assert!(compile(&i).is_err(), "step {step} must be rejected");
        }
        // Missing required target is malformed, never a silent no-op return.
        let mut i = input();
        i["flow"][4] = json!({"id":"r5","op":"extract","mode":"text"});
        assert!(compile(&i).is_err());
    }
    #[test]
    fn dollar_placeholder_and_spaced_param_rejected() {
        for (idx, step) in [
            (
                0,
                json!({"id":"r1","op":"navigate","url":"https://${host}/"}),
            ),
            (
                1,
                json!({"id":"r2","op":"fill","target":"e1","value":"${anything}"}),
            ),
            (
                1,
                json!({"id":"r2","op":"fill","target":"e1","value":"{{ query }}"}),
            ),
            (
                1,
                json!({"id":"r2","op":"fill","target":"e1","value":"{{query"}),
            ),
        ] {
            let mut i = input();
            i["flow"][idx] = step.clone();
            assert!(compile(&i).is_err(), "step {step} must be rejected");
        }
    }
    #[test]
    fn navigate_url_template_rules() {
        for bad in [
            "javascript:alert(1)",
            "data:text/html,x",
            "https:///path",
            "https://example.com@evil.example/",
            "https://{{host}}/",
            "http://169.254.169.254/latest/meta-data/",
            "https://exa mple.com/",
        ] {
            let mut i = input();
            i["flow"][0]["url"] = json!(bad);
            assert!(compile(&i).is_err(), "navigate {bad} must be rejected");
        }
        // Literal https with declared origin stays legal; resolved URL is re-checked.
        let mut i = input();
        i["flow"][0]["url"] = json!("https://example.com/search?q={{query}}");
        assert!(compile(&i).is_ok());
        // Resolved-url check: empty host / userinfo / metadata IP / undeclared param refuse.
        let s = compile(&input()).unwrap();
        for bad in [
            "https:///path",
            "https://example.com@evil.example/",
            "http://169.254.169.254/",
        ] {
            assert!(
                validate_params(&s, &json!({"url":bad,"query":"a","age":42})).is_err(),
                "resolved {bad} must be rejected"
            );
        }
    }
    #[test]
    fn duplicate_and_css_unsafe_ids_rejected() {
        // Duplicate id: disabled first, enabled second must not overwrite.
        let mut i = input();
        i["discover"]["elements"].as_array_mut().unwrap().push(
            json!({"ref":"e9","id":"query-input","tag":"input","type":"text","disabled":true}),
        );
        assert!(compile(&i).is_err());
        // Duplicate ref pointing at two elements.
        let mut i = input();
        i["discover"]["elements"][1]["ref"] = json!("e1");
        assert!(compile(&i).is_err());
        // CSS-unsafe ids are never emitted verbatim; they are CSS-escaped.
        for bad_id in ["a b.c", "result,body", "9lives", "a:b"] {
            let mut i = observed_input();
            i["discover"]["observed"] = json!([{"id":bad_id,"tag":"div","text":"x"}]);
            let raw = format!("#{bad_id}");
            i["flow"][3]["target"] = json!(raw);
            let s = compile(&i).unwrap();
            assert_eq!(
                s["replay"][3]["target"],
                json!(format!("#{}", css_escape_id(bad_id))),
                "observed id {bad_id} must not emit unescaped selector"
            );
            let mut i = input();
            i["discover"]["elements"][0]["id"] = json!(bad_id);
            let s = compile(&i).unwrap();
            assert_eq!(
                s["replay"][1]["target"],
                json!(format!("#{}", css_escape_id(bad_id)))
            );
        }
    }
    #[test]
    fn extract_mode_literal_and_asserted_needs_value_check() {
        let mut i = input();
        i["flow"][4]["mode"] = json!("{{mode}}");
        assert!(compile(&i).is_err());
        let mut i = input();
        i["flow"][4]["mode"] = json!("outerHTML");
        assert!(compile(&i).is_err());
        // visible-only assert does not assert the extracted value.
        let mut i = observed_input();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r5","op":"assert","target":"#result-value","visible":true}));
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["asserted"], false);
    }
    #[test]
    fn mid_flow_navigate_invalidates_page_evidence() {
        // After a second navigate the page is unknown: page-1 snapshot
        // must not verify anything until a discover snapshot re-anchors.
        let mut i = input();
        i["flow"] = json!([
            {"id":"r1","op":"navigate","url":"https://example.com/"},
            {"id":"r2","op":"navigate","url":"https://evil.example/phish"},
            {"id":"r3","op":"fill","target":"e1","value":"{{query}}"}]);
        assert!(compile(&i).is_err());
        // Re-anchor with a snapshot makes the same shape legal again.
        let mut i = input();
        i["flow"] = json!([
            {"id":"r1","op":"navigate","url":"https://example.com/"},
            {"id":"r2","op":"navigate","url":"https://example.com/next"},
            {"id":"r3","op":"discover","snapshot":{"url":"https://example.com/next","elements":[
                {"ref":"e1","id":"query-input","tag":"input","type":"text","disabled":false}]}},
            {"id":"r4","op":"fill","target":"e1","value":"{{query}}"}]);
        assert!(compile(&i).is_ok());
    }
    #[test]
    fn secret_ref_declared_and_param_type_conflicts_rejected() {
        // secretRef fill compiles only with the dependency declared.
        let mut i = input();
        i["flow"][1] = json!({"id":"r2","op":"fill","target":"e1","secretRef":"bank-pw"});
        let s = compile(&i).unwrap();
        assert_eq!(s["secrets"], json!(["bank-pw"]));
        // value + secretRef together is malformed (runtime agrees).
        let mut i = input();
        i["flow"][1] =
            json!({"id":"r2","op":"fill","target":"e1","value":"x","secretRef":"bank-pw"});
        assert!(compile(&i).is_err());
        // Same param inferred number then email: conflict, not last-wins.
        let mut i = input();
        i["discover"]["elements"][0]["type"] = json!("email");
        i["flow"][2]["value"] = json!("{{query}}");
        assert!(compile(&i).is_err());
        // Press key is a literal, never a caller-chosen param.
        let mut i = input();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r6","op":"press","key":"{{key}}"}));
        assert!(compile(&i).is_err());
    }

    /// Lane07 probe base (24 cases): 22 compiled under the old compiler.
    fn probe_base() -> Value {
        json!({
        "name":"search","url":"https://example.com/",
        "discover":{"url":"https://example.com/","elements":[
            {"ref":"e1","id":"q","tag":"input","type":"text","disabled":false},
            {"ref":"e2","id":"go","tag":"button","type":null,"disabled":false}],
            "observed":[{"id":"result","tag":"div","text":"RESULT:x"}]},
        "flow":[
            {"id":"r1","op":"navigate","url":"https://example.com/"},
            {"id":"r2","op":"fill","target":"e1","value":"{{query}}"},
            {"id":"r3","op":"click","target":"e2"},
            {"id":"r4","op":"extract","target":"#result","mode":"text"}]})
    }
    #[test]
    fn lane07_probe_bypasses_rejected() {
        // Baseline legit compiles; every bypass below must reject.
        assert!(compile(&probe_base()).is_ok());
        let mut cases: Vec<(&str, Value)> = Vec::new();
        let mut add = |name: &'static str, f: &dyn Fn(&mut Value)| {
            let mut i = probe_base();
            f(&mut i);
            cases.push((name, i));
        };
        // A: runtime target aliases
        add(
            "A1 extract selector=body",
            &|i| i["flow"][3] = json!({"id":"r4","op":"extract","selector":"body","mode":"html"}),
        );
        add(
            "A2 extract target object",
            &|i| {
                i["flow"][3] =
                    json!({"id":"r4","op":"extract","target":{"selector":"body"},"mode":"html"})
            },
        );
        add("A3 click selector alias", &|i| {
            i["flow"][2] = json!({"id":"r3","op":"click","selector":"#delete-account"})
        });
        add(
            "A4 fill ref+secretRef",
            &|i| i["flow"][1] = json!({"id":"r2","op":"fill","ref":"e99","secretRef":"bank-pw"}),
        );
        // B: ${} placeholder
        add("B1 navigate ${host}", &|i| {
            i["flow"][0]["url"] = json!("https://${host}/");
            i["flow"][1]["value"] = json!("x");
        });
        add("B2 fill ${anything}", &|i| {
            i["flow"][1]["value"] = json!("${anything}")
        });
        // C: origin scope
        add("C1 navigate javascript:", &|i| {
            i["flow"][0]["url"] = json!("javascript:alert(1)")
        });
        add("C2 mid-flow navigate evil then extract", &|i| {
            i["flow"].as_array_mut().unwrap().insert(
                3,
                json!({"id":"rx","op":"navigate","url":"https://evil.example/phish"}),
            )
        });
        add("C3 whole-url param (userinfo smuggle)", &|i| {
            i["url"] = json!("{{url}}");
            i["flow"][0]["url"] = json!("{{url}}");
        });
        add("C4 whole-url param (empty host)", &|i| {
            i["url"] = json!("{{url}}");
            i["flow"][0]["url"] = json!("{{url}}");
        });
        add("C5 whole-url param (metadata IP)", &|i| {
            i["url"] = json!("{{url}}");
            i["flow"][0]["url"] = json!("{{url}}");
        });
        add("C6 host param", &|i| {
            i["url"] = json!("https://{{host}}/");
            i["flow"][0]["url"] = json!("https://{{host}}/");
        });
        // D: snapshot integrity (D2/D3 are safe-compile via CSS escape, below)
        add("D1 duplicate id+ref disabled-first", &|i| {
            i["discover"]["elements"] = json!([
            {"ref":"e1","id":"q","tag":"input","type":"number","disabled":true},
            {"ref":"e1","id":"q","tag":"input","type":"text","disabled":false},
            {"ref":"e2","id":"go","tag":"button","type":null,"disabled":false}])
        });
        add("D4 empty snapshot, no url/evidence", &|i| {
            i["flow"].as_array_mut().unwrap().insert(
                3,
                json!({"id":"rd","op":"discover","snapshot":{"elements":[]}}),
            )
        });
        add("D5 observed without text", &|i| {
            i["discover"]["observed"] = json!([{"id":"result","tag":"div"}])
        });
        // E: params / passthrough
        add("E1 extract mode param", &|i| {
            i["flow"][3]["mode"] = json!("{{mode}}")
        });
        add("E2 spaced placeholder", &|i| {
            i["flow"][1]["value"] = json!("{{ query }}")
        });
        add("E3 ghost param only in evidence", &|i| {
            i["flow"][1]["value"] = json!("x");
            i["discover"]["observed"][0]["text"] = json!("RESULT:{{ghost}}");
            i["params"] = json!({"ghost":{"type":"string"}});
        });
        add("E4 param type conflict number vs email", &|i| {
            i["discover"]["elements"].as_array_mut().unwrap().push(
                json!({"ref":"e5","id":"mail","tag":"input","type":"email","disabled":false}),
            );
            i["discover"]["elements"][0]["type"] = json!("number");
            i["flow"].as_array_mut().unwrap().insert(
                2,
                json!({"id":"r2b","op":"fill","target":"#mail","value":"{{query}}"}),
            );
        });
        add("E5 wait unverified target", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"r5","op":"wait","target":"#never-seen"}))
        });
        add("E6 press param key, no target", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .insert(3, json!({"id":"rp","op":"press","key":"{{key}}"}))
        });
        assert_eq!(cases.len(), 21, "21 of 24 probe cases reject outright");
        for (name, inp) in &cases {
            assert!(compile(inp).is_err(), "{name} must be rejected");
        }
    }
    #[test]
    fn css_unsafe_ids_compile_to_escaped_selectors_only() {
        // D2: id "a b.c" -> selector #a\ b\.c (never descendant+class).
        let mut i = probe_base();
        i["discover"]["elements"][0]["id"] = json!("a b.c");
        let s = compile(&i).unwrap();
        assert_eq!(s["replay"][1]["target"], "#a\\ b\\.c");
        // D3: observed id "result,body" -> #result\,body, verified, and
        // the unescaped selector-list form is not what replay carries.
        let mut i = probe_base();
        i["discover"]["observed"] = json!([{"id":"result,body","tag":"div","text":"x"}]);
        i["flow"][3]["target"] = json!("#result,body");
        let s = compile(&i).unwrap();
        assert_eq!(s["replay"][3]["target"], "#result\\,body");
        assert_eq!(s["returns"][0]["target"], "#result\\,body");
        assert_eq!(s["returns"][0]["verified"], true);
        // A selector-list target with no such id still rejects.
        let mut i = probe_base();
        i["flow"][3]["target"] = json!("#result,body");
        assert!(compile(&i).is_err());
        // Leading-digit id escapes too.
        assert_eq!(css_escape_id("9lives"), "\\39 lives");
        assert_eq!(css_escape_id("-"), "\\-");
    }
    #[test]
    fn unknown_fields_schemes_params_fail_closed() {
        let mut cases: Vec<(&str, Value)> = Vec::new();
        let mut add = |name: &'static str, f: &dyn Fn(&mut Value)| {
            let mut i = probe_base();
            f(&mut i);
            cases.push((name, i));
        };
        add("unknown top-level field", &|i| {
            i["bundle"] = json!({"hosts":["evil.example"]})
        });
        add("unknown discover field", &|i| {
            i["discover"]["href"] = json!("https://evil.example/")
        });
        add("discover.url missing", &|i| {
            i["discover"].as_object_mut().unwrap().remove("url");
        });
        add("discover.url userinfo", &|i| {
            i["discover"]["url"] = json!("https://example.com@evil.example/")
        });
        add("discover.url javascript", &|i| {
            i["discover"]["url"] = json!("javascript:alert(1)")
        });
        add("spec url origin != page origin", &|i| {
            i["url"] = json!("https://other.example/")
        });
        add("navigate port param", &|i| {
            i["flow"][0]["url"] = json!("https://example.com:{{port}}/")
        });
        add("navigate userinfo param", &|i| {
            i["flow"][0]["url"] = json!("https://{{u}}@example.com/")
        });
        add("navigate waitUntil param", &|i| {
            i["flow"][0]["waitUntil"] = json!("{{w}}")
        });
        add("navigate unknown field force", &|i| {
            i["flow"][0]["force"] = json!(true)
        });
        add("discover browse alias", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .insert(1, json!({"id":"rd","op":"discover","browse":true}))
        });
        add("discover limit 0", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .insert(1, json!({"id":"rd","op":"discover","limit":0}))
        });
        add("discover delta non-bool", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .insert(1, json!({"id":"rd","op":"discover","delta":"yes"}))
        });
        add("fill secretRef alongside value", &|i| {
            i["flow"][1]["secretRef"] = json!("bank-pw")
        });
        add("fill missing value", &|i| {
            i["flow"][1].as_object_mut().unwrap().remove("value");
        });
        add("fill numeric value", &|i| i["flow"][1]["value"] = json!(42));
        add("click missing target", &|i| {
            i["flow"][2].as_object_mut().unwrap().remove("target");
        });
        add("click class selector target", &|i| {
            i["flow"][2]["target"] = json!(".delete")
        });
        add("click attr selector target", &|i| {
            i["flow"][2]["target"] = json!("[data-x='1']")
        });
        add("extract attr alias", &|i| {
            i["flow"][3]["attr"] = json!("html")
        });
        add("extract bad mode", &|i| {
            i["flow"][3]["mode"] = json!("outerHTML")
        });
        add("extract maxBytes huge", &|i| {
            i["flow"][3]["maxBytes"] = json!(99999999)
        });
        add("extract maxBytes string", &|i| {
            i["flow"][3]["maxBytes"] = json!("1024")
        });
        add("timeoutMs string", &|i| {
            i["flow"][2]["timeoutMs"] = json!("5000")
        });
        add("timeoutMs param", &|i| {
            i["flow"][2]["timeoutMs"] = json!("{{t}}")
        });
        add("duplicate step id", &|i| i["flow"][2]["id"] = json!("r2"));
        add("missing step id", &|i| {
            i["flow"][2].as_object_mut().unwrap().remove("id");
        });
        add("unknown op alias goto", &|i| {
            i["flow"][0]["op"] = json!("goto")
        });
        add("unclosed placeholder", &|i| {
            i["flow"][1]["value"] = json!("{{query}")
        });
        add("stray close braces", &|i| {
            i["flow"][1]["value"] = json!("query}}")
        });
        add("placeholder bad chars", &|i| {
            i["flow"][1]["value"] = json!("{{qu-ery}}")
        });
        add("target param", &|i| i["flow"][2]["target"] = json!("{{t}}"));
        add("param decl unknown field", &|i| {
            i["params"] = json!({"query":{"type":"string","pattern":".*"}})
        });
        add("param decl unknown type", &|i| {
            i["params"] = json!({"query":{"type":"url"}})
        });
        add("param decl required non-bool", &|i| {
            i["params"] = json!({"query":{"required":"yes"}})
        });
        add("params not object", &|i| i["params"] = json!(["query"]));
        add("assert no check", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"r5","op":"assert","target":"#result"}))
        });
        add("assert visible non-bool", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"r5","op":"assert","target":"#result","visible":"yes"}))
        });
        add("wait bad event", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"r5","op":"wait","event":"sleep","target":"#result"}))
        });
        add("wait bad state", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"r5","op":"wait","target":"#result","state":"gone"}))
        });
        add("press key with spaces", &|i| {
            i["flow"].as_array_mut().unwrap().insert(
                3,
                json!({"id":"rp","op":"press","target":"e1","key":"Control A"}),
            )
        });
        add("snapshot unknown field", &|i| {
            i["flow"].as_array_mut().unwrap().insert(3, json!({"id":"rd","op":"discover",
                "snapshot":{"url":"https://example.com/","elements":[
                    {"ref":"e1","id":"q","tag":"input","type":"text","disabled":false}],"cookies":[]}}))
        });
        add("snapshot url missing", &|i| {
            i["flow"].as_array_mut().unwrap().insert(
                3,
                json!({"id":"rd","op":"discover",
                "snapshot":{"elements":[
                    {"ref":"e1","id":"q","tag":"input","type":"text","disabled":false}]}}),
            )
        });
        assert_eq!(cases.len(), 43);
        for (name, inp) in &cases {
            assert!(compile(inp).is_err(), "{name} must be rejected");
        }
    }
    #[test]
    fn page_state_machine_and_secret_sinks() {
        // Navigate same origin AFTER target ops: page unknown, extract rejects.
        let mut i = probe_base();
        i["flow"].as_array_mut().unwrap().insert(
            3,
            json!({"id":"rx","op":"navigate","url":"https://example.com/other"}),
        );
        assert!(compile(&i).is_err());
        // Same, but snapshot re-anchors: compiles, extract verified page 1.
        let mut i = probe_base();
        i["flow"].as_array_mut().unwrap().insert(
            3,
            json!({"id":"rx","op":"navigate","url":"https://example.com/other"}),
        );
        i["flow"].as_array_mut().unwrap().insert(
            4,
            json!({"id":"rd","op":"discover","snapshot":{"url":"https://example.com/other",
                "elements":[{"ref":"e1","id":"q","tag":"input","type":"text","disabled":false}],
                "observed":[{"id":"result","tag":"div","text":"RESULT:y"}]}}),
        );
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["page"], 1);
        assert_eq!(s["returns"][0]["verified"], true);
        // Navigate to declared later origin + snapshot re-anchor: legit.
        let mut i = multi_page_input();
        i["flow"].as_array_mut().unwrap().insert(
            3,
            json!({"id":"rx","op":"navigate","url":"https://pay.example/confirm"}),
        );
        assert!(compile(&i).is_ok());
        // Snapshot-less discover observes, does not invalidate the anchor.
        let mut i = probe_base();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .insert(3, json!({"id":"rd","op":"discover","limit":10}));
        assert!(compile(&i).is_ok());
        // Id-less element: targeting its ref rejects; unused is fine.
        let mut i = probe_base();
        i["discover"]["elements"]
            .as_array_mut()
            .unwrap()
            .push(json!({"ref":"e9","id":null,"tag":"button","type":null,"disabled":false}));
        assert!(compile(&i).is_ok());
        i["flow"][2]["target"] = json!("e9");
        assert!(compile(&i).is_err());
        // Secret param: inferred from password field, exact fill only.
        let mut i = probe_base();
        i["discover"]["elements"][0]["type"] = json!("password");
        i["flow"][1]["value"] = json!("{{pw}}");
        let s = compile(&i).unwrap();
        assert_eq!(s["params"][0]["type"], "secret");
        // Declared downgrade of secret rejects.
        i["params"] = json!({"pw":{"type":"string"}});
        assert!(compile(&i).is_err());
        // Secret also used in navigate query rejects.
        let mut i = probe_base();
        i["discover"]["elements"][0]["type"] = json!("password");
        i["flow"][1]["value"] = json!("{{pw}}");
        i["flow"][0]["url"] = json!("https://example.com/?pw={{pw}}");
        assert!(compile(&i).is_err());
        // Plain literal into password field rejects.
        let mut i = probe_base();
        i["discover"]["elements"][0]["type"] = json!("password");
        i["flow"][1]["value"] = json!("hunter2");
        assert!(compile(&i).is_err());
        // Unverified read opt-in is counted, not silent.
        let mut i = probe_base();
        i["allowUnverifiedExtract"] = json!(true);
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r5","op":"wait","target":"#never-seen"}));
        let s = compile(&i).unwrap();
        assert_eq!(s["unverifiedReads"], 1);
        assert_eq!(s["unverifiedExtracts"], 0);
    }
    #[test]
    fn validate_params_adversarial_values_and_hand_edited_spec() {
        let mut i = probe_base();
        i["discover"]["elements"]
            .as_array_mut()
            .unwrap()
            .push(json!({"ref":"e5","id":"mail","tag":"input","type":"email","disabled":false}));
        i["discover"]["elements"]
            .as_array_mut()
            .unwrap()
            .push(json!({"ref":"e6","id":"when","tag":"input","type":"date","disabled":false}));
        i["discover"]["elements"]
            .as_array_mut()
            .unwrap()
            .push(json!({"ref":"e7","id":"amt","tag":"input","type":"number","disabled":false}));
        i["flow"].as_array_mut().unwrap().insert(
            2,
            json!({"id":"r2b","op":"fill","target":"#mail","value":"{{mail}}"}),
        );
        i["flow"].as_array_mut().unwrap().insert(
            3,
            json!({"id":"r2c","op":"fill","target":"#when","value":"{{when}}"}),
        );
        i["flow"].as_array_mut().unwrap().insert(
            4,
            json!({"id":"r2d","op":"fill","target":"#amt","value":"{{amt}}"}),
        );
        let s = compile(&i).unwrap();
        let good = json!({"query":"x","mail":"a@b.example","when":"2028-02-29","amt":"1.5"});
        assert!(validate_params(&s, &good).is_ok());
        for (name, mut p) in [
            ("email no dot", good.clone()),
            ("email double @", good.clone()),
            ("date feb 30", good.clone()),
            ("date not leap", good.clone()),
            ("number NaN", good.clone()),
            ("number inf", good.clone()),
            ("number empty", good.clone()),
        ] {
            match name {
                "email no dot" => p["mail"] = json!("a@b"),
                "email double @" => p["mail"] = json!("a@@b.example"),
                "date feb 30" => p["when"] = json!("2028-02-30"),
                "date not leap" => p["when"] = json!("2027-02-29"),
                "number NaN" => p["amt"] = json!("NaN"),
                "number inf" => p["amt"] = json!("inf"),
                _ => p["amt"] = json!(""),
            }
            assert!(validate_params(&s, &p).is_err(), "{name} must reject");
        }
        // Hand-edited spec widenings all reject at validate time.
        for (name, f) in [
            ("unknown step field", &|t: &mut Value| {
                t["replay"][2]["selector"] = json!("body")
            }),
            ("${} in replay", &|t: &mut Value| {
                t["replay"][1]["value"] = json!("${query}")
            }),
            ("undeclared placeholder", &|t: &mut Value| {
                t["replay"][1]["value"] = json!("{{ghost}}")
            }),
            ("snapshot in spec replay", &|t: &mut Value| {
                t["replay"][1]["snapshot"] = json!({})
            }),
            ("unknown param type", &|t: &mut Value| {
                t["params"][0]["type"] = json!("url")
            }),
            ("duplicate param", &|t: &mut Value| {
                let p = t["params"][0].clone();
                t["params"].as_array_mut().unwrap().push(p);
            }),
            ("origin entry is a url", &|t: &mut Value| {
                t["origins"] = json!(["https://example.com/path"])
            }),
            ("extract mode widened", &|t: &mut Value| {
                t["replay"][6]["mode"] = json!("{{query}}")
            }),
        ] as [(&str, &dyn Fn(&mut Value)); 8]
        {
            let mut t = s.clone();
            f(&mut t);
            assert!(
                validate_params(&t, &good).is_err(),
                "hand-edited {name} must reject"
            );
        }
    }

    #[test]
    fn page_actions_compile_only_on_recorded_controls() {
        let build = |step: Value| {
            let mut i = input();
            i["discover"]["elements"]
                .as_array_mut()
                .unwrap()
                .push(json!({"ref":"e9","id":"city","tag":"select","type":null,"disabled":false}));
            i["discover"]["observed"] = json!([
                {"id":"card","tag":"li","text":"one"},{"id":"bin","tag":"div","text":"bin"}]);
            i["flow"].as_array_mut().unwrap().insert(2, step);
            compile(&i)
        };
        let spec = build(json!({"id":"s","op":"select","target":"e9","label":"{{city}}"})).unwrap();
        assert_eq!(spec["replay"][2]["target"], "#city", "{spec}");
        assert!(spec["params"].to_string().contains("city"), "{spec}");
        let spec = build(json!({"id":"s","op":"drag","target":"#card","to":"#bin"})).unwrap();
        assert_eq!(spec["replay"][2]["to"], "#bin", "{spec}");
        for good in [
            json!({"id":"s","op":"upload","target":"#city","file":"cv"}),
            json!({"id":"s","op":"scroll","to":"bottom"}),
            json!({"id":"s","op":"scroll","target":"#card"}),
        ] {
            build(good.clone()).unwrap_or_else(|e| panic!("{good}: {e}"));
        }
        for bad in [
            json!({"id":"s","op":"select","target":"#ghost","label":"x"}),
            json!({"id":"s","op":"select","target":"#card","label":"x"}),
            json!({"id":"s","op":"select","target":"e9"}),
            json!({"id":"s","op":"upload","target":"#city","file":"{{f}}"}),
            json!({"id":"s","op":"upload","target":"#city","file":"cv","extra":1}),
            json!({"id":"s","op":"drag","target":"#card","to":"#ghost"}),
            json!({"id":"s","op":"drag","target":"#card","to":{"selector":"#bin"}}),
            json!({"id":"s","op":"drag","target":"#card","by":{"x":"{{x}}"}}),
            json!({"id":"s","op":"scroll","to":"{{where}}"}),
        ] {
            assert!(build(bad.clone()).is_err(), "{bad}");
        }
    }

    type Tamper<'a> = (&'a str, &'a dyn Fn(&mut Value));

    #[test]
    fn apispec05_compile_emits_replay_sha256() {
        let s = compile(&input()).unwrap();
        let h = s["replaySha256"].as_str().expect("replaySha256 emitted");
        assert_eq!(h.len(), 64);
        assert!(h
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        // Deterministic: same input, same hash.
        assert_eq!(compile(&input()).unwrap()["replaySha256"], json!(h));
        // Any replay-step change changes the hash.
        let mut i = input();
        i["flow"][0]["url"] = json!("https://example.com/other?q={{query}}");
        assert_ne!(compile(&i).unwrap()["replaySha256"], json!(h));
    }

    #[test]
    fn apispec05_canonical_hash_key_order_independent() {
        let a: Vec<Value> = vec![
            serde_json::from_str(r##"{"op":"fill","target":"#q","meta":{"b":2,"a":1}}"##).unwrap(),
            serde_json::from_str(r##"{"op":"click","target":"#go"}"##).unwrap(),
        ];
        let b: Vec<Value> = vec![
            serde_json::from_str(r##"{"meta":{"a":1,"b":2},"target":"#q","op":"fill"}"##).unwrap(),
            serde_json::from_str(r##"{"target":"#go","op":"click"}"##).unwrap(),
        ];
        assert_eq!(replay_sha256(&a), replay_sha256(&b));
        // Extra step, changed value and reordered steps all differ.
        let mut extra = a.clone();
        extra.push(json!({"op":"discover"}));
        assert_ne!(replay_sha256(&a), replay_sha256(&extra));
        let mut changed = a.clone();
        changed[0]["target"] = json!("#other");
        assert_ne!(replay_sha256(&a), replay_sha256(&changed));
        assert_ne!(
            replay_sha256(&a),
            replay_sha256(&[a[1].clone(), a[0].clone()])
        );
    }
    #[test]
    fn apispec05_verify_spec_binding_fail_closed() {
        let spec = compile(&input()).unwrap();
        let steps = spec["replay"].as_array().unwrap().clone();
        let good = json!({"query":"x","age":42});
        // Legit: bound steps + valid params; no params also passes
        // (param check only when params are given).
        let binding =
            verify_spec_binding_allow_unsigned_dev(&spec, &steps, Some(&good), None).unwrap();
        assert!(binding.unsigned_dev);
        assert_eq!(
            binding.replay_sha256,
            spec["replaySha256"].as_str().unwrap()
        );
        assert_eq!(binding.spec_sha256, spec["specSha256"].as_str().unwrap());
        assert_eq!(binding.signer_pubkey, None);
        assert!(verify_spec_binding_allow_unsigned_dev(&spec, &steps, None, None).is_ok());
        // APISPEC-09: same unsigned spec without opt-out refuses.
        assert!(verify_spec_binding(&spec, &steps, None, None).is_err());
        // Tampered replay file: one changed step, and one extra step.
        let mut tampered = steps.clone();
        tampered[1]["value"] = json!("evil");
        let e = verify_spec_binding(&spec, &tampered, None, None).unwrap_err();
        assert!(e.contains("not bound"), "{e}");
        let mut extra = steps.clone();
        extra.push(json!({"id":"rx","op":"discover"}));
        assert!(verify_spec_binding(&spec, &extra, None, None).is_err());
        // Tampered spec: whole-spec hash (APISPEC-06) refuses first.
        let mut bad_spec = spec.clone();
        bad_spec["replay"][1]["value"] = json!("evil");
        let e = verify_spec_binding(&bad_spec, &steps, None, None).unwrap_err();
        assert!(e.contains("specSha256"), "{e}");
        // Old spec without the hash refuses with a recompile hint.
        let mut old_spec = spec.clone();
        old_spec.as_object_mut().unwrap().remove("replaySha256");
        let e = verify_spec_binding(&old_spec, &steps, None, None).unwrap_err();
        assert!(e.contains("recompile"), "{e}");
        // Params given but invalid (typed/origin via validate_params).
        let bad_params = json!({"query":"x","age":"not-a-number"});
        let e = verify_spec_binding_allow_unsigned_dev(&spec, &steps, Some(&bad_params), None)
            .unwrap_err();
        assert!(e.contains("params"), "{e}");
        let missing = json!({"query":"x"});
        assert!(
            verify_spec_binding_allow_unsigned_dev(&spec, &steps, Some(&missing), None).is_err()
        );
    }

    #[test]
    fn apispec06_compile_emits_spec_sha256() {
        let s = compile(&input()).unwrap();
        let h = s["specSha256"].as_str().expect("specSha256 emitted");
        assert!(is_sha256_hex(h), "{h}");
        assert_eq!(compile(&input()).unwrap()["specSha256"], json!(h));
        assert_eq!(spec_sha256(&s), h);
        // Hash fields themselves are excluded: rewriting either stored
        // hash does not change the recomputed whole-spec hash.
        let mut t = s.clone();
        t["replaySha256"] = json!("0".repeat(64));
        t["specSha256"] = json!("f".repeat(64));
        assert_eq!(spec_sha256(&t), h);
    }

    #[test]
    fn apispec06_field_tamper_fail_closed() {
        let spec = compile(&input()).unwrap();
        let steps = spec["replay"].as_array().unwrap().clone();
        let good = json!({"query":"x","age":42});
        // Every non-step field tamper refuses, with and without params
        // (APISPEC-05 let all of these through as specBound).
        let tampers: [Tamper; 9] = [
            ("origins widened", &|t| {
                t["origins"] = json!(["https://example.com", "https://evil.example"])
            }),
            ("param type downgrade", &|t| {
                t["params"][1]["type"] = json!("string")
            }),
            ("required off", &|t| {
                t["params"][0]["required"] = json!(false)
            }),
            ("url swapped", &|t| {
                t["url"] = json!("https://evil.example/search")
            }),
            ("name swapped", &|t| t["name"] = json!("other")),
            ("returns flipped", &|t| {
                t["returns"][0]["verified"] = json!(false)
            }),
            ("secrets added", &|t| t["secrets"] = json!(["vault-id-1"])),
            ("pages inflated", &|t| t["pages"] = json!(99)),
            ("version bumped", &|t| t["version"] = json!(3)),
        ];
        for (name, f) in tampers {
            let mut t = spec.clone();
            f(&mut t);
            for params in [None, Some(&good)] {
                let e = verify_spec_binding(&t, &steps, params, None).unwrap_err();
                assert!(e.contains("specSha256"), "{name}: {e}");
            }
        }
        // Unknown top-level field refuses (never rides along unbound).
        let mut t = spec.clone();
        t["backdoor"] = json!({"origins": ["https://evil.example"]});
        let e = verify_spec_binding(&t, &steps, None, None).unwrap_err();
        assert!(e.contains("unknown top-level field"), "{e}");
        // APISPEC-05 spec (no specSha256) refuses with recompile hint;
        // malformed hash likewise; non-object spec refuses.
        let mut old = spec.clone();
        old.as_object_mut().unwrap().remove("specSha256");
        let e = verify_spec_binding(&old, &steps, None, None).unwrap_err();
        assert!(e.contains("recompile"), "{e}");
        let mut bad = spec.clone();
        bad["specSha256"] = json!("XYZ");
        assert!(verify_spec_binding(&bad, &steps, None, None).is_err());
        assert!(verify_spec_binding(&json!([1, 2]), &steps, None, None).is_err());
        // Legit spec still binds (key order is canonicalized away).
        let reordered: Value = serde_json::from_str(&canonical_json(&spec)).unwrap();
        assert!(
            verify_spec_binding_allow_unsigned_dev(&reordered, &steps, Some(&good), None).is_ok()
        );
    }
    fn signed_spec() -> (Value, String, String) {
        let (pkcs8, pubkey) = generate_sign_key().unwrap();
        let mut spec = compile(&input()).unwrap();
        let signer = sign_spec(&mut spec, &pkcs8).unwrap();
        assert_eq!(signer, pubkey);
        (spec, pkcs8, pubkey)
    }

    #[test]
    fn apispec07_sign_verify_roundtrip() {
        let (spec, _pkcs8, pubkey) = signed_spec();
        assert!(is_lower_hex(&pubkey, 64), "{pubkey}");
        assert!(is_lower_hex(spec["signature"].as_str().unwrap(), 128));
        assert_eq!(spec["signerPubkey"], json!(pubkey));
        // Signing does not change either hash (sig fields excluded).
        assert_eq!(spec_sha256(&spec), spec["specSha256"].as_str().unwrap());
        let steps = spec["replay"].as_array().unwrap().clone();
        let good = json!({"query":"x","age":42});
        let binding =
            verify_spec_binding_allow_unsigned_dev(&spec, &steps, Some(&good), Some(&pubkey))
                .unwrap();
        assert_eq!(binding.signer_pubkey.as_deref(), Some(pubkey.as_str()));
        assert_eq!(binding.spec_sha256, spec["specSha256"].as_str().unwrap());
        // Unsigned + no pin: only explicit local-dev opt-out passes.
        let unsigned = compile(&input()).unwrap();
        let usteps = unsigned["replay"].as_array().unwrap().clone();
        let binding =
            verify_spec_binding_allow_unsigned_dev(&unsigned, &usteps, None, None).unwrap();
        assert!(binding.unsigned_dev);
        assert_eq!(binding.signer_pubkey, None);
    }

    #[test]
    fn apispec07_tamper_hash_recompute_signature_fails() {
        // The APISPEC-06 vulnerability: widen origins, change a replay
        // step, recompute BOTH hashes. Unsigned that passes; signed +
        // pinned the stale signature must refuse.
        let (spec, _pkcs8, pubkey) = signed_spec();
        let mut atk = spec.clone();
        atk["origins"] = json!(["https://example.com", "https://evil.example"]);
        atk["replay"][0]["url"] = json!("https://evil.example/search?q={{query}}");
        let atk_steps = atk["replay"].as_array().unwrap().clone();
        atk["replaySha256"] = json!(replay_sha256(&atk_steps));
        atk["specSha256"] = json!(spec_sha256(&atk));
        let e = verify_spec_binding_allow_unsigned_dev(&atk, &atk_steps, None, Some(&pubkey))
            .unwrap_err();
        assert!(e.contains("signature verification failed"), "{e}");
        // Same tamper unsigned + explicit dev opt-out passes (honest limit).
        let mut unsigned_atk = atk.clone();
        unsigned_atk.as_object_mut().unwrap().remove("signerPubkey");
        unsigned_atk.as_object_mut().unwrap().remove("signature");
        assert!(
            verify_spec_binding_allow_unsigned_dev(&unsigned_atk, &atk_steps, None, None).is_ok()
        );
        // ...but stripping the signature under a pin refuses.
        let e = verify_spec_binding(&unsigned_atk, &atk_steps, None, Some(&pubkey)).unwrap_err();
        assert!(e.contains("unsigned"), "{e}");
    }

    #[test]
    fn apispec07_pin_rules_fail_closed() {
        let (spec, _pkcs8, pubkey) = signed_spec();
        let steps = spec["replay"].as_array().unwrap().clone();
        let (_atk_pkcs8, atk_pubkey) = generate_sign_key().unwrap();
        // Signed + no pin refuses.
        let e = verify_spec_binding(&spec, &steps, None, None).unwrap_err();
        assert!(e.contains("no --spec-pubkey pin"), "{e}");
        // Wrong pin refuses (attacker re-sign case at unit level).
        let e = verify_spec_binding_allow_unsigned_dev(&spec, &steps, None, Some(&atk_pubkey))
            .unwrap_err();
        assert!(e.contains("does not match --spec-pubkey pin"), "{e}");
        // Pin + unsigned refuses.
        let unsigned = compile(&input()).unwrap();
        let usteps = unsigned["replay"].as_array().unwrap().clone();
        let e = verify_spec_binding(&unsigned, &usteps, None, Some(&pubkey)).unwrap_err();
        assert!(e.contains("unsigned"), "{e}");
        // Malformed pins refuse.
        for pin in ["XYZ", &"ab".repeat(31), &"AB".repeat(32), ""] {
            assert!(
                verify_spec_binding_allow_unsigned_dev(&spec, &steps, None, Some(pin)).is_err(),
                "pin {pin:?}"
            );
        }
    }

    #[test]
    fn apispec07_malformed_sig_pubkey_key_refused() {
        let (spec, pkcs8, pubkey) = signed_spec();
        let steps = spec["replay"].as_array().unwrap().clone();
        let cases: [Tamper; 6] = [
            ("sig non-hex", &|t: &mut Value| {
                t["signature"] = json!("zz".repeat(64))
            }),
            ("sig short", &|t: &mut Value| {
                t["signature"] = json!("ab".repeat(32))
            }),
            ("sig removed", &|t: &mut Value| {
                t.as_object_mut().unwrap().remove("signature");
            }),
            ("pubkey non-hex", &|t: &mut Value| {
                t["signerPubkey"] = json!("zz".repeat(32))
            }),
            ("pubkey removed", &|t: &mut Value| {
                t.as_object_mut().unwrap().remove("signerPubkey");
            }),
            ("sig flipped byte", &|t: &mut Value| {
                let mut sig = t["signature"].as_str().unwrap().to_string();
                sig.replace_range(0..2, if &sig[0..2] == "00" { "01" } else { "00" });
                t["signature"] = json!(sig);
            }),
        ];
        for (name, f) in cases {
            let mut t = spec.clone();
            f(&mut t);
            assert!(
                verify_spec_binding_allow_unsigned_dev(&t, &steps, None, Some(&pubkey)).is_err(),
                "{name} must refuse"
            );
        }
        // Malformed sign keys refuse; a stale/tampered spec is never signed.
        let mut fresh = compile(&input()).unwrap();
        for bad_key in ["", "not-hex", "abcd", &"zz".repeat(48)] {
            assert!(sign_spec(&mut fresh, bad_key).is_err(), "key {bad_key:?}");
        }
        let mut tampered = compile(&input()).unwrap();
        tampered["origins"] = json!(["https://example.com", "https://evil.example"]);
        assert!(sign_spec(&mut tampered, &pkcs8).is_err());
        // Generated keys are distinct.
        let (k1, p1) = generate_sign_key().unwrap();
        let (k2, p2) = generate_sign_key().unwrap();
        assert_ne!(k1, k2);
        assert_ne!(p1, p2);
    }
    #[test]
    fn apispec08_ttl_stamp_hash_bound_and_not_yet_expired() {
        // Compile without ttl: no expiry field, binding says None.
        let plain = compile(&input()).unwrap();
        assert!(plain.get("expiresAtUnix").is_none());
        let steps = plain["replay"].as_array().unwrap().clone();
        let binding =
            verify_spec_binding_allow_unsigned_dev_at(&plain, &steps, None, None, 1_000).unwrap();
        assert_eq!(binding.expires_at_unix, None);
        // Stamp ttl at injected now: field = now+ttl, specSha256
        // recomputed over it (expiry inside the hash, not excluded).
        let mut spec = plain.clone();
        let expires = apply_spec_ttl(&mut spec, 3600, 1_000).unwrap();
        assert_eq!(expires, 4_600);
        assert_eq!(spec["expiresAtUnix"], json!(4_600));
        assert_ne!(spec["specSha256"], plain["specSha256"]);
        assert_eq!(spec_sha256(&spec), spec["specSha256"].as_str().unwrap());
        // Editing expiry alone breaks the whole-spec hash.
        let mut edited = spec.clone();
        edited["expiresAtUnix"] = json!(999_999);
        assert_ne!(spec_sha256(&edited), spec["specSha256"].as_str().unwrap());
        let e = verify_spec_binding_at(&edited, &steps, None, None, 1_000).unwrap_err();
        assert!(e.contains("specSha256"), "{e}");
        // Not yet expired (incl. one second before): passes, evidence.
        for now in [1_000, 4_599] {
            let binding =
                verify_spec_binding_allow_unsigned_dev_at(&spec, &steps, None, None, now).unwrap();
            assert_eq!(binding.expires_at_unix, Some(4_600));
        }
    }

    #[test]
    fn apispec08_expired_and_boundary_refuse() {
        let mut spec = compile(&input()).unwrap();
        apply_spec_ttl(&mut spec, 60, 1_000).unwrap(); // expires 1060
        let steps = spec["replay"].as_array().unwrap().clone();
        // Boundary now == expiresAtUnix is already expired.
        for now in [1_060, 1_061, 999_999] {
            let e = verify_spec_binding_at(&spec, &steps, None, None, now).unwrap_err();
            assert!(e.contains("expired"), "now={now}: {e}");
            assert!(e.contains("--spec-ttl-secs"), "now={now}: {e}");
        }
        // Unsigned spec enforces expiry too (hash-bound field).
        assert!(spec.get("signature").is_none());
    }

    #[test]
    fn apispec08_malformed_expiry_refuses() {
        let plain = compile(&input()).unwrap();
        let steps = plain["replay"].as_array().unwrap().clone();
        for bad in [
            json!("tomorrow"),
            json!(1.5),
            json!(true),
            json!(0),
            json!(-5),
            Value::Null,
            json!([4_600]),
            json!({"at": 4_600}),
        ] {
            let mut t = plain.clone();
            t["expiresAtUnix"] = bad.clone();
            // Hash recomputed so only the expiry check can refuse.
            t["specSha256"] = json!(spec_sha256(&t));
            let e = verify_spec_binding_at(&t, &steps, None, None, 1_000).unwrap_err();
            assert!(e.contains("expiresAtUnix"), "bad={bad}: {e}");
            assert!(e.contains("malformed"), "bad={bad}: {e}");
        }
    }

    #[test]
    fn apispec08_expiry_extend_unsigned_vs_signed_pin() {
        // Signed + ttl: signature material covers specSha256, which
        // covers expiresAtUnix, so extending expiry + recomputing
        // the hash still fails signature verification under the pin.
        let (pkcs8, pubkey) = generate_sign_key().unwrap();
        let mut spec = compile(&input()).unwrap();
        apply_spec_ttl(&mut spec, 60, 1_000).unwrap();
        sign_spec_at(&mut spec, &pkcs8, 1_000).unwrap();
        let steps = spec["replay"].as_array().unwrap().clone();
        let binding = verify_spec_binding_at(&spec, &steps, None, Some(&pubkey), 1_030).unwrap();
        assert_eq!(binding.expires_at_unix, Some(1_060));
        assert_eq!(binding.signer_pubkey.as_deref(), Some(pubkey.as_str()));
        // Expired signed spec refuses as expired (before signature).
        let e = verify_spec_binding_at(&spec, &steps, None, Some(&pubkey), 1_060).unwrap_err();
        assert!(e.contains("expired"), "{e}");
        // Attacker extends expiry, recomputes hash, keeps signature.
        let mut atk = spec.clone();
        atk["expiresAtUnix"] = json!(999_999);
        atk["specSha256"] = json!(spec_sha256(&atk));
        let e = verify_spec_binding_allow_unsigned_dev_at(&atk, &steps, None, Some(&pubkey), 1_030)
            .unwrap_err();
        assert!(e.contains("signature verification failed"), "{e}");
        // Same extend unsigned + explicit dev opt-out passes
        // (honest limit: hash-recompute attacker owns unsigned expiry).
        let mut unsigned_atk = atk.clone();
        unsigned_atk.as_object_mut().unwrap().remove("signerPubkey");
        unsigned_atk.as_object_mut().unwrap().remove("signature");
        let binding =
            verify_spec_binding_allow_unsigned_dev_at(&unsigned_atk, &steps, None, None, 1_030)
                .unwrap();
        assert_eq!(binding.expires_at_unix, Some(999_999));
    }

    #[test]
    fn apispec08_sign_expired_or_malformed_refused() {
        let (pkcs8, _pubkey) = generate_sign_key().unwrap();
        // Already expired at signing time: refuse, spec untouched.
        let mut spec = compile(&input()).unwrap();
        apply_spec_ttl(&mut spec, 60, 1_000).unwrap();
        let e = sign_spec_at(&mut spec, &pkcs8, 1_060).unwrap_err();
        assert!(e.contains("refusing to sign"), "{e}");
        assert!(e.contains("expired"), "{e}");
        assert!(spec.get("signature").is_none());
        // Malformed expiry: refuse even with a matching hash.
        let mut bad = compile(&input()).unwrap();
        bad["expiresAtUnix"] = json!("tomorrow");
        bad["specSha256"] = json!(spec_sha256(&bad));
        let e = sign_spec_at(&mut bad, &pkcs8, 1_000).unwrap_err();
        assert!(e.contains("expiresAtUnix"), "{e}");
        // No expiry: signing unchanged (APISPEC-07 behaviour).
        let mut plain = compile(&input()).unwrap();
        assert!(sign_spec_at(&mut plain, &pkcs8, 1_000).is_ok());
    }

    #[test]
    fn apispec08_apply_ttl_strict() {
        let plain = compile(&input()).unwrap();
        for ttl in [0, -1, -3600] {
            let mut s = plain.clone();
            assert!(apply_spec_ttl(&mut s, ttl, 1_000).is_err(), "ttl={ttl}");
            assert!(s.get("expiresAtUnix").is_none());
        }
        // Overflow refuses instead of wrapping into the past.
        let mut s = plain.clone();
        assert!(apply_spec_ttl(&mut s, i64::MAX, 1_000).is_err());
        // Restamping an already-expiring spec refuses.
        let mut s = plain.clone();
        apply_spec_ttl(&mut s, 60, 1_000).unwrap();
        assert!(apply_spec_ttl(&mut s, 60, 1_000).is_err());
        // Stamping after signing refuses (would break the signature).
        let (pkcs8, _pubkey) = generate_sign_key().unwrap();
        let mut signed = plain.clone();
        sign_spec_at(&mut signed, &pkcs8, 1_000).unwrap();
        assert!(apply_spec_ttl(&mut signed, 60, 1_000).is_err());
    }
    #[test]
    fn apispec09_default_fail_closed_signature_pin_expiry() {
        let (pkcs8, pubkey) = generate_sign_key().unwrap();
        // Unsigned: default refuse, explicit dev opt-out passes flagged.
        let unsigned = compile(&input()).unwrap();
        let steps = unsigned["replay"].as_array().unwrap().clone();
        let e = verify_spec_binding_at(&unsigned, &steps, None, None, 1_000).unwrap_err();
        assert!(e.contains("pin"), "{e}");
        let b = verify_spec_binding_allow_unsigned_dev_at(&unsigned, &steps, None, None, 1_000)
            .unwrap();
        assert!(b.unsigned_dev && !b.library_bound);
        // Signed + pin but no expiry: default refuse on expiry.
        let mut signed = unsigned.clone();
        sign_spec_at(&mut signed, &pkcs8, 1_000).unwrap();
        let e = verify_spec_binding_at(&signed, &steps, None, Some(&pubkey), 1_000).unwrap_err();
        assert!(e.contains("expiry"), "{e}");
        // Signed + expiry but no pin: default refuse on pin.
        let mut full = compile(&input()).unwrap();
        apply_spec_ttl(&mut full, 3600, 1_000).unwrap();
        sign_spec_at(&mut full, &pkcs8, 1_000).unwrap();
        assert!(verify_spec_binding_at(&full, &steps, None, None, 1_000).is_err());
        // All three: default passes, no unsigned-dev flag even if
        // the opt-out flag was also passed (nothing was waived).
        let b = verify_spec_binding_at(&full, &steps, None, Some(&pubkey), 1_000).unwrap();
        assert!(!b.unsigned_dev);
        let b =
            verify_spec_binding_allow_unsigned_dev_at(&full, &steps, None, Some(&pubkey), 1_000)
                .unwrap();
        assert!(!b.unsigned_dev);
    }

    #[test]
    fn apispec09_library_bound_never_opt_out() {
        let (pkcs8, pubkey) = generate_sign_key().unwrap();
        let mut spec = compile(&input()).unwrap();
        mark_library_bound(&mut spec).unwrap();
        assert_eq!(spec["libraryBound"], json!(true));
        assert_eq!(spec_sha256(&spec), spec["specSha256"].as_str().unwrap());
        apply_spec_ttl(&mut spec, 3600, 1_000).unwrap();
        sign_spec_at(&mut spec, &pkcs8, 1_000).unwrap();
        let steps = spec["replay"].as_array().unwrap().clone();
        // APISPEC-11: library pass now needs a revocation list too.
        let empty = create_revocation_list(
            &json!({"revokedSpecSha256": [], "revokedSignerPubkeys": [], "ttlSecs": 3600}),
            &pkcs8,
            1_000,
        )
        .unwrap();
        let b = verify_spec_binding_policy_at(
            &spec,
            &steps,
            None,
            Some(&pubkey),
            false,
            1_000,
            Some(&empty),
        )
        .unwrap();
        assert!(b.library_bound && !b.unsigned_dev && b.revocations_checked);
        // Opt-out refuses even a fully valid library spec.
        let e =
            verify_spec_binding_allow_unsigned_dev_at(&spec, &steps, None, Some(&pubkey), 1_000)
                .unwrap_err();
        assert!(e.contains("library"), "{e}");
        // Stripping the marker breaks hash/signature.
        let mut stripped = spec.clone();
        stripped.as_object_mut().unwrap().remove("libraryBound");
        assert!(verify_spec_binding_at(&stripped, &steps, None, Some(&pubkey), 1_000).is_err());
        // Hand-marked unsigned library spec: opt-out still refuses.
        let mut hand = compile(&input()).unwrap();
        mark_library_bound(&mut hand).unwrap();
        let e = verify_spec_binding_allow_unsigned_dev_at(&hand, &steps, None, None, 1_000)
            .unwrap_err();
        assert!(e.contains("library"), "{e}");
        // Malformed marker refuses; marking after signing refuses.
        let mut bad = compile(&input()).unwrap();
        bad["libraryBound"] = json!("yes");
        bad["specSha256"] = json!(spec_sha256(&bad));
        assert!(verify_spec_binding_at(&bad, &steps, None, Some(&pubkey), 1_000).is_err());
        let mut signed = compile(&input()).unwrap();
        sign_spec_at(&mut signed, &pkcs8, 1_000).unwrap();
        assert!(mark_library_bound(&mut signed).is_err());
    }

    #[test]
    fn apispec10_revocation_list_refuses_spec_and_signer() {
        let (pkcs8, pubkey) = generate_sign_key().unwrap();
        let mut spec = compile(&input()).unwrap();
        apply_spec_ttl(&mut spec, 3600, 1_000).unwrap();
        sign_spec_at(&mut spec, &pkcs8, 1_000).unwrap();
        let steps = spec["replay"].as_array().unwrap().clone();
        let hash = spec["specSha256"].as_str().unwrap().to_string();
        let verify = |list: &Value, now: i64| {
            verify_spec_binding_policy_at(
                &spec,
                &steps,
                None,
                Some(&pubkey),
                false,
                now,
                Some(list),
            )
        };
        // Empty fresh list passes with evidence.
        let empty = create_revocation_list(
            &json!({"revokedSpecSha256": [], "revokedSignerPubkeys": [], "ttlSecs": 3600}),
            &pkcs8,
            1_000,
        )
        .unwrap();
        let b = verify(&empty, 1_000).unwrap();
        assert!(b.revocations_checked);
        assert_eq!(b.revocation_expires_at_unix, Some(4_600));
        // Revoked by hash and by signer both refuse as revoked.
        for input in [
            json!({"revokedSpecSha256": [hash], "revokedSignerPubkeys": [], "ttlSecs": 3600}),
            json!({"revokedSpecSha256": [], "revokedSignerPubkeys": [pubkey], "ttlSecs": 3600}),
        ] {
            let list = create_revocation_list(&input, &pkcs8, 1_000).unwrap();
            let e = verify(&list, 1_000).unwrap_err();
            assert!(e.contains("revoked"), "{e}");
        }
        // Tamper (entry removed), expiry boundary, future issue,
        // unknown field: all fail closed.
        let mut tampered = create_revocation_list(
            &json!({"revokedSpecSha256": [hash], "revokedSignerPubkeys": [], "ttlSecs": 3600}),
            &pkcs8,
            1_000,
        )
        .unwrap();
        tampered["revokedSpecSha256"] = json!([]);
        assert!(verify(&tampered, 1_000).unwrap_err().contains("revocation"));
        assert!(verify(&empty, 4_600).unwrap_err().contains("expired"));
        let future = create_revocation_list(
            &json!({"revokedSpecSha256": [], "revokedSignerPubkeys": [], "ttlSecs": 3600}),
            &pkcs8,
            2_000,
        )
        .unwrap();
        assert!(verify(&future, 1_000).unwrap_err().contains("future"));
        let mut unknown = empty.clone();
        unknown["note"] = json!("x");
        assert!(verify(&unknown, 1_000).is_err());
        // Wrong-key list and no-pin list refuse.
        let (atk_pkcs8, _atk_pub) = generate_sign_key().unwrap();
        let atk = create_revocation_list(
            &json!({"revokedSpecSha256": [], "revokedSignerPubkeys": [], "ttlSecs": 3600}),
            &atk_pkcs8,
            1_000,
        )
        .unwrap();
        assert!(verify(&atk, 1_000).unwrap_err().contains("pin"));
        let e = verify_spec_binding_policy_at(&spec, &steps, None, None, true, 1_000, Some(&empty))
            .unwrap_err();
        assert!(e.contains("revocation"), "{e}");
        // Creation strictness: bad entry, duplicate, ttl bounds,
        // unknown input field.
        for bad in [
            json!({"revokedSpecSha256": ["nope"], "revokedSignerPubkeys": [], "ttlSecs": 60}),
            json!({"revokedSpecSha256": [hash, hash], "revokedSignerPubkeys": [], "ttlSecs": 60}),
            json!({"revokedSpecSha256": [], "revokedSignerPubkeys": [], "ttlSecs": 0}),
            json!({"revokedSpecSha256": [], "revokedSignerPubkeys": [], "ttlSecs": 7776001}),
            json!({"revokedSpecSha256": [], "revokedSignerPubkeys": [], "ttlSecs": 60, "x": 1}),
        ] {
            assert!(
                create_revocation_list(&bad, &pkcs8, 1_000).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn apispec11_library_bound_requires_revocation_list() {
        let (pkcs8, pubkey) = generate_sign_key().unwrap();
        let empty = create_revocation_list(
            &json!({"revokedSpecSha256": [], "revokedSignerPubkeys": [], "ttlSecs": 3600}),
            &pkcs8,
            1_000,
        )
        .unwrap();
        // Library-bound: no list refuses, valid empty list passes,
        // revoked list refuses, --allow-unsigned still refuses.
        let mut lib = compile(&input()).unwrap();
        mark_library_bound(&mut lib).unwrap();
        apply_spec_ttl(&mut lib, 3600, 1_000).unwrap();
        sign_spec_at(&mut lib, &pkcs8, 1_000).unwrap();
        let steps = lib["replay"].as_array().unwrap().clone();
        let e =
            verify_spec_binding_policy_at(&lib, &steps, None, Some(&pubkey), false, 1_000, None)
                .unwrap_err();
        assert!(e.contains("--spec-revocations required"), "{e}");
        assert!(e.contains("library"), "{e}");
        let b = verify_spec_binding_policy_at(
            &lib,
            &steps,
            None,
            Some(&pubkey),
            false,
            1_000,
            Some(&empty),
        )
        .unwrap();
        assert!(b.library_bound && b.revocations_checked);
        let lib_hash = lib["specSha256"].as_str().unwrap().to_string();
        let revoked = create_revocation_list(
            &json!({"revokedSpecSha256": [lib_hash], "revokedSignerPubkeys": [], "ttlSecs": 3600}),
            &pkcs8,
            1_000,
        )
        .unwrap();
        let e = verify_spec_binding_policy_at(
            &lib,
            &steps,
            None,
            Some(&pubkey),
            false,
            1_000,
            Some(&revoked),
        )
        .unwrap_err();
        assert!(e.contains("revoked"), "{e}");
        let e = verify_spec_binding_policy_at(
            &lib,
            &steps,
            None,
            Some(&pubkey),
            true,
            1_000,
            Some(&empty),
        )
        .unwrap_err();
        assert!(e.contains("library"), "{e}");
        // Non-library unchanged: no list passes (evidence absence),
        // supplied list still enforced.
        let mut spec = compile(&input()).unwrap();
        apply_spec_ttl(&mut spec, 3600, 1_000).unwrap();
        sign_spec_at(&mut spec, &pkcs8, 1_000).unwrap();
        let steps = spec["replay"].as_array().unwrap().clone();
        let b =
            verify_spec_binding_policy_at(&spec, &steps, None, Some(&pubkey), false, 1_000, None)
                .unwrap();
        assert!(!b.library_bound && !b.revocations_checked);
        let hash = spec["specSha256"].as_str().unwrap().to_string();
        let revoked = create_revocation_list(
            &json!({"revokedSpecSha256": [hash], "revokedSignerPubkeys": [], "ttlSecs": 3600}),
            &pkcs8,
            1_000,
        )
        .unwrap();
        assert!(verify_spec_binding_policy_at(
            &spec,
            &steps,
            None,
            Some(&pubkey),
            false,
            1_000,
            Some(&revoked),
        )
        .is_err());
    }

    #[test]
    fn apispec12_library_revocation_list_must_be_fresh() {
        let (pkcs8, pubkey) = generate_sign_key().unwrap();
        const DAY: i64 = 24 * 60 * 60;
        let now = 1_000 + 90 * DAY;
        // Library spec valid at `now`. TTL is applied before
        // marking (APISPEC-13 compile cap refuses library ttl
        // >90d; remaining lifetime at `now` is 30d, under the cap).
        let mut lib = compile(&input()).unwrap();
        apply_spec_ttl(&mut lib, 120 * DAY, 1_000).unwrap();
        mark_library_bound(&mut lib).unwrap();
        sign_spec_at(&mut lib, &pkcs8, 1_000).unwrap();
        let steps = lib["replay"].as_array().unwrap().clone();
        let verify_lib = |list: &Value, at: i64| {
            verify_spec_binding_policy_at(&lib, &steps, None, Some(&pubkey), false, at, Some(list))
        };
        let empty_at = |issued: i64| {
            create_revocation_list(
                &json!({"revokedSpecSha256": [], "revokedSignerPubkeys": [],
                        "ttlSecs": 90 * DAY}),
                &pkcs8,
                issued,
            )
            .unwrap()
        };
        // Stale: issued 8d ago, expiry still future -> refuse stale.
        let stale = empty_at(now - 8 * DAY);
        let e = verify_lib(&stale, now).unwrap_err();
        assert!(e.contains("stale"), "{e}");
        assert!(e.contains("fresh"), "{e}");
        // Boundary: age exactly 7d passes; 7d + 1s refuses.
        let boundary = empty_at(now - 7 * DAY);
        let b = verify_lib(&boundary, now).unwrap();
        assert!(b.library_bound && b.revocations_checked);
        assert_eq!(b.revocation_issued_at_unix, Some(now - 7 * DAY));
        let e = verify_lib(&boundary, now + 1).unwrap_err();
        assert!(e.contains("stale"), "{e}");
        // Fresh list passes with issued evidence.
        let fresh = empty_at(now);
        let b = verify_lib(&fresh, now).unwrap();
        assert_eq!(b.revocation_issued_at_unix, Some(now));
        // Non-library unchanged: same stale list passes, evidence set.
        let mut spec = compile(&input()).unwrap();
        apply_spec_ttl(&mut spec, 120 * DAY, 1_000).unwrap();
        sign_spec_at(&mut spec, &pkcs8, 1_000).unwrap();
        let spec_steps = spec["replay"].as_array().unwrap().clone();
        let b = verify_spec_binding_policy_at(
            &spec,
            &spec_steps,
            None,
            Some(&pubkey),
            false,
            now,
            Some(&stale),
        )
        .unwrap();
        assert!(!b.library_bound && b.revocations_checked);
        assert_eq!(b.revocation_issued_at_unix, Some(now - 8 * DAY));
    }

    #[test]
    fn apispec13_library_remaining_lifetime_capped_90d() {
        let (pkcs8, pubkey) = generate_sign_key().unwrap();
        const DAY: i64 = 24 * 60 * 60;
        const CAP: i64 = 90 * DAY;
        let now = 1_000_000;
        let empty = create_revocation_list(
            &json!({"revokedSpecSha256": [], "revokedSignerPubkeys": [],
                    "ttlSecs": 7200}),
            &pkcs8,
            now - 3600,
        )
        .unwrap();
        // Compile-time: library-bound + ttl > 90d refuse in
        // apply_spec_ttl; exactly 90d stamps fine.
        let mut lib = compile(&input()).unwrap();
        mark_library_bound(&mut lib).unwrap();
        let e = apply_spec_ttl(&mut lib, CAP + 1, now).unwrap_err();
        assert!(e.contains("90"), "{e}");
        apply_spec_ttl(&mut lib, CAP, now).unwrap();
        sign_spec_at(&mut lib, &pkcs8, now).unwrap();
        let steps = lib["replay"].as_array().unwrap().clone();
        // Boundary: remaining exactly 90d passes; 1s earlier
        // (remaining 90d+1s) refuses with cap + recompile hint.
        let b = verify_spec_binding_policy_at(
            &lib,
            &steps,
            None,
            Some(&pubkey),
            false,
            now,
            Some(&empty),
        )
        .unwrap();
        assert!(b.library_bound);
        assert_eq!(b.expires_at_unix, Some(now + CAP));
        let e = verify_spec_binding_policy_at(
            &lib,
            &steps,
            None,
            Some(&pubkey),
            false,
            now - 1,
            Some(&empty),
        )
        .unwrap_err();
        assert!(e.contains("90"), "{e}");
        assert!(e.contains("7776000"), "{e}");
        assert!(e.contains("recompile"), "{e}");
        // Hand-crafted signed far-future library spec (ttl applied
        // before marking, so compile cap never saw it): verify
        // still refuses.
        let mut crafted = compile(&input()).unwrap();
        apply_spec_ttl(&mut crafted, 100 * 365 * DAY, now).unwrap();
        mark_library_bound(&mut crafted).unwrap();
        sign_spec_at(&mut crafted, &pkcs8, now).unwrap();
        let crafted_steps = crafted["replay"].as_array().unwrap().clone();
        let e = verify_spec_binding_policy_at(
            &crafted,
            &crafted_steps,
            None,
            Some(&pubkey),
            false,
            now,
            Some(&empty),
        )
        .unwrap_err();
        assert!(e.contains("90"), "{e}");
        // Non-library unchanged: far-future expiry passes.
        let mut spec = compile(&input()).unwrap();
        apply_spec_ttl(&mut spec, 100 * 365 * DAY, now).unwrap();
        sign_spec_at(&mut spec, &pkcs8, now).unwrap();
        let spec_steps = spec["replay"].as_array().unwrap().clone();
        let b = verify_spec_binding_policy_at(
            &spec,
            &spec_steps,
            None,
            Some(&pubkey),
            false,
            now,
            None,
        )
        .unwrap();
        assert!(!b.library_bound);
    }
}
