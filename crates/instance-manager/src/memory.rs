//! Automatic memory per instance: estimation from the installed
//! mods, and measurement of real sessions.
//!
//! Two honest mechanisms, both suggestions — nothing here ever
//! changes an instance on its own; the UI only applies a value
//! when the user clicks "Aplicar".
//!
//! 1. **Estimation** (`suggest_memory`): a documented heuristic
//!    from the instance's real data — loader base + 20 MiB per
//!    mod + half the total size of the mod JARs — rounded up to
//!    256 MiB, floored at 512 MiB and capped at 75% of the
//!    machine's total RAM. The returned `reason` always shows
//!    the arithmetic, so the number is checkable, not magic.
//!    An exact value is impossible (memory depends on the mods,
//!    the world and the render distance), so the estimate is
//!    labelled as such in the UI.
//!
//! 2. **Measurement** (`record_session_memory` +
//!    `derive_measurement`): while the game runs, the
//!    launch-engine monitor samples the process RSS every 5 s
//!    and keeps the peak. When the game exits, the peak, the
//!    `-Xmx` in effect and the time are stored on the instance.
//!    The verdict compares the peak with the `-Xmx`: over 90%
//!    means the game was close to its ceiling (suggest more),
//!    under 50% with an `-Xmx` above 1 GiB means headroom
//!    (suggest less), anything in between is adequate. A peak
//!    from a re-attached session only covers the tail of the
//!    session and is marked `partial`.

use std::path::Path;

use chrono::{DateTime, Utc};
use launcher_core::{Instance, LoaderType, Result};
use uuid::Uuid;

use crate::instance_manager::InstanceManager;
use crate::layout::SharedLayout;

/// MiB added per installed mod in the estimate.
pub const MEMORY_PER_MOD_MB: u32 = 20;

/// Suggested `-Xms` (MiB). Small enough to start fast, large
/// enough that the JVM does not GC constantly at startup.
pub const SUGGESTED_MIN_MB: u32 = 512;

/// Base `-Xmx` (MiB) by loader: Vanilla needs the least, the
/// modded loaders carry their own runtime overhead.
pub const BASE_MEMORY_VANILLA_MB: u32 = 1024;
pub const BASE_MEMORY_FABRIC_MB: u32 = 1536;
pub const BASE_MEMORY_FORGE_MB: u32 = 2048;

/// A suggestion never exceeds this fraction of the machine's
/// total RAM — the OS and the rest of the system still need
/// memory while the game runs.
pub const MAX_SUGGESTED_FRACTION_OF_RAM: f64 = 0.75;

/// Conservative cap (MiB) used when the total RAM cannot be
/// read: suggesting more than this without knowing the machine
/// would risk an out-of-memory launch.
pub const UNKNOWN_RAM_CAP_MB: u32 = 4096;

/// Verdict of a measured session, derived from the peak RSS
/// against the `-Xmx` in effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryVerdict {
    /// The peak was over 90% of the `-Xmx`: the game was close
    /// to its ceiling.
    Increase,
    /// The peak was under 50% of the `-Xmx` (and the `-Xmx` is
    /// above 1 GiB): the game had headroom to spare.
    Decrease,
    /// The peak sat between 50% and 90% of the `-Xmx`.
    Adequate,
}

impl MemoryVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Increase => "increase",
            Self::Decrease => "decrease",
            Self::Adequate => "adequate",
        }
    }
}

/// A memory estimate for an instance, with the arithmetic that
/// produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySuggestion {
    pub min_mb: u32,
    pub max_mb: u32,
    /// Human-readable derivation, e.g. "Base NeoForge 2048 MB +
    /// 47 mods × 20 MB + 86 MB de mods ÷ 2 = 3074 MB".
    pub reason: String,
    pub mod_count: usize,
    /// Total size of the mod JARs, in MiB.
    pub mods_total_mb: u64,
    pub base_mb: u32,
    /// Total RAM of the machine in MiB, when it could be read.
    pub total_ram_mb: Option<u64>,
    /// `true` when the raw value was cut down by the RAM cap.
    pub capped_by_ram: bool,
}

/// A measured session: the peak RSS the launcher observed, the
/// `-Xmx` in effect, and the verdict derived from them.
#[derive(Debug, Clone)]
pub struct MemoryMeasurement {
    pub peak_mb: u64,
    pub xmx_mb: u32,
    pub measured_at: DateTime<Utc>,
    /// `true` when sampling only covered the session tail (the
    /// game was re-attached after a restart).
    pub partial: bool,
    pub verdict: MemoryVerdict,
    pub suggested_min_mb: u32,
    pub suggested_max_mb: u32,
    /// Human-readable derivation, with the real numbers.
    pub reason: String,
}

/// Total RAM of this machine in MiB, or `None` when sysinfo
/// cannot read it (the caller then uses the conservative cap).
pub fn total_system_memory_mb() -> Option<u64> {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let total = system.total_memory();
    if total == 0 {
        None
    } else {
        Some(total / 1024 / 1024)
    }
}

fn loader_base_mb(loader: Option<LoaderType>) -> (u32, &'static str) {
    match loader {
        None => (BASE_MEMORY_VANILLA_MB, "Vanilla"),
        Some(LoaderType::Fabric) => (BASE_MEMORY_FABRIC_MB, "Fabric"),
        Some(LoaderType::Quilt) => (BASE_MEMORY_FABRIC_MB, "Quilt"),
        Some(LoaderType::Forge) => (BASE_MEMORY_FORGE_MB, "Forge"),
        Some(LoaderType::NeoForge) => (BASE_MEMORY_FORGE_MB, "NeoForge"),
    }
}

fn round_up_256(mb: u64) -> u32 {
    let rounded = mb.div_ceil(256) * 256;
    u32::try_from(rounded).unwrap_or(u32::MAX)
}

/// The RAM cap (MiB) for a suggestion: 75% of the total RAM,
/// rounded down to 256 MiB, or the conservative cap when the
/// total RAM is unknown.
fn ram_cap_mb(total_ram_mb: Option<u64>) -> (u32, bool) {
    match total_ram_mb {
        Some(total) => {
            let cap = (total as f64 * MAX_SUGGESTED_FRACTION_OF_RAM) as u64;
            let cap = (cap / 256) * 256;
            (
                u32::try_from(cap).unwrap_or(u32::MAX).max(SUGGESTED_MIN_MB),
                false,
            )
        }
        None => (UNKNOWN_RAM_CAP_MB, true),
    }
}

/// Pure estimate from the inputs: loader base + 20 MiB per mod +
/// half the total size of the mod JARs, rounded up to 256 MiB,
/// floored at 512 MiB and capped at 75% of the total RAM (or at
/// the conservative cap when the RAM is unknown).
pub fn suggest_memory_for(
    loader: Option<LoaderType>,
    mod_count: usize,
    mods_total_bytes: u64,
    total_ram_mb: Option<u64>,
) -> MemorySuggestion {
    let (base_mb, loader_label) = loader_base_mb(loader);
    let mods_total_mb = mods_total_bytes / 1024 / 1024;
    let raw_mb = base_mb as u64 + mod_count as u64 * MEMORY_PER_MOD_MB as u64 + mods_total_mb / 2;
    let mut max_mb = round_up_256(raw_mb).max(SUGGESTED_MIN_MB);
    let (cap_mb, ram_unknown) = ram_cap_mb(total_ram_mb);
    let capped_by_ram = max_mb > cap_mb;
    if capped_by_ram {
        max_mb = cap_mb;
    }
    let mut reason = if mod_count == 0 {
        format!("Sem mods instalados: base {loader_label} {base_mb} MB")
    } else {
        format!(
            "Base {loader_label} {base_mb} MB + {mod_count} mods × {per} MB + {mods_total_mb} MB de mods ÷ 2 = {raw} MB",
            per = MEMORY_PER_MOD_MB,
            raw = round_up_256(raw_mb),
        )
    };
    if capped_by_ram {
        if ram_unknown {
            reason.push_str(&format!(
                ", limitado ao teto conservador de {cap_mb} MB (RAM total não detectada)"
            ));
        } else {
            reason.push_str(&format!(
                ", limitado a 75% da RAM total ({cap_mb} MB de {} MB)",
                total_ram_mb.unwrap_or(0)
            ));
        }
    }
    MemorySuggestion {
        min_mb: SUGGESTED_MIN_MB,
        max_mb,
        reason,
        mod_count,
        mods_total_mb,
        base_mb,
        total_ram_mb,
        capped_by_ram,
    }
}

/// Count the enabled mods in a `mods/` directory: `.jar` files
/// only (disabled mods are renamed away from `.jar` by the
/// launcher), non-recursive. Missing or unreadable directories
/// count as zero mods — an instance without a `mods/` folder is
/// a Vanilla-shaped instance, not an error.
pub fn count_mods(mods_dir: &Path) -> (usize, u64) {
    let Ok(entries) = std::fs::read_dir(mods_dir) else {
        return (0, 0);
    };
    let mut count = 0usize;
    let mut total_bytes = 0u64;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_file() {
            continue;
        }
        let is_jar = entry
            .path()
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("jar"))
            .unwrap_or(false);
        if !is_jar {
            continue;
        }
        count += 1;
        total_bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
    }
    (count, total_bytes)
}

/// Estimate for a real instance, from the mods actually on disk
/// (`<game-dir>/mods/`, falling back to the legacy
/// `.minecraft/mods/` when the shared layout has not been
/// adopted yet).
pub fn suggest_memory(instance: &Instance) -> MemorySuggestion {
    let game_dir = SharedLayout::game_dir(instance);
    let mut mods_dir = game_dir.join("mods");
    if !mods_dir.is_dir() {
        let legacy = SharedLayout::legacy_game_dir(instance).join("mods");
        if legacy.is_dir() {
            mods_dir = legacy;
        }
    }
    let (mod_count, mods_total_bytes) = count_mods(&mods_dir);
    suggest_memory_for(
        instance.loader.as_ref().map(|l| l.kind),
        mod_count,
        mods_total_bytes,
        total_system_memory_mb(),
    )
}

/// Derive the verdict for a measured session. The thresholds
/// are on purpose coarse: a peak over 90% of the `-Xmx` means
/// the JVM was close to its ceiling (GC pressure, risk of
/// `OutOfMemoryError`); a peak under 50% with an `-Xmx` above
/// 1 GiB means the ceiling is far above what the game uses.
pub fn derive_measurement(
    peak_mb: u64,
    xmx_mb: u32,
    measured_at: DateTime<Utc>,
    partial: bool,
    total_ram_mb: Option<u64>,
) -> MemoryMeasurement {
    let percent = if xmx_mb == 0 {
        0
    } else {
        peak_mb.saturating_mul(100) / xmx_mb as u64
    };
    let (cap_mb, ram_unknown) = ram_cap_mb(total_ram_mb);
    let partial_note = if partial {
        " (medição parcial: o jogo já estava aberto quando o launcher reconectou)"
    } else {
        ""
    };
    let (verdict, suggested_min_mb, suggested_max_mb, reason) = if peak_mb * 10 > xmx_mb as u64 * 9
    {
        // Over 90%: give 25% headroom over the peak, capped
        // by the RAM cap.
        let wanted = round_up_256(peak_mb * 5 / 4);
        let capped = wanted > cap_mb;
        let suggested = wanted.min(cap_mb).max(SUGGESTED_MIN_MB);
        let mut reason = format!(
            "Pico de {peak_mb} MB em uma sessão com Xmx de {xmx_mb} MB ({percent}%): o jogo ficou perto do limite; sugerido {suggested} MB",
        );
        if capped {
            if ram_unknown {
                reason.push_str(&format!(
                        " (o ideal seria {wanted} MB, limitado ao teto conservador de {cap_mb} MB porque a RAM total não foi detectada)"
                    ));
            } else {
                reason.push_str(&format!(
                    " (o ideal seria {wanted} MB, limitado a 75% da RAM total, {cap_mb} MB)"
                ));
            }
        }
        reason.push_str(partial_note);
        (MemoryVerdict::Increase, SUGGESTED_MIN_MB, suggested, reason)
    } else if peak_mb * 2 < xmx_mb as u64 && xmx_mb > 1024 {
        // Under 50% with headroom: 50% headroom over the
        // peak is enough, but never below 1 GiB.
        let suggested = round_up_256(peak_mb * 3 / 2).max(1024);
        let reason = format!(
            "Pico de {peak_mb} MB com Xmx de {xmx_mb} MB ({percent}%): sobrou memória; sugerido {suggested} MB{partial_note}",
        );
        (MemoryVerdict::Decrease, SUGGESTED_MIN_MB, suggested, reason)
    } else {
        let reason = format!(
            "Pico de {peak_mb} MB com Xmx de {xmx_mb} MB ({percent}%): memória adequada{partial_note}",
        );
        (MemoryVerdict::Adequate, SUGGESTED_MIN_MB, xmx_mb, reason)
    };
    MemoryMeasurement {
        peak_mb,
        xmx_mb,
        measured_at,
        partial,
        verdict,
        suggested_min_mb,
        suggested_max_mb,
        reason,
    }
}

impl InstanceManager {
    /// Memory estimate for an instance, from the mods actually
    /// on disk. Never invents: with no mods the estimate is
    /// just the loader base.
    pub fn suggest_instance_memory(&self, id: Uuid) -> Result<MemorySuggestion> {
        let instance = self.get_instance(id)?;
        Ok(suggest_memory(&instance))
    }

    /// Set the memory limits of an instance, persisting to
    /// `instance.json` and SQLite. Validated the same way as
    /// instance creation (256–65536 MiB, min ≤ max).
    pub async fn set_instance_memory(
        &self,
        id: Uuid,
        memory_min_mb: u32,
        memory_max_mb: u32,
    ) -> Result<Instance> {
        crate::instance_manager::validate_memory(memory_min_mb, memory_max_mb)?;
        let mut instance = self.get_instance(id)?;
        instance.memory_min_mb = memory_min_mb;
        instance.memory_max_mb = memory_max_mb;
        instance.touch();
        self.persist_instance(&instance)?;
        Ok(instance)
    }

    /// The last measured session of an instance, with the
    /// verdict derived from it. `None` when no session has been
    /// measured yet — the UI must say so, never invent one.
    pub fn memory_measurement(&self, id: Uuid) -> Result<Option<MemoryMeasurement>> {
        let instance = self.get_instance(id)?;
        let (Some(peak_mb), Some(xmx_mb), Some(measured_at)) = (
            instance.last_session_peak_memory_mb,
            instance.last_session_xmx_mb,
            instance.last_session_at,
        ) else {
            return Ok(None);
        };
        Ok(Some(derive_measurement(
            peak_mb,
            xmx_mb,
            measured_at,
            instance.last_session_partial,
            total_system_memory_mb(),
        )))
    }
}

/// Record the peak of a finished session on the instance. Called
/// from the launch exit handler (which only has the database
/// path and the game directory, not the manager): failures are
/// logged by the caller, never fatal — a lost measurement must
/// not fail the exit path. A peak of 0 means nothing was
/// sampled (the game exited before the first tick) and is not
/// recorded as a measurement.
pub fn record_session_memory(
    db_path: &Path,
    game_dir: &Path,
    peak_mb: u64,
    xmx_mb: u32,
    partial: bool,
) -> Result<()> {
    if peak_mb == 0 {
        return Ok(());
    }
    let mut instance = crate::persist::read_instance_json(&game_dir.join("instance.json"))?;
    instance.last_session_peak_memory_mb = Some(peak_mb);
    instance.last_session_xmx_mb = Some(xmx_mb);
    instance.last_session_at = Some(Utc::now());
    instance.last_session_partial = partial;
    instance.touch();
    crate::persist::persist_instance(db_path, &instance)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suggestion(
        loader: Option<LoaderType>,
        mod_count: usize,
        mods_mb: u64,
        total_ram_mb: Option<u64>,
    ) -> MemorySuggestion {
        suggest_memory_for(loader, mod_count, mods_mb * 1024 * 1024, total_ram_mb)
    }

    #[test]
    fn vanilla_without_mods_is_just_the_base() {
        let s = suggestion(None, 0, 0, Some(16384));
        assert_eq!(s.max_mb, 1024);
        assert_eq!(s.min_mb, 512);
        assert!(!s.capped_by_ram);
        assert!(s.reason.contains("Sem mods instalados"));
        assert!(s.reason.contains("Vanilla"));
    }

    #[test]
    fn neoforge_pack_scales_with_mod_count() {
        // ATM10-shaped: 400 mods, 500 MiB of JARs.
        let s = suggestion(Some(LoaderType::NeoForge), 400, 500, Some(32768));
        // 2048 + 400*20 + 500/2 = 10298 -> 10496 (256-rounded).
        assert_eq!(s.max_mb, 10496);
        assert!(s.reason.contains("400 mods"));
    }

    #[test]
    fn suggestion_is_capped_at_75_percent_of_ram() {
        // 8 GiB of RAM: cap is 6144 MiB.
        let s = suggestion(Some(LoaderType::Forge), 400, 500, Some(8192));
        assert_eq!(s.max_mb, 6144);
        assert!(s.capped_by_ram);
        assert!(s.reason.contains("75% da RAM total"));
    }

    #[test]
    fn suggestion_never_goes_below_512() {
        let s = suggestion(None, 0, 0, Some(1024));
        // 75% of 1 GiB is 768; the raw 1024 is capped to 768.
        assert_eq!(s.max_mb, 768);
        assert_eq!(s.min_mb, 512);
    }

    #[test]
    fn unknown_ram_uses_the_conservative_cap() {
        let s = suggestion(Some(LoaderType::Forge), 400, 500, None);
        assert_eq!(s.max_mb, UNKNOWN_RAM_CAP_MB);
        assert!(s.capped_by_ram);
        assert!(s.reason.contains("não detectada"));
    }

    #[test]
    fn measurement_over_90_percent_suggests_more() {
        let m = derive_measurement(3800, 4096, Utc::now(), false, Some(32768));
        assert_eq!(m.verdict, MemoryVerdict::Increase);
        // 3800 * 1.25 = 4750 -> 4864 (256-rounded).
        assert_eq!(m.suggested_max_mb, 4864);
        assert!(m.reason.contains("92%"));
    }

    #[test]
    fn measurement_under_50_percent_suggests_less() {
        let m = derive_measurement(1200, 8192, Utc::now(), false, Some(32768));
        assert_eq!(m.verdict, MemoryVerdict::Decrease);
        // 1200 * 1.5 = 1800 -> 2048 (256-rounded).
        assert_eq!(m.suggested_max_mb, 2048);
        assert!(m.reason.contains("14%"));
    }

    #[test]
    fn measurement_between_50_and_90_is_adequate() {
        let m = derive_measurement(2200, 4096, Utc::now(), false, Some(32768));
        assert_eq!(m.verdict, MemoryVerdict::Adequate);
        assert_eq!(m.suggested_max_mb, 4096);
        assert!(m.reason.contains("53%"));
    }

    #[test]
    fn partial_measurement_says_so_in_the_reason() {
        let m = derive_measurement(2200, 4096, Utc::now(), true, Some(32768));
        assert!(m.partial);
        assert!(m.reason.contains("parcial"));
    }

    #[test]
    fn count_mods_counts_only_jars() {
        let dir = std::env::temp_dir().join(format!("stratus-mods-count-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        std::fs::write(dir.join("mods").join("a.jar"), vec![0u8; 1024]).unwrap();
        std::fs::write(dir.join("mods").join("b.JAR"), vec![0u8; 2048]).unwrap();
        std::fs::write(dir.join("mods").join("c.jar.disabled"), vec![0u8; 4096]).unwrap();
        std::fs::write(dir.join("mods").join("notes.txt"), b"hi").unwrap();
        std::fs::create_dir_all(dir.join("mods").join("subdir.jar")).unwrap();
        let (count, bytes) = count_mods(&dir.join("mods"));
        assert_eq!(count, 2);
        assert_eq!(bytes, 3072);
        let (missing_count, missing_bytes) = count_mods(&dir.join("nope"));
        assert_eq!((missing_count, missing_bytes), (0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn total_system_memory_is_sane_when_readable() {
        // This machine has RAM; a CI runner without any would
        // return None instead of 0 — both are honest.
        if let Some(total) = total_system_memory_mb() {
            assert!(total >= 256);
        }
    }
}
