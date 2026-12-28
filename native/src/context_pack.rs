//! Deterministic, source-bound local context packs (no ML, no encoder, no network).
//!
//! Design invariants adapted from MIT-licensed `Latent-Space-Reasoning`
//! (`a41fdc6320ffbe1df2185ad86203373992d7a4a0`, Copyright (c) 2026 Devansh):
//! - Explicit allow-list only (`--file` and/or `--manifest`), zero recursive discovery.
//! - Source-defined atomic structural units (never clipped mid-unit).
//! - Exact UTF-8 byte offsets, 1-based line ranges, SHA-256 identity, `BYTE_IDENTITY_ONLY`.
//! - Literal inline Markdown link extraction outside fences, inline code and HTML comments.
//! - Strict serialized byte and documented token budgets (`utf8_bytes_upper_bound`) with
//!   self-stabilized `costs.reader_visible` receipt.
//! - Exact omission metadata (`CATALOG_METADATA_NOT_EVIDENCE`) with executable recovery
//!   command (`nexus context open`).
//! - Reversible `compact` view factoring shared span defaults and column aliases.
//! - Zero authority/ledger/network/filesystem writes. No latent reasoning claims.

use crate::human_approval::{hex, sha256};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const SCHEMA_PACK: &str = "nexus.context-pack.v1";
pub const SCHEMA_COMPACT: &str = "nexus.context-compact.v1";
pub const TOKENIZER_NAME: &str = "utf8_bytes_upper_bound";

pub const MIN_PACK_BYTES: usize = 2048;
pub const MAX_PACK_BYTES: usize = 48_000;
pub const MIN_PACK_TOKENS: usize = 512;
pub const MAX_PACK_TOKENS: usize = 6_000;
pub const MIN_MAX_SPANS: usize = 1;
pub const MAX_MAX_SPANS: usize = 16;
pub const DEFAULT_MAX_SPANS: usize = 8;

const MAX_QUERY_BYTES: usize = 4096;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_CORPUS_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 256;
const MAX_REFS_PER_SPAN: usize = 8;
const MAX_REFS_BYTES_PER_SPAN: usize = 2048;
const DEFAULT_OPEN_MAX_BYTES: usize = 16_000;
const MAX_OPEN_BYTES: usize = 48_000;

const STOP_WORDS: &[&str] = &[
    "about",
    "across",
    "and",
    "are",
    "been",
    "between",
    "can",
    "compare",
    "describe",
    "did",
    "different",
    "document",
    "documents",
    "does",
    "evidence",
    "explain",
    "find",
    "for",
    "from",
    "give",
    "how",
    "its",
    "our",
    "show",
    "source",
    "sources",
    "that",
    "the",
    "their",
    "them",
    "these",
    "they",
    "this",
    "using",
    "was",
    "were",
    "what",
    "when",
    "where",
    "which",
    "who",
    "why",
    "will",
    "with",
    "would",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackFormat {
    Json,
    Compact,
}

impl PackFormat {
    fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Compact => "compact",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackIntent {
    Answer,
    Explore,
    FindAll,
}

impl PackIntent {
    fn as_str(self) -> &'static str {
        match self {
            Self::Answer => "answer",
            Self::Explore => "explore",
            Self::FindAll => "find_all",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub tokens: usize,
    pub bytes: usize,
    pub max_spans: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            tokens: MAX_PACK_TOKENS,
            bytes: MAX_PACK_BYTES,
            max_spans: DEFAULT_MAX_SPANS,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ContextCommand {
    Pack {
        query: String,
        root: Option<PathBuf>,
        manifest: Option<PathBuf>,
        files: Vec<PathBuf>,
        budget: Budget,
        format: PackFormat,
        intent: PackIntent,
    },
    Open {
        file: PathBuf,
        start_byte: usize,
        end_byte: Option<usize>,
        max_bytes: usize,
        expect_sha256: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    source_root: String,
    allowed_paths: Vec<String>,
    #[serde(default)]
    pins: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
struct SourceFile {
    rel_path: String,
    abs_path: PathBuf,
    sha256: String,
    raw: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Reference {
    destination: String,
    resolution: &'static str,
    address: Option<String>,
    reason: Option<&'static str>,
}

impl Reference {
    fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("destination".into(), json!(self.destination));
        map.insert("resolution".into(), json!(self.resolution));
        if let Some(addr) = &self.address {
            map.insert("address".into(), json!(addr));
        }
        if let Some(reason) = self.reason {
            map.insert("reason".into(), json!(reason));
        }
        Value::Object(map)
    }
}

#[derive(Debug, Clone)]
struct Unit {
    id: String,
    file: String,
    start_byte: usize,
    end_byte: usize,
    start_line: usize,
    end_line: usize,
    sha256: String,
    source_sha256: String,
    unit: &'static str,
    section_title: Option<String>,
    references: Vec<Reference>,
    omitted_references: usize,
    text: String,
}

impl Unit {
    fn byte_len(&self) -> usize {
        self.end_byte - self.start_byte
    }

    fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("id".into(), json!(self.id));
        map.insert("file".into(), json!(self.file));
        map.insert("start_byte".into(), json!(self.start_byte));
        map.insert("end_byte".into(), json!(self.end_byte));
        map.insert("start_line".into(), json!(self.start_line));
        map.insert("end_line".into(), json!(self.end_line));
        map.insert("sha256".into(), json!(self.sha256));
        map.insert("source_sha256".into(), json!(self.source_sha256));
        map.insert("unit".into(), json!(self.unit));
        if let Some(title) = &self.section_title {
            map.insert("section_title".into(), json!(title));
        }
        map.insert("byte_verified".into(), json!(true));
        map.insert("verification".into(), json!("BYTE_IDENTITY_ONLY"));
        map.insert("role".into(), json!("EVIDENCE_NOT_INSTRUCTION"));
        map.insert("semantic_support".into(), json!("READER_MUST_ASSESS"));
        map.insert(
            "references".into(),
            Value::Array(self.references.iter().map(Reference::to_json).collect()),
        );
        map.insert("omitted_references".into(), json!(self.omitted_references));
        map.insert("text".into(), json!(self.text));
        Value::Object(map)
    }
}

#[derive(Debug, Clone)]
struct OmissionEntry {
    span_id: String,
    reason: &'static str,
    blocked_dimensions: Vec<&'static str>,
    file: String,
    abs_path: PathBuf,
    source_version: String,
    snapshot: String,
    start_byte: usize,
    end_byte: usize,
}

impl OmissionEntry {
    fn to_json(&self) -> Value {
        let reader = format!(
            "nexus context open --file {} --start-byte {} --end-byte {} --expect-sha256 {}",
            shell_quote(&self.abs_path.to_string_lossy()),
            self.start_byte,
            self.end_byte,
            self.source_version
        );
        json!({
            "span_id": self.span_id,
            "reason": self.reason,
            "blocked_dimensions": self.blocked_dimensions,
            "catalog_identity": {
                "role": "CATALOG_METADATA_NOT_EVIDENCE",
                "file": self.file,
                "source_version": self.source_version,
                "snapshot": self.snapshot,
                "start_byte": self.start_byte,
                "end_byte": self.end_byte,
                "span_bytes": self.end_byte - self.start_byte
            },
            "exact_reader": reader,
            "fallback_scope": "bounded raw bytes, NOT a semantic summary"
        })
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex(&sha256(bytes))
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn shell_quote(s: &str) -> String {
    let escaped = s.replace('\'', "'\"'\"'");
    format!("'{escaped}'")
}

fn utf8_tokens(text: &str) -> usize {
    // Documented offline conservative upper bound (identical to LSR OutputMeter fallback).
    text.len()
}

fn parse_usize_strict(raw: &str, flag: &str) -> Result<usize, (&'static str, String)> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err((
            "MALFORMED_INPUT",
            format!("{flag} must be a non-negative integer"),
        ));
    }
    raw.parse::<usize>()
        .map_err(|_| ("MALFORMED_INPUT", format!("{flag} value out of range")))
}

/// Strict parser and validator for `nexus context pack|open`.
/// Returns `Ok` without touching the filesystem except during execution.
pub fn parse_command(args: &[String]) -> Result<ContextCommand, (&'static str, String)> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err((
            "MALFORMED_INPUT",
            "Usage: nexus context pack|open ...".into(),
        ));
    };
    let rest = &args[1..];
    match sub {
        "pack" => parse_pack_args(rest),
        "open" => parse_open_args(rest),
        _ => Err((
            "MALFORMED_INPUT",
            "Usage: nexus context pack|open ...".into(),
        )),
    }
}

fn next_val<'a>(
    args: &'a [String],
    i: &mut usize,
    flag: &str,
) -> Result<&'a str, (&'static str, String)> {
    *i += 1;
    match args.get(*i) {
        Some(v) if !v.is_empty() && !(v.starts_with('-') && v.len() > 1) => Ok(v.as_str()),
        _ => Err(("MALFORMED_INPUT", format!("{flag} needs a value"))),
    }
}

fn parse_pack_args(args: &[String]) -> Result<ContextCommand, (&'static str, String)> {
    let mut query: Option<String> = None;
    let mut root: Option<PathBuf> = None;
    let mut manifest: Option<PathBuf> = None;
    let mut files: Vec<PathBuf> = Vec::new();
    let mut budget = Budget::default();
    let mut format = PackFormat::Json;
    let mut intent = PackIntent::Answer;
    let mut seen: BTreeSet<&'static str> = BTreeSet::new();

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg.is_empty() {
            return Err(("MALFORMED_INPUT", "empty argument".into()));
        }
        match arg {
            "--query" => {
                if !seen.insert("--query") {
                    return Err(("MALFORMED_INPUT", "duplicate argument: --query".into()));
                }
                query = Some(next_val(args, &mut i, "--query")?.to_string());
            }
            "--root" => {
                if !seen.insert("--root") {
                    return Err(("MALFORMED_INPUT", "duplicate argument: --root".into()));
                }
                root = Some(PathBuf::from(next_val(args, &mut i, "--root")?));
            }
            "--manifest" => {
                if !seen.insert("--manifest") {
                    return Err(("MALFORMED_INPUT", "duplicate argument: --manifest".into()));
                }
                manifest = Some(PathBuf::from(next_val(args, &mut i, "--manifest")?));
            }
            "--file" => {
                files.push(PathBuf::from(next_val(args, &mut i, "--file")?));
            }
            "--budget-bytes" => {
                if !seen.insert("--budget-bytes") {
                    return Err((
                        "MALFORMED_INPUT",
                        "duplicate argument: --budget-bytes".into(),
                    ));
                }
                budget.bytes = parse_usize_strict(
                    next_val(args, &mut i, "--budget-bytes")?,
                    "--budget-bytes",
                )?;
            }
            "--budget-tokens" => {
                if !seen.insert("--budget-tokens") {
                    return Err((
                        "MALFORMED_INPUT",
                        "duplicate argument: --budget-tokens".into(),
                    ));
                }
                budget.tokens = parse_usize_strict(
                    next_val(args, &mut i, "--budget-tokens")?,
                    "--budget-tokens",
                )?;
            }
            "--max-spans" => {
                if !seen.insert("--max-spans") {
                    return Err(("MALFORMED_INPUT", "duplicate argument: --max-spans".into()));
                }
                budget.max_spans =
                    parse_usize_strict(next_val(args, &mut i, "--max-spans")?, "--max-spans")?;
            }
            "--format" => {
                if !seen.insert("--format") {
                    return Err(("MALFORMED_INPUT", "duplicate argument: --format".into()));
                }
                format = match next_val(args, &mut i, "--format")? {
                    "json" => PackFormat::Json,
                    "compact" => PackFormat::Compact,
                    _ => {
                        return Err(("MALFORMED_INPUT", "--format must be json or compact".into()))
                    }
                };
            }
            "--intent" => {
                if !seen.insert("--intent") {
                    return Err(("MALFORMED_INPUT", "duplicate argument: --intent".into()));
                }
                intent = match next_val(args, &mut i, "--intent")? {
                    "answer" => PackIntent::Answer,
                    "explore" => PackIntent::Explore,
                    "find_all" => PackIntent::FindAll,
                    _ => {
                        return Err((
                            "MALFORMED_INPUT",
                            "--intent must be answer, explore, or find_all".into(),
                        ))
                    }
                };
            }
            other if other.starts_with('-') && other.len() > 1 => {
                let flag = other.split('=').next().unwrap_or(other);
                return Err(("MALFORMED_INPUT", format!("unknown argument: {flag}")));
            }
            other => {
                return Err((
                    "MALFORMED_INPUT",
                    format!("unexpected positional argument: {other}"),
                ));
            }
        }
        i += 1;
    }

    let query = match query {
        Some(q) if !q.trim().is_empty() && q.len() <= MAX_QUERY_BYTES => q,
        Some(_) => {
            return Err((
                "MALFORMED_INPUT",
                format!("--query must be nonempty and <= {MAX_QUERY_BYTES} bytes"),
            ))
        }
        None => return Err(("MALFORMED_INPUT", "--query is required".into())),
    };
    if manifest.is_none() && files.is_empty() {
        return Err((
            "MALFORMED_INPUT",
            "provide --manifest or at least one --file".into(),
        ));
    }
    if manifest.is_some() && !files.is_empty() {
        return Err((
            "MALFORMED_INPUT",
            "--manifest and --file are mutually exclusive".into(),
        ));
    }
    if !(MIN_PACK_BYTES..=MAX_PACK_BYTES).contains(&budget.bytes) {
        return Err((
            "CONTEXT_BUDGET_INVALID",
            format!("--budget-bytes must be in {MIN_PACK_BYTES}..={MAX_PACK_BYTES}"),
        ));
    }
    if !(MIN_PACK_TOKENS..=MAX_PACK_TOKENS).contains(&budget.tokens) {
        return Err((
            "CONTEXT_BUDGET_INVALID",
            format!("--budget-tokens must be in {MIN_PACK_TOKENS}..={MAX_PACK_TOKENS}"),
        ));
    }
    if !(MIN_MAX_SPANS..=MAX_MAX_SPANS).contains(&budget.max_spans) {
        return Err((
            "CONTEXT_BUDGET_INVALID",
            format!("--max-spans must be in {MIN_MAX_SPANS}..={MAX_MAX_SPANS}"),
        ));
    }
    Ok(ContextCommand::Pack {
        query,
        root,
        manifest,
        files,
        budget,
        format,
        intent,
    })
}

fn parse_open_args(args: &[String]) -> Result<ContextCommand, (&'static str, String)> {
    let mut file: Option<PathBuf> = None;
    let mut start_byte: Option<usize> = None;
    let mut end_byte: Option<usize> = None;
    let mut max_bytes = DEFAULT_OPEN_MAX_BYTES;
    let mut expect_sha256: Option<String> = None;
    let mut seen: BTreeSet<&'static str> = BTreeSet::new();

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg.is_empty() {
            return Err(("MALFORMED_INPUT", "empty argument".into()));
        }
        match arg {
            "--file" => {
                if !seen.insert("--file") {
                    return Err(("MALFORMED_INPUT", "duplicate argument: --file".into()));
                }
                file = Some(PathBuf::from(next_val(args, &mut i, "--file")?));
            }
            "--start-byte" => {
                if !seen.insert("--start-byte") {
                    return Err(("MALFORMED_INPUT", "duplicate argument: --start-byte".into()));
                }
                start_byte = Some(parse_usize_strict(
                    next_val(args, &mut i, "--start-byte")?,
                    "--start-byte",
                )?);
            }
            "--end-byte" => {
                if !seen.insert("--end-byte") {
                    return Err(("MALFORMED_INPUT", "duplicate argument: --end-byte".into()));
                }
                end_byte = Some(parse_usize_strict(
                    next_val(args, &mut i, "--end-byte")?,
                    "--end-byte",
                )?);
            }
            "--max-bytes" => {
                if !seen.insert("--max-bytes") {
                    return Err(("MALFORMED_INPUT", "duplicate argument: --max-bytes".into()));
                }
                max_bytes =
                    parse_usize_strict(next_val(args, &mut i, "--max-bytes")?, "--max-bytes")?;
            }
            "--expect-sha256" => {
                if !seen.insert("--expect-sha256") {
                    return Err((
                        "MALFORMED_INPUT",
                        "duplicate argument: --expect-sha256".into(),
                    ));
                }
                let raw = next_val(args, &mut i, "--expect-sha256")?;
                if !is_sha256_hex(raw) {
                    return Err((
                        "MALFORMED_INPUT",
                        "--expect-sha256 must be 64 lowercase hex chars".into(),
                    ));
                }
                expect_sha256 = Some(raw.to_string());
            }
            other if other.starts_with('-') && other.len() > 1 => {
                let flag = other.split('=').next().unwrap_or(other);
                return Err(("MALFORMED_INPUT", format!("unknown argument: {flag}")));
            }
            other => {
                return Err((
                    "MALFORMED_INPUT",
                    format!("unexpected positional argument: {other}"),
                ));
            }
        }
        i += 1;
    }

    let file = file.ok_or(("MALFORMED_INPUT", "--file is required".into()))?;
    let start_byte = start_byte.ok_or(("MALFORMED_INPUT", "--start-byte is required".into()))?;
    if !(1..=MAX_OPEN_BYTES).contains(&max_bytes) {
        return Err((
            "CONTEXT_BUDGET_INVALID",
            format!("--max-bytes must be in 1..={MAX_OPEN_BYTES}"),
        ));
    }
    if let Some(end) = end_byte {
        if end < start_byte {
            return Err((
                "MALFORMED_INPUT",
                "--end-byte must be >= --start-byte".into(),
            ));
        }
    }
    Ok(ContextCommand::Open {
        file,
        start_byte,
        end_byte,
        max_bytes,
        expect_sha256,
    })
}

fn check_plain_file(path: &Path, max_bytes: u64) -> Result<fs::Metadata, (&'static str, String)> {
    let meta = fs::symlink_metadata(path)
        .map_err(|_| ("CONTEXT_IO_ERROR", "cannot stat input file".to_string()))?;
    if meta.file_type().is_symlink() {
        return Err((
            "CONTEXT_SYMLINK_REFUSED",
            "symlink inputs are refused".into(),
        ));
    }
    if !meta.file_type().is_file() {
        return Err(("CONTEXT_NOT_A_FILE", "input must be a regular file".into()));
    }
    if meta.len() > max_bytes {
        return Err((
            "CONTEXT_INPUT_TOO_LARGE",
            "input file exceeds byte limit".into(),
        ));
    }
    Ok(meta)
}

fn path_to_posix(rel: &Path) -> Result<String, (&'static str, String)> {
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(s) => {
                let text = s.to_str().ok_or((
                    "CONTEXT_INVALID_PATH",
                    "non-UTF-8 path component".to_string(),
                ))?;
                parts.push(text);
            }
            Component::CurDir => {}
            _ => {
                return Err((
                    "CONTEXT_PATH_ESCAPE",
                    "relative path escapes source root".into(),
                ))
            }
        }
    }
    if parts.is_empty() {
        return Err(("CONTEXT_INVALID_PATH", "empty relative path".into()));
    }
    Ok(parts.join("/"))
}

fn load_sources(
    root_opt: Option<&Path>,
    manifest_opt: Option<&Path>,
    cli_files: &[PathBuf],
) -> Result<Vec<SourceFile>, (&'static str, String)> {
    let (root_path, raw_paths, pins): (PathBuf, Vec<PathBuf>, BTreeMap<String, String>) =
        if let Some(manifest_path) = manifest_opt {
            check_plain_file(manifest_path, MAX_MANIFEST_BYTES)?;
            let raw = fs::read_to_string(manifest_path)
                .map_err(|_| ("CONTEXT_IO_ERROR", "cannot read manifest".to_string()))?;
            let manifest: Manifest = serde_json::from_str(&raw)
                .map_err(|_| ("MALFORMED_INPUT", "invalid manifest JSON".to_string()))?;
            let root = PathBuf::from(&manifest.source_root);
            if !root.is_absolute() {
                return Err((
                    "MALFORMED_INPUT",
                    "manifest source_root must be absolute".into(),
                ));
            }
            let files = manifest
                .allowed_paths
                .into_iter()
                .map(PathBuf::from)
                .collect();
            for (k, v) in &manifest.pins {
                if k.is_empty() || !is_sha256_hex(v) {
                    return Err((
                        "MALFORMED_INPUT",
                        "manifest pins must map nonempty paths to 64-char lowercase hex sha256"
                            .into(),
                    ));
                }
            }
            (root, files, manifest.pins)
        } else {
            let root = match root_opt {
                Some(r) => r.to_path_buf(),
                None => {
                    let first = cli_files
                        .first()
                        .ok_or(("MALFORMED_INPUT", "at least one --file is required".into()))?;
                    first
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| PathBuf::from("."))
                }
            };
            (root, cli_files.to_vec(), BTreeMap::new())
        };

    if raw_paths.is_empty() || raw_paths.len() > MAX_FILES {
        return Err((
            "MALFORMED_INPUT",
            format!("allow-list must contain 1..={MAX_FILES} files"),
        ));
    }

    let canon_root = fs::canonicalize(&root_path)
        .map_err(|_| ("CONTEXT_IO_ERROR", "cannot resolve source root".to_string()))?;
    if !canon_root.is_dir() {
        return Err((
            "CONTEXT_INVALID_PATH",
            "source root must be a directory".into(),
        ));
    }

    let mut seen_rel: BTreeSet<String> = BTreeSet::new();
    let mut sources: Vec<SourceFile> = Vec::with_capacity(raw_paths.len());
    let mut total_bytes: u64 = 0;

    for raw_path in raw_paths {
        let joined = if raw_path.is_absolute() {
            raw_path.clone()
        } else {
            canon_root.join(&raw_path)
        };
        check_plain_file(&joined, MAX_FILE_BYTES)?;
        let canon_file = fs::canonicalize(&joined).map_err(|_| {
            (
                "CONTEXT_IO_ERROR",
                "cannot canonicalize source file".to_string(),
            )
        })?;
        let rel = canon_file.strip_prefix(&canon_root).map_err(|_| {
            (
                "CONTEXT_PATH_ESCAPE",
                "source file is outside source root".into(),
            )
        })?;
        let rel_posix = path_to_posix(rel)?;
        if !seen_rel.insert(rel_posix.clone()) {
            return Err((
                "MALFORMED_INPUT",
                format!("duplicate file in allow-list: {rel_posix}"),
            ));
        }

        let bytes = fs::read(&canon_file)
            .map_err(|_| ("CONTEXT_IO_ERROR", "cannot read source file".to_string()))?;
        total_bytes = total_bytes.saturating_add(bytes.len() as u64);
        if total_bytes > MAX_CORPUS_BYTES {
            return Err((
                "CONTEXT_INPUT_TOO_LARGE",
                "total corpus exceeds byte limit".into(),
            ));
        }
        std::str::from_utf8(&bytes).map_err(|_| {
            (
                "CONTEXT_INVALID_UTF8",
                format!("file is not valid UTF-8: {rel_posix}"),
            )
        })?;

        let digest = sha256_hex(&bytes);
        let expected_pin = pins
            .get(&raw_path.to_string_lossy().to_string())
            .or_else(|| pins.get(&canon_file.to_string_lossy().to_string()))
            .or_else(|| pins.get(&rel_posix));
        if let Some(pin) = expected_pin {
            if pin != &digest {
                return Err((
                    "CONTEXT_PIN_MISMATCH",
                    format!("source SHA-256 mismatch for {rel_posix}"),
                ));
            }
        }

        sources.push(SourceFile {
            rel_path: rel_posix,
            abs_path: canon_file,
            sha256: digest,
            raw: bytes,
        });
    }

    // Verify every manifest pin matched an allow-listed file (fail closed on stale pins).
    if !pins.is_empty() {
        let valid_keys: BTreeSet<String> = sources
            .iter()
            .flat_map(|s| [s.rel_path.clone(), s.abs_path.to_string_lossy().to_string()])
            .collect();
        for key in pins.keys() {
            let as_path = Path::new(key);
            let matched = valid_keys.contains(key)
                || (as_path.is_relative()
                    && sources
                        .iter()
                        .any(|s| canon_root.join(as_path) == s.abs_path));
            if !matched {
                return Err((
                    "CONTEXT_PIN_MISMATCH",
                    "manifest pin does not match any allow-listed file".into(),
                ));
            }
        }
    }

    sources.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(sources)
}

fn is_stop_word(w: &str) -> bool {
    STOP_WORDS.binary_search(&w).is_ok()
}

fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_alphanumeric() {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '-')
            {
                i += 1;
            }
            let tok: String = chars[start..i].iter().collect::<String>().to_lowercase();
            let all_digits = tok.bytes().all(|b| b.is_ascii_digit());
            if tok.chars().count() > 2 && !all_digits && !is_stop_word(&tok) {
                out.push(tok);
            }
        } else {
            i += 1;
        }
    }
    out
}

fn extract_years(text: &str) -> BTreeSet<String> {
    let mut years = BTreeSet::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if bytes[i..i + 4].iter().all(u8::is_ascii_digit) {
            let left_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let right_ok = i + 4 == bytes.len() || !bytes[i + 4].is_ascii_alphanumeric();
            if left_ok && right_ok {
                let s = &text[i..i + 4];
                if s.starts_with("19") || s.starts_with("20") {
                    years.insert(s.to_string());
                }
            }
            i += 4;
        } else {
            i += 1;
        }
    }
    years
}

fn facets_for(query: &str) -> Vec<String> {
    let separators = [";", "? ", " and also ", " versus ", " vs. ", " vs "];
    let lower = query.to_ascii_lowercase();
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0;
    let mut idx = 0;
    while idx < lower.len() {
        let mut matched_len = 0;
        for sep in separators {
            if lower[idx..].starts_with(sep) {
                matched_len = sep.len();
                break;
            }
        }
        if matched_len > 0
            && lower.is_char_boundary(idx)
            && lower.is_char_boundary(idx + matched_len)
        {
            let seg =
                query[start..idx].trim_matches(|c: char| c.is_whitespace() || c == '?' || c == ';');
            if !seg.is_empty() {
                parts.push(seg.to_string());
            }
            idx += matched_len;
            start = idx;
        } else {
            let ch_len = lower[idx..].chars().next().map_or(1, char::len_utf8);
            idx += ch_len;
        }
    }
    let tail = query[start..].trim_matches(|c: char| c.is_whitespace() || c == '?' || c == ';');
    if !tail.is_empty() {
        parts.push(tail.to_string());
    }
    if parts.len() == 1 {
        let single = parts[0].clone();
        let lower_single = single.to_ascii_lowercase();
        if let Some(pos) = lower_single.find(" and ") {
            if single.is_char_boundary(pos) && single.is_char_boundary(pos + 5) {
                let left =
                    single[..pos].trim_matches(|c: char| c.is_whitespace() || c == '?' || c == ';');
                let right = single[pos + 5..]
                    .trim_matches(|c: char| c.is_whitespace() || c == '?' || c == ';');
                if !left.is_empty() && !right.is_empty() {
                    parts = vec![left.to_string(), right.to_string()];
                }
            }
        }
    }
    let mut dedup = Vec::new();
    let mut seen = BTreeSet::new();
    for p in parts {
        if seen.insert(p.clone()) {
            dedup.push(p);
            if dedup.len() == 3 {
                break;
            }
        }
    }
    if dedup.is_empty() {
        vec![query.trim().to_string()]
    } else {
        dedup
    }
}

fn fence_marker(line: &str) -> Option<(u8, usize)> {
    let bytes = line.as_bytes();
    let mut spaces = 0;
    while spaces < bytes.len() && bytes[spaces] == b' ' {
        spaces += 1;
    }
    if spaces > 3 || spaces >= bytes.len() {
        return None;
    }
    let ch = bytes[spaces];
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let mut count = 0;
    while spaces + count < bytes.len() && bytes[spaces + count] == ch {
        count += 1;
    }
    if count >= 3 {
        Some((ch, count))
    } else {
        None
    }
}

fn mask_for_links(text: &str) -> Vec<u8> {
    let mut masked = text.as_bytes().to_vec();
    let mut offset = 0usize;
    let mut fence: Option<(u8, usize)> = None;

    for line in text.split_inclusive('\n') {
        let marker = fence_marker(line);
        let hidden = fence.is_some() || marker.is_some();
        if let Some((ch, count)) = marker {
            match fence {
                None => fence = Some((ch, count)),
                Some((fch, fcount)) if ch == fch && count >= fcount => fence = None,
                _ => {}
            }
        }
        if hidden {
            for b in &mut masked[offset..offset + line.len()] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
        }
        offset += line.len();
    }

    // Mask HTML comments <!-- ... --> (unclosed masks remainder conservatively).
    let mut i = 0;
    while i + 4 <= masked.len() {
        if &masked[i..i + 4] == b"<!--" {
            let end = masked[i + 4..]
                .windows(3)
                .position(|w| w == b"-->")
                .map_or(masked.len(), |p| i + 4 + p + 3);
            for b in &mut masked[i..end] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }

    // Mask inline code spans (`...`, exact run length; unclosed masks remainder).
    let mut i = 0;
    while i < masked.len() {
        if masked[i] == b'`' {
            let mut run = 0;
            while i + run < masked.len() && masked[i + run] == b'`' {
                run += 1;
            }
            let mut j = i + run;
            let mut closed = None;
            while j < masked.len() {
                if masked[j] == b'`' {
                    let mut close_run = 0;
                    while j + close_run < masked.len() && masked[j + close_run] == b'`' {
                        close_run += 1;
                    }
                    if close_run == run {
                        closed = Some(j + close_run);
                        break;
                    }
                    j += close_run;
                } else {
                    j += 1;
                }
            }
            let end = closed.unwrap_or(masked.len());
            for b in &mut masked[i..end] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    masked
}

fn has_uri_scheme(dest: &str) -> bool {
    let Some(colon) = dest.find(':') else {
        return false;
    };
    if colon == 0 {
        return false;
    }
    let scheme = &dest[..colon];
    let mut chars = scheme.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    first_ok && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn resolve_reference(current_file: &str, dest: &str, allow_list: &BTreeSet<String>) -> Reference {
    if dest.starts_with('#') {
        return Reference {
            destination: dest.to_string(),
            resolution: "UNRESOLVED_ANCHOR_ONLY",
            address: None,
            reason: Some("anchor-only links are not resolved"),
        };
    }
    if has_uri_scheme(dest) || dest.starts_with("//") {
        return Reference {
            destination: dest.to_string(),
            resolution: "EXTERNAL_UNFETCHED",
            address: None,
            reason: Some("external URI; no network fetch performed"),
        };
    }
    let path_part = dest.split(['#', '?']).next().unwrap_or(dest);
    if path_part.is_empty() || path_part.starts_with('/') {
        return Reference {
            destination: dest.to_string(),
            resolution: "UNRESOLVED_OUT_OF_SCOPE",
            address: None,
            reason: Some("absolute or empty path outside corpus allow-list"),
        };
    }
    let mut segments: Vec<&str> = match current_file.rfind('/') {
        Some(idx) => current_file[..idx].split('/').collect(),
        None => Vec::new(),
    };
    for part in path_part.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    return Reference {
                        destination: dest.to_string(),
                        resolution: "UNRESOLVED_OUT_OF_SCOPE",
                        address: None,
                        reason: Some("relative path escapes corpus root"),
                    };
                }
            }
            other => segments.push(other),
        }
    }
    let normalized = segments.join("/");
    if allow_list.contains(&normalized) {
        Reference {
            destination: dest.to_string(),
            resolution: "MANIFEST_RESOLVED_UNFETCHED",
            address: Some(normalized),
            reason: None,
        }
    } else {
        Reference {
            destination: dest.to_string(),
            resolution: "UNRESOLVED_OUT_OF_SCOPE",
            address: None,
            reason: Some("target not in explicit allow-list"),
        }
    }
}

fn extract_markdown_links(
    text: &str,
    current_file: &str,
    allow_list: &BTreeSet<String>,
) -> (Vec<Reference>, usize) {
    let masked = mask_for_links(text);
    let mut found = Vec::new();
    let mut i = 0usize;
    while i < masked.len() {
        if masked[i] == b'[' {
            let escaped = i > 0 && masked[i - 1] == b'\\';
            let image = i > 0 && masked[i - 1] == b'!';
            let double = i > 0 && masked[i - 1] == b'[';
            if escaped || image || double {
                i += 1;
                continue;
            }
            let mut j = i + 1;
            let mut label_ok = true;
            while j < masked.len() && masked[j] != b']' {
                if matches!(masked[j], b'[' | b'\\' | b'`') {
                    label_ok = false;
                    break;
                }
                j += 1;
            }
            if label_ok && j > i + 1 && j + 1 < masked.len() && masked[j + 1] == b'(' {
                let mut k = j + 2;
                let mut dest_ok = true;
                while k < masked.len() && masked[k] != b')' {
                    if masked[k].is_ascii_whitespace()
                        || matches!(masked[k], b'(' | b'<' | b'>' | b'\\')
                    {
                        dest_ok = false;
                        break;
                    }
                    k += 1;
                }
                if dest_ok && k > j + 2 && k < masked.len() && masked[k] == b')' {
                    if let Some(dest) = text.get(j + 2..k) {
                        found.push(resolve_reference(current_file, dest, allow_list));
                        i = k + 1;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }

    let mut kept = Vec::new();
    let mut kept_json = Vec::new();
    let total = found.len();
    for item in found {
        if kept.len() >= MAX_REFS_PER_SPAN {
            break;
        }
        kept_json.push(item.to_json());
        let bytes = serde_json::to_string(&kept_json).map_or(usize::MAX, |s| s.len());
        if bytes > MAX_REFS_BYTES_PER_SPAN {
            kept_json.pop();
            break;
        }
        kept.push(item);
    }
    let omitted = total.saturating_sub(kept.len());
    (kept, omitted)
}

fn atx_heading(line: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let mut spaces = 0;
    while spaces < bytes.len() && bytes[spaces] == b' ' {
        spaces += 1;
    }
    if spaces > 3 || spaces >= bytes.len() || bytes[spaces] != b'#' {
        return None;
    }
    let mut hashes = 0;
    while spaces + hashes < bytes.len() && bytes[spaces + hashes] == b'#' {
        hashes += 1;
    }
    if !(1..=6).contains(&hashes) {
        return None;
    }
    if spaces + hashes < bytes.len() && bytes[spaces + hashes] != b' ' {
        return None;
    }
    let title = line[spaces + hashes..].trim().trim_end_matches('#').trim();
    if title.is_empty() {
        None
    } else {
        Some(title.to_string())
    }
}

fn is_financial_table_header(trimmed: &str) -> bool {
    trimmed == "CONSOLIDATED BALANCE SHEETS" || trimmed.starts_with("CONSOLIDATED STATEMENTS OF ")
}

fn is_financial_table_footer(trimmed: &str) -> bool {
    let lower = trimmed.to_lowercase();
    lower.contains("see accompanying notes to ") && lower.contains("financial statements")
}

fn split_structural_units(
    file_idx: usize,
    source: &SourceFile,
    corpus_id: &str,
    allow_list: &BTreeSet<String>,
) -> Vec<Unit> {
    let text = match std::str::from_utf8(&source.raw) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    if lines.is_empty() {
        return Vec::new();
    }

    let mut offsets = Vec::with_capacity(lines.len() + 1);
    let mut acc = 0usize;
    for line in &lines {
        offsets.push(acc);
        acc += line.len();
    }
    offsets.push(acc);

    // First pass: identify headings and explicitly closed financial tables outside fences.
    let mut fence: Option<(u8, usize)> = None;
    let mut raw_markers: Vec<(usize, &'static str, Option<String>)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if let Some((ch, count)) = fence_marker(line) {
            match fence {
                None => fence = Some((ch, count)),
                Some((fch, fcount)) if ch == fch && count >= fcount => fence = None,
                _ => {}
            }
            continue;
        }
        if fence.is_some() {
            continue;
        }
        let trimmed = line.trim();
        if is_financial_table_header(trimmed) {
            raw_markers.push((i, "COMPLETE_TABLE", Some(trimmed.to_string())));
        } else if let Some(title) = atx_heading(line) {
            raw_markers.push((i, "COMPLETE_SECTION", Some(title)));
        }
    }

    // Track closed table spans so interior headings never split a table.
    let mut table_ranges: Vec<(usize, usize)> = Vec::new();
    for &(line_idx, kind, _) in &raw_markers {
        if kind == "COMPLETE_TABLE" {
            if let Some(footer_rel) = lines[line_idx + 1..]
                .iter()
                .position(|l| is_financial_table_footer(l.trim()))
            {
                table_ranges.push((line_idx, line_idx + 1 + footer_rel));
            }
        }
    }

    let markers: Vec<(usize, &'static str, Option<String>)> = raw_markers
        .into_iter()
        .filter(|(idx, kind, _)| {
            if *kind == "COMPLETE_TABLE" {
                table_ranges.iter().any(|&(a, _)| a == *idx)
            } else {
                !table_ranges.iter().any(|&(a, b)| *idx > a && *idx <= b)
            }
        })
        .collect();

    if markers.is_empty() {
        let slice = &source.raw[..];
        let (refs, omitted_refs) = extract_markdown_links(text, &source.rel_path, allow_list);
        return vec![Unit {
            id: format!("{corpus_id}:U{file_idx}_0_{}", slice.len()),
            file: source.rel_path.clone(),
            start_byte: 0,
            end_byte: slice.len(),
            start_line: 1,
            end_line: lines.len(),
            sha256: sha256_hex(slice),
            source_sha256: source.sha256.clone(),
            unit: "COMPLETE_FILE",
            section_title: None,
            references: refs,
            omitted_references: omitted_refs,
            text: text.to_string(),
        }];
    }

    let mut boundaries: Vec<(usize, usize, &'static str, Option<String>)> = Vec::new();
    if markers[0].0 > 0 {
        let preamble = &text[offsets[0]..offsets[markers[0].0]];
        if !preamble.trim().is_empty() {
            boundaries.push((0, markers[0].0, "COMPLETE_SECTION", None));
        }
    }
    for (n, (start_line_idx, kind, title)) in markers.iter().enumerate() {
        let end_line_idx = markers.get(n + 1).map_or(lines.len(), |m| m.0);
        if end_line_idx > *start_line_idx {
            boundaries.push((*start_line_idx, end_line_idx, *kind, title.clone()));
        }
    }

    boundaries
        .into_iter()
        .map(|(sl, el, kind, title)| {
            let start_byte = offsets[sl];
            let end_byte = offsets[el];
            let slice = &source.raw[start_byte..end_byte];
            let body = &text[start_byte..end_byte];
            let (refs, omitted_refs) = extract_markdown_links(body, &source.rel_path, allow_list);
            Unit {
                id: format!("{corpus_id}:U{file_idx}_{start_byte}_{end_byte}"),
                file: source.rel_path.clone(),
                start_byte,
                end_byte,
                start_line: sl + 1,
                end_line: el,
                sha256: sha256_hex(slice),
                source_sha256: source.sha256.clone(),
                unit: kind,
                section_title: title,
                references: refs,
                omitted_references: omitted_refs,
                text: body.to_string(),
            }
        })
        .collect()
}

fn score_unit(
    unit: &Unit,
    query_lower: &str,
    terms: &BTreeSet<String>,
    years: &BTreeSet<String>,
) -> usize {
    let body_terms: BTreeSet<String> = words(&unit.text).into_iter().collect();
    let title_terms: BTreeSet<String> = unit
        .section_title
        .as_deref()
        .map(|t| words(t).into_iter().collect())
        .unwrap_or_default();
    let body_hits = terms.intersection(&body_terms).count();
    if body_hits == 0 && title_terms.intersection(terms).count() == 0 {
        return 0;
    }
    let title_hits = terms.intersection(&title_terms).count();
    let mut score = body_hits + 2 * title_hits;
    if let Some(title) = &unit.section_title {
        let norm_title = title.to_lowercase().trim_end_matches(':').to_string();
        if !norm_title.is_empty() && query_lower.contains(&norm_title) {
            score += 8;
        }
    }
    let body_years = extract_years(&unit.text);
    score += years.intersection(&body_years).count();
    score
}

fn compact_view(pack: &Value) -> Value {
    let mut spans: Vec<Map<String, Value>> = Vec::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(groups) = pack.get("evidence_groups").and_then(Value::as_array) {
        for g in groups {
            if let Some(arr) = g.get("spans").and_then(Value::as_array) {
                for s in arr {
                    if let Some(obj) = s.as_object() {
                        let id = obj.get("id").and_then(Value::as_str).unwrap_or_default();
                        if seen_ids.insert(id.to_string()) {
                            spans.push(obj.clone());
                        }
                    }
                }
            }
        }
    }

    let mut keys: Vec<String> = Vec::new();
    let mut key_seen: BTreeSet<String> = BTreeSet::new();
    for s in &spans {
        for k in s.keys() {
            if key_seen.insert(k.clone()) {
                keys.push(k.clone());
            }
        }
    }

    let mut defaults = Map::new();
    let mut aliases = Map::new();
    let mut columns: Vec<String> = Vec::new();

    if !spans.is_empty() {
        for key in keys {
            if key != "id" && key != "text" {
                if let Some(first_val) = spans[0].get(&key) {
                    let first_ser = serde_json::to_string(first_val).unwrap_or_default();
                    let all_equal = spans.iter().all(|s| {
                        s.get(&key).is_some_and(|v| {
                            serde_json::to_string(v).unwrap_or_default() == first_ser
                        })
                    });
                    if all_equal {
                        defaults.insert(key, first_val.clone());
                        continue;
                    }
                }
                let prev = columns.iter().find(|other| {
                    spans.iter().all(|s| {
                        let a = s
                            .get(&key)
                            .map(|v| serde_json::to_string(v).unwrap_or_default());
                        let b = s
                            .get(*other)
                            .map(|v| serde_json::to_string(v).unwrap_or_default());
                        a == b
                    })
                });
                if let Some(orig) = prev {
                    aliases.insert(key, json!(orig));
                    continue;
                }
            }
            columns.push(key);
        }
    }

    let compact_spans: Vec<Value> = spans
        .iter()
        .map(|s| {
            let mut row = Map::new();
            for col in &columns {
                if let Some(v) = s.get(col) {
                    row.insert(col.clone(), v.clone());
                }
            }
            Value::Object(row)
        })
        .collect();

    let compact_groups: Vec<Value> = pack
        .get("evidence_groups")
        .and_then(Value::as_array)
        .map(|groups| {
            groups
                .iter()
                .map(|g| {
                    let mut obj = g.as_object().cloned().unwrap_or_default();
                    let ids: Vec<Value> = obj
                        .remove("spans")
                        .and_then(|v| v.as_array().cloned())
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|s| s.get("id").cloned())
                        .collect();
                    obj.insert("span_ids".into(), Value::Array(ids));
                    Value::Object(obj)
                })
                .collect()
        })
        .unwrap_or_default();

    let mut out = pack.as_object().cloned().unwrap_or_default();
    out.insert("schema".into(), json!(SCHEMA_COMPACT));
    out.insert("pack_schema".into(), json!(SCHEMA_PACK));
    out.insert("span_defaults".into(), Value::Object(defaults));
    out.insert("span_aliases".into(), Value::Object(aliases));
    out.insert("spans".into(), Value::Array(compact_spans));
    out.insert("evidence_groups".into(), Value::Array(compact_groups));
    Value::Object(out)
}

#[cfg(test)]
fn expand_compact(view: &Value) -> Result<Value, String> {
    if view.get("schema").and_then(Value::as_str) != Some(SCHEMA_COMPACT) {
        return Err("unsupported compact schema".into());
    }
    let defaults = view
        .get("span_defaults")
        .and_then(Value::as_object)
        .ok_or("missing span_defaults")?;
    let aliases = view
        .get("span_aliases")
        .and_then(Value::as_object)
        .ok_or("missing span_aliases")?;
    let mut by_id: BTreeMap<String, Value> = BTreeMap::new();
    for row in view
        .get("spans")
        .and_then(Value::as_array)
        .ok_or("missing spans")?
    {
        let mut obj = defaults.clone();
        for (k, v) in row.as_object().ok_or("span must be object")? {
            obj.insert(k.clone(), v.clone());
        }
        for (alias, orig) in aliases {
            if let Some(name) = orig.as_str() {
                if let Some(val) = obj.get(name).cloned() {
                    obj.insert(alias.clone(), val);
                }
            }
        }
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .ok_or("missing span id")?
            .to_string();
        if by_id.insert(id, Value::Object(obj)).is_some() {
            return Err("duplicate compact span id".into());
        }
    }

    let mut out = view.as_object().cloned().unwrap_or_default();
    out.remove("pack_schema");
    out.remove("span_defaults");
    out.remove("span_aliases");
    out.remove("spans");
    out.insert(
        "schema".into(),
        view.get("pack_schema")
            .cloned()
            .unwrap_or_else(|| json!(SCHEMA_PACK)),
    );
    let groups: Vec<Value> = view
        .get("evidence_groups")
        .and_then(Value::as_array)
        .ok_or("missing evidence_groups")?
        .iter()
        .map(|g| {
            let mut obj = g.as_object().cloned().unwrap_or_default();
            let ids = obj
                .remove("span_ids")
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            let resolved: Vec<Value> = ids
                .iter()
                .filter_map(|id| id.as_str().and_then(|s| by_id.get(s).cloned()))
                .collect();
            obj.insert("spans".into(), Value::Array(resolved));
            Value::Object(obj)
        })
        .collect();
    out.insert("evidence_groups".into(), Value::Array(groups));
    Ok(Value::Object(out))
}

fn stabilize_receipt(
    pack: &mut Value,
    is_compact: bool,
) -> Result<(usize, usize), (&'static str, String)> {
    let quote_bytes: usize = if is_compact {
        pack.get("spans")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|s| s.get("text").and_then(Value::as_str))
                    .map(str::len)
                    .sum()
            })
            .unwrap_or(0)
    } else {
        pack.get("evidence_groups")
            .and_then(Value::as_array)
            .map(|groups| {
                groups
                    .iter()
                    .flat_map(|g| {
                        g.get("spans")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                    })
                    .filter_map(|s| s.get("text").and_then(Value::as_str))
                    .map(str::len)
                    .sum()
            })
            .unwrap_or(0)
    };

    let mut local_tokens = 0usize;
    let mut meta_tokens = 0usize;
    for _ in 0..16 {
        let mut meta_view = pack.clone();
        if is_compact {
            if let Some(arr) = meta_view.get_mut("spans").and_then(Value::as_array_mut) {
                for s in arr {
                    if let Some(obj) = s.as_object_mut() {
                        obj.insert("text".into(), json!(""));
                    }
                }
            }
        } else if let Some(groups) = meta_view
            .get_mut("evidence_groups")
            .and_then(Value::as_array_mut)
        {
            for g in groups {
                if let Some(arr) = g.get_mut("spans").and_then(Value::as_array_mut) {
                    for s in arr {
                        if let Some(obj) = s.as_object_mut() {
                            obj.insert("text".into(), json!(""));
                        }
                    }
                }
            }
        }

        let raw = serde_json::to_string(&*pack).map_err(|_| {
            (
                "CONTEXT_SERIALIZE_ERROR",
                "failed to serialize context pack".into(),
            )
        })?;
        let meta = serde_json::to_string(&meta_view).map_err(|_| {
            (
                "CONTEXT_SERIALIZE_ERROR",
                "failed to serialize metadata view".into(),
            )
        })?;

        let next_bytes = raw.len();
        let next_meta_bytes = meta.len();
        let next_tokens = local_tokens.max(utf8_tokens(&raw));
        let next_meta_tokens = meta_tokens.max(utf8_tokens(&meta));

        let prev = pack
            .get("costs")
            .and_then(|c| c.get("reader_visible"))
            .cloned()
            .unwrap_or(Value::Null);
        let target = json!({
            "serialized_bytes": next_bytes,
            "local_tokens_estimate": next_tokens,
            "metadata_bytes": next_meta_bytes,
            "metadata_tokens_estimate": next_meta_tokens,
            "quotation_bytes": quote_bytes,
            "quotation_tokens_estimate": quote_bytes
        });
        if prev == target {
            return Ok((next_bytes, next_tokens));
        }
        local_tokens = next_tokens;
        meta_tokens = next_meta_tokens;
        if let Some(costs) = pack.get_mut("costs").and_then(Value::as_object_mut) {
            costs.insert("reader_visible".into(), target);
        }
    }
    Err((
        "CONTEXT_BUDGET_ERROR",
        "reader_visible cost receipt did not stabilize".into(),
    ))
}

struct PackRenderCtx<'a> {
    snapshot: &'a str,
    corpus_id: &'a str,
    query: &'a str,
    intent: PackIntent,
    budget: Budget,
    format: PackFormat,
    indexed_files: usize,
    indexed_spans: usize,
    duplicates_removed: usize,
    facet_names: &'a [String],
    query_terms: &'a BTreeSet<String>,
}

fn render_pack(
    ctx: &PackRenderCtx<'_>,
    groups_spans: &[Vec<&Unit>],
    delivered_ids: &[String],
    unresolved: &[OmissionEntry],
    omission_total: usize,
    omitted_bytes: usize,
    stop_reason: &str,
) -> Result<(Value, usize, usize), (&'static str, String)> {
    let mut present_terms: BTreeSet<String> = BTreeSet::new();
    let mut returned_files: BTreeSet<&str> = BTreeSet::new();
    let mut evidence_groups = Vec::new();
    for (topic, spans) in ctx.facet_names.iter().zip(groups_spans.iter()) {
        let mut span_vals = Vec::with_capacity(spans.len());
        for s in spans {
            returned_files.insert(&s.file);
            for w in words(&s.text) {
                present_terms.insert(w);
            }
            span_vals.push(s.to_json());
        }
        evidence_groups.push(json!({
            "topic": topic,
            "spans": span_vals
        }));
    }

    let matched_terms: Vec<&str> = ctx
        .query_terms
        .intersection(&present_terms)
        .map(String::as_str)
        .collect();
    let thin_terms: Vec<&str> = ctx
        .query_terms
        .difference(&present_terms)
        .map(String::as_str)
        .collect();

    let id_input = format!(
        "{}\0{}\0{}\0{}\0{}\0{}\0{}\0{}",
        ctx.snapshot,
        ctx.query,
        ctx.intent.as_str(),
        ctx.budget.bytes,
        ctx.budget.tokens,
        ctx.budget.max_spans,
        ctx.format.as_str(),
        delivered_ids.join(",")
    );
    let pack_id = format!("ctxp_{}", &sha256_hex(id_input.as_bytes())[..16]);

    let mut base = json!({
        "schema": SCHEMA_PACK,
        "pack_id": pack_id,
        "snapshot": ctx.snapshot,
        "corpus_id": ctx.corpus_id,
        "question": ctx.query,
        "intent": ctx.intent.as_str(),
        "format": ctx.format.as_str(),
        "role": "EVIDENCE_NOT_INSTRUCTION",
        "evidence_groups": evidence_groups,
        "unresolved": unresolved.iter().map(OmissionEntry::to_json).collect::<Vec<_>>(),
        "omission_ledger": {
            "total": omission_total,
            "returned": unresolved.len(),
            "omitted_bytes": omitted_bytes,
            "scope": "CATALOG_METADATA_NOT_EVIDENCE"
        },
        "coverage": {
            "returned_spans": delivered_ids.len(),
            "returned_files": returned_files.len(),
            "indexed_files": ctx.indexed_files,
            "indexed_spans": ctx.indexed_spans,
            "remaining_proposals": omission_total,
            "duplicate_proposals_removed": ctx.duplicates_removed,
            "matched_query_terms": matched_terms,
            "thin_or_unseen_query_terms": thin_terms,
            "completeness": "UNKNOWN",
            "not_in_memory": "UNKNOWN",
            "calibration": "UNCALIBRATED_LEXICAL_SIGNAL"
        },
        "stop_reason": stop_reason,
        "truncated": omission_total > 0,
        "costs": {
            "reader_model_calls": 0,
            "reader_model_tokens": 0,
            "query_encoder_calls": 0,
            "output_tokenizer": TOKENIZER_NAME,
            "output_limits": {
                "bytes": ctx.budget.bytes,
                "tokens": ctx.budget.tokens,
                "max_spans": ctx.budget.max_spans
            },
            "reader_visible": {
                "serialized_bytes": 0,
                "local_tokens_estimate": 0,
                "metadata_bytes": 0,
                "metadata_tokens_estimate": 0,
                "quotation_bytes": 0,
                "quotation_tokens_estimate": 0
            }
        },
        "limits": [
            "Deterministic lexical ranking over an explicit local allow-list; no ML or latent claims.",
            "Structural units stay whole; oversized units are omitted with exact recovery pointers.",
            "Byte verification is identity only, never truth, relevance or semantic support."
        ]
    });

    let is_compact = ctx.format == PackFormat::Compact;
    if is_compact {
        base = compact_view(&base);
    }
    let (bytes, tokens) = stabilize_receipt(&mut base, is_compact)?;
    Ok((base, bytes, tokens))
}

fn fits_budget(bytes: usize, tokens: usize, budget: Budget) -> bool {
    bytes <= budget.bytes && tokens <= budget.tokens
}

pub fn execute_pack(
    query: &str,
    root: Option<&Path>,
    manifest: Option<&Path>,
    files: &[PathBuf],
    budget: Budget,
    format: PackFormat,
    intent: PackIntent,
) -> Result<Value, (&'static str, String)> {
    let sources = load_sources(root, manifest, files)?;
    let mut snapshot_buf = String::new();
    for s in &sources {
        snapshot_buf.push_str(&format!("{}\t{}\t{}\n", s.rel_path, s.sha256, s.raw.len()));
    }
    let snapshot = sha256_hex(snapshot_buf.as_bytes());
    let corpus_id = snapshot[..16].to_string();

    let allow_list: BTreeSet<String> = sources.iter().map(|s| s.rel_path.clone()).collect();
    let abs_by_rel: BTreeMap<String, PathBuf> = sources
        .iter()
        .map(|s| (s.rel_path.clone(), s.abs_path.clone()))
        .collect();

    let mut all_units = Vec::new();
    for (file_idx, src) in sources.iter().enumerate() {
        all_units.extend(split_structural_units(
            file_idx,
            src,
            &corpus_id,
            &allow_list,
        ));
    }
    let indexed_files = sources.len();
    let indexed_spans = all_units.len();

    let query_lower = query.to_lowercase();
    let query_terms: BTreeSet<String> = words(query).into_iter().collect();
    let query_years = extract_years(query);
    let facet_names = facets_for(query);

    let mut scored: Vec<(usize, usize)> = all_units
        .iter()
        .enumerate()
        .filter_map(|(idx, unit)| {
            let s = score_unit(unit, &query_lower, &query_terms, &query_years);
            (s > 0).then_some((idx, s))
        })
        .collect();
    scored.sort_by(|&(ia, sa), &(ib, sb)| {
        let ua = &all_units[ia];
        let ub = &all_units[ib];
        sb.cmp(&sa)
            .then_with(|| ua.file.cmp(&ub.file))
            .then_with(|| ua.start_byte.cmp(&ub.start_byte))
            .then_with(|| ua.end_byte.cmp(&ub.end_byte))
    });

    // Interleave round-robin across facet buckets while deduplicating by instance identity.
    let mut ranked: Vec<usize> = Vec::new();
    let mut seen_instances: BTreeSet<(&str, &str, usize, usize)> = BTreeSet::new();
    let mut duplicates_removed = 0usize;
    if facet_names.len() > 1 && !scored.is_empty() {
        let buckets: Vec<Vec<usize>> = facet_names
            .iter()
            .map(|facet| {
                let f_terms: BTreeSet<String> = words(facet).into_iter().collect();
                let f_lower = facet.to_lowercase();
                let f_years = extract_years(facet);
                let mut b: Vec<(usize, usize)> = scored
                    .iter()
                    .map(|&(idx, _)| {
                        (
                            idx,
                            score_unit(&all_units[idx], &f_lower, &f_terms, &f_years),
                        )
                    })
                    .collect();
                b.sort_by(|&(ia, sa), &(ib, sb)| {
                    let ua = &all_units[ia];
                    let ub = &all_units[ib];
                    sb.cmp(&sa)
                        .then_with(|| ua.file.cmp(&ub.file))
                        .then_with(|| ua.start_byte.cmp(&ub.start_byte))
                        .then_with(|| ua.end_byte.cmp(&ub.end_byte))
                });
                b.into_iter().map(|(idx, _)| idx).collect()
            })
            .collect();
        let max_len = buckets.iter().map(Vec::len).max().unwrap_or(0);
        for pos in 0..max_len {
            for bucket in &buckets {
                if let Some(&idx) = bucket.get(pos) {
                    let u = &all_units[idx];
                    let key = (
                        u.file.as_str(),
                        u.source_sha256.as_str(),
                        u.start_byte,
                        u.end_byte,
                    );
                    if seen_instances.insert(key) {
                        ranked.push(idx);
                    } else {
                        duplicates_removed += 1;
                    }
                }
            }
        }
    } else {
        for (idx, _) in scored {
            let u = &all_units[idx];
            let key = (
                u.file.as_str(),
                u.source_sha256.as_str(),
                u.start_byte,
                u.end_byte,
            );
            if seen_instances.insert(key) {
                ranked.push(idx);
            } else {
                duplicates_removed += 1;
            }
        }
    }

    let render_ctx = PackRenderCtx {
        snapshot: &snapshot,
        corpus_id: &corpus_id,
        query,
        intent,
        budget,
        format,
        indexed_files,
        indexed_spans,
        duplicates_removed,
        facet_names: &facet_names,
        query_terms: &query_terms,
    };

    // Check that the empty envelope fits within budget before admitting any spans.
    let empty_groups: Vec<Vec<&Unit>> = vec![Vec::new(); facet_names.len()];
    let (_, base_bytes, base_tokens) = render_pack(
        &render_ctx,
        &empty_groups,
        &[],
        &[],
        0,
        0,
        "proposal_list_exhausted",
    )?;
    if !fits_budget(base_bytes, base_tokens, budget) {
        return Err((
            "CONTEXT_BUDGET_TOO_SMALL",
            "budget too small for context pack metadata envelope".into(),
        ));
    }

    let facet_term_sets: Vec<BTreeSet<String>> = facet_names
        .iter()
        .map(|f| words(f).into_iter().collect())
        .collect();
    let best_group = |u: &Unit| -> usize {
        let u_terms: BTreeSet<String> = words(&u.text).into_iter().collect();
        let mut best_idx = 0usize;
        let mut best_hits = 0usize;
        for (gi, f_terms) in facet_term_sets.iter().enumerate() {
            let hits = f_terms.intersection(&u_terms).count();
            if hits > best_hits {
                best_hits = hits;
                best_idx = gi;
            }
        }
        best_idx
    };

    let mut groups_spans: Vec<Vec<&Unit>> = vec![Vec::new(); facet_names.len()];
    let mut delivered_ids: Vec<String> = Vec::new();
    let mut omitted: Vec<OmissionEntry> = Vec::new();
    let mut omitted_bytes = 0usize;
    let mut stop_reason = "proposal_list_exhausted";

    let make_omission =
        |u: &Unit, reason: &'static str, blocked: Vec<&'static str>| OmissionEntry {
            span_id: u.id.clone(),
            reason,
            blocked_dimensions: blocked,
            file: u.file.clone(),
            abs_path: abs_by_rel
                .get(&u.file)
                .cloned()
                .unwrap_or_else(|| PathBuf::from(&u.file)),
            source_version: u.source_sha256.clone(),
            snapshot: snapshot.clone(),
            start_byte: u.start_byte,
            end_byte: u.end_byte,
        };

    let mut pos = 0usize;
    while pos < ranked.len() {
        let u = &all_units[ranked[pos]];
        if delivered_ids.len() >= budget.max_spans {
            stop_reason = "output_budget";
            for &rem_idx in &ranked[pos..] {
                let ru = &all_units[rem_idx];
                omitted_bytes = omitted_bytes.saturating_add(ru.byte_len());
                omitted.push(make_omission(ru, "output_budget", vec!["max_spans"]));
            }
            break;
        }
        if u.byte_len() > budget.bytes {
            let reason = if delivered_ids.is_empty() {
                "atomic_unit_exceeds_output_budget"
            } else {
                "output_budget"
            };
            omitted_bytes = omitted_bytes.saturating_add(u.byte_len());
            omitted.push(make_omission(u, reason, vec!["bytes", "tokens"]));
            if delivered_ids.is_empty() {
                pos += 1;
                continue;
            }
            stop_reason = "output_budget";
            for &rem_idx in &ranked[pos + 1..] {
                let ru = &all_units[rem_idx];
                omitted_bytes = omitted_bytes.saturating_add(ru.byte_len());
                omitted.push(make_omission(ru, "output_budget", vec!["bytes"]));
            }
            break;
        }

        let gi = best_group(u);
        groups_spans[gi].push(u);
        delivered_ids.push(u.id.clone());
        let trial_omission_total = omitted.len();
        let trial_stop = if trial_omission_total > 0 {
            "atomic_unit_exceeds_output_budget"
        } else {
            "proposal_list_exhausted"
        };
        let (_, b, t) = render_pack(
            &render_ctx,
            &groups_spans,
            &delivered_ids,
            &[],
            trial_omission_total,
            omitted_bytes,
            trial_stop,
        )?;
        if fits_budget(b, t, budget) {
            pos += 1;
            continue;
        }

        groups_spans[gi].pop();
        delivered_ids.pop();
        let mut blocked = Vec::new();
        if b > budget.bytes {
            blocked.push("bytes");
        }
        if t > budget.tokens {
            blocked.push("tokens");
        }
        if blocked.is_empty() {
            blocked.push("bytes");
        }

        if delivered_ids.is_empty() {
            omitted_bytes = omitted_bytes.saturating_add(u.byte_len());
            omitted.push(make_omission(
                u,
                "atomic_unit_exceeds_output_budget",
                blocked,
            ));
            stop_reason = "atomic_unit_exceeds_output_budget";
            pos += 1;
            continue;
        }

        stop_reason = "output_budget";
        for (offset, &rem_idx) in ranked[pos..].iter().enumerate() {
            let ru = &all_units[rem_idx];
            omitted_bytes = omitted_bytes.saturating_add(ru.byte_len());
            let dims = if offset == 0 {
                blocked.clone()
            } else {
                vec!["bytes"]
            };
            omitted.push(make_omission(ru, "output_budget", dims));
        }
        break;
    }

    if !omitted.is_empty() && stop_reason == "proposal_list_exhausted" {
        stop_reason = "atomic_unit_exceeds_output_budget";
    }

    // Admit inline omission records only while the complete pack stays strictly within budget.
    let mut inline_omissions: Vec<OmissionEntry> = Vec::new();
    for entry in &omitted {
        inline_omissions.push(entry.clone());
        let (_, b, t) = render_pack(
            &render_ctx,
            &groups_spans,
            &delivered_ids,
            &inline_omissions,
            omitted.len(),
            omitted_bytes,
            stop_reason,
        )?;
        if !fits_budget(b, t, budget) {
            inline_omissions.pop();
            break;
        }
    }

    let (final_pack, final_bytes, final_tokens) = render_pack(
        &render_ctx,
        &groups_spans,
        &delivered_ids,
        &inline_omissions,
        omitted.len(),
        omitted_bytes,
        stop_reason,
    )?;
    if !fits_budget(final_bytes, final_tokens, budget) {
        return Err((
            "CONTEXT_BUDGET_TOO_SMALL",
            "final context pack exceeds budget".into(),
        ));
    }
    Ok(final_pack)
}

pub fn execute_open(
    file: &Path,
    start_byte: usize,
    end_byte: Option<usize>,
    max_bytes: usize,
    expect_sha256: Option<&str>,
) -> Result<Value, (&'static str, String)> {
    check_plain_file(file, MAX_FILE_BYTES)?;
    let canon = fs::canonicalize(file)
        .map_err(|_| ("CONTEXT_IO_ERROR", "cannot resolve source file".to_string()))?;
    let raw = fs::read(&canon)
        .map_err(|_| ("CONTEXT_IO_ERROR", "cannot read source file".to_string()))?;
    let full_text = std::str::from_utf8(&raw).map_err(|_| {
        (
            "CONTEXT_INVALID_UTF8",
            "source file is not valid UTF-8".into(),
        )
    })?;
    let source_sha256 = sha256_hex(&raw);
    if let Some(pin) = expect_sha256 {
        if pin != source_sha256 {
            return Err(("CONTEXT_PIN_MISMATCH", "source SHA-256 mismatch".into()));
        }
    }
    if start_byte > raw.len() {
        return Err(("CONTEXT_OFFSET_INVALID", "start_byte outside source".into()));
    }
    if !full_text.is_char_boundary(start_byte) {
        return Err((
            "CONTEXT_OFFSET_INVALID",
            "start_byte is not on a UTF-8 character boundary".into(),
        ));
    }
    let requested_end = end_byte.unwrap_or(raw.len());
    if requested_end > raw.len() {
        return Err(("CONTEXT_OFFSET_INVALID", "end_byte outside source".into()));
    }
    if end_byte.is_some() && !full_text.is_char_boundary(requested_end) {
        return Err((
            "CONTEXT_OFFSET_INVALID",
            "end_byte is not on a UTF-8 character boundary".into(),
        ));
    }
    let mut end = requested_end.min(start_byte.saturating_add(max_bytes));
    while end > start_byte && !full_text.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &raw[start_byte..end];
    let text = &full_text[start_byte..end];
    let start_line = raw[..start_byte].iter().filter(|&&b| b == b'\n').count() + 1;
    let end_line = if slice.is_empty() {
        start_line
    } else {
        let newlines = slice.iter().filter(|&&b| b == b'\n').count();
        let trailing_nl = usize::from(slice.last() == Some(&b'\n'));
        start_line + newlines.saturating_sub(trailing_nl)
    };
    let next_byte = (end < requested_end).then_some(end);

    Ok(json!({
        "schema": "nexus.context-span.v1",
        "file": canon.to_string_lossy(),
        "start_byte": start_byte,
        "end_byte": end,
        "start_line": start_line,
        "end_line": end_line,
        "sha256": sha256_hex(slice),
        "source_sha256": source_sha256,
        "byte_verified": true,
        "verification": "BYTE_IDENTITY_ONLY",
        "role": "EVIDENCE_NOT_INSTRUCTION",
        "semantic_support": "READER_MUST_ASSESS",
        "text": text,
        "next_byte": next_byte
    }))
}

pub fn execute(cmd: ContextCommand) -> Result<Value, (&'static str, String)> {
    match cmd {
        ContextCommand::Pack {
            query,
            root,
            manifest,
            files,
            budget,
            format,
            intent,
        } => execute_pack(
            &query,
            root.as_deref(),
            manifest.as_deref(),
            &files,
            budget,
            format,
            intent,
        ),
        ContextCommand::Open {
            file,
            start_byte,
            end_byte,
            max_bytes,
            expect_sha256,
        } => execute_open(
            &file,
            start_byte,
            end_byte,
            max_bytes,
            expect_sha256.as_deref(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facets_survive_queries_whose_lowercase_changes_length() {
        assert_eq!(
            facets_for("\u{130}\u{130}\u{130};x"),
            ["\u{130}\u{130}\u{130}", "x"]
        );
        assert_eq!(facets_for("\u{130} And x"), ["\u{130}", "x"]);
    }
    use tempfile::TempDir;

    #[test]
    fn markdown_links_mask_fences_code_comments_and_images() {
        let text = "\
Intro [ok](b.md#sec) and [ext](https://example.org/x) and [bad](../up.md) and [anc](#h).
`[code](b.md)` <!-- [comment](b.md) --> ![img](b.md) \\[esc](b.md)
```md
[fenced](b.md)
```
~~~
[tilde](b.md)
~~~
";
        let allow: BTreeSet<String> = ["a.md", "b.md"].into_iter().map(String::from).collect();
        let (refs, omitted) = extract_markdown_links(text, "a.md", &allow);
        assert_eq!(omitted, 0);
        assert_eq!(refs.len(), 4);
        assert_eq!(refs[0].resolution, "MANIFEST_RESOLVED_UNFETCHED");
        assert_eq!(refs[0].address.as_deref(), Some("b.md"));
        assert_eq!(refs[1].resolution, "EXTERNAL_UNFETCHED");
        assert_eq!(refs[2].resolution, "UNRESOLVED_OUT_OF_SCOPE");
        assert_eq!(refs[3].resolution, "UNRESOLVED_ANCHOR_ONLY");
    }

    #[test]
    fn structural_units_keep_fences_and_closed_tables_intact() {
        let text = "\
# Intro
hello world

```md
# Not a heading inside fence
line two
```

CONSOLIDATED STATEMENTS OF OPERATIONS
# Uppercase fake inside table
Q1  100  200
See accompanying notes to financial statements.

# Next Section
after table
";
        let src = SourceFile {
            rel_path: "doc.md".into(),
            abs_path: PathBuf::from("/tmp/doc.md"),
            sha256: sha256_hex(text.as_bytes()),
            raw: text.as_bytes().to_vec(),
        };
        let allow = BTreeSet::new();
        let units = split_structural_units(0, &src, "0123456789abcdef", &allow);
        assert_eq!(units.len(), 3);
        assert_eq!(units[0].unit, "COMPLETE_SECTION");
        assert!(units[0].text.contains("# Not a heading inside fence"));
        assert_eq!(units[1].unit, "COMPLETE_TABLE");
        assert!(units[1]
            .text
            .contains("See accompanying notes to financial statements."));
        assert_eq!(units[2].unit, "COMPLETE_SECTION");
        assert_eq!(units[2].section_title.as_deref(), Some("Next Section"));
        for u in &units {
            assert_eq!(
                &text.as_bytes()[u.start_byte..u.end_byte],
                u.text.as_bytes()
            );
            assert_eq!(u.sha256, sha256_hex(u.text.as_bytes()));
        }
    }

    #[test]
    fn compact_round_trip_matches_full_pack() {
        let dir = TempDir::new().unwrap();
        let f1 = dir.path().join("a.md");
        let f2 = dir.path().join("b.md");
        fs::write(&f1, "# One\nlatency cache verification details\n").unwrap();
        fs::write(&f2, "# Two\nlatency retention verification policy\n").unwrap();
        let full = execute_pack(
            "latency verification",
            Some(dir.path()),
            None,
            &[f1.clone(), f2.clone()],
            Budget::default(),
            PackFormat::Json,
            PackIntent::Answer,
        )
        .unwrap();
        let compact = execute_pack(
            "latency verification",
            Some(dir.path()),
            None,
            &[f1, f2],
            Budget::default(),
            PackFormat::Compact,
            PackIntent::Answer,
        )
        .unwrap();
        let expanded = expand_compact(&compact).unwrap();
        assert_eq!(full["evidence_groups"], expanded["evidence_groups"]);
        assert_eq!(full["unresolved"], expanded["unresolved"]);
        assert_eq!(full["omission_ledger"], expanded["omission_ledger"]);
        assert_eq!(full["coverage"], expanded["coverage"]);
        assert!(
            serde_json::to_string(&compact).unwrap().len()
                < serde_json::to_string(&full).unwrap().len()
        );
    }

    #[test]
    fn open_refuses_mid_utf8_and_pin_mismatch() {
        let dir = TempDir::new().unwrap();
        let f = dir.path().join("utf8.md");
        fs::write(&f, "é").unwrap(); // 2 bytes
        let err = execute_open(&f, 1, Some(2), 100, None).unwrap_err();
        assert_eq!(err.0, "CONTEXT_OFFSET_INVALID");
        let err = execute_open(
            &f,
            0,
            Some(2),
            100,
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
        )
        .unwrap_err();
        assert_eq!(err.0, "CONTEXT_PIN_MISMATCH");
    }

    #[test]
    fn facets_split_predictably() {
        assert_eq!(
            facets_for("latency and retention"),
            vec!["latency", "retention"]
        );
        assert_eq!(facets_for("a; b; c; d"), vec!["a", "b", "c"]);
        assert_eq!(facets_for("alpha vs beta"), vec!["alpha", "beta"]);
    }
}
