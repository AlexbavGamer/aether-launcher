//! Sharing a modpack as a self-contained code and link (extra da
//! Fase 7, `SHARE_CODE_SPEC.md`). No server, no short code: the
//! code carries the pack's name, game version, loader and file
//! list, and nothing else.
//!
//! Wire format (versioned, `format_version: 1`):
//!
//! ```text
//! STRATUS1-<base64url(deflate(JSON compacto))>
//! ```
//!
//! The JSON is compressed with raw DEFLATE (`flate2`, already a
//! transitive dependency through `zip`) so a pack with many files
//! stays copy-pasteable; the version prefix lets the format evolve
//! (a future version may change the compression or the payload).
//! The link form is `stratus://modpack?code=<código>`; import
//! accepts the raw code or the link. The code itself only uses
//! URL-safe characters, so no percent-encoding is needed, but a
//! percent-encoded `code` parameter is accepted too. No `https`
//! domain of our own is invented, and no OS protocol is
//! registered beyond what Tauri already supports.
//!
//! Honest limit: overrides/configs are NOT in the code — only
//! the mod list, the game version and the loader. Full fidelity
//! is the `.mrpack` export (Phase 6); generation warns about
//! this, and the UI says it too.
//!
//! Decoding validates everything before the caller creates an
//! instance or downloads anything: prefix, base64url, DEFLATE,
//! JSON size (<= 256 KiB), file count (<= 500), relative paths
//! only, valid SHA-1 hex when present, provider only
//! `modrinth`/`curseforge`, valid loader. Nothing from the code
//! is executed, ever.

use std::io::{Read, Write};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use launcher_core::{Loader, is_valid_game_version};
use serde::{Deserialize, Serialize};

use crate::error::{ModpackError, Result};
use crate::manifest::{ModpackFileRef, ModpackFormat, ParsedModpack, validate_relative_path};
use crate::model::ProviderKind;
use crate::record::ImportedModpack;

/// Version prefix of every share code.
pub const SHARE_CODE_PREFIX: &str = "STRATUS1-";
/// Prefix of the share link; the code follows as the `code`
/// query parameter.
pub const SHARE_LINK_PREFIX: &str = "stratus://modpack?code=";
/// Current payload version (`format_version` inside the JSON).
pub const SHARE_FORMAT_VERSION: u32 = 1;
/// Maximum decompressed JSON size (256 KiB, per spec).
pub const MAX_SHARE_JSON_BYTES: usize = 256 * 1024;
/// Maximum files in one code (per spec).
pub const MAX_SHARE_FILES: usize = 500;
/// Maximum raw code/link length accepted (bounds base64 work
/// before the decompressed-size cap applies).
pub const MAX_SHARE_CODE_CHARS: usize = 1024 * 1024;
/// Value recorded as the import origin (`ImportedModpack.source`
/// and `ModpackInfo.provider`) for code imports.
pub const SHARE_CODE_SOURCE: &str = "share-code";

/// The warning generation always carries: the code does not
/// include overrides/configs.
pub const OVERRIDES_WARNING: &str = "Este código inclui apenas a lista de mods, a versão do \
    jogo e o loader. Configurações e arquivos personalizados (overrides) não são incluídos — \
    para fidelidade total, use a exportação .mrpack.";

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

/// The payload a share code carries: name, game version, loader
/// and file list — nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareCodePayload {
    pub format_version: u32,
    pub name: String,
    pub game_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<Loader>,
    #[serde(default)]
    pub files: Vec<ShareFile>,
}

/// What `encode_share_code_for_record` produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareCodeOutcome {
    /// The share code (`STRATUS1-...`).
    pub code: String,
    /// The share link (`stratus://modpack?code=...`).
    pub link: String,
    /// Files carried by the code.
    pub file_count: usize,
    /// Files from the import record that could not be
    /// represented in a code (no download URL and no
    /// CurseForge ids) and were left out.
    pub skipped: Vec<String>,
    /// Warnings the UI must show (always includes the
    /// overrides warning).
    pub warnings: Vec<String>,
}

fn share_err(message: impl Into<String>) -> ModpackError {
    ModpackError::ShareCode(message.into())
}

/// Build the share link for a code.
pub fn share_link(code: &str) -> String {
    format!("{SHARE_LINK_PREFIX}{code}")
}

/// Encode a validated payload as a share code
/// (`STRATUS1-<base64url(deflate(JSON compacto))>`).
pub fn encode_share_code(payload: &ShareCodePayload) -> Result<String> {
    validate_payload(payload)?;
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

/// Decode a share code — or an `stratus://modpack?code=...`
/// link — into its payload. Validates everything (prefix,
/// base64url, DEFLATE, JSON size, file count, paths, SHA-1,
/// provider, loader) before returning; on any failure no
/// instance is created and nothing is downloaded.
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
    let Some(b64) = code.strip_prefix(SHARE_CODE_PREFIX) else {
        return Err(share_err(format!(
            "share code must start with {SHARE_CODE_PREFIX}"
        )));
    };
    if b64.is_empty() {
        return Err(share_err("share code has no payload after the prefix"));
    }
    let compressed = URL_SAFE_NO_PAD
        .decode(b64)
        .map_err(|e| share_err(format!("share code is not valid base64url: {e}")))?;
    let decoder = DeflateDecoder::new(&compressed[..]);
    let mut json = Vec::new();
    decoder
        .take((MAX_SHARE_JSON_BYTES + 1) as u64)
        .read_to_end(&mut json)
        .map_err(|e| share_err(format!("share code payload is not valid DEFLATE data: {e}")))?;
    if json.len() > MAX_SHARE_JSON_BYTES {
        return Err(share_err(format!(
            "share code payload is over the {MAX_SHARE_JSON_BYTES} byte limit"
        )));
    }
    let payload: ShareCodePayload = serde_json::from_slice(&json)
        .map_err(|e| share_err(format!("share code payload is not valid JSON: {e}")))?;
    validate_payload(&payload)?;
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
/// launcher generated).
fn validate_payload(payload: &ShareCodePayload) -> Result<()> {
    if payload.format_version != SHARE_FORMAT_VERSION {
        return Err(share_err(format!(
            "unsupported share code format_version {} (expected {SHARE_FORMAT_VERSION})",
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
    for file in &payload.files {
        validate_share_file(file)?;
    }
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
    lower.starts_with("http://")
        && (lower.starts_with("http://127.0.0.1")
            || lower.starts_with("http://localhost")
            || lower.starts_with("http://[::1]"))
}

/// Build a share code from an instance's import record
/// (`modpack.json`). Files that cannot be represented in a
/// code (no download URL and no CurseForge ids) are listed in
/// `skipped`, not silently dropped. The code never carries
/// overrides/configs — the outcome always warns about that.
pub fn encode_share_code_for_record(record: &ImportedModpack) -> Result<ShareCodeOutcome> {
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
    let payload = ShareCodePayload {
        format_version: SHARE_FORMAT_VERSION,
        name: record.name.clone(),
        game_version: record.game_version.clone(),
        loader: record.loader.clone(),
        files,
    };
    let code = encode_share_code(&payload)?;
    let link = share_link(&code);
    let mut warnings = vec![OVERRIDES_WARNING.to_string()];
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
/// extraction for code imports.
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
        }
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
        let wrong = code.replacen("STRATUS1-", "STRATUS2-", 1);
        assert!(decode_share_code(&wrong).is_err());
        assert!(decode_share_code("not-a-code").is_err());
        assert!(decode_share_code("").is_err());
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
        let outcome = encode_share_code_for_record(&record).expect("encode");
        assert_eq!(outcome.file_count, 1);
        assert_eq!(outcome.skipped, vec!["mods/orphan.jar"]);
        assert!(outcome.warnings.iter().any(|w| w.contains("overrides")));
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
        let outcome = encode_share_code_for_record(&record).expect("encode");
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
