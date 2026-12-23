//! DECISION-SYNC-01: Nexus login key + multi-device training-log sync
//! (Sarthi design 2026-12-21).
//!
//! Soch: jaise Google login se ek hi user har device par same account
//! chalata hai, waise Nexus ka apna login key ho — lekin password ya
//! server nahi: account ek Ed25519 keypair hai jo user ke primary
//! device par banta hai. Har dusra device apna keypair banata hai,
//! primary use sign karke device certificate deta hai (join request ->
//! approve -> install cert). Koi shared secret device se device nahi
//! jaata; account private key primary se bahar kabhi nahi jaati.
//!
//! Training logs: har device sirf fine-tuning-relevant steps ka
//! signed sync bundle banata hai (noise/duplicate/irrelevant filter
//! ke baad, credentials schema mein hain hi nahi — DECISION-01).
//! Bundles user ke connected Kaggle (private dataset) ya Google
//! Drive (appDataFolder) par upload honge jab user sync enable karke
//! account connect kare; upload kabhi chupke se nahi, privacy switch
//! aur delete ka haq hamesha. Merge sab devices ke bundles ko
//! signature+cert verify karke, example-id se dedupe karke,
//! deterministic kram mein ek dataset banata hai — device badalne se
//! training data ko fark nahi padta.

use crate::decision::{is_enabled, read_rows, StepRow};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub const CERT_TTL_SECS: u64 = 365 * 24 * 3600;
const NOISE_OPS: &[&str] = &["ping", "reset", "exit"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceCert {
    pub v: u32,
    pub account_id: String,
    pub account_pubkey: String,
    pub device_id: String,
    pub device_pubkey: String,
    pub issued_at: u64,
    pub expires_at: u64,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncExample {
    pub id: String,
    pub ts: u64,
    pub prev_op: String,
    pub prev_ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_error_code: Option<String>,
    pub label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilterStats {
    pub rows_in: usize,
    pub noise_dropped: usize,
    pub duplicates_collapsed: usize,
    pub irrelevant_dropped: usize,
    pub examples_out: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncBundle {
    pub v: u32,
    pub bundle_id: String,
    pub account_id: String,
    pub device_id: String,
    pub created_at: u64,
    pub chain_head: String,
    pub stats: FilterStats,
    pub examples: Vec<SyncExample>,
    pub cert: DeviceCert,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IdentityInfo {
    pub account_id: Option<String>,
    pub device_id: String,
    pub is_primary: bool,
    pub has_cert: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MergeSummary {
    pub bundles: usize,
    pub devices: usize,
    pub examples_in: usize,
    pub duplicates_removed: usize,
    pub examples_out: usize,
    pub train: usize,
    pub eval: usize,
}

// ---------- identity (login key) ----------

use crate::decision::{
    ensure_dir, err_json, flag, now_secs, ok_json, parse_flags, sha_hex, valid_decision, write_0600,
};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IdentityFile {
    v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_pubkey: Option<String>,
    /// Sirf primary device par; bahar kabhi nahi jaati, show mein kabhi nahi.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_key_pkcs8: Option<String>,
    device_id: String,
    device_pubkey: String,
    device_key_pkcs8: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cert: Option<DeviceCert>,
}

fn hex_encode(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}
fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("IDENTITY_INVALID".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| "IDENTITY_INVALID".to_string()))
        .collect()
}

fn gen_keypair() -> Result<(String, String), String> {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "IDENTITY_IO".to_string())?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "IDENTITY_IO".to_string())?;
    Ok((
        hex_encode(pkcs8.as_ref()),
        hex_encode(pair.public_key().as_ref()),
    ))
}
fn load_keypair(pkcs8_hex: &str) -> Result<Ed25519KeyPair, String> {
    let raw = hex_decode(pkcs8_hex)?;
    Ed25519KeyPair::from_pkcs8(&raw).map_err(|_| "IDENTITY_INVALID".to_string())
}
fn sign_hex(pkcs8_hex: &str, msg: &[u8]) -> Result<String, String> {
    Ok(hex_encode(load_keypair(pkcs8_hex)?.sign(msg).as_ref()))
}
fn verify_hex(pubkey_hex: &str, msg: &[u8], sig_hex: &str) -> bool {
    let (Ok(pubkey), Ok(sig)) = (hex_decode(pubkey_hex), hex_decode(sig_hex)) else {
        return false;
    };
    UnparsedPublicKey::new(&ED25519, &pubkey)
        .verify(msg, &sig)
        .is_ok()
}
fn account_id_of(pubkey_hex: &str) -> String {
    sha_hex(&hex_decode(pubkey_hex).unwrap_or_default())[..32].to_string()
}
fn device_id_of(pubkey_hex: &str) -> String {
    sha_hex(&hex_decode(pubkey_hex).unwrap_or_default())[..16].to_string()
}

fn identity_path(dir: &Path) -> std::path::PathBuf {
    dir.join("identity.json")
}
fn load_identity(dir: &Path) -> Option<IdentityFile> {
    fs::read_to_string(identity_path(dir))
        .ok()
        .and_then(|r| serde_json::from_str(&r).ok())
}
fn save_identity(dir: &Path, id: &IdentityFile) -> Result<(), String> {
    ensure_dir(dir)?;
    let raw = serde_json::to_string_pretty(id).map_err(|_| "IDENTITY_IO".to_string())?;
    write_0600(&identity_path(dir), raw.as_bytes())
}
fn info_of(id: &IdentityFile) -> IdentityInfo {
    IdentityInfo {
        account_id: id.account_id.clone(),
        device_id: id.device_id.clone(),
        is_primary: id.account_key_pkcs8.is_some(),
        has_cert: id.cert.is_some(),
    }
}

fn cert_canonical(cert: &DeviceCert) -> Vec<u8> {
    let mut bare = cert.clone();
    bare.signature = String::new();
    serde_json::to_string(&bare)
        .unwrap_or_default()
        .into_bytes()
}
fn make_cert(
    account_key: &str,
    account_id: &str,
    account_pubkey: &str,
    device_id: &str,
    device_pubkey: &str,
) -> Result<DeviceCert, String> {
    let now = now_secs();
    let mut cert = DeviceCert {
        v: 1,
        account_id: account_id.to_string(),
        account_pubkey: account_pubkey.to_string(),
        device_id: device_id.to_string(),
        device_pubkey: device_pubkey.to_string(),
        issued_at: now,
        expires_at: now + CERT_TTL_SECS,
        signature: String::new(),
    };
    cert.signature = sign_hex(account_key, &cert_canonical(&cert))?;
    Ok(cert)
}
fn verify_cert(cert: &DeviceCert) -> Result<(), String> {
    if cert.v != 1
        || cert.account_id != account_id_of(&cert.account_pubkey)
        || cert.device_id != device_id_of(&cert.device_pubkey)
        || cert.expires_at <= cert.issued_at
        || !verify_hex(&cert.account_pubkey, &cert_canonical(cert), &cert.signature)
    {
        return Err("CERT_INVALID".into());
    }
    Ok(())
}

pub fn init_identity(dir: &Path) -> Result<IdentityInfo, String> {
    if identity_path(dir).exists() {
        return Err("IDENTITY_EXISTS".into());
    }
    let (account_key, account_pub) = gen_keypair()?;
    let (device_key, device_pub) = gen_keypair()?;
    let account_id = account_id_of(&account_pub);
    let device_id = device_id_of(&device_pub);
    let cert = make_cert(
        &account_key,
        &account_id,
        &account_pub,
        &device_id,
        &device_pub,
    )?;
    let id = IdentityFile {
        v: 1,
        account_id: Some(account_id),
        account_pubkey: Some(account_pub),
        account_key_pkcs8: Some(account_key),
        device_id,
        device_pubkey: device_pub,
        device_key_pkcs8: device_key,
        cert: Some(cert),
    };
    save_identity(dir, &id)?;
    Ok(info_of(&id))
}

pub fn identity_info(dir: &Path) -> Option<IdentityInfo> {
    load_identity(dir).map(|id| info_of(&id))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct JoinRequest {
    v: u32,
    device_id: String,
    device_pubkey: String,
}

pub fn join_request(dir: &Path) -> Result<String, String> {
    let id = match load_identity(dir) {
        Some(existing) => {
            if existing.cert.is_some() {
                return Err("IDENTITY_EXISTS".into());
            }
            existing
        }
        None => {
            let (device_key, device_pub) = gen_keypair()?;
            let id = IdentityFile {
                v: 1,
                account_id: None,
                account_pubkey: None,
                account_key_pkcs8: None,
                device_id: device_id_of(&device_pub),
                device_pubkey: device_pub,
                device_key_pkcs8: device_key,
                cert: None,
            };
            save_identity(dir, &id)?;
            id
        }
    };
    let req = JoinRequest {
        v: 1,
        device_id: id.device_id,
        device_pubkey: id.device_pubkey,
    };
    Ok(hex_encode(
        serde_json::to_string(&req)
            .map_err(|_| "IDENTITY_IO".to_string())?
            .as_bytes(),
    ))
}

pub fn approve_join(dir: &Path, request_hex: &str) -> Result<String, String> {
    let id = load_identity(dir).ok_or("IDENTITY_MISSING")?;
    let account_key = id.account_key_pkcs8.ok_or("NOT_PRIMARY")?;
    let raw = hex_decode(request_hex)?;
    let req: JoinRequest =
        serde_json::from_slice(&raw).map_err(|_| "IDENTITY_INVALID".to_string())?;
    if req.v != 1 || req.device_id != device_id_of(&req.device_pubkey) {
        return Err("IDENTITY_INVALID".into());
    }
    let cert = make_cert(
        &account_key,
        id.account_id.as_deref().unwrap_or_default(),
        id.account_pubkey.as_deref().unwrap_or_default(),
        &req.device_id,
        &req.device_pubkey,
    )?;
    Ok(hex_encode(
        serde_json::to_string(&cert)
            .map_err(|_| "IDENTITY_IO".to_string())?
            .as_bytes(),
    ))
}

pub fn install_cert(dir: &Path, cert_hex: &str) -> Result<IdentityInfo, String> {
    let mut id = load_identity(dir).ok_or("IDENTITY_MISSING")?;
    let raw = hex_decode(cert_hex)?;
    let cert: DeviceCert = serde_json::from_slice(&raw).map_err(|_| "CERT_INVALID".to_string())?;
    verify_cert(&cert)?;
    if cert.device_id != id.device_id || cert.device_pubkey != id.device_pubkey {
        return Err("CERT_DEVICE_MISMATCH".into());
    }
    if cert.expires_at <= now_secs() {
        return Err("CERT_EXPIRED".into());
    }
    id.account_id = Some(cert.account_id.clone());
    id.account_pubkey = Some(cert.account_pubkey.clone());
    id.cert = Some(cert);
    save_identity(dir, &id)?;
    Ok(info_of(&id))
}

// ---------- relevance filter ----------

/// Sirf fine-tuning-relevant steps: noise (ping/reset/exit) bahar,
/// exact consecutive duplicate collapse, same-op ok-ok bina decision
/// wala pair irrelevant. Decision label, failure aur recovery raasta
/// hamesha bachta hai — wahi seekhne layak hai.
pub fn relevant_examples(device_id: &str, rows: &[StepRow]) -> (Vec<SyncExample>, FilterStats) {
    let mut stats = FilterStats {
        rows_in: rows.len(),
        ..Default::default()
    };
    let mut kept: Vec<&StepRow> = Vec::new();
    for row in rows {
        if NOISE_OPS.contains(&row.op.as_str()) {
            stats.noise_dropped += 1;
            continue;
        }
        if let Some(prev) = kept.last() {
            if prev.session == row.session
                && prev.op == row.op
                && prev.ok == row.ok
                && prev.error_code == row.error_code
                && prev.decision == row.decision
            {
                stats.duplicates_collapsed += 1;
                continue;
            }
        }
        kept.push(row);
    }
    let mut examples = Vec::new();
    for pair in kept.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if a.session != b.session {
            continue;
        }
        let relevant = b.decision.is_some() || !a.ok || !b.ok || a.op != b.op;
        if !relevant {
            stats.irrelevant_dropped += 1;
            continue;
        }
        let label = b.decision.clone().unwrap_or_else(|| b.op.clone());
        examples.push(SyncExample {
            id: sha_hex(format!("{}|{}|{}|{}", device_id, a.hash, b.hash, label).as_bytes())[..32]
                .to_string(),
            ts: b.ts,
            prev_op: a.op.clone(),
            prev_ok: a.ok,
            prev_error_code: a.error_code.clone(),
            label,
        });
    }
    stats.examples_out = examples.len();
    (examples, stats)
}

// ---------- bundle + merge ----------

fn bundle_id_of(
    account_id: &str,
    device_id: &str,
    chain_head: &str,
    examples: &[SyncExample],
) -> String {
    let canon = serde_json::to_string(examples).unwrap_or_default();
    sha_hex(format!("{account_id}|{device_id}|{chain_head}|{canon}").as_bytes())[..32].to_string()
}
fn bundle_canonical(bundle: &SyncBundle) -> Vec<u8> {
    let mut bare = bundle.clone();
    bare.signature = String::new();
    serde_json::to_string(&bare)
        .unwrap_or_default()
        .into_bytes()
}

pub fn build_bundle(dir: &Path) -> Result<SyncBundle, String> {
    if !is_enabled(dir) {
        return Err("DECISION_DISABLED".into());
    }
    let id = load_identity(dir).ok_or("IDENTITY_MISSING")?;
    let cert = id.cert.clone().ok_or("CERT_MISSING")?;
    verify_cert(&cert)?;
    if cert.expires_at <= now_secs() {
        return Err("CERT_EXPIRED".into());
    }
    let rows = read_rows(dir)?;
    let (examples, stats) = relevant_examples(&id.device_id, &rows);
    let chain_head = rows
        .last()
        .map(|r| r.hash.clone())
        .unwrap_or_else(|| "genesis".to_string());
    let account_id = id.account_id.clone().unwrap_or_default();
    let mut bundle = SyncBundle {
        v: 1,
        bundle_id: bundle_id_of(&account_id, &id.device_id, &chain_head, &examples),
        account_id,
        device_id: id.device_id.clone(),
        created_at: now_secs(),
        chain_head,
        stats,
        examples,
        cert,
        signature: String::new(),
    };
    bundle.signature = sign_hex(&id.device_key_pkcs8, &bundle_canonical(&bundle))?;
    Ok(bundle)
}

pub fn verify_bundle(bundle: &SyncBundle) -> Result<(), String> {
    verify_cert(&bundle.cert)?;
    if bundle.v != 1
        || bundle.account_id != bundle.cert.account_id
        || bundle.device_id != bundle.cert.device_id
        || bundle.created_at > bundle.cert.expires_at
        || bundle.bundle_id
            != bundle_id_of(
                &bundle.account_id,
                &bundle.device_id,
                &bundle.chain_head,
                &bundle.examples,
            )
        || bundle
            .examples
            .iter()
            .any(|e| !valid_decision(&e.label) || e.id.len() != 32)
        || !verify_hex(
            &bundle.cert.device_pubkey,
            &bundle_canonical(bundle),
            &bundle.signature,
        )
    {
        return Err("BUNDLE_INVALID".into());
    }
    Ok(())
}

pub fn merge_bundles(bundles: &[SyncBundle]) -> Result<(Vec<Value>, MergeSummary), String> {
    if bundles.is_empty() {
        return Err("NO_BUNDLES".into());
    }
    let account = bundles[0].account_id.clone();
    let mut devices = BTreeSet::new();
    let mut by_id: BTreeMap<String, (String, SyncExample)> = BTreeMap::new();
    let mut examples_in = 0usize;
    for bundle in bundles {
        verify_bundle(bundle)?;
        if bundle.account_id != account {
            return Err("ACCOUNT_MISMATCH".into());
        }
        devices.insert(bundle.device_id.clone());
        examples_in += bundle.examples.len();
        for ex in &bundle.examples {
            by_id
                .entry(ex.id.clone())
                .or_insert_with(|| (bundle.device_id.clone(), ex.clone()));
        }
    }
    let mut merged: Vec<(String, SyncExample)> = by_id.into_values().collect();
    merged.sort_by(|x, y| (x.1.ts, &x.0, &x.1.id).cmp(&(y.1.ts, &y.0, &y.1.id)));
    let n = merged.len();
    let eval_n = if n >= 10 { (n / 10).max(1) } else { 0 };
    let mut rows = Vec::new();
    for (i, (_, ex)) in merged.iter().enumerate() {
        let mut row = json!({
            "prevOp": ex.prev_op,
            "prevOk": ex.prev_ok,
            "label": ex.label,
            "split": if i + eval_n >= n && eval_n > 0 { "eval" } else { "train" },
        });
        if let Some(code) = &ex.prev_error_code {
            row["prevErrorCode"] = json!(code);
        }
        rows.push(row);
    }
    Ok((
        rows,
        MergeSummary {
            bundles: bundles.len(),
            devices: devices.len(),
            examples_in,
            duplicates_removed: examples_in - n,
            examples_out: n,
            train: n - eval_n,
            eval: eval_n,
        },
    ))
}

// ---------- sync opt-in ----------

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SyncConfig {
    enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<String>,
}

pub fn sync_status(dir: &Path) -> (bool, Option<String>) {
    let cfg: Option<SyncConfig> = fs::read_to_string(dir.join("sync.json"))
        .ok()
        .and_then(|r| serde_json::from_str(&r).ok());
    match cfg {
        Some(c) if c.enabled => (true, c.target),
        _ => (false, None),
    }
}

pub fn set_sync(dir: &Path, enabled: bool, target: Option<&str>) -> Result<(), String> {
    if enabled {
        match target {
            Some("kaggle") | Some("drive") => {}
            _ => return Err("SYNC_TARGET_INVALID".into()),
        }
        let id = load_identity(dir).ok_or("IDENTITY_MISSING")?;
        if id.cert.is_none() {
            return Err("CERT_MISSING".into());
        }
    }
    ensure_dir(dir)?;
    let cfg = SyncConfig {
        enabled,
        target: if enabled {
            target.map(str::to_string)
        } else {
            None
        },
    };
    let raw = serde_json::to_string(&cfg).map_err(|_| "IDENTITY_IO".to_string())?;
    write_0600(&dir.join("sync.json"), raw.as_bytes())
}

/// Upload pehla kadam mein fail-closed hai: sync band ho toh refuse,
/// enable ho toh bhi user ke connected Kaggle/Drive connector ke
/// bina fake success kabhi nahi. Adapter design docs/DECISION-SYNC.md
/// mein hai; credential connect user khud karega, vault se.
pub fn upload_bundle(dir: &Path, bundle_path: &Path) -> Result<Value, String> {
    let (enabled, _target) = sync_status(dir);
    if !enabled {
        return Err("SYNC_DISABLED".into());
    }
    let raw = fs::read_to_string(bundle_path).map_err(|_| "BUNDLE_INVALID".to_string())?;
    let bundle: SyncBundle =
        serde_json::from_str(&raw).map_err(|_| "BUNDLE_INVALID".to_string())?;
    verify_bundle(&bundle)?;
    Err("SYNC_NOT_CONNECTED".into())
}

// ---------- CLI ----------

pub fn dispatch(dir: &Path, sub: &str, rest: &[String]) -> Option<(Value, u8)> {
    let bad = |msg: &str| (err_json("decision", "MALFORMED_INPUT", msg), 2u8);
    let action = rest.first().map(String::as_str).unwrap_or("");
    let args = if rest.is_empty() { &[][..] } else { &rest[1..] };
    let result: Result<Value, (String, u8)> = (|| {
        match (sub, action) {
            ("identity", "init") if args.is_empty() => {
                let info = init_identity(dir).map_err(|e| (e, 1))?;
                Ok(json!({"accountId": info.account_id, "deviceId": info.device_id,
                          "isPrimary": info.is_primary, "hasCert": info.has_cert}))
            }
            ("identity", "show") if args.is_empty() => match identity_info(dir) {
                Some(info) => Ok(json!({"accountId": info.account_id,
                    "deviceId": info.device_id, "isPrimary": info.is_primary,
                    "hasCert": info.has_cert})),
                None => Err(("IDENTITY_MISSING".into(), 1)),
            },
            ("identity", "join-request") if args.is_empty() => {
                let req = join_request(dir).map_err(|e| (e, 1))?;
                Ok(json!({"joinRequest": req,
                    "next": "primary device par: nexus decision identity approve --request <ye hex>"}))
            }
            ("identity", "approve") => {
                let flags = parse_flags(args, &["--request"]).map_err(|m| (m, 2))?;
                let req = flag(&flags, "--request").ok_or(("approve needs --request".into(), 2))?;
                let cert = approve_join(dir, req).map_err(|e| (e, 1))?;
                Ok(json!({"cert": cert,
                    "next": "naye device par: nexus decision identity install-cert --cert <ye hex>"}))
            }
            ("identity", "install-cert") => {
                let flags = parse_flags(args, &["--cert"]).map_err(|m| (m, 2))?;
                let cert = flag(&flags, "--cert").ok_or(("install-cert needs --cert".into(), 2))?;
                let info = install_cert(dir, cert).map_err(|e| (e, 1))?;
                Ok(json!({"accountId": info.account_id, "deviceId": info.device_id,
                          "isPrimary": info.is_primary, "hasCert": info.has_cert}))
            }
            ("sync", "status") if args.is_empty() => {
                let (enabled, target) = sync_status(dir);
                Ok(json!({"enabled": enabled, "target": target,
                          "recordingEnabled": is_enabled(dir)}))
            }
            ("sync", "enable") => {
                let flags = parse_flags(args, &["--target"]).map_err(|m| (m, 2))?;
                let target = flag(&flags, "--target").ok_or(("enable needs --target kaggle|drive".into(), 2))?;
                set_sync(dir, true, Some(target)).map_err(|e| (e, 1))?;
                Ok(json!({"enabled": true, "target": target,
                    "note": "upload tabhi hoga jab account connect ho; bundle local banta rahega"}))
            }
            ("sync", "disable") if args.is_empty() => {
                set_sync(dir, false, None).map_err(|e| (e, 1))?;
                Ok(json!({"enabled": false}))
            }
            ("sync", "bundle") => {
                let flags = parse_flags(args, &["--out"]).map_err(|m| (m, 2))?;
                let out = flag(&flags, "--out").ok_or(("bundle needs --out <file>".into(), 2))?;
                let bundle = build_bundle(dir).map_err(|e| (e, 1))?;
                let raw = serde_json::to_string_pretty(&bundle)
                    .map_err(|_| ("IDENTITY_IO".into(), 1))?;
                write_0600(Path::new(out), raw.as_bytes()).map_err(|e| (e, 1))?;
                Ok(json!({"bundleId": bundle.bundle_id, "accountId": bundle.account_id,
                    "deviceId": bundle.device_id, "examples": bundle.examples.len(),
                    "stats": serde_json::to_value(&bundle.stats).unwrap_or_default(),
                    "out": out}))
            }
            ("sync", "merge") => {
                // --out <file> --bundle <file> [--bundle <file> ...]
                let mut out: Option<String> = None;
                let mut paths: Vec<String> = Vec::new();
                let mut i = 0;
                while i < args.len() {
                    match args[i].as_str() {
                        "--out" if out.is_none() => {
                            i += 1;
                            out = Some(args.get(i).cloned().ok_or(("--out needs a value".into(), 2))?);
                        }
                        "--bundle" => {
                            i += 1;
                            paths.push(args.get(i).cloned().ok_or(("--bundle needs a value".into(), 2))?);
                        }
                        other => return Err((format!("unknown argument: {}", other.split('=').next().unwrap_or(other)), 2)),
                    }
                    i += 1;
                }
                let out = out.ok_or(("merge needs --out <file>".into(), 2))?;
                if paths.is_empty() {
                    return Err(("merge needs at least one --bundle".into(), 2));
                }
                let mut bundles = Vec::new();
                for p in &paths {
                    let raw = fs::read_to_string(p).map_err(|_| ("BUNDLE_INVALID".into(), 1))?;
                    bundles.push(
                        serde_json::from_str::<SyncBundle>(&raw)
                            .map_err(|_| ("BUNDLE_INVALID".into(), 1))?,
                    );
                }
                let (rows, summary) = merge_bundles(&bundles).map_err(|e| (e, 1))?;
                let mut body = String::new();
                for row in &rows {
                    body.push_str(&serde_json::to_string(row).unwrap_or_default());
                    body.push('\n');
                }
                write_0600(Path::new(&out), body.as_bytes()).map_err(|e| (e, 1))?;
                Ok(json!({"summary": serde_json::to_value(&summary).unwrap_or_default(),
                          "out": out}))
            }
            ("sync", "upload") => {
                let flags = parse_flags(args, &["--bundle"]).map_err(|m| (m, 2))?;
                let path = flag(&flags, "--bundle").ok_or(("upload needs --bundle <file>".into(), 2))?;
                upload_bundle(dir, Path::new(path)).map_err(|e| (e, 1))
            }
            _ => Err((
                "usage: nexus decision identity init|show|join-request|approve|install-cert | sync status|enable|disable|bundle|merge|upload".into(),
                2,
            )),
        }
    })();
    Some(match result {
        Ok(v) => (ok_json("decision", v), 0),
        Err((msg, 2)) => bad(&msg),
        Err((code, _)) => (err_json("decision", &code, "decision sync refuse"), 1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision::{record_step, StepInput};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn tmp() -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!(
            "nexus-decision-sync-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn enable(dir: &Path) {
        crate::decision::set_enabled(dir, true).unwrap();
    }

    fn step(dir: &Path, session: &str, op: &str, ok: bool, decision: Option<&str>) {
        record_step(
            dir,
            &StepInput {
                session: session.to_string(),
                op: op.to_string(),
                ok,
                error_code: if ok {
                    None
                } else {
                    Some("CLICK_FAILED".into())
                },
                duration_ms: 5,
                host: Some("example.com".into()),
                secret_ref: false,
                decision: decision.map(str::to_string),
            },
        )
        .unwrap();
    }

    fn seed_steps(dir: &Path) {
        enable(dir);
        // noise + relevant raasta + duplicate + failure recovery
        step(dir, "cli", "ping", true, None);
        step(dir, "cli", "navigate", true, None);
        step(dir, "cli", "discover", true, None);
        step(dir, "cli", "discover", true, None);
        step(dir, "cli", "click", false, None);
        step(dir, "cli", "click", true, Some("option:1"));
        step(dir, "cli", "extract", true, None);
    }

    #[test]
    fn identity_init_show_no_private_key_and_refuse_overwrite() {
        let dir = tmp();
        let info = init_identity(&dir).unwrap();
        assert!(info.account_id.is_some());
        assert!(info.is_primary && info.has_cert);
        let shown = serde_json::to_string(&identity_info(&dir).unwrap()).unwrap();
        let raw = fs::read_to_string(dir.join("identity.json")).unwrap();
        // Private key file mein hai, show output mein kabhi nahi.
        assert!(raw.contains("KeyPkcs8"));
        for field in ["accountKeyPkcs8", "deviceKeyPkcs8"] {
            let v: Value = serde_json::from_str(&raw).unwrap();
            let secret = v[field].as_str().unwrap();
            assert!(!shown.contains(secret), "private key show mein leak");
        }
        assert_eq!(init_identity(&dir), Err("IDENTITY_EXISTS".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn join_flow_second_device_same_account() {
        let a = tmp();
        let b = tmp();
        let info_a = init_identity(&a).unwrap();
        let req = join_request(&b).unwrap();
        // Join request mein private key nahi jaati.
        let raw_b = fs::read_to_string(b.join("identity.json")).unwrap();
        let v: Value = serde_json::from_str(&raw_b).unwrap();
        assert!(!req.contains(v["deviceKeyPkcs8"].as_str().unwrap()));
        let cert = approve_join(&a, &req).unwrap();
        let info_b = install_cert(&b, &cert).unwrap();
        assert_eq!(info_b.account_id, info_a.account_id);
        assert!(!info_b.is_primary && info_b.has_cert);
        assert_ne!(info_b.device_id, info_a.device_id);
        // Galat cert (dusre device ka) refuse.
        let c = tmp();
        let _ = join_request(&c).unwrap();
        assert!(install_cert(&c, &cert).is_err());
        let _ = fs::remove_dir_all(&a);
        let _ = fs::remove_dir_all(&b);
        let _ = fs::remove_dir_all(&c);
    }

    #[test]
    fn relevance_filter_drops_noise_duplicates_irrelevant() {
        let dir = tmp();
        seed_steps(&dir);
        let rows = read_rows(&dir).unwrap();
        let (examples, stats) = relevant_examples("testdevice", &rows);
        assert_eq!(stats.rows_in, 7);
        assert_eq!(stats.noise_dropped, 1);
        assert!(stats.duplicates_collapsed >= 1);
        assert_eq!(stats.examples_out, examples.len());
        // Decision label wala example zaroor bacha.
        assert!(examples.iter().any(|e| e.label == "option:1"));
        // Failure ke baad recovery wala raasta bacha (prev click fail).
        assert!(examples.iter().any(|e| e.prev_op == "click" && !e.prev_ok));
        // Example mein host/credential field hai hi nahi.
        let raw = serde_json::to_string(&examples).unwrap();
        assert!(!raw.contains("example.com"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundle_signed_deterministic_and_tamper_refused() {
        let dir = tmp();
        init_identity(&dir).unwrap();
        seed_steps(&dir);
        let b1 = build_bundle(&dir).unwrap();
        let b2 = build_bundle(&dir).unwrap();
        assert_eq!(b1.bundle_id, b2.bundle_id, "same log, same bundle id");
        assert!(verify_bundle(&b1).is_ok());
        let mut tampered = b1.clone();
        tampered.examples[0].label = "pay".into();
        assert!(verify_bundle(&tampered).is_err());
        let raw = serde_json::to_string(&b1).unwrap();
        assert!(!raw.contains("example.com"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_two_devices_dedupe_deterministic_wrong_account_refused() {
        let a = tmp();
        let b = tmp();
        init_identity(&a).unwrap();
        seed_steps(&a);
        let req = join_request(&b).unwrap();
        let cert = approve_join(&a, &req).unwrap();
        install_cert(&b, &cert).unwrap();
        seed_steps(&b);
        let ba = build_bundle(&a).unwrap();
        let bb = build_bundle(&b).unwrap();
        // Same bundle dobara + dusra device: dedupe, order pakka.
        let (rows1, s1) = merge_bundles(&[ba.clone(), bb.clone(), ba.clone()]).unwrap();
        let (rows2, s2) = merge_bundles(&[bb, ba]).unwrap();
        assert_eq!(rows1, rows2);
        assert_eq!(s1.examples_out, s2.examples_out);
        assert!(s1.duplicates_removed >= 1);
        assert_eq!(s1.devices, 2);
        // Dusre account ka bundle merge mein refuse.
        let other = tmp();
        init_identity(&other).unwrap();
        seed_steps(&other);
        let bo = build_bundle(&other).unwrap();
        let ba2 = build_bundle(&a).unwrap();
        assert!(merge_bundles(&[ba2, bo]).is_err());
        let _ = fs::remove_dir_all(&a);
        let _ = fs::remove_dir_all(&b);
        let _ = fs::remove_dir_all(&other);
    }

    #[test]
    fn sync_opt_in_and_upload_fail_closed() {
        let dir = tmp();
        init_identity(&dir).unwrap();
        seed_steps(&dir);
        let bundle = build_bundle(&dir).unwrap();
        let path = dir.join("bundle.json");
        fs::write(&path, serde_json::to_string(&bundle).unwrap()).unwrap();
        // Default band: upload refuse, chupke se kuch nahi jaata.
        assert_eq!(sync_status(&dir), (false, None));
        assert_eq!(upload_bundle(&dir, &path), Err("SYNC_DISABLED".to_string()));
        // Enable ke baad bhi connector connect bina upload nahi —
        // imaandaar error, fake success kabhi nahi.
        set_sync(&dir, true, Some("kaggle")).unwrap();
        assert_eq!(sync_status(&dir), (true, Some("kaggle".to_string())));
        assert_eq!(
            upload_bundle(&dir, &path),
            Err("SYNC_NOT_CONNECTED".to_string())
        );
        assert!(set_sync(&dir, true, Some("dropbox")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
