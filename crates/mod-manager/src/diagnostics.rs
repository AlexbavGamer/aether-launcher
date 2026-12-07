//! Exportable diagnostics.
//!
//! `build_diagnostics` turns plain, already-collected data into a
//! JSON report file. It never touches tokens, secrets or the
//! keyring itself: the caller hands it summaries (instance names,
//! versions, job states, Java installations), and this module
//! redacts before writing:
//!
//! - any value under a key that looks like a secret
//!   (`token`, `secret`, `password`, `api_key`, `client_secret`,
//!   `authorization`, `access_token`, `refresh_token`, …) becomes
//!   `"[redacted]"` — including inside the (already sanitised)
//!   config summary the caller passes;
//! - the user's home directory is replaced with `~` in every
//!   string, so absolute paths in the report do not leak the
//!   account name;
//! - anything that looks like a bearer token (`[A-Za-z0-9_-]{32,}`)
//!   in a free-form string is replaced with `"[redacted]"`.
//!
//! The report contains: launcher version, OS/arch, Java
//! installations, instances (name, game version, loader, install
//! status — no paths), recent jobs (type, state, label, error
//! code/message), and the redacted config summary. It never
//! contains account tokens, the CurseForge API key, or full file
//! paths.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::Result;

/// One Java installation, as detected by `java-manager`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JavaSummary {
    pub executable: String,
    pub version_major: u32,
    pub version: String,
    pub vendor: String,
    pub arch: String,
}

/// One instance, summarised for diagnostics (no paths).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceSummary {
    pub name: String,
    pub game_version: String,
    pub loader_label: String,
    pub install_status: String,
    pub loader_install_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_error: Option<String>,
    pub created_at: String,
}

/// One recent job, summarised for diagnostics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobSummary {
    pub job_type: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Everything a diagnostics report contains. The caller builds
/// this from its own state; this module only redacts and
/// serialises it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticsInput {
    pub launcher_version: String,
    pub os: String,
    pub arch: String,
    pub generated_at: String,
    pub java_installations: Vec<JavaSummary>,
    pub instances: Vec<InstanceSummary>,
    pub recent_jobs: Vec<JobSummary>,
    /// Global config summary, already stripped of anything the
    /// caller knows is sensitive; redacted again here.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub config_summary: serde_json::Value,
}

/// Keys whose values are always secrets, matched case-insensitively
/// and by substring (so `curseforge_api_key` and `apiKey` match).
const SECRET_KEY_PARTS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "api_key",
    "apikey",
    "auth",
    "credential",
    "private_key",
];

/// Build the redacted diagnostics JSON (pretty-printed).
/// `home_dir` is replaced with `~` in every string value.
pub fn build_diagnostics(input: &DiagnosticsInput, home_dir: Option<&Path>) -> Result<String> {
    let mut value = serde_json::to_value(input).map_err(|e| {
        crate::error::ModError::Operation(format!("could not build diagnostics: {e}"))
    })?;
    redact_value(&mut value, home_dir);
    serde_json::to_string_pretty(&value)
        .map_err(|e| crate::error::ModError::Operation(format!("could not build diagnostics: {e}")))
}

/// Redact a JSON value in place: secret keys become
/// `"[redacted]"`, home paths become `~`, and long token-like
/// runs in free-form strings are masked.
pub fn redact_value(value: &mut serde_json::Value, home_dir: Option<&Path>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, val) in map.iter_mut() {
                let lower = key.to_ascii_lowercase();
                if SECRET_KEY_PARTS.iter().any(|part| lower.contains(part)) {
                    *val = serde_json::Value::String("[redacted]".to_string());
                } else {
                    redact_value(val, home_dir);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_value(item, home_dir);
            }
        }
        serde_json::Value::String(text) => {
            *text = redact_text(text, home_dir);
        }
        _ => {}
    }
}

/// Redact one string: home directory → `~`, and token-like runs
/// (32+ characters of base64url alphabet) → `[redacted]`.
/// Short version strings and UUIDs are left alone — a UUID is
/// not a secret, and the report needs instance-independent
/// identifiers to be useful.
pub fn redact_text(text: &str, home_dir: Option<&Path>) -> String {
    let mut out = text.to_string();
    if let Some(home) = home_dir {
        let home_str = home.to_string_lossy();
        if !home_str.is_empty() {
            out = out.replace(home_str.as_ref(), "~");
        }
    }
    // Mask long token-like runs, but only when they look like a
    // credential (mixed case + digits, or a bearer-style prefix
    // nearby is not required — length alone is the signal).
    let mut masked = String::with_capacity(out.len());
    let mut run = String::new();
    let flush = |run: &mut String, masked: &mut String| {
        if run.len() >= 32 && looks_token_like(run) {
            masked.push_str("[redacted]");
        } else {
            masked.push_str(run);
        }
        run.clear();
    };
    for ch in out.chars() {
        // Dashes break a run: a UUID (`8-4-4-4-12`) then stays
        // in short pieces and is not masked, while a base64url
        // token (no dashes) still forms one long run.
        if ch.is_ascii_alphanumeric() || ch == '_' {
            run.push(ch);
        } else {
            flush(&mut run, &mut masked);
            masked.push(ch);
        }
    }
    flush(&mut run, &mut masked);
    masked
}

fn looks_token_like(run: &str) -> bool {
    // A token mixes cases/digits; a UUID (8-4-4-4-12) is broken
    // into short runs by the dashes anyway, and a plain long
    // word (e.g. a file name) is usually all-lowercase.
    let has_lower = run.chars().any(|c| c.is_ascii_lowercase());
    let has_upper = run.chars().any(|c| c.is_ascii_uppercase());
    let has_digit = run.chars().any(|c| c.is_ascii_digit());
    (has_lower && has_upper) || (has_digit && (has_lower || has_upper))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_secret_keys() {
        let mut value = serde_json::json!({
            "curseforge_api_key": "abc123",
            "nested": { "refresh_token": "xyz", "name": "ok" },
            "list": [{ "password": "hunter2" }]
        });
        redact_value(&mut value, None);
        assert_eq!(value["curseforge_api_key"], "[redacted]");
        assert_eq!(value["nested"]["refresh_token"], "[redacted]");
        assert_eq!(value["nested"]["name"], "ok");
        assert_eq!(value["list"][0]["password"], "[redacted]");
    }

    #[test]
    fn redacts_home_dir() {
        let home = Path::new("/home/someone");
        let out = redact_text("/home/someone/.local/share/stratus", Some(home));
        assert_eq!(out, "~/.local/share/stratus");
    }

    #[test]
    fn redacts_long_token_like_run() {
        let token = "AbC123xYzAbC123xYzAbC123xYzAbC123";
        let out = redact_text(&format!("Bearer {token} here"), None);
        assert_eq!(out, "Bearer [redacted] here");
    }

    #[test]
    fn keeps_short_words_and_versions() {
        let out = redact_text("Minecraft 1.21.1 on linux x86_64", None);
        assert_eq!(out, "Minecraft 1.21.1 on linux x86_64");
    }

    #[test]
    fn builds_report_without_secrets() {
        let input = DiagnosticsInput {
            launcher_version: "0.1.0".to_string(),
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
            generated_at: "2026-12-05T00:00:00Z".to_string(),
            java_installations: vec![JavaSummary {
                executable: "/home/someone/.sdkman/java/bin/java".to_string(),
                version_major: 21,
                version: "21.0.2".to_string(),
                vendor: "Temurin".to_string(),
                arch: "x64".to_string(),
            }],
            instances: vec![InstanceSummary {
                name: "Vanilla".to_string(),
                game_version: "1.21.1".to_string(),
                loader_label: "Vanilla".to_string(),
                install_status: "installed".to_string(),
                loader_install_status: "not_installed".to_string(),
                install_error: None,
                created_at: "2026-12-05T00:00:00Z".to_string(),
            }],
            recent_jobs: vec![],
            config_summary: serde_json::json!({"curseforge_api_key": "secret-value"}),
        };
        let home = Path::new("/home/someone");
        let text = build_diagnostics(&input, Some(home)).unwrap();
        assert!(!text.contains("someone"));
        assert!(!text.contains("secret-value"));
        assert!(text.contains("~/.sdkman"));
        assert!(text.contains("[redacted]"));
        assert!(text.contains("Vanilla"));
        assert!(text.contains("1.21.1"));
    }
}
