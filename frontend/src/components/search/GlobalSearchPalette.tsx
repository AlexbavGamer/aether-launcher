import { useEffect, useMemo, useRef, useState } from "react";
import { Search } from "lucide-react";
import { api, invokeErrorMessage } from "../../services/tauri";
import type {
  InstanceDto,
  ModpackSummaryDto,
  ProviderStatusDto,
} from "../../types";
import { ModpackDetailModal } from "./ModpackDetailModal";
import { ModDetailModal } from "./ModDetailModal";
import {
  PROVIDER_LABELS,
  PROVIDER_ORDER,
} from "../common/providers";
import type { ModpackProvider } from "../common/providers";
import { useTranslation } from "../../i18n";
import {
  filterInstances,
  flattenPaletteItems,
  moveActive,
} from "./paletteLogic";
import type { PaletteItem } from "./paletteLogic";

/** Results per provider in one search round. */
type ProviderState = "idle" | "loading" | "ready" | "error" | "empty";

/** How many results each provider contributes to the palette. */
const RESULTS_PER_PROVIDER = 8;
/** How many mods each provider contributes (smaller: the mod
 * section comes after the modpacks). */
const RESULTS_PER_MOD_PROVIDER = 5;
/** Mods only exist on Modrinth and CurseForge. */
const MOD_PROVIDERS: ModpackProvider[] = ["modrinth", "curseforge"];
/** How many local instances the palette lists at most. */
const MAX_INSTANCES = 8;
/** Debounce for the provider searches (typing). */
const SEARCH_DEBOUNCE_MS = 300;

/**
 * Global search palette (Ctrl+K): one place to find local
 * instances, modpacks on all five providers and mods on
 * Modrinth/CurseForge. Instances are filtered locally (same
 * rule as the Library list); modpacks and mods are searched in
 * parallel, one call per provider, and a provider that fails
 * only fails its own group — the others keep working.
 * Selecting a modpack opens the same detail modal as the
 * Modpacks page (same install flow, no second copy of it);
 * selecting a mod opens the mod detail modal (same install
 * flow as the Mods page, with the browser-download fallback
 * for CurseForge files the author blocked). Selecting an
 * instance navigates to it in the Library.
 *
 * The header search (`#global-search`) opens this palette
 * when clicked or focused, instead of filtering instances
 * in the Library; Ctrl+K opens it too.
 */
export function GlobalSearchPalette({
  open,
  instances,
  onClose,
  onSelectInstance,
}: {
  open: boolean;
  instances: InstanceDto[];
  onClose: () => void;
  onSelectInstance: (instance: InstanceDto) => void;
}) {
  const { t } = useTranslation();
  const [query, setQuery] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [providerStatus, setProviderStatus] = useState<ProviderStatusDto[]>([]);
  const [results, setResults] = useState<Map<string, ModpackSummaryDto[]>>(
    () => new Map(),
  );
  const [providerState, setProviderState] = useState<Map<string, ProviderState>>(
    () => new Map(),
  );
  const [providerError, setProviderError] = useState<Map<string, string>>(
    () => new Map(),
  );
  // Mods (Modrinth / CurseForge) — same per-provider shape as
  // the modpacks above, searched in the same round.
  const [modResults, setModResults] = useState<Map<string, ModpackSummaryDto[]>>(
    () => new Map(),
  );
  const [modState, setModState] = useState<Map<string, ProviderState>>(
    () => new Map(),
  );
  const [modError, setModError] = useState<Map<string, string>>(
    () => new Map(),
  );
  const [active, setActive] = useState(-1);
  const [detailPack, setDetailPack] = useState<ModpackSummaryDto | null>(null);
  const [detailMod, setDetailMod] = useState<ModpackSummaryDto | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  // Fresh state on every open; provider status (CurseForge
  // configured?) is loaded once per open.
  useEffect(() => {
    if (!open) return;
    setQuery("");
    setDebouncedQuery("");
    setResults(new Map());
    setProviderState(new Map());
    setProviderError(new Map());
    setModResults(new Map());
    setModState(new Map());
    setModError(new Map());
    setActive(-1);
    setDetailPack(null);
    setDetailMod(null);
    let cancelled = false;
    void api
      .getProviderStatus()
      .then((data) => {
        if (!cancelled) setProviderStatus(data);
      })
      .catch(() => {
        if (!cancelled) setProviderStatus([]);
      });
    // Focus the input as soon as the palette paints.
    requestAnimationFrame(() => inputRef.current?.focus());
    return () => {
      cancelled = true;
    };
  }, [open ]);

  // Debounce the typed query before hitting the providers.
  useEffect(() => {
    if (!open) return;
    const timer = window.setTimeout(
      () => setDebouncedQuery(query),
      SEARCH_DEBOUNCE_MS,
    );
    return () => window.clearTimeout(timer);
  }, [query, open]);

  const configured = (kind: ModpackProvider): boolean => {
    const entry = providerStatus.find((s) => s.provider === kind);
    // Unknown status (backend unreachable) is not "configured":
    // the search below will surface the real error.
    return entry?.configured ?? false;
  };

  const notConfiguredReason = (kind: ModpackProvider): string | null => {
    const entry = providerStatus.find((s) => s.provider === kind);
    return entry && !entry.configured ? (entry.reason ?? null) : null;
  };

  // One search round over all providers, in parallel. Each
  // provider resolves or fails on its own; a failure only
  // marks its group. Stale rounds (a newer query already
  // started) are ignored.
  useEffect(() => {
    if (!open) return;
    const q = debouncedQuery.trim();
    if (!q) {
      setResults(new Map());
      setProviderState(new Map());
      setProviderError(new Map());
      return;
    }
    let cancelled = false;
    const nextState = new Map<string, ProviderState>();
    const nextResults = new Map<string, ModpackSummaryDto[]>();
    const nextErrors = new Map<string, string>();
    for (const kind of PROVIDER_ORDER) {
      if (kind === "curseforge" && !configured(kind)) {
        nextState.set(kind, "empty");
        continue;
      }
      nextState.set(kind, "loading");
    }
    setProviderState(new Map(nextState));
    setProviderError(new Map());
    setResults(new Map());
    void Promise.all(
      PROVIDER_ORDER.map(async (kind) => {
        if (kind === "curseforge" && !configured(kind)) return;
        try {
          const data = await api.searchModpacks(kind, {
            query: q,
            limit: RESULTS_PER_PROVIDER,
          });
          if (cancelled) return;
          nextResults.set(kind, data);
          nextState.set(kind, data.length === 0 ? "empty" : "ready");
        } catch (err) {
          if (cancelled) return;
          nextErrors.set(kind, invokeErrorMessage(err));
          nextState.set(kind, "error");
        }
      }),
    ).then(() => {
      if (cancelled) return;
      setResults(new Map(nextResults));
      setProviderState(new Map(nextState));
      setProviderError(new Map(nextErrors));
    });
    return () => {
      cancelled = true;
    };
    // Re-runs when the provider status arrives (a CurseForge
    // that looked unconfigured may actually be configured);
    // `providerStatus` only changes once per open.
  }, [debouncedQuery, open, providerStatus]);

  // Same round, for mods: one `search_mods` call per
  // provider that has mods (Modrinth / CurseForge), no
  // game-version or loader filter — the palette has no
  // instance picked yet; the detail modal narrows the
  // versions to the chosen instance afterwards.
  useEffect(() => {
    if (!open) return;
    const q = debouncedQuery.trim();
    if (!q) {
      setModResults(new Map());
      setModState(new Map());
      setModError(new Map());
      return;
    }
    let cancelled = false;
    const nextState = new Map<string, ProviderState>();
    const nextResults = new Map<string, ModpackSummaryDto[]>();
    const nextErrors = new Map<string, string>();
    for (const kind of MOD_PROVIDERS) {
      if (kind === "curseforge" && !configured(kind)) {
        nextState.set(kind, "empty");
        continue;
      }
      nextState.set(kind, "loading");
    }
    setModState(new Map(nextState));
    setModError(new Map());
    setModResults(new Map());
    void Promise.all(
      MOD_PROVIDERS.map(async (kind) => {
        if (kind === "curseforge" && !configured(kind)) return;
        try {
          const data = await api.searchMods(kind, {
            query: q,
            limit: RESULTS_PER_MOD_PROVIDER,
          });
          if (cancelled) return;
          nextResults.set(kind, data);
          nextState.set(kind, data.length === 0 ? "empty" : "ready");
        } catch (err) {
          if (cancelled) return;
          nextErrors.set(kind, invokeErrorMessage(err));
          nextState.set(kind, "error");
        }
      }),
    ).then(() => {
      if (cancelled) return;
      setModResults(new Map(nextResults));
      setModState(new Map(nextState));
      setModError(new Map(nextErrors));
    });
    return () => {
      cancelled = true;
    };
  }, [debouncedQuery, open, providerStatus]);

  const matchedInstances = useMemo(
    () => filterInstances(instances, query).slice(0, MAX_INSTANCES),
    [instances, query],
  );

  const items: PaletteItem[] = useMemo(
    () =>
      flattenPaletteItems(
        matchedInstances,
        results,
        PROVIDER_ORDER,
        modResults,
        MOD_PROVIDERS,
      ),
    [matchedInstances, results, modResults],
  );

  // Highlight the first result when a round lands; the list
  // is empty (or the query changed) → no highlight.
  useEffect(() => {
    setActive(items.length > 0 ? 0 : -1);
  }, [items.length]); // eslint-disable-line react-hooks/exhaustive-deps

  // Keep the highlighted row visible while navigating.
  useEffect(() => {
    if (active < 0) return;
    listRef.current
      ?.querySelector(`[data-palette-index="${active}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [active]);

  function activate(item: PaletteItem) {
    if (item.kind === "instance") {
      onSelectInstance(item.instance);
      onClose();
      return;
    }
    if (item.kind === "mod") {
      setDetailMod(item.mod);
      return;
    }
    setDetailPack(item.pack);
  }

  function onKeyDown(e: React.KeyboardEvent) {
    if (e.key === "Escape" && detailPack === null) {
      // The detail modal handles its own Escape while open;
      // this only closes the palette itself.
      e.preventDefault();
      onClose();
      return;
    }
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setActive((current) => moveActive(current, 1, items.length));
      return;
    }
    if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((current) => moveActive(current, -1, items.length));
      return;
    }
    if (e.key === "Enter") {
      e.preventDefault();
      const item = items[active];
      if (item) activate(item);
    }
  }

  if (!open) return null;

  const searching = debouncedQuery.trim().length > 0;
  const anyProviderLoading = PROVIDER_ORDER.some(
    (kind) => providerState.get(kind) === "loading",
  );
  const anyModLoading = MOD_PROVIDERS.some(
    (kind) => modState.get(kind) === "loading",
  );
  const allEmpty =
    searching &&
    !anyProviderLoading &&
    !anyModLoading &&
    matchedInstances.length === 0 &&
    PROVIDER_ORDER.every(
      (kind) => providerState.get(kind) !== "ready",
    ) &&
    MOD_PROVIDERS.every((kind) => modState.get(kind) !== "ready");

  return (
    <>
      <div
        className="palette-backdrop"
        onClick={onClose}
        role="presentation"
      >
        <div
          className="palette"
          role="dialog"
          aria-modal="true"
          aria-label={t("search.palette_label")}
          onClick={(e) => e.stopPropagation()}
          onKeyDown={onKeyDown}
        >
          <div className="palette-input-row">
            <Search size={18} />
            <input
              ref={inputRef}
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("search.input_placeholder")}
              aria-label={t("search.input_label")}
            />
            <kbd className="search-kbd" title={t("search.close_hint")}>
              Esc
            </kbd>
          </div>

          <div className="palette-list" ref={listRef} role="listbox">
            <div className="palette-section">{t("search.instances_section")}</div>
            {matchedInstances.length === 0 && (
              <div className="palette-note">
                {query.trim()
                  ? t("search.no_instance_match")
                  : t("search.type_to_search")}
              </div>
            )}
            {matchedInstances.map((instance) => {
              const index = items.findIndex(
                (item) =>
                  item.kind === "instance" &&
                  item.instance.id === instance.id,
              );
              return (
                <button
                  key={instance.id}
                  type="button"
                  role="option"
                  aria-selected={index === active}
                  data-palette-index={index}
                  className={`palette-row${index === active ? " active" : ""}`}
                  onMouseEnter={() => setActive(index)}
                  onClick={() => activate({ kind: "instance", instance })}
                >
                  <span className="palette-row-title">{instance.name}</span>
                  <span className="palette-row-meta">
                    Minecraft {instance.game_version} · {instance.loader_label}
                  </span>
                </button>
              );
            })}

            {PROVIDER_ORDER.map((kind) => {
              const state = providerState.get(kind) ?? "idle";
              const packs = results.get(kind) ?? [];
              const error = providerError.get(kind);
              const blocked =
                kind === "curseforge" && !configured(kind);
              // Hide providers with nothing to show (and no
              // search running) once a query was typed.
              if (!searching) return null;
              if (state === "idle") return null;
              return (
                <div key={kind}>
                  <div className="palette-section">
                    {PROVIDER_LABELS[kind]}
                    {state === "loading" && (
                      <span className="palette-row-meta">
                        {" "}
                        · {t("search.searching")}
                        {kind === "atlauncher" &&
                          ` ${t("search.atlauncher_slow_note")}`}
                      </span>
                    )}
                  </div>
                  {blocked && (
                    <div className="palette-note">
                      {t("modpacks.curseforge_blocked_title")}{" "}
                      {notConfiguredReason(kind) ??
                        t("modpacks.curseforge_needs_key")}{" "}
                      {t("search.curseforge_configure_hint")}
                    </div>
                  )}
                  {!blocked && state === "error" && (
                    <div className="palette-note error">
                      {t("search.search_failed", { error: error ?? "" })}
                    </div>
                  )}
                  {!blocked && state === "empty" && (
                    <div className="palette-note">
                      {t("search.no_modpack_in_provider")}
                    </div>
                  )}
                  {packs.map((pack) => {
                    const index = items.findIndex(
                      (item) =>
                        item.kind === "modpack" &&
                        item.pack.provider === pack.provider &&
                        item.pack.project_id === pack.project_id,
                    );
                    return (
                      <button
                        key={`${pack.provider}:${pack.project_id}`}
                        type="button"
                        role="option"
                        aria-selected={index === active}
                        data-palette-index={index}
                        className={`palette-row${index === active ? " active" : ""}`}
                        onMouseEnter={() => setActive(index)}
                        onClick={() => activate({ kind: "modpack", pack })}
                      >
                        <span className="palette-row-title">{pack.name}</span>
                        <span className="palette-row-meta">
                          {pack.downloads != null &&
                            `${t("common.downloads", { count: pack.downloads.toLocaleString("pt-BR") })} · `}
                          {pack.game_versions.length > 0
                            ? `Minecraft ${pack.game_versions.slice(0, 3).join(", ")}`
                            : (pack.summary ?? t("common.no_description"))}
                        </span>
                      </button>
                    );
                  })}
                </div>
              );
            })}

            {MOD_PROVIDERS.map((kind) => {
              const state = modState.get(kind) ?? "idle";
              const mods = modResults.get(kind) ?? [];
              const error = modError.get(kind);
              const blocked =
                kind === "curseforge" && !configured(kind);
              // Hide providers with nothing to show (and no
              // search running) once a query was typed.
              if (!searching) return null;
              if (state === "idle") return null;
              return (
                <div key={`mod:${kind}`}>
                  <div className="palette-section">
                    {PROVIDER_LABELS[kind]} · {t("search.mods_section")}
                    {state === "loading" && (
                      <span className="palette-row-meta">
                        {" "}
                        · {t("search.searching")}
                      </span>
                    )}
                  </div>
                  {blocked && (
                    <div className="palette-note">
                      {t("modpacks.curseforge_blocked_title")}{" "}
                      {notConfiguredReason(kind) ??
                        t("modpacks.curseforge_needs_key")}{" "}
                      {t("search.curseforge_configure_hint")}
                    </div>
                  )}
                  {!blocked && state === "error" && (
                    <div className="palette-note error">
                      {t("search.search_failed", { error: error ?? "" })}
                    </div>
                  )}
                  {!blocked && state === "empty" && (
                    <div className="palette-note">
                      {t("search.no_mod_in_provider")}
                    </div>
                  )}
                  {mods.map((mod) => {
                    const index = items.findIndex(
                      (item) =>
                        item.kind === "mod" &&
                        item.mod.provider === mod.provider &&
                        item.mod.project_id === mod.project_id,
                    );
                    return (
                      <button
                        key={`mod:${mod.provider}:${mod.project_id}`}
                        type="button"
                        role="option"
                        aria-selected={index === active}
                        data-palette-index={index}
                        className={`palette-row${index === active ? " active" : ""}`}
                        onMouseEnter={() => setActive(index)}
                        onClick={() => activate({ kind: "mod", mod })}
                      >
                        <span className="palette-row-title">{mod.name}</span>
                        <span className="palette-row-meta">
                          {mod.downloads != null &&
                            `${t("common.downloads", { count: mod.downloads.toLocaleString("pt-BR") })} · `}
                          {mod.game_versions.length > 0
                            ? `Minecraft ${mod.game_versions.slice(0, 3).join(", ")}`
                            : (mod.summary ?? t("common.no_description"))}
                        </span>
                      </button>
                    );
                  })}
                </div>
              );
            })}

            {allEmpty && (
              <div className="palette-note">
                {t("search.no_results", { query: debouncedQuery.trim() })}
              </div>
            )}
          </div>

          <div className="palette-footer">
            {t("search.footer_hints")}
          </div>
        </div>
      </div>

      {detailPack && (
        <ModpackDetailModal
          pack={detailPack}
          onClose={() => setDetailPack(null)}
        />
      )}

      {detailMod && (
        <ModDetailModal
          mod={detailMod}
          instances={instances}
          onClose={() => setDetailMod(null)}
        />
      )}
    </>
  );
}
