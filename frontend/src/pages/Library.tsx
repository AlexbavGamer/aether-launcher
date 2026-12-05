import { useEffect, useMemo, useState } from "react";
import { ArrowRight, Box, Plus, Star } from "lucide-react";
import { useGameVersions } from "../hooks/useGameVersions";
import { useInstances } from "../hooks/useInstances";
import { api, invokeErrorMessage } from "../services/tauri";
import type {
  CreateInstanceRequest,
  InstanceDto,
  JobDto,
  LoaderVersionDto,
  ModpackSummaryDto,
  Page,
} from "../types";
import { Button } from "../components/common/Button";
import { Modal } from "../components/common/Modal";
import { PackIcon } from "../components/common/PackIcon";
import { Hero } from "../components/layout/Hero";
import { InstanceGrid } from "../components/instances/InstanceGrid";

/**
 * Biblioteca — the mockup's home screen: hero, "Minhas Instâncias"
 * (real data only), "Modpacks em Destaque" (real Modrinth data,
 * Fase 6). The header search filters instances by name/version/loader.
 * Selection is owned by App so the right details panel can show it.
 */
export function Library({
  query,
  selected,
  onSelect,
  onNavigate,
  jobs,
}: {
  query: string;
  selected: InstanceDto | null;
  onSelect: (instance: InstanceDto | null) => void;
  onNavigate: (page: Page) => void;
  jobs: JobDto[];
}) {
  const { instances, status, error, refresh } = useInstances();
  const {
    releases,
    snapshots,
    latestRelease,
    status: versionsStatus,
    error: versionsError,
    refresh: refreshVersions,
  } = useGameVersions();
  const [versionFilter, setVersionFilter] = useState("all");
  const [loaderFilter, setLoaderFilter] = useState("all");
  const [showCreate, setShowCreate] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [playError, setPlayError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // Real loader versions from the loader's official API, for the
  // selected game version (Phase 5). No hardcoded versions.
  const [loaderVersions, setLoaderVersions] = useState<LoaderVersionDto[]>([]);
  const [loaderVersionsStatus, setLoaderVersionsStatus] = useState<
    "idle" | "loading" | "ready" | "error"
  >("idle");
  const [loaderVersionsError, setLoaderVersionsError] = useState<string | null>(null);
  const [form, setForm] = useState<CreateInstanceRequest>({
    name: "",
    game_version: "1.21.1",
    loader_type: null,
    loader_version: null,
    memory_min_mb: 512,
    memory_max_mb: 4096,
  });

  // "Modpacks em Destaque" (Fase 6): the most downloaded
  // Modrinth modpacks, from the real API — no sample data.
  const [featured, setFeatured] = useState<ModpackSummaryDto[]>([]);
  const [featuredStatus, setFeaturedStatus] = useState<
    "loading" | "ready" | "error" | "empty"
  >("loading");

  useEffect(() => {
    let cancelled = false;
    api
      .searchModpacks("modrinth", { query: "", limit: 6 })
      .then((data) => {
        if (cancelled) return;
        setFeatured(data);
        setFeaturedStatus(data.length === 0 ? "empty" : "ready");
      })
      .catch(() => {
        if (!cancelled) setFeaturedStatus("error");
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // The version list comes from the real Mojang manifest. Once it
  // loads, default to the latest release unless the current choice
  // is a real version from the list.
  useEffect(() => {
    if (versionsStatus !== "ready") return;
    const ids = new Set([...releases, ...snapshots].map((v) => v.id));
    if (!ids.has(form.game_version) && latestRelease) {
      setForm((f) => ({ ...f, game_version: latestRelease }));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [versionsStatus, latestRelease]);

  const versions = useMemo(
    () => Array.from(new Set(instances.map((i) => i.game_version))).sort(),
    [instances],
  );
  const loaders = useMemo(
    () => Array.from(new Set(instances.map((i) => i.loader_label))).sort(),
    [instances],
  );

  const filtered = instances.filter((i) => {
    const q = query.trim().toLowerCase();
    if (
      q &&
      !`${i.name} ${i.game_version} ${i.loader_label}`
        .toLowerCase()
        .includes(q)
    ) {
      return false;
    }
    if (versionFilter !== "all" && i.game_version !== versionFilter) return false;
    if (loaderFilter !== "all" && i.loader_label !== loaderFilter) return false;
    return true;
  });

  async function handleCreate() {
    setBusy(true);
    setFormError(null);
    try {
      const created = await api.createInstance({
        ...form,
        loader_type: form.loader_type || null,
        loader_version: form.loader_version || null,
      });
      setShowCreate(false);
      setForm({
        name: "",
        game_version: "1.21.1",
        loader_type: null,
        loader_version: null,
        memory_min_mb: 512,
        memory_max_mb: 4096,
      });
      await refresh();
      onSelect(created);
    } catch (err) {
      setFormError(invokeErrorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  const loaderKind = form.loader_type ?? "";

  // Loader versions for the selected loader + game version, from
  // the loader's official API. Defaults to the recommended
  // build, else the newest stable, else the newest — unless the
  // current choice is still valid.
  useEffect(() => {
    if (!loaderKind || versionsStatus !== "ready") {
      setLoaderVersions([]);
      setLoaderVersionsStatus("idle");
      setLoaderVersionsError(null);
      return;
    }
    let cancelled = false;
    setLoaderVersionsStatus("loading");
    setLoaderVersionsError(null);
    void api
      .getLoaderVersions(loaderKind, form.game_version)
      .then((data) => {
        if (cancelled) return;
        setLoaderVersions(data);
        setLoaderVersionsStatus("ready");
        setForm((f) => {
          if (
            f.loader_version &&
            data.some((v) => v.version === f.loader_version)
          ) {
            return f;
          }
          const pick =
            data.find((v) => v.recommended) ??
            data.find((v) => v.stable) ??
            data[0];
          return { ...f, loader_version: pick ? pick.version : "" };
        });
      })
      .catch((err) => {
        if (cancelled) return;
        setLoaderVersions([]);
        setLoaderVersionsStatus("error");
        setLoaderVersionsError(invokeErrorMessage(err));
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loaderKind, form.game_version, versionsStatus]);

  function refreshLoaderVersions() {
    setLoaderVersionsStatus("loading");
    setLoaderVersionsError(null);
    void api
      .getLoaderVersions(loaderKind, form.game_version)
      .then((data) => {
        setLoaderVersions(data);
        setLoaderVersionsStatus("ready");
        setForm((f) => {
          if (
            f.loader_version &&
            data.some((v) => v.version === f.loader_version)
          ) {
            return f;
          }
          const pick =
            data.find((v) => v.recommended) ??
            data.find((v) => v.stable) ??
            data[0];
          return { ...f, loader_version: pick ? pick.version : "" };
        });
      })
      .catch((err) => {
        setLoaderVersions([]);
        setLoaderVersionsStatus("error");
        setLoaderVersionsError(invokeErrorMessage(err));
      });
  }

  // Instances with a running Launch job (the game is playing).
  const runningIds = useMemo(
    () =>
      new Set(
        jobs
          .filter(
            (j) =>
              j.job_type === "launch" &&
              (j.state === "queued" || j.state === "running") &&
              j.instance_id,
          )
          .map((j) => j.instance_id as string),
      ),
    [jobs],
  );

  async function handlePlay(instance: InstanceDto) {
    setPlayError(null);
    try {
      await api.launchInstance(instance.id);
      onSelect(instance);
    } catch (err) {
      setPlayError(invokeErrorMessage(err));
    }
  }

  return (
    <div>
      <Hero />

      <section className="section" aria-label="Minhas Instâncias">
        <div className="section-head">
          <h2>
            <Box size={20} /> Minhas Instâncias
          </h2>
          <button
            type="button"
            className="link-button"
            onClick={() => {
              setVersionFilter("all");
              setLoaderFilter("all");
            }}
          >
            Ver todas <ArrowRight size={15} />
          </button>
        </div>

        <div className="toolbar" style={{ marginTop: 0 }}>
          <select
            value={versionFilter}
            onChange={(e) => setVersionFilter(e.target.value)}
            aria-label="Filtrar por versão"
          >
            <option value="all">Todas as versões</option>
            {versions.map((v) => (
              <option key={v} value={v}>
                {v}
              </option>
            ))}
          </select>
          <select
            value={loaderFilter}
            onChange={(e) => setLoaderFilter(e.target.value)}
            aria-label="Filtrar por loader"
          >
            <option value="all">Todos os loaders</option>
            {loaders.map((l) => (
              <option key={l} value={l}>
                {l}
              </option>
            ))}
          </select>
          <Button variant="primary" onClick={() => setShowCreate(true)}>
            <Plus size={16} /> Create Instance
          </Button>
        </div>

        {status === "loading" && (
          <div className="card state-box">Carregando instâncias…</div>
        )}
        {status === "error" && (
          <div className="card state-box error">
            Não foi possível carregar as instâncias: {error}
            <div className="toolbar" style={{ justifyContent: "center" }}>
              <Button onClick={refresh}>Tentar novamente</Button>
            </div>
          </div>
        )}
        {status === "empty" && (
          <div className="card state-box">
            Nenhuma instância ainda. Crie a primeira com o botão acima
            e depois instale o jogo Vanilla no painel de detalhes da
            instância.
          </div>
        )}
        {status === "ready" && filtered.length === 0 && (
          <div className="card state-box">
            Nenhuma instância corresponde à busca ou aos filtros.
          </div>
        )}
        {playError && (
          <div className="card state-box error">Não foi possível iniciar o jogo: {playError}</div>
        )}
        {filtered.length > 0 && (
          <InstanceGrid
            instances={filtered}
            selectedId={selected?.id ?? null}
            runningIds={runningIds}
            onSelect={(i) => onSelect(i)}
            onOpenMenu={(i) => onSelect(i)}
            onPlay={(i) => void handlePlay(i)}
          />
        )}
      </section>

      <section className="section" aria-label="Modpacks em Destaque">
        <div className="section-head">
          <h2>
            <Star size={20} /> Modpacks em Destaque
          </h2>
          <button
            type="button"
            className="link-button"
            onClick={() => onNavigate("modpacks")}
          >
            Ver mais <ArrowRight size={15} />
          </button>
        </div>
        {featuredStatus === "loading" && (
          <div className="card state-box">Buscando modpacks em destaque…</div>
        )}
        {featuredStatus === "error" && (
          <div className="card state-box">
            Não foi possível carregar os modpacks em destaque agora — tente na página
            Modpacks.
          </div>
        )}
        {featuredStatus === "empty" && (
          <div className="card state-box">Nenhum modpack em destaque no momento.</div>
        )}
        {featuredStatus === "ready" && (
          <div className="featured-grid">
            {featured.map((pack) => (
              <button
                key={`${pack.provider}:${pack.project_id}`}
                type="button"
                className="card featured-card"
                onClick={() => onNavigate("modpacks")}
              >
                <div className="featured-cover">
                  <PackIcon iconUrl={pack.icon_url} name={pack.name} size={64} />
                </div>
                <div className="featured-body">
                  <h3>{pack.name}</h3>
                  <p>
                    Modpack
                    {pack.game_versions.length > 0 &&
                      ` • ${pack.game_versions[0]}`}
                    {pack.downloads != null &&
                      ` • ${pack.downloads.toLocaleString("pt-BR")} downloads`}
                  </p>
                </div>
              </button>
            ))}
          </div>
        )}
      </section>

      {showCreate && (
        <Modal title="Create Instance" onClose={() => setShowCreate(false)}>
          <div className="form-field">
            <label htmlFor="create-name">Nome</label>
            <input
              id="create-name"
              value={form.name}
              onChange={(e) => setForm({ ...form, name: e.target.value })}
              placeholder="Ex.: Vanilla 1.21.1"
            />
          </div>
          <div className="form-field">
            <label htmlFor="create-version">Versão do Minecraft</label>
            <select
              id="create-version"
              value={form.game_version}
              disabled={versionsStatus !== "ready"}
              onChange={(e) => setForm({ ...form, game_version: e.target.value })}
            >
              {versionsStatus === "loading" && (
                <option value={form.game_version}>
                  Carregando versões…
                </option>
              )}
              {versionsStatus === "ready" && (
                <>
                  <optgroup label="Releases">
                    {releases.map((v) => (
                      <option key={v.id} value={v.id}>
                        {v.id}
                      </option>
                    ))}
                  </optgroup>
                  <optgroup label="Snapshots">
                    {snapshots.map((v) => (
                      <option key={v.id} value={v.id}>
                        {v.id}
                      </option>
                    ))}
                  </optgroup>
                </>
              )}
            </select>
            {versionsStatus === "error" && (
              <p style={{ color: "var(--error)" }}>
                Não foi possível carregar as versões do Minecraft:{" "}
                {versionsError}{" "}
                <button
                  type="button"
                  className="link-button"
                  onClick={() => void refreshVersions()}
                >
                  Tentar novamente
                </button>
              </p>
            )}
            <p style={{ fontSize: 12 }}>
              Versões reais do manifesto oficial da Mojang — releases e
              snapshots.
            </p>
          </div>
          <div className="form-row">
            <div className="form-field">
              <label htmlFor="create-loader">Loader</label>
              <select
                id="create-loader"
                value={loaderKind}
                onChange={(e) => {
                  setLoaderVersions([]);
                  setLoaderVersionsStatus("idle");
                  setForm({
                    ...form,
                    loader_type: e.target.value || null,
                    loader_version: e.target.value ? "" : null,
                  });
                }}
              >
                <option value="">Vanilla</option>
                <option value="fabric">Fabric</option>
                <option value="quilt">Quilt</option>
                <option value="forge">Forge</option>
                <option value="neoforge">NeoForge</option>
              </select>
            </div>
            <div className="form-field">
              <label htmlFor="create-loader-version">Versão do loader</label>
              <select
                id="create-loader-version"
                value={form.loader_version ?? ""}
                disabled={!loaderKind || loaderVersionsStatus === "loading"}
                onChange={(e) =>
                  setForm({ ...form, loader_version: e.target.value })
                }
              >
                {!loaderKind && <option value="">—</option>}
                {loaderKind && loaderVersionsStatus === "loading" && (
                  <option value="">Carregando versões…</option>
                )}
                {loaderKind && loaderVersionsStatus === "error" && (
                  <option value="">Falha ao carregar</option>
                )}
                {loaderKind &&
                  loaderVersionsStatus === "ready" &&
                  loaderVersions.length === 0 && (
                    <option value="">
                      Sem versões para o Minecraft {form.game_version}
                    </option>
                  )}
                {loaderVersions.map((v) => (
                  <option key={v.version} value={v.version}>
                    {v.version}
                    {v.recommended ? " (recomendada)" : ""}
                    {!v.stable ? " (instável)" : ""}
                  </option>
                ))}
              </select>
              {loaderKind && loaderVersionsStatus === "error" && (
                <p style={{ color: "var(--error)" }}>
                  Não foi possível carregar as versões do loader:{" "}
                  {loaderVersionsError}{" "}
                  <button
                    type="button"
                    className="link-button"
                    onClick={() => void refreshLoaderVersions()}
                  >
                    Tentar novamente
                  </button>
                </p>
              )}
              {loaderKind && loaderVersionsStatus === "ready" && (
                <p style={{ fontSize: 12 }}>
                  {loaderKind === "forge" || loaderKind === "neoforge"
                    ? "Forge e NeoForge são instalados pelo Aether a partir dos dados prontos do Prism Meta (bibliotecas do Maven oficial, validadas por hash) — nenhum instalador oficial é executado."
                    : "Versões reais da API oficial do loader."}
                </p>
              )}
            </div>
          </div>
          <div className="form-row">
            <div className="form-field">
              <label htmlFor="create-min">Memória mínima (MB)</label>
              <input
                id="create-min"
                type="number"
                value={form.memory_min_mb ?? 512}
                onChange={(e) =>
                  setForm({ ...form, memory_min_mb: Number(e.target.value) })
                }
              />
            </div>
            <div className="form-field">
              <label htmlFor="create-max">Memória máxima (MB)</label>
              <input
                id="create-max"
                type="number"
                value={form.memory_max_mb ?? 4096}
                onChange={(e) =>
                  setForm({ ...form, memory_max_mb: Number(e.target.value) })
                }
              />
            </div>
          </div>
          {formError && <p style={{ color: "var(--error)" }}>{formError}</p>}
          <p>
            Criar a instância só prepara o registro e o diretório.
            Depois, instale o jogo no painel de detalhes da
            instância e, se escolheu um loader, instale o loader em
            seguida.
          </p>
          <div className="modal-actions">
            <Button onClick={() => setShowCreate(false)}>Cancelar</Button>
            <Button
              variant="primary"
              onClick={handleCreate}
              disabled={
                busy ||
                !form.name.trim() ||
                versionsStatus !== "ready" ||
                (loaderKind !== "" &&
                  (!form.loader_version ||
                    loaderVersionsStatus !== "ready"))
              }
              title={
                versionsStatus !== "ready"
                  ? "Aguarde as versões do Minecraft carregarem"
                  : loaderKind !== "" && loaderVersionsStatus !== "ready"
                    ? "Aguarde as versões do loader carregarem"
                    : undefined
              }
            >
              Criar instância
            </Button>
          </div>
        </Modal>
      )}
    </div>
  );
}
