//! Sharing a modpack as a self-contained code and link (extra da
//! Fase 7, `SHARE_CODE_SPEC.md`). No server, no short code: the
//! code carries the pack's name, game version, loader, file
//! list and — since format v2 — the pack's overrides
//! (`config/`, `defaultconfigs/`, `scripts/`, `kubejs/`).
//!
//! Wire formats (versioned; the prefix selects the codec):
//!
//! ```text
//! v1: STRATUS1-<base64url(deflate(JSON compacto))>
//! v2: STRATUS2-<base64url(bzip2-9(JSON compacto))>
//! ```
//!
//! The JSON is compressed so a pack with many files stays
//! copy-pasteable; the version prefix lets the format evolve.
//! v1 still decodes (DEFLATE, 256 KiB JSON cap, no overrides).
//! v2 uses bzip2 at level 9 — measured on a realistic
//! config/script fixture (442 KiB of JSON): 26.5 KiB, against
//! 45.7 KiB for DEFLATE level 9, 33.5 KiB for brotli 11 and
//! 36.8 KiB for zstd 22; decode stays under 10 ms on that
//! fixture. The link form is `stratus://modpack?code=<código>`;
//! import accepts the raw code or the link. The code itself
//! only uses URL-safe characters, so no percent-encoding is
//! needed, but a percent-encoded `code` parameter is accepted
//! too. No `https` domain of our own is invented, and no OS
//! protocol is registered beyond what Tauri already supports.
//!
//! Honest limit: mods are still references only (download URL
//! / provider ids + SHA-1) — the `.jar` files themselves are
//! never embedded (size, and most mods forbid redistribution).
//! Overrides are embedded up to 256 KiB per file and 4 MiB of
//! decompressed JSON; anything bigger (or a symlink, or an
//! unreadable file) is left out and reported, and generation
//! above the total cap fails with a clear error pointing at
//! the `.mrpack` export — or at generating without overrides.
//! Full fidelity is the `.mrpack` export (Phase 6);
//! generation warns when overrides were left out, and the UI
//! says so too.
//!
//! Decoding validates everything before the caller creates an
//! instance or downloads anything: prefix, base64url, codec,
//! JSON size (<= 256 KiB v1, <= 4 MiB v2), file count
//! (<= 500), override count (<= 500) and per-file size
//! (<= 256 KiB), relative paths only, overrides only under
//! `config/`, `defaultconfigs/`, `scripts/` or `kubejs/`,
//! valid SHA-1 hex when present, provider only
//! `modrinth`/`curseforge`, valid loader. Nothing from the code
//! is executed, ever.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use launcher_core::{Loader, is_valid_game_version};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::error::{ModpackError, Result};
use crate::manifest::{ModpackFileRef, ModpackFormat, ParsedModpack, validate_relative_path};
use crate::model::ProviderKind;
use crate::record::ImportedModpack;

/// Version prefix of every v1 share code.
pub const SHARE_CODE_PREFIX: &str = "STRATUS1-";
/// Version prefix of every v2 share code (bzip2 payload with
/// embedded overrides).
pub const SHARE_CODE_PREFIX_V2: &str = "STRATUS2-";
/// Prefix of the share link; the code follows as the `code`
/// query parameter.
pub const SHARE_LINK_PREFIX: &str = "stratus://modpack?code=";
/// Current payload version (`format_version` inside the JSON).
pub const SHARE_FORMAT_VERSION: u32 = 1;
/// Payload version of v2 codes (bzip2 + overrides).
pub const SHARE_FORMAT_VERSION_V2: u32 = 2;
/// Maximum decompressed JSON size (256 KiB, per spec).
pub const MAX_SHARE_JSON_BYTES: usize = 256 * 1024;
/// Maximum decompressed JSON size for v2 codes (4 MiB).
/// Overrides are text-heavy and compress ~16x with bzip2-9,
/// so 4 MiB of JSON is roughly 250 KiB of code — still
/// copy-pasteable, and the 1 MiB code-character cap below
/// stays the hard bound. The decode side uses the same
/// constant, so codes minted at the cap still import.
pub const MAX_SHARE_JSON_BYTES_V2: usize = 4 * 1024 * 1024;
/// Maximum files in one code (per spec).
pub const MAX_SHARE_FILES: usize = 500;
/// Maximum overrides in one v2 code.
pub const MAX_SHARE_OVERRIDES: usize = 500;
/// Maximum raw size of a single embedded override file
/// (256 KiB). Bigger files are skipped at generation (and
/// rejected at decode) with a warning, never silently
/// truncated.
pub const MAX_SHARE_OVERRIDE_BYTES: usize = 256 * 1024;
/// Roots an override may live under, relative to the
/// instance's game directory. Anything else (mods, worlds,
/// screenshots, …) is never embedded in a code.
pub const SHARE_OVERRIDE_ROOTS: [&str; 4] = ["config", "defaultconfigs", "scripts", "kubejs"];
/// Maximum raw code/link length accepted (bounds base64 work
/// before the decompressed-size cap applies).
pub const MAX_SHARE_CODE_CHARS: usize = 1024 * 1024;
/// Value recorded as the import origin (`ImportedModpack.source`
/// and `ModpackInfo.provider`) for code imports.
pub const SHARE_CODE_SOURCE: &str = "share-code";

/// The warning generation carries when overrides were left
/// out of a code: the code now includes configs/scripts, but
/// oversized overrides still need the `.mrpack` export.
pub const OVERRIDES_WARNING: &str = "Este código inclui as configurações e scripts do pacote \
    (config/, defaultconfigs/, scripts/, kubejs/). Arquivos de override grandes demais para o \
    código não foram incluídos — para fidelidade total, use a exportação .mrpack.";

/// One file in a share code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareFile {
    pub provider: ProviderKind,
    /// Path inside the instance's `.minecraft` directory, e.g.
    /// `mods/jei.jar`. Always `/`-separated and relative.
    pub path: String,
    /// Expected SHA-1 hex digest, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
    /// Expected size in bytes, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Direct download URL (Modrinth; also kept for CurseForge
    /// files when the import record has the resolved CDN URL,
    /// so the file still resolves without an API key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// CurseForge project id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<u64>,
    /// CurseForge file id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<u64>,
}

/// One embedded override file in a v2 share code: the raw
/// file bytes, base64url-encoded (the whole payload is
/// compressed anyway, so the 4/3 base64 expansion costs
/// almost nothing after bzip2). Only files under
/// `SHARE_OVERRIDE_ROOTS`, at most
/// `MAX_SHARE_OVERRIDE_BYTES` raw bytes each. Content is
/// data: it is written to disk on import, never executed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareOverride {
    /// Path inside the instance's `.minecraft` directory, e.g.
    /// `config/jei/jei-client.toml`. Always `/`-separated,
    /// relative, and under one of `SHARE_OVERRIDE_ROOTS`.
    pub path: String,
    /// Raw file bytes, base64url (no padding).
    pub content_b64: String,
    /// Expected SHA-1 hex digest of the raw bytes, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
}

/// The payload a share code carries: name, game version, loader
/// and file list — plus, in v2, the embedded overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareCodePayload {
    pub format_version: u32,
    pub name: String,
    pub game_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<Loader>,
    #[serde(default)]
    pub files: Vec<ShareFile>,
    /// Embedded overrides (v2 only; v1 codes never carry any).
    #[serde(default)]
    pub overrides: Vec<ShareOverride>,
}

/// What `encode_share_code_for_record` produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareCodeOutcome {
    /// The share code (`STRATUS2-...`).
    pub code: String,
    /// The share link (`stratus://modpack?code=...`).
    pub link: String,
    /// Files carried by the code.
    pub file_count: usize,
    /// Files from the import record that could not be
    /// represented in a code (no download URL and no
    /// CurseForge ids) and were left out.
    pub skipped: Vec<String>,
    /// Warnings the UI must show (includes the overrides
    /// warning when overrides were left out).
    pub warnings: Vec<String>,
    /// Overrides embedded in the code.
    pub overrides_count: usize,
    /// Override files found on disk that could not be
    /// embedded (too big, symlink, unreadable) and were left
    /// out.
    pub skipped_overrides: Vec<String>,
}

fn share_err(message: impl Into<String>) -> ModpackError {
    ModpackError::ShareCode(message.into())
}

/// Build the share link for a code.
pub fn share_link(code: &str) -> String {
    format!("{SHARE_LINK_PREFIX}{code}")
}

/// Encode a validated v1 payload as a share code
/// (`STRATUS1-<base64url(deflate(JSON compacto))>`).
/// v1 is decode-only for new codes — generation mints v2 —
/// but the encoder stays for tests and for v1 fixtures.
pub fn encode_share_code(payload: &ShareCodePayload) -> Result<String> {
    validate_payload(payload, SHARE_FORMAT_VERSION)?;
    let json = serde_json::to_vec(payload)
        .map_err(|e| share_err(format!("could not serialize share code payload: {e}")))?;
    if json.len() > MAX_SHARE_JSON_BYTES {
        return Err(share_err(format!(
            "share code payload is {} bytes, over the {MAX_SHARE_JSON_BYTES} byte limit",
            json.len()
        )));
    }
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
    encoder
        .write_all(&json)
        .map_err(|e| share_err(format!("could not compress share code payload: {e}")))?;
    let compressed = encoder
        .finish()
        .map_err(|e| share_err(format!("could not compress share code payload: {e}")))?;
    Ok(format!(
        "{SHARE_CODE_PREFIX}{}",
        URL_SAFE_NO_PAD.encode(&compressed)
    ))
}

/// Format a byte count the way the user-facing share errors
/// show it (pt-BR): whole MiB without a decimal, one decimal
/// with a comma otherwise (`5,2 MiB`), KiB below 1 MiB.
fn format_share_bytes(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        if bytes % (1024 * 1024) == 0 {
            format!("{} MiB", bytes / (1024 * 1024))
        } else {
            format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0)).replace('.', ",")
        }
    } else if bytes >= 1024 {
        format!("{} KiB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

/// The five largest overrides of a payload, as (path, raw
/// bytes), for the over-cap error: the user needs to know
/// what weighs the code down. Ranked by base64 length (a
/// faithful proxy for raw size); only the top five are
/// decoded, so building the error never decodes the whole
/// payload.
fn largest_overrides(payload: &ShareCodePayload) -> Vec<(String, usize)> {
    let mut ranked: Vec<&ShareOverride> = payload.overrides.iter().collect();
    ranked.sort_by_key(|a| std::cmp::Reverse(a.content_b64.len()));
    ranked
        .into_iter()
        .take(5)
        .filter_map(|o| {
            URL_SAFE_NO_PAD
                .decode(&o.content_b64)
                .ok()
                .map(|bytes| (o.path.clone(), bytes.len()))
        })
        .collect()
}

/// The actionable over-cap error (pt-BR: it is shown to the
/// user): the real payload size, the five largest overrides,
/// and the two ways out — generate the code without
/// overrides, or the `.mrpack` export.
fn oversize_error(payload: &ShareCodePayload, json_len: usize) -> String {
    let mut message = format!(
        "o pacote tem {} de dados (limite {}), grande demais para um código de compartilhamento",
        format_share_bytes(json_len),
        format_share_bytes(MAX_SHARE_JSON_BYTES_V2),
    );
    let largest = largest_overrides(payload);
    if !largest.is_empty() {
        let listed: Vec<String> = largest
            .iter()
            .map(|(path, size)| format!("{path} ({})", format_share_bytes(*size)))
            .collect();
        message.push_str(&format!(
            ". Maiores arquivos de configuração: {}",
            listed.join(", ")
        ));
    }
    message.push_str(
        ". Desmarque \"Incluir configurações e scripts\" para gerar o código só com os mods, \
         ou use a exportação .mrpack para fidelidade total",
    );
    message
}

/// Encode a validated v2 payload as a share code
/// (`STRATUS2-<base64url(bzip2-9(JSON compacto))>`).
/// bzip2 level 9 is the best measured ratio on config/script
/// text (see the module docs); the size error is in pt-BR
/// because it is shown to the user, naming the real size, the
/// heaviest overrides and the two ways out (generate without
/// overrides, or the `.mrpack` export).
pub fn encode_share_code_v2(payload: &ShareCodePayload) -> Result<String> {
    validate_payload(payload, SHARE_FORMAT_VERSION_V2)?;
    let json = serde_json::to_vec(payload)
        .map_err(|e| share_err(format!("could not serialize share code payload: {e}")))?;
    if json.len() > MAX_SHARE_JSON_BYTES_V2 {
        return Err(share_err(oversize_error(payload, json.len())));
    }
    let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
    encoder
        .write_all(&json)
        .map_err(|e| share_err(format!("could not compress share code payload: {e}")))?;
    let compressed = encoder
        .finish()
        .map_err(|e| share_err(format!("could not compress share code payload: {e}")))?;
    Ok(format!(
        "{SHARE_CODE_PREFIX_V2}{}",
        URL_SAFE_NO_PAD.encode(&compressed)
    ))
}

/// Decode a share code — or an `stratus://modpack?code=...`
/// link — into its payload. The prefix selects the codec:
/// `STRATUS1-` is DEFLATE (v1, no overrides),
/// `STRATUS2-` is bzip2-9 (v2, with overrides). Validates
/// everything (prefix, base64url, codec, JSON size, file and
/// override counts and sizes, paths, SHA-1, provider, loader)
/// before returning; on any failure no instance is created
/// and nothing is downloaded.
pub fn decode_share_code(input: &str) -> Result<ShareCodePayload> {
    let input = input.trim();
    if input.is_empty() {
        return Err(share_err("share code is empty"));
    }
    if input.len() > MAX_SHARE_CODE_CHARS {
        return Err(share_err(format!(
            "share code is over the {MAX_SHARE_CODE_CHARS} character limit"
        )));
    }
    let code = extract_code(input)?;
    let Some(b64) = code
        .strip_prefix(SHARE_CODE_PREFIX)
        .map(|b| (b, SHARE_FORMAT_VERSION, MAX_SHARE_JSON_BYTES))
        .or_else(|| {
            code.strip_prefix(SHARE_CODE_PREFIX_V2)
                .map(|b| (b, SHARE_FORMAT_VERSION_V2, MAX_SHARE_JSON_BYTES_V2))
        })
    else {
        return Err(share_err(format!(
            "share code must start with {SHARE_CODE_PREFIX} or {SHARE_CODE_PREFIX_V2}"
        )));
    };
    let (b64, expected_version, max_json_bytes) = b64;
    if b64.is_empty() {
        return Err(share_err("share code has no payload after the prefix"));
    }
    let compressed = URL_SAFE_NO_PAD
        .decode(b64)
        .map_err(|e| share_err(format!("share code is not valid base64url: {e}")))?;
    let json = if expected_version == SHARE_FORMAT_VERSION {
        let decoder = DeflateDecoder::new(&compressed[..]);
        let mut json = Vec::new();
        decoder
            .take((max_json_bytes + 1) as u64)
            .read_to_end(&mut json)
            .map_err(|e| share_err(format!("share code payload is not valid DEFLATE data: {e}")))?;
        json
    } else {
        let decoder = bzip2::read::BzDecoder::new(&compressed[..]);
        let mut json = Vec::new();
        decoder
            .take((max_json_bytes + 1) as u64)
            .read_to_end(&mut json)
            .map_err(|e| share_err(format!("share code payload is not valid bzip2 data: {e}")))?;
        json
    };
    if json.len() > max_json_bytes {
        return Err(share_err(format!(
            "share code payload is over the {max_json_bytes} byte limit"
        )));
    }
    let payload: ShareCodePayload = serde_json::from_slice(&json)
        .map_err(|e| share_err(format!("share code payload is not valid JSON: {e}")))?;
    validate_payload(&payload, expected_version)?;
    Ok(payload)
}

/// Extract the raw code from a bare code or an
/// `stratus://modpack?code=...` link (percent-decoding the
/// `code` parameter when needed).
fn extract_code(input: &str) -> Result<String> {
    if !input.to_ascii_lowercase().starts_with("stratus://") {
        return Ok(input.to_string());
    }
    let after_scheme = &input["stratus://".len()..];
    let Some((host, query)) = after_scheme.split_once('?') else {
        return Err(share_err(
            "not a valid share link: expected stratus://modpack?code=...",
        ));
    };
    if !host.eq_ignore_ascii_case("modpack") {
        return Err(share_err(format!(
            "not a valid share link: expected host 'modpack', got '{host}'"
        )));
    }
    for param in query.split('&') {
        if let Some(value) = param.strip_prefix("code=") {
            if value.is_empty() {
                return Err(share_err("share link has an empty code parameter"));
            }
            return percent_decode(value).ok_or_else(|| {
                share_err("share link code parameter is not valid percent-encoding")
            });
        }
    }
    Err(share_err(
        "not a valid share link: expected stratus://modpack?code=...",
    ))
}

/// Percent-decode a query parameter value (`%XX` and `+` as
/// space, as in `application/x-www-form-urlencoded`). Returns
/// `None` on malformed encoding or non-UTF-8 output.
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return None;
                }
                let hi = hex_value(bytes[i + 1])?;
                let lo = hex_value(bytes[i + 2])?;
                out.push(hi * 16 + lo);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Validate a payload (used by both encode and decode, so a
/// code built by hand is held to the same rules as one the
/// launcher generated). The prefix and the `format_version`
/// inside the JSON must agree: a v1 code never carries
/// overrides, a v2 code must declare version 2.
fn validate_payload(payload: &ShareCodePayload, expected_version: u32) -> Result<()> {
    if payload.format_version != expected_version {
        return Err(share_err(format!(
            "unsupported share code format_version {} (expected {expected_version})",
            payload.format_version
        )));
    }
    let name = payload.name.trim();
    if name.is_empty() {
        return Err(share_err("share code has an empty pack name"));
    }
    if name.chars().count() > 100 {
        return Err(share_err("share code pack name is over 100 characters"));
    }
    if !is_valid_game_version(&payload.game_version) {
        return Err(share_err(format!(
            "share code has no valid game version: '{}'",
            payload.game_version
        )));
    }
    if let Some(loader) = &payload.loader {
        // D-13-S3 (documented decision, not a bug): decoding only
        // checks that the loader version is not empty. The `kind`
        // is an enum (safe by construction), and the version is
        // only ever checked against a real list at install time,
        // when the loader's API is consulted — decoding has no
        // network access and no version list to check against.
        if loader.version.trim().is_empty() {
            return Err(share_err("share code has an empty loader version"));
        }
    }
    if payload.files.len() > MAX_SHARE_FILES {
        return Err(share_err(format!(
            "share code has {} files, over the {MAX_SHARE_FILES} file limit",
            payload.files.len()
        )));
    }
    // A path listed twice is malformed: the downloader (and
    // the override writer below) would let the last entry
    // silently win, so the code's content would depend on
    // order instead of being explicit.
    let mut seen_files = std::collections::HashSet::new();
    for file in &payload.files {
        if !seen_files.insert(file.path.as_str()) {
            return Err(share_err(format!(
                "share code lists file '{}' more than once",
                file.path
            )));
        }
    }
    for file in &payload.files {
        validate_share_file(file)?;
    }
    if expected_version == SHARE_FORMAT_VERSION && !payload.overrides.is_empty() {
        return Err(share_err(
            "share code v1 must not carry overrides (they need format version 2)",
        ));
    }
    if payload.overrides.len() > MAX_SHARE_OVERRIDES {
        return Err(share_err(format!(
            "share code has {} overrides, over the {MAX_SHARE_OVERRIDES} override limit",
            payload.overrides.len()
        )));
    }
    let mut seen_overrides = std::collections::HashSet::new();
    for o in &payload.overrides {
        if !seen_overrides.insert(o.path.as_str()) {
            return Err(share_err(format!(
                "share code lists override '{}' more than once",
                o.path
            )));
        }
    }
    for o in &payload.overrides {
        validate_share_override(o)?;
    }
    Ok(())
}

/// Validate one override path: relative, at least two
/// segments, and under one of `SHARE_OVERRIDE_ROOTS`.
/// Returns the normalized `/`-separated path.
fn validate_override_path(path: &str) -> Result<String> {
    let normalized = validate_relative_path(path)
        .ok_or_else(|| share_err(format!("share code override has an unsafe path: '{path}'")))?;
    let mut segments = normalized.split('/');
    let Some(root) = segments.next() else {
        return Err(share_err(format!(
            "share code override has an unsafe path: '{path}'"
        )));
    };
    if !SHARE_OVERRIDE_ROOTS.contains(&root) || segments.next().is_none() {
        return Err(share_err(format!(
            "share code override '{path}' is not under config/, defaultconfigs/, scripts/ or kubejs/"
        )));
    }
    Ok(normalized)
}

/// Decode one override's content, enforcing the per-file
/// size cap. The SHA-1, when present, is checked against
/// the decoded bytes.
fn decode_override_content(o: &ShareOverride) -> Result<Vec<u8>> {
    let bytes = URL_SAFE_NO_PAD.decode(&o.content_b64).map_err(|e| {
        share_err(format!(
            "share code override '{}' has invalid base64 content: {e}",
            o.path
        ))
    })?;
    if bytes.len() > MAX_SHARE_OVERRIDE_BYTES {
        return Err(share_err(format!(
            "share code override '{}' is {} bytes, over the {MAX_SHARE_OVERRIDE_BYTES} byte limit",
            o.path,
            bytes.len()
        )));
    }
    if let Some(sha1) = &o.sha1 {
        if !is_sha1(sha1) {
            return Err(share_err(format!(
                "share code override '{}' has an invalid SHA-1: '{sha1}'",
                o.path
            )));
        }
        let mut hasher = Sha1::new();
        hasher.update(&bytes);
        let actual: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if actual != *sha1 {
            return Err(share_err(format!(
                "share code override '{}' failed its SHA-1 check",
                o.path
            )));
        }
    }
    Ok(bytes)
}

fn validate_share_override(o: &ShareOverride) -> Result<()> {
    validate_override_path(&o.path)?;
    // Decodes the content (size + SHA-1), then drops it:
    // validation must not keep up to 256 KiB per override
    // in memory for all 500 of them at once.
    decode_override_content(o)?;
    Ok(())
}

fn validate_share_file(file: &ShareFile) -> Result<()> {
    if validate_relative_path(&file.path).is_none() {
        return Err(share_err(format!(
            "share code file has an unsafe path: '{}'",
            file.path
        )));
    }
    if let Some(sha1) = &file.sha1 {
        if !is_sha1(sha1) {
            return Err(share_err(format!(
                "share code file '{}' has an invalid SHA-1: '{sha1}'",
                file.path
            )));
        }
    }
    match file.provider {
        ProviderKind::Modrinth
        | ProviderKind::ATLauncher
        | ProviderKind::FTB
        | ProviderKind::Technic => {
            let url = file.url.as_deref().unwrap_or("");
            // D-13-S2: only `https://` download URLs are accepted
            // — an `http://` URL passes decoding here and would
            // only fail later, at download time. Reject it at
            // decode time instead. ATLauncher, FTB and Technic
            // files share as direct-URL files, like Modrinth's.
            if !is_https_url(url) {
                return Err(share_err(format!(
                    "share code {} file '{}' has no HTTPS download URL",
                    file.provider.display_name(),
                    file.path
                )));
            }
        }
        ProviderKind::CurseForge => {
            if file.project_id.is_none() || file.file_id.is_none() {
                return Err(share_err(format!(
                    "share code CurseForge file '{}' has no project/file id",
                    file.path
                )));
            }
            if let Some(url) = &file.url {
                if !is_https_url(url) {
                    return Err(share_err(format!(
                        "share code CurseForge file '{}' has an invalid download URL (HTTPS required)",
                        file.path
                    )));
                }
            }
        }
    }
    Ok(())
}

fn is_sha1(value: &str) -> bool {
    value.len() == 40 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn is_http_url(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && !value.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Like [`is_http_url`], but `https://` only (D-13-S2), with
/// the codebase-wide test exception for loopback `http://`
/// URLs (the same exception the downloaders and providers use
/// for local fixture servers, which have no TLS). Decoding a
/// share code must reject a public `http://` download URL
/// outright; the encoder still carries such URLs (filtered by
/// `is_http_url`), so a code minted from a record with an
/// `http://` URL fails here, at decode time, instead of later
/// at download time.
fn is_https_url(value: &str) -> bool {
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("https://") {
        return true;
    }
    let Some(rest) = lower.strip_prefix("http://") else {
        return false;
    };
    // Loopback `http://` is the codebase-wide test exception
    // (local fixture servers have no TLS) — but the host must
    // be exactly a loopback host. A plain prefix match would
    // also accept `http://127.0.0.1.evil.com/...`: plain HTTP
    // to an attacker host.
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Strip any userinfo (`user@host`): the host is what is
    // actually connected to.
    let hostport = authority.rsplit('@').next().unwrap_or("");
    let host = match hostport.strip_prefix('[') {
        // IPv6 literal: `[::1]` or `[::1]:port`.
        Some(inner) => inner.split(']').next().unwrap_or(""),
        None => hostport.split(':').next().unwrap_or(""),
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// Collect the shareable overrides of an instance from its
/// game directory (`config/`, `defaultconfigs/`, `scripts/`,
/// `kubejs/`), as v2 share overrides. Only files that exist
/// are collected. Symlinks are never followed (a symlink
/// pointing outside the instance must not leak host files
/// into a code) — they are listed in `skipped` instead, as
/// are files over `MAX_SHARE_OVERRIDE_BYTES` and unreadable
/// files. The result is sorted by path, so the same instance
/// always mints the same code. At most `MAX_SHARE_OVERRIDES`
/// files are kept; the rest are listed in `skipped`.
pub fn collect_share_overrides(game_dir: &Path) -> (Vec<ShareOverride>, Vec<String>) {
    let mut overrides = Vec::new();
    let mut skipped = Vec::new();
    for root in SHARE_OVERRIDE_ROOTS {
        let root_dir = game_dir.join(root);
        // A symlinked root (`config` -> elsewhere) would make
        // `read_dir` follow it and leak host files into the
        // code as `config/...`: never follow it, list it as
        // skipped instead.
        if std::fs::symlink_metadata(&root_dir).is_ok_and(|md| md.file_type().is_symlink()) {
            skipped.push(root.to_string());
            continue;
        }
        let mut stack = vec![root_dir];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                // `file_type` does not follow symlinks: a
                // symlink is skipped, never resolved.
                let Ok(ft) = entry.file_type() else {
                    skipped.push(display_override_path(game_dir, &path));
                    continue;
                };
                if ft.is_symlink() {
                    skipped.push(display_override_path(game_dir, &path));
                    continue;
                }
                if ft.is_dir() {
                    stack.push(path);
                    continue;
                }
                if !ft.is_file() {
                    continue;
                }
                let rel = display_override_path(game_dir, &path);
                // Size first, so a huge file is never read
                // into memory just to be rejected.
                match std::fs::metadata(&path) {
                    Ok(md) if md.len() > MAX_SHARE_OVERRIDE_BYTES as u64 => {
                        skipped.push(rel);
                        continue;
                    }
                    Err(_) => {
                        skipped.push(rel);
                        continue;
                    }
                    _ => {}
                }
                let Ok(bytes) = std::fs::read(&path) else {
                    skipped.push(rel);
                    continue;
                };
                if bytes.len() > MAX_SHARE_OVERRIDE_BYTES {
                    skipped.push(rel);
                    continue;
                }
                let mut hasher = Sha1::new();
                hasher.update(&bytes);
                let sha1: String = hasher
                    .finalize()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                overrides.push(ShareOverride {
                    path: rel,
                    content_b64: URL_SAFE_NO_PAD.encode(&bytes),
                    sha1: Some(sha1),
                });
            }
        }
    }
    overrides.sort_by(|a, b| a.path.cmp(&b.path));
    if overrides.len() > MAX_SHARE_OVERRIDES {
        for extra in overrides.split_off(MAX_SHARE_OVERRIDES) {
            skipped.push(extra.path);
        }
    }
    skipped.sort();
    (overrides, skipped)
}

/// The `game_dir`-relative `/`-separated path of a file found
/// while collecting overrides (falls back to the file name
/// when the path escapes the game directory, which cannot
/// happen for files under the four roots).
fn display_override_path(game_dir: &Path, path: &Path) -> String {
    match path.strip_prefix(game_dir) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    }
}

/// Write the overrides of a decoded v2 code into a game
/// directory. Each override is validated (path under the
/// allowed roots, content size, SHA-1) before anything is
/// written; the content is data, never executed. Returns the
/// written paths. Used by the share-code import pipeline.
///
/// Containment is checked twice: lexically (the validated
/// relative path cannot escape `game_dir` by construction)
/// and on the real filesystem — a pre-existing symlink in an
/// intermediate component (`config` -> elsewhere) would make
/// `create_dir_all` and the write follow it out of the game
/// directory, so the canonical parent must stay under the
/// canonical game directory, and a symlink at the destination
/// itself is refused outright.
pub fn write_share_overrides(game_dir: &Path, overrides: &[ShareOverride]) -> Result<Vec<PathBuf>> {
    // The game directory may not exist yet (a fresh instance):
    // create it first, so the canonical path below resolves.
    std::fs::create_dir_all(game_dir)
        .map_err(|e| share_err(format!("could not create game directory: {e}")))?;
    let canonical_game = game_dir
        .canonicalize()
        .map_err(|e| share_err(format!("could not resolve game directory: {e}")))?;
    let mut written = Vec::new();
    for o in overrides {
        let rel = validate_override_path(&o.path)?;
        let bytes = decode_override_content(o)?;
        let dest = game_dir.join(&rel);
        if !dest.starts_with(game_dir) {
            return Err(share_err(format!(
                "share code override '{}' escapes the game directory",
                o.path
            )));
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                share_err(format!(
                    "could not create directory for override '{}': {e}",
                    o.path
                ))
            })?;
            let canonical_parent = parent.canonicalize().map_err(|e| {
                share_err(format!(
                    "could not resolve directory for override '{}': {e}",
                    o.path
                ))
            })?;
            if !canonical_parent.starts_with(&canonical_game) {
                return Err(share_err(format!(
                    "share code override '{}' escapes the game directory",
                    o.path
                )));
            }
        }
        if std::fs::symlink_metadata(&dest).is_ok_and(|md| md.file_type().is_symlink()) {
            return Err(share_err(format!(
                "share code override '{}' would overwrite a symlink",
                o.path
            )));
        }
        std::fs::write(&dest, &bytes)
            .map_err(|e| share_err(format!("could not write override '{}': {e}", o.path)))?;
        written.push(dest);
    }
    Ok(written)
}

/// Build a share code from an instance's import record
/// (`modpack.json`) and its game directory. The code is v2:
/// it carries the mod list (references only — the `.jar`
/// files are downloaded on import) and, when
/// `include_overrides` is true, the instance's overrides
/// (`config/`, `defaultconfigs/`, `scripts/`, `kubejs/`)
/// embedded and bzip2-compressed. With `include_overrides`
/// false no override is collected at all (the code carries
/// an empty overrides list and no skipped-override warnings).
/// Files that cannot be represented in a code (no download
/// URL and no CurseForge ids) are listed in `skipped`, not
/// silently dropped; overrides that could not be embedded are
/// listed in `skipped_overrides` and warned about.
pub fn encode_share_code_for_record(
    record: &ImportedModpack,
    game_dir: &Path,
    include_overrides: bool,
) -> Result<ShareCodeOutcome> {
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    // D-13-S1: the spec wants `url+sha1+size+path` for Modrinth
    // files, but the record may legitimately have no SHA-1 for a
    // file (e.g. a CurseForge file resolved without a hash, or a
    // ZIP import whose manifest carried none). Failing the whole
    // code for that would block sharing packs that import fine,
    // so the file is still included — but the outcome warns, in
    // Portuguese, that it will be installed without hash
    // verification on the receiving side.
    let mut no_sha1 = Vec::new();
    for file in &record.files {
        match share_file_from_ref(file) {
            Some(share_file) => {
                if share_file.provider == ProviderKind::Modrinth && share_file.sha1.is_none() {
                    no_sha1.push(share_file.path.clone());
                }
                files.push(share_file);
            }
            None => skipped.push(describe_ref(file)),
        }
    }
    let (overrides, skipped_overrides) = if include_overrides {
        collect_share_overrides(game_dir)
    } else {
        (Vec::new(), Vec::new())
    };
    let payload = ShareCodePayload {
        format_version: SHARE_FORMAT_VERSION_V2,
        name: record.name.clone(),
        game_version: record.game_version.clone(),
        loader: record.loader.clone(),
        files,
        overrides,
    };
    let code = encode_share_code_v2(&payload)?;
    let link = share_link(&code);
    let mut warnings = Vec::new();
    if !skipped_overrides.is_empty() {
        warnings.push(format!(
            "{OVERRIDES_WARNING} Arquivos não incluídos: {}.",
            skipped_overrides.join(", ")
        ));
    }
    if !no_sha1.is_empty() {
        warnings.push(format!(
            "{} arquivo(s) vão no código sem SHA-1 e serão instalados sem verificação de hash no destino: {}.",
            no_sha1.len(),
            no_sha1.join(", ")
        ));
    }
    if !skipped.is_empty() {
        warnings.push(format!(
            "{} arquivo(s) não foram incluídos no código porque não têm URL de download nem \
             ids de projeto/arquivo: {}.",
            skipped.len(),
            skipped.join(", ")
        ));
    }
    Ok(ShareCodeOutcome {
        code,
        link,
        file_count: payload.files.len(),
        skipped,
        warnings,
        overrides_count: payload.overrides.len(),
        skipped_overrides,
    })
}

/// One record file as a share file, or `None` when it cannot be
/// represented in a code. A file with CurseForge ids is shared
/// as CurseForge (its resolved CDN URL is kept when known, so
/// it still resolves without an API key); otherwise a file with
/// a download URL is shared as Modrinth.
fn share_file_from_ref(file: &ModpackFileRef) -> Option<ShareFile> {
    if let (Some(project_id), Some(file_id)) = (file.project_id, file.file_id) {
        return Some(ShareFile {
            provider: ProviderKind::CurseForge,
            path: file.path.clone(),
            sha1: file.sha1.clone(),
            size: file.size,
            url: file.url.clone().filter(|u| is_http_url(u)),
            project_id: Some(project_id),
            file_id: Some(file_id),
        });
    }
    let url = file.url.clone().filter(|u| is_http_url(u))?;
    Some(ShareFile {
        provider: ProviderKind::Modrinth,
        path: file.path.clone(),
        sha1: file.sha1.clone(),
        size: file.size,
        url: Some(url),
        project_id: None,
        file_id: None,
    })
}

fn describe_ref(file: &ModpackFileRef) -> String {
    match (file.project_id, file.file_id) {
        (Some(project), Some(file_id)) => {
            format!("CurseForge project {project} file {file_id}")
        }
        _ => file.path.clone(),
    }
}

/// Build the in-memory equivalent of a `ParsedModpack` (plus
/// its import record) from a decoded share code, so the import
/// follows the same `InstallModpack` pipeline as a ZIP import.
/// The record's `source` is `share-code`; its `provider` is
/// the dominant file provider (CurseForge when any file is
/// CurseForge, else Modrinth), which is what file resolution
/// needs. There is no archive: the importer skips override
/// extraction for code imports, and writes the payload's
/// embedded v2 overrides (`payload.overrides`) into the game
/// directory instead — the caller threads them through
/// `PreparedImport::code_overrides`.
pub fn parsed_modpack_from_share_code(
    payload: &ShareCodePayload,
) -> (ParsedModpack, ImportedModpack) {
    let files: Vec<ModpackFileRef> = payload
        .files
        .iter()
        .map(|f| ModpackFileRef {
            path: f.path.clone(),
            sha1: f.sha1.clone(),
            // Share codes carry SHA-1 only; an MD5-only file
            // shared this way is verified by its SHA-1 (or not
            // at all, as recorded by `unverified`).
            md5: None,
            size: f.size,
            url: f.url.clone(),
            project_id: f.project_id,
            file_id: f.file_id,
            required: true,
            // Not installed yet: verification is decided at
            // download time (D-7).
            unverified: false,
        })
        .collect();
    let has_curseforge = payload
        .files
        .iter()
        .any(|f| f.provider == ProviderKind::CurseForge);
    let format = if has_curseforge {
        ModpackFormat::CurseForge
    } else {
        ModpackFormat::Modrinth
    };
    let provider = if has_curseforge {
        Some(ProviderKind::CurseForge)
    } else {
        Some(ProviderKind::Modrinth)
    };
    let manifest = ParsedModpack {
        format,
        name: payload.name.clone(),
        version: None,
        game_version: payload.game_version.clone(),
        loader: payload.loader.clone(),
        files: files.clone(),
        overrides_dir: "overrides".to_string(),
        modlist_names: Vec::new(),
    };
    let record = ImportedModpack {
        provider,
        format,
        project_id: None,
        version_id: None,
        name: payload.name.clone(),
        version: None,
        game_version: payload.game_version.clone(),
        loader: payload.loader.clone(),
        files,
        unavailable: Vec::new(),
        source: Some(SHARE_CODE_SOURCE.to_string()),
    };
    (manifest, record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher_core::LoaderType;

    fn payload() -> ShareCodePayload {
        ShareCodePayload {
            format_version: SHARE_FORMAT_VERSION,
            name: "Test Pack".to_string(),
            game_version: "1.21.1".to_string(),
            loader: Some(Loader {
                kind: LoaderType::Fabric,
                version: "0.16.9".to_string(),
            }),
            files: vec![
                ShareFile {
                    provider: ProviderKind::Modrinth,
                    path: "mods/jei.jar".to_string(),
                    sha1: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()),
                    size: Some(1234),
                    url: Some("https://cdn.modrinth.com/data/jei.jar".to_string()),
                    project_id: None,
                    file_id: None,
                },
                ShareFile {
                    provider: ProviderKind::CurseForge,
                    path: "mods/curseforge-238222-4122343.jar".to_string(),
                    sha1: None,
                    size: None,
                    url: None,
                    project_id: Some(238222),
                    file_id: Some(4122343),
                },
            ],
            overrides: Vec::new(),
        }
    }

    fn override_text(path: &str, content: &str) -> ShareOverride {
        ShareOverride {
            path: path.to_string(),
            content_b64: URL_SAFE_NO_PAD.encode(content.as_bytes()),
            sha1: None,
        }
    }

    fn payload_v2() -> ShareCodePayload {
        let mut p = payload();
        p.format_version = SHARE_FORMAT_VERSION_V2;
        p.overrides = vec![
            override_text("config/jei/jei-client.toml", "# JEI client\nshow = true\n"),
            ShareOverride {
                path: "kubejs/startup_scripts/items.js".to_string(),
                content_b64: URL_SAFE_NO_PAD
                    .encode(b"// KubeJS\nStartupEvents.registry('item', e => {});\n"),
                sha1: None,
            },
            // A small binary override (an icon): content is
            // opaque bytes, not text.
            ShareOverride {
                path: "config/pack-icon.png".to_string(),
                content_b64: URL_SAFE_NO_PAD
                    .encode([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x01]),
                sha1: None,
            },
        ];
        p
    }

    #[test]
    fn round_trip_encode_decode() {
        let code = encode_share_code(&payload()).expect("encode");
        assert!(code.starts_with(SHARE_CODE_PREFIX));
        // Only URL-safe characters: the code is safe to paste
        // into a link query parameter as-is.
        assert!(
            code.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "code must be URL-safe: {code}"
        );
        let decoded = decode_share_code(&code).expect("decode");
        assert_eq!(decoded, payload());
    }

    #[test]
    fn round_trip_link() {
        let code = encode_share_code(&payload()).expect("encode");
        let link = share_link(&code);
        assert_eq!(link, format!("stratus://modpack?code={code}"));
        assert_eq!(decode_share_code(&link).expect("decode link"), payload());
    }

    #[test]
    fn link_with_percent_encoded_code() {
        let code = encode_share_code(&payload()).expect("encode");
        // Percent-encode one character of the code: the link
        // form must still decode.
        let encoded = code.replacen('A', "%41", 1);
        let link = format!("stratus://modpack?code={encoded}");
        assert_eq!(decode_share_code(&link).expect("decode"), payload());
    }

    #[test]
    fn rejects_wrong_prefix() {
        let code = encode_share_code(&payload()).expect("encode");
        let wrong = code.replacen("STRATUS1-", "STRATUS3-", 1);
        assert!(decode_share_code(&wrong).is_err());
        assert!(decode_share_code("not-a-code").is_err());
        assert!(decode_share_code("").is_err());
    }

    #[test]
    fn v2_round_trip_with_overrides() {
        let code = encode_share_code_v2(&payload_v2()).expect("encode v2");
        assert!(code.starts_with(SHARE_CODE_PREFIX_V2));
        assert!(
            code.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "code must be URL-safe: {code}"
        );
        let decoded = decode_share_code(&code).expect("decode v2");
        assert_eq!(decoded, payload_v2());
        let link = share_link(&code);
        assert_eq!(
            decode_share_code(&link).expect("decode v2 link"),
            payload_v2()
        );
    }

    #[test]
    fn v1_still_decodes_after_v2() {
        // A v1 code minted before v2 existed keeps importing.
        let code = encode_share_code(&payload()).expect("encode v1");
        let decoded = decode_share_code(&code).expect("decode v1");
        assert_eq!(decoded.format_version, SHARE_FORMAT_VERSION);
        assert!(decoded.overrides.is_empty());
    }

    #[test]
    fn rejects_codec_prefix_mismatch() {
        // v2 prefix around a DEFLATE payload: the bzip2
        // decoder must reject it, not silently misread it.
        let json = serde_json::to_vec(&payload_v2()).expect("json");
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&json).expect("deflate");
        let deflated = encoder.finish().expect("finish");
        let code = format!(
            "{SHARE_CODE_PREFIX_V2}{}",
            URL_SAFE_NO_PAD.encode(&deflated)
        );
        assert!(decode_share_code(&code).is_err());

        // v1 prefix around a bzip2 payload: same, mirrored.
        let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
        let json_v1 = serde_json::to_vec(&payload()).expect("json");
        encoder.write_all(&json_v1).expect("bzip2");
        let bzipped = encoder.finish().expect("finish");
        let code = format!("{SHARE_CODE_PREFIX}{}", URL_SAFE_NO_PAD.encode(&bzipped));
        assert!(decode_share_code(&code).is_err());
    }

    #[test]
    fn rejects_format_version_prefix_mismatch() {
        // A v2 payload declared as version 1.
        let mut bad = payload_v2();
        bad.format_version = SHARE_FORMAT_VERSION;
        assert!(encode_share_code_v2(&bad).is_err());
        // A v1 payload declared as version 2.
        let mut bad = payload();
        bad.format_version = SHARE_FORMAT_VERSION_V2;
        assert!(encode_share_code(&bad).is_err());
        // A v1 code carrying overrides (hand-built JSON).
        let json = serde_json::json!({
            "format_version": 1,
            "name": "Test Pack",
            "game_version": "1.21.1",
            "files": [],
            "overrides": [{"path": "config/a.toml", "content_b64": "eA"}],
        });
        let code = encode_json_payload(&json).expect("encode hand-built JSON");
        assert!(decode_share_code(&code).is_err());
    }

    #[test]
    fn rejects_bad_override_paths() {
        for bad_path in [
            "../evil.toml",
            "/absolute.toml",
            "config/../../evil.toml",
            "C:/evil.toml",
            "config",
            "mods/x.jar",
            "screenshots/shot.png",
            "resourcepacks/pack.zip",
            "",
        ] {
            let mut bad = payload_v2();
            bad.overrides[0].path = bad_path.to_string();
            assert!(
                encode_share_code_v2(&bad).is_err(),
                "override path {bad_path:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_duplicate_file_and_override_paths() {
        // The same mod path twice: the downloader would let
        // the last entry silently win.
        let mut bad = payload();
        bad.files[1].path = bad.files[0].path.clone();
        assert!(encode_share_code(&bad).is_err());

        // The same override path twice: the writer would let
        // the last entry silently win.
        let mut bad = payload_v2();
        bad.overrides[1].path = bad.overrides[0].path.clone();
        assert!(encode_share_code_v2(&bad).is_err());

        // Hand-built JSON, so the decode path is covered too.
        let json = serde_json::json!({
            "format_version": 2,
            "name": "Test Pack",
            "game_version": "1.21.1",
            "files": [],
            "overrides": [
                {"path": "config/a.toml", "content_b64": "eA"},
                {"path": "config/a.toml", "content_b64": "eQ"},
            ],
        });
        let code = encode_json_payload_v2(&json).expect("encode hand-built JSON");
        assert!(decode_share_code(&code).is_err());
    }

    #[test]
    fn rejects_windows_trailing_dot_space_traversal() {
        // Windows strips trailing spaces and dots from every
        // path component, so `.. ` is `..` there: these paths
        // must be rejected even though they contain no literal
        // `..` segment.
        for bad_path in [
            "config/.. /evil.toml",
            "config/.. /.. /evil.toml",
            "config/.. ./evil.toml",
            "config/.../evil.toml",
            "config/. /evil.toml",
            "config/ /evil.toml",
        ] {
            let mut bad = payload_v2();
            bad.overrides[0].path = bad_path.to_string();
            assert!(
                encode_share_code_v2(&bad).is_err(),
                "override path {bad_path:?} must be rejected"
            );
        }
        // Same bypass through a mod file path.
        let mut bad = payload();
        bad.files[0].path = "mods/.. /evil.jar".to_string();
        assert!(encode_share_code(&bad).is_err());

        // Hand-built JSON, so the decode path is covered too.
        let json = serde_json::json!({
            "format_version": 2,
            "name": "Test Pack",
            "game_version": "1.21.1",
            "files": [],
            "overrides": [{"path": "config/.. /.. /evil.toml", "content_b64": "eA"}],
        });
        let code = encode_json_payload_v2(&json).expect("encode hand-built JSON");
        assert!(decode_share_code(&code).is_err());
    }

    #[test]
    fn rejects_reserved_device_names() {
        // `NUL` silently discards writes on Windows, `CON`
        // writes to the console: these never name a real file.
        for bad_path in [
            "config/nul.toml",
            "config/CON.toml",
            "config/aux.txt",
            "config/com1.toml",
            "config/lpt9.toml",
        ] {
            let mut bad = payload_v2();
            bad.overrides[0].path = bad_path.to_string();
            assert!(
                encode_share_code_v2(&bad).is_err(),
                "override path {bad_path:?} must be rejected"
            );
        }
        // Near-misses stay allowed.
        let mut good = payload_v2();
        good.overrides[0].path = "config/console.toml".to_string();
        assert!(encode_share_code_v2(&good).is_ok());
    }

    #[test]
    fn rejects_loopback_prefix_spoof_urls() {
        // D-13-S2: only `https://` or a true loopback
        // `http://` URL is accepted. A host that merely
        // *starts with* a loopback literal is plain HTTP to
        // an attacker host and must be rejected.
        for bad_url in [
            "http://127.0.0.1.evil.com/x.jar",
            "http://localhost.evil.com/x.jar",
            "http://127.0.0.1@evil.com/x.jar",
            "http://localhost:8080@evil.com/x.jar",
        ] {
            let json = serde_json::json!({
                "format_version": 1,
                "name": "Test Pack",
                "game_version": "1.21.1",
                "files": [{"provider": "modrinth", "path": "mods/x.jar",
                           "url": bad_url}],
            });
            let code = encode_json_payload(&json).expect("encode hand-built JSON");
            assert!(
                decode_share_code(&code).is_err(),
                "URL {bad_url} must be rejected"
            );
        }
        // True loopback URLs (the local-fixture exception)
        // still decode.
        for good_url in [
            "http://127.0.0.1:8080/x.jar",
            "http://127.0.0.1/x.jar",
            "http://localhost/x.jar",
            "http://localhost:8080/x.jar",
            "http://[::1]:8080/x.jar",
            "http://[::1]/x.jar",
        ] {
            let json = serde_json::json!({
                "format_version": 1,
                "name": "Test Pack",
                "game_version": "1.21.1",
                "files": [{"provider": "modrinth", "path": "mods/x.jar",
                           "url": good_url}],
            });
            let code = encode_json_payload(&json).expect("encode hand-built JSON");
            assert!(
                decode_share_code(&code).is_ok(),
                "URL {good_url} must be accepted"
            );
        }
    }

    #[test]
    fn decode_rejects_decompression_bomb_over_cap() {
        // Thirteen overrides of ~250 KiB of repetitive text:
        // the compact JSON is ~4.3 MiB (over the 4 MiB cap)
        // but bzip2-9 squeezes it into a small code, well
        // under the character cap — the decode side must
        // still refuse it via the bounded `take()`, not by
        // trusting the compressed size.
        let mut p = payload_v2();
        p.overrides = (0..13)
            .map(|i| {
                override_text(
                    &format!("config/big-{i:02}.toml"),
                    &"a = 1\n".repeat(41_667),
                )
            })
            .collect();
        let json = serde_json::to_vec(&p).expect("json");
        assert!(
            json.len() > MAX_SHARE_JSON_BYTES_V2,
            "fixture JSON must exceed the cap: {} bytes",
            json.len()
        );
        let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
        encoder.write_all(&json).expect("bzip2");
        let compressed = encoder.finish().expect("finish");
        let code = format!(
            "{SHARE_CODE_PREFIX_V2}{}",
            URL_SAFE_NO_PAD.encode(&compressed)
        );
        assert!(
            code.len() < MAX_SHARE_CODE_CHARS,
            "bomb fixture code must fit the character cap: {} chars",
            code.len()
        );
        assert!(decode_share_code(&code).is_err());
    }

    #[test]
    fn decode_rejects_bad_override_content() {
        // Invalid base64 content.
        let json = serde_json::json!({
            "format_version": 2,
            "name": "Test Pack",
            "game_version": "1.21.1",
            "files": [],
            "overrides": [{"path": "config/a.toml", "content_b64": "!!!"}],
        });
        let code = encode_json_payload_v2(&json).expect("encode hand-built JSON");
        assert!(decode_share_code(&code).is_err());

        // SHA-1 present but mismatching the content.
        let json = serde_json::json!({
            "format_version": 2,
            "name": "Test Pack",
            "game_version": "1.21.1",
            "files": [],
            "overrides": [{"path": "config/a.toml", "content_b64": "eA",
                           "sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}],
        });
        let code = encode_json_payload_v2(&json).expect("encode hand-built JSON");
        assert!(decode_share_code(&code).is_err());

        // Unknown format version under a v2 prefix.
        let json = serde_json::json!({
            "format_version": 3,
            "name": "Test Pack",
            "game_version": "1.21.1",
            "files": [],
        });
        let code = encode_json_payload_v2(&json).expect("encode hand-built JSON");
        assert!(decode_share_code(&code).is_err());

        // v1 declared inside a v2-prefixed code (prefix and
        // `format_version` must agree).
        let json = serde_json::json!({
            "format_version": 1,
            "name": "Test Pack",
            "game_version": "1.21.1",
            "files": [],
        });
        let code = encode_json_payload_v2(&json).expect("encode hand-built JSON");
        assert!(decode_share_code(&code).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn write_share_overrides_refuses_symlinked_parent() {
        use std::os::unix::fs::symlink;
        let outside = scratch_game_dir("symlink-parent-outside");
        let game_dir = scratch_game_dir("symlink-parent");
        // `config` inside the game dir is a symlink out: a
        // plain `create_dir_all` + `write` would follow it.
        symlink(&outside, game_dir.join("config")).expect("symlink");
        let overrides = vec![override_text("config/evil.toml", "evil = true\n")];
        let err = write_share_overrides(&game_dir, &overrides)
            .expect_err("symlinked parent must be refused");
        assert!(
            err.to_string().contains("escapes the game directory"),
            "err: {err}"
        );
        assert!(
            !outside.join("evil.toml").exists(),
            "nothing must be written outside the game directory"
        );
        let _ = std::fs::remove_dir_all(&game_dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    #[cfg(unix)]
    fn write_share_overrides_refuses_symlink_destination() {
        use std::os::unix::fs::symlink;
        let outside = scratch_game_dir("symlink-dest-outside");
        std::fs::write(outside.join("target.toml"), "original\n").expect("target file");
        let game_dir = scratch_game_dir("symlink-dest");
        std::fs::create_dir_all(game_dir.join("config")).expect("config dir");
        symlink(outside.join("target.toml"), game_dir.join("config/x.toml")).expect("symlink");
        let overrides = vec![override_text("config/x.toml", "evil = true\n")];
        let err = write_share_overrides(&game_dir, &overrides)
            .expect_err("symlink destination must be refused");
        assert!(err.to_string().contains("symlink"), "err: {err}");
        assert_eq!(
            std::fs::read_to_string(outside.join("target.toml")).unwrap(),
            "original\n",
            "the symlink target must be untouched"
        );
        let _ = std::fs::remove_dir_all(&game_dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    #[cfg(unix)]
    fn collect_skips_symlinked_root() {
        use std::os::unix::fs::symlink;
        let outside = scratch_game_dir("symlink-root-outside");
        std::fs::write(outside.join("secret.toml"), "secret = true\n").expect("target file");
        let game_dir = scratch_game_dir("symlink-root");
        // The whole `config` root is a symlink out: following
        // it would leak host files into the code as
        // `config/...`.
        symlink(&outside, game_dir.join("config")).expect("symlink");
        let (overrides, skipped) = collect_share_overrides(&game_dir);
        assert!(overrides.is_empty(), "overrides: {overrides:?}");
        assert_eq!(skipped, vec!["config".to_string()]);
        let _ = std::fs::remove_dir_all(&game_dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn rejects_oversized_override() {
        let mut bad = payload_v2();
        bad.overrides[0].content_b64 =
            URL_SAFE_NO_PAD.encode(vec![b'x'; MAX_SHARE_OVERRIDE_BYTES + 1]);
        assert!(encode_share_code_v2(&bad).is_err());

        // Hand-built JSON, so the decode path is covered too.
        let json = serde_json::json!({
            "format_version": 2,
            "name": "Test Pack",
            "game_version": "1.21.1",
            "files": [],
            "overrides": [{"path": "config/big.toml",
                           "content_b64": URL_SAFE_NO_PAD.encode(vec![b'x'; MAX_SHARE_OVERRIDE_BYTES + 1])}],
        });
        let code = encode_json_payload_v2(&json).expect("encode hand-built JSON");
        assert!(decode_share_code(&code).is_err());
    }

    #[test]
    fn rejects_too_many_overrides() {
        let mut bad = payload_v2();
        bad.overrides = (0..MAX_SHARE_OVERRIDES + 1)
            .map(|i| override_text(&format!("config/f{i}.toml"), "a = 1\n"))
            .collect();
        assert!(encode_share_code_v2(&bad).is_err());
    }

    #[test]
    fn v2_payload_around_2mib_encodes() {
        // Six overrides of ~250 KiB of text each: the compact
        // JSON is ~2 MiB — over the old 1 MiB cap, under the
        // new 4 MiB cap. bzip2-9 still keeps the code itself
        // small (repetitive text compresses hard).
        let mut p = payload_v2();
        p.overrides = (0..6)
            .map(|i| override_text(&format!("config/big-{i}.toml"), &"a = 1\n".repeat(41_667)))
            .collect();
        let json = serde_json::to_vec(&p).expect("json");
        assert!(
            json.len() > 1024 * 1024 && json.len() < MAX_SHARE_JSON_BYTES_V2,
            "fixture JSON must sit between the old and new caps: {} bytes",
            json.len()
        );
        let code = encode_share_code_v2(&p).expect("encode ~2 MiB v2 payload");
        assert!(code.starts_with(SHARE_CODE_PREFIX_V2));
        assert!(
            code.len() < MAX_SHARE_CODE_CHARS,
            "code must stay under the character cap: {} chars",
            code.len()
        );
        let decoded = decode_share_code(&code).expect("decode ~2 MiB v2 code");
        assert_eq!(decoded, p);
    }

    #[test]
    fn rejects_v2_payload_over_4mib_with_actionable_error() {
        // Thirteen overrides of ~250 KiB of text each: the
        // compact JSON is ~4.3 MiB, over the 4 MiB cap. The
        // error must name the real size, the heaviest files
        // and the two ways out.
        let mut bad = payload_v2();
        bad.overrides = (0..13)
            .map(|i| {
                override_text(
                    &format!("config/big-{i:02}.toml"),
                    &"a = 1\n".repeat(41_667),
                )
            })
            .collect();
        let json = serde_json::to_vec(&bad).expect("json");
        assert!(
            json.len() > MAX_SHARE_JSON_BYTES_V2,
            "fixture JSON must exceed the cap: {} bytes",
            json.len()
        );
        let err = encode_share_code_v2(&bad).expect_err("over-cap payload must fail");
        let message = err.to_string();
        assert!(
            message.contains("MiB de dados") && message.contains("(limite 4 MiB)"),
            "error must name the real size and the cap: {message}"
        );
        assert!(
            message.contains("config/big-00.toml") && message.contains("config/big-04.toml"),
            "error must list the largest overrides: {message}"
        );
        assert!(
            !message.contains("config/big-12.toml"),
            "error lists at most the five largest overrides: {message}"
        );
        assert!(
            message.contains("Incluir configurações e scripts") && message.contains(".mrpack"),
            "error must name the two ways out: {message}"
        );
    }

    #[test]
    fn bzip2_beats_deflate_on_config_fixture() {
        // Deterministic config/script-like text: the same
        // shapes the fixture bench measured (TOML keys,
        // KubeJS recipes, CraftTweaker lines, repeated mod
        // and item names). bzip2-9 must beat DEFLATE best on
        // it — that is why v2 uses bzip2.
        let mut text = String::new();
        for m in ["jei", "appleskin", "jade", "create", "mekanism"] {
            for i in 0..200 {
                text.push_str(&format!(
                    "[{m}]\n# entry {i}\nenabled_{i} = true\nmax_stack_{i} = 64\ncooldown_{i} = 20\n"
                ));
            }
        }
        for i in 0..300 {
            text.push_str(&format!(
                "event.shaped(Item.of('minecraft:diamond_sword', 1), ['ABA', 'BCB', 'ABA'], {{A: 'minecraft:iron_ingot', B: 'minecraft:gold_ingot', C: 'create:cog_{i}'}});\n"
            ));
        }
        let bytes = text.as_bytes();
        let mut deflater = DeflateEncoder::new(Vec::new(), Compression::best());
        deflater.write_all(bytes).expect("deflate");
        let deflated = deflater.finish().expect("finish");
        let mut bz = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
        bz.write_all(bytes).expect("bzip2");
        let bzipped = bz.finish().expect("finish");
        assert!(
            bzipped.len() < deflated.len(),
            "bzip2 ({}) must beat deflate ({}) on config text",
            bzipped.len(),
            deflated.len()
        );
        // And the bzip2 output round-trips.
        let mut decoder = bzip2::read::BzDecoder::new(&bzipped[..]);
        let mut out = Vec::new();
        decoder.read_to_end(&mut out).expect("bzip2 decode");
        assert_eq!(out, bytes);
    }

    #[test]
    fn rejects_truncated_and_tampered_code() {
        let code = encode_share_code(&payload()).expect("encode");
        let truncated = &code[..code.len() / 2];
        assert!(decode_share_code(truncated).is_err());
        // Flip a payload character (kept in the base64url
        // alphabet so the failure is in DEFLATE/JSON, not in
        // base64 decoding).
        let mut tampered: Vec<char> = code.chars().collect();
        let last = tampered.len() - 1;
        tampered[last] = if tampered[last] == 'A' { 'B' } else { 'A' };
        let tampered: String = tampered.into_iter().collect();
        assert!(decode_share_code(&tampered).is_err());
        // Not base64url at all.
        assert!(decode_share_code("STRATUS1-!!!").is_err());
    }

    #[test]
    fn rejects_bad_link() {
        assert!(decode_share_code("stratus://modpack").is_err());
        assert!(decode_share_code("stratus://other?code=STRATUS1-AAAA").is_err());
        assert!(decode_share_code("stratus://modpack?other=1").is_err());
        assert!(decode_share_code("stratus://modpack?code=").is_err());
        assert!(decode_share_code("https://example.com/?code=STRATUS1-AAAA").is_err());
    }

    #[test]
    fn rejects_too_many_files() {
        let mut bad = payload();
        bad.files = (0..MAX_SHARE_FILES + 1)
            .map(|i| ShareFile {
                provider: ProviderKind::Modrinth,
                path: format!("mods/mod-{i}.jar"),
                sha1: None,
                size: None,
                url: Some("https://cdn.modrinth.com/data/x.jar".to_string()),
                project_id: None,
                file_id: None,
            })
            .collect();
        assert!(encode_share_code(&bad).is_err());
    }

    #[test]
    fn rejects_payload_over_size_limit() {
        // One file with a very long (but valid) path pushes the
        // compact JSON over 256 KiB.
        let mut bad = payload();
        bad.files = vec![ShareFile {
            provider: ProviderKind::Modrinth,
            path: format!("mods/{}.jar", "x".repeat(300_000)),
            sha1: None,
            size: None,
            url: Some("https://cdn.modrinth.com/data/x.jar".to_string()),
            project_id: None,
            file_id: None,
        }];
        assert!(encode_share_code(&bad).is_err());
    }

    #[test]
    fn rejects_path_traversal() {
        for bad_path in [
            "../evil.jar",
            "/absolute.jar",
            "mods/../../evil.jar",
            "C:/evil.jar",
            "",
        ] {
            let mut bad = payload();
            bad.files[0].path = bad_path.to_string();
            assert!(
                encode_share_code(&bad).is_err(),
                "path {bad_path:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_unknown_provider_and_bad_sha1_and_bad_loader() {
        // Unknown provider: hand-build the JSON (serde would
        // reject it before validation runs).
        let json = serde_json::json!({
            "format_version": 1,
            "name": "Test Pack",
            "game_version": "1.21.1",
            "files": [{"provider": "planetmc", "path": "mods/x.jar",
                       "url": "https://example.com/x.jar"}],
        });
        let code = encode_json_payload(&json).expect("encode hand-built JSON");
        assert!(decode_share_code(&code).is_err());

        let mut bad = payload();
        bad.files[0].sha1 = Some("not-a-sha1".to_string());
        assert!(encode_share_code(&bad).is_err());
        bad = payload();
        bad.files[0].sha1 = Some("aa".to_string());
        assert!(encode_share_code(&bad).is_err());

        let mut bad = payload();
        bad.game_version = "not-a-version".to_string();
        assert!(encode_share_code(&bad).is_err());
        bad = payload();
        bad.loader = Some(Loader {
            kind: LoaderType::Forge,
            version: "  ".to_string(),
        });
        assert!(encode_share_code(&bad).is_err());
        bad = payload();
        bad.format_version = 2;
        assert!(encode_share_code(&bad).is_err());
    }

    #[test]
    fn rejects_plain_http_download_url() {
        // D-13-S2: an `http://` download URL must be rejected at
        // decode time, not only later at download time. The codes
        // below are hand-built (the encoder validates too, so it
        // would refuse to mint them).
        let json = serde_json::json!({
            "format_version": 1,
            "name": "Test Pack",
            "game_version": "1.21.1",
            "files": [{"provider": "modrinth", "path": "mods/jei.jar",
                       "url": "http://cdn.modrinth.com/data/jei.jar"}],
        });
        let code = encode_json_payload(&json).expect("encode hand-built JSON");
        assert!(decode_share_code(&code).is_err());

        let json = serde_json::json!({
            "format_version": 1,
            "name": "Test Pack",
            "game_version": "1.21.1",
            "files": [{"provider": "curseforge", "path": "mods/curseforge-1-2.jar",
                       "url": "http://edge.forgecdn.net/files/1/2/x.jar",
                       "project_id": 1, "file_id": 2}],
        });
        let code = encode_json_payload(&json).expect("encode hand-built JSON");
        assert!(decode_share_code(&code).is_err());

        // `https://` still decodes.
        let code = encode_share_code(&payload()).expect("encode");
        assert!(decode_share_code(&code).is_ok());
    }

    #[test]
    fn rejects_modrinth_file_without_url_and_curseforge_without_ids() {
        let mut bad = payload();
        bad.files[0].url = None;
        assert!(encode_share_code(&bad).is_err());
        let mut bad = payload();
        bad.files[1].file_id = None;
        assert!(encode_share_code(&bad).is_err());
    }

    /// Encode an arbitrary JSON value the way `encode_share_code`
    /// does, for tests that need payloads serde would not build.
    fn encode_json_payload(json: &serde_json::Value) -> Result<String> {
        let bytes = serde_json::to_vec(json).expect("json");
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&bytes).expect("deflate");
        let compressed = encoder.finish().expect("finish");
        Ok(format!(
            "{SHARE_CODE_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(&compressed)
        ))
    }

    /// Encode an arbitrary JSON value the way
    /// `encode_share_code_v2` does, for tests that need
    /// payloads serde would not build.
    fn encode_json_payload_v2(json: &serde_json::Value) -> Result<String> {
        let bytes = serde_json::to_vec(json).expect("json");
        let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
        encoder.write_all(&bytes).expect("bzip2");
        let compressed = encoder.finish().expect("finish");
        Ok(format!(
            "{SHARE_CODE_PREFIX_V2}{}",
            URL_SAFE_NO_PAD.encode(&compressed)
        ))
    }

    /// A scratch game directory for generation tests, removed
    /// by the caller.
    fn scratch_game_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("stratus-share-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch game dir");
        dir
    }

    #[test]
    fn encode_from_record_skips_unrepresentable_files() {
        let record = ImportedModpack {
            provider: Some(ProviderKind::Modrinth),
            format: ModpackFormat::Modrinth,
            project_id: None,
            version_id: None,
            name: "Record Pack".to_string(),
            version: Some("1.0.0".to_string()),
            game_version: "1.21.1".to_string(),
            loader: None,
            files: vec![
                ModpackFileRef {
                    path: "mods/jei.jar".to_string(),
                    sha1: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()),
                    md5: None,
                    size: Some(10),
                    url: Some("https://cdn.modrinth.com/data/jei.jar".to_string()),
                    project_id: None,
                    file_id: None,
                    required: true,
                    unverified: false,
                },
                ModpackFileRef {
                    path: "mods/orphan.jar".to_string(),
                    sha1: None,
                    md5: None,
                    size: None,
                    url: None,
                    project_id: None,
                    file_id: None,
                    required: true,
                    unverified: false,
                },
            ],
            unavailable: Vec::new(),
            source: None,
        };
        let game_dir = scratch_game_dir("skips-unrepresentable");
        let outcome = encode_share_code_for_record(&record, &game_dir, true).expect("encode");
        let _ = std::fs::remove_dir_all(&game_dir);
        assert_eq!(outcome.file_count, 1);
        assert_eq!(outcome.skipped, vec!["mods/orphan.jar"]);
        // Nothing was skipped from the overrides (the scratch
        // game dir is empty), so there is no overrides warning.
        assert!(
            !outcome.warnings.iter().any(|w| w.contains("override")),
            "warnings: {:?}",
            outcome.warnings
        );
        assert!(outcome.link.starts_with(SHARE_LINK_PREFIX));
        let decoded = decode_share_code(&outcome.code).expect("decode");
        assert_eq!(decoded.files.len(), 1);
        assert_eq!(decoded.files[0].path, "mods/jei.jar");
    }

    #[test]
    fn encode_from_record_warns_for_modrinth_files_without_sha1() {
        let record = ImportedModpack {
            provider: Some(ProviderKind::Modrinth),
            format: ModpackFormat::Modrinth,
            project_id: None,
            version_id: None,
            name: "Record Pack".to_string(),
            version: Some("1.0.0".to_string()),
            game_version: "1.21.1".to_string(),
            loader: None,
            files: vec![
                ModpackFileRef {
                    path: "mods/jei.jar".to_string(),
                    sha1: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()),
                    md5: None,
                    size: Some(10),
                    url: Some("https://cdn.modrinth.com/data/jei.jar".to_string()),
                    project_id: None,
                    file_id: None,
                    required: true,
                    unverified: false,
                },
                ModpackFileRef {
                    path: "mods/no-hash.jar".to_string(),
                    sha1: None,
                    md5: None,
                    size: Some(20),
                    url: Some("https://cdn.modrinth.com/data/no-hash.jar".to_string()),
                    project_id: None,
                    file_id: None,
                    required: true,
                    unverified: false,
                },
            ],
            unavailable: Vec::new(),
            source: None,
        };
        let game_dir = scratch_game_dir("warns-no-sha1");
        let outcome = encode_share_code_for_record(&record, &game_dir, true).expect("encode");
        let _ = std::fs::remove_dir_all(&game_dir);
        assert_eq!(outcome.file_count, 2);
        assert!(outcome.skipped.is_empty());
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.contains("mods/no-hash.jar") && w.contains("sem SHA-1")),
            "warnings: {:?}",
            outcome.warnings
        );
        // The file is still in the code (only warned, not dropped).
        let decoded = decode_share_code(&outcome.code).expect("decode");
        assert_eq!(decoded.files.len(), 2);
        assert_eq!(decoded.files[1].sha1, None);
    }

    #[test]
    fn encode_from_record_collects_overrides_from_disk() {
        let game_dir = scratch_game_dir("collects-overrides");
        std::fs::create_dir_all(game_dir.join("config/jei")).expect("config dir");
        std::fs::create_dir_all(game_dir.join("kubejs/server_scripts")).expect("kubejs dir");
        std::fs::write(
            game_dir.join("config/jei/jei-client.toml"),
            "# JEI\nshow = true\n",
        )
        .expect("config file");
        std::fs::write(
            game_dir.join("kubejs/server_scripts/recipes.js"),
            "// recipes\n",
        )
        .expect("kubejs file");
        // A file outside the four roots is never collected.
        std::fs::create_dir_all(game_dir.join("screenshots")).expect("screenshots dir");
        std::fs::write(
            game_dir.join("screenshots/shot.png"),
            [0x89, 0x50, 0x4E, 0x47],
        )
        .expect("screenshot");
        // An oversized config is skipped, not truncated.
        std::fs::write(
            game_dir.join("config/big.toml"),
            vec![b'x'; MAX_SHARE_OVERRIDE_BYTES + 1],
        )
        .expect("big file");
        let record = ImportedModpack {
            provider: Some(ProviderKind::Modrinth),
            format: ModpackFormat::Modrinth,
            project_id: None,
            version_id: None,
            name: "Record Pack".to_string(),
            version: Some("1.0.0".to_string()),
            game_version: "1.21.1".to_string(),
            loader: None,
            files: vec![ModpackFileRef {
                path: "mods/jei.jar".to_string(),
                sha1: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()),
                md5: None,
                size: Some(10),
                url: Some("https://cdn.modrinth.com/data/jei.jar".to_string()),
                project_id: None,
                file_id: None,
                required: true,
                unverified: false,
            }],
            unavailable: Vec::new(),
            source: None,
        };
        let outcome = encode_share_code_for_record(&record, &game_dir, true).expect("encode");
        assert!(outcome.code.starts_with(SHARE_CODE_PREFIX_V2));
        assert_eq!(outcome.overrides_count, 2);
        assert_eq!(
            outcome.skipped_overrides,
            vec!["config/big.toml".to_string()]
        );
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.contains("override") && w.contains("config/big.toml")),
            "warnings: {:?}",
            outcome.warnings
        );
        let decoded = decode_share_code(&outcome.code).expect("decode");
        assert_eq!(decoded.format_version, SHARE_FORMAT_VERSION_V2);
        let paths: Vec<&str> = decoded.overrides.iter().map(|o| o.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "config/jei/jei-client.toml",
                "kubejs/server_scripts/recipes.js"
            ]
        );
        // Writing the overrides back reproduces the files.
        let out_dir = scratch_game_dir("collects-overrides-out");
        let written = write_share_overrides(&out_dir, &decoded.overrides).expect("write overrides");
        assert_eq!(written.len(), 2);
        assert_eq!(
            std::fs::read_to_string(out_dir.join("config/jei/jei-client.toml")).unwrap(),
            "# JEI\nshow = true\n"
        );
        assert_eq!(
            std::fs::read_to_string(out_dir.join("kubejs/server_scripts/recipes.js")).unwrap(),
            "// recipes\n"
        );
        let _ = std::fs::remove_dir_all(&game_dir);
        let _ = std::fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn encode_from_record_without_overrides() {
        // With `include_overrides` false, no override is
        // collected even when the game directory has them:
        // the code carries an empty overrides list and no
        // skipped-override warnings.
        let game_dir = scratch_game_dir("without-overrides");
        std::fs::create_dir_all(game_dir.join("config")).expect("config dir");
        std::fs::write(
            game_dir.join("config/jei-client.toml"),
            "# JEI\nshow = true\n",
        )
        .expect("config file");
        std::fs::create_dir_all(game_dir.join("kubejs/server_scripts")).expect("kubejs dir");
        std::fs::write(
            game_dir.join("kubejs/server_scripts/recipes.js"),
            "// recipes\n",
        )
        .expect("kubejs file");
        let record = ImportedModpack {
            provider: Some(ProviderKind::Modrinth),
            format: ModpackFormat::Modrinth,
            project_id: None,
            version_id: None,
            name: "Record Pack".to_string(),
            version: Some("1.0.0".to_string()),
            game_version: "1.21.1".to_string(),
            loader: None,
            files: vec![ModpackFileRef {
                path: "mods/jei.jar".to_string(),
                sha1: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()),
                md5: None,
                size: Some(10),
                url: Some("https://cdn.modrinth.com/data/jei.jar".to_string()),
                project_id: None,
                file_id: None,
                required: true,
                unverified: false,
            }],
            unavailable: Vec::new(),
            source: None,
        };
        let outcome = encode_share_code_for_record(&record, &game_dir, false).expect("encode");
        assert!(outcome.code.starts_with(SHARE_CODE_PREFIX_V2));
        assert_eq!(outcome.overrides_count, 0);
        assert!(outcome.skipped_overrides.is_empty());
        assert!(
            !outcome.warnings.iter().any(|w| w.contains("override")),
            "warnings: {:?}",
            outcome.warnings
        );
        let decoded = decode_share_code(&outcome.code).expect("decode");
        assert!(decoded.overrides.is_empty());
        assert_eq!(decoded.files.len(), 1);
        let _ = std::fs::remove_dir_all(&game_dir);
    }

    #[test]
    #[cfg(unix)]
    fn collect_skips_symlinks_pointing_outside() {
        use std::os::unix::fs::symlink;
        let outside = scratch_game_dir("symlink-outside-target");
        std::fs::write(outside.join("secret.toml"), "secret = true\n").expect("target file");
        let game_dir = scratch_game_dir("symlink-outside");
        std::fs::create_dir_all(game_dir.join("config")).expect("config dir");
        std::fs::write(game_dir.join("config/real.toml"), "real = true\n").expect("real file");
        symlink(
            outside.join("secret.toml"),
            game_dir.join("config/link.toml"),
        )
        .expect("symlink");
        let (overrides, skipped) = collect_share_overrides(&game_dir);
        assert_eq!(overrides.len(), 1);
        assert_eq!(overrides[0].path, "config/real.toml");
        assert_eq!(skipped, vec!["config/link.toml".to_string()]);
        let _ = std::fs::remove_dir_all(&game_dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn parsed_modpack_from_code_marks_source() {
        let (manifest, record) = parsed_modpack_from_share_code(&payload());
        assert_eq!(manifest.format, ModpackFormat::CurseForge);
        assert_eq!(manifest.name, "Test Pack");
        assert_eq!(manifest.game_version, "1.21.1");
        assert_eq!(manifest.files.len(), 2);
        assert_eq!(record.source.as_deref(), Some(SHARE_CODE_SOURCE));
        assert_eq!(record.provider, Some(ProviderKind::CurseForge));
        assert_eq!(record.files[1].project_id, Some(238222));
    }

    #[test]
    fn vanilla_pack_without_loader_round_trips() {
        let mut plain = payload();
        plain.loader = None;
        plain.files = vec![plain.files[0].clone()];
        let code = encode_share_code(&plain).expect("encode");
        let decoded = decode_share_code(&code).expect("decode");
        assert_eq!(decoded.loader, None);
        let (manifest, _) = parsed_modpack_from_share_code(&decoded);
        assert_eq!(manifest.format, ModpackFormat::Modrinth);
    }
}
