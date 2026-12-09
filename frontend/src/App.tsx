import { useEffect, useState } from "react";
import { MainLayout } from "./components/layout/MainLayout";
import { GlobalSearchPalette } from "./components/search/GlobalSearchPalette";
import { Library } from "./pages/Library";
import { Modpacks } from "./pages/Modpacks";
import { Mods } from "./pages/Mods";
import { Downloads } from "./pages/Downloads";
import { Accounts } from "./pages/Accounts";
import { Logs } from "./pages/Logs";
import { Settings } from "./pages/Settings";
import { About } from "./pages/About";
import { useInstances } from "./hooks/useInstances";
import { useJobs } from "./hooks/useJobs";
import { checkForUpdates, useUpdater } from "./hooks/useUpdater";
import { Button } from "./components/common/Button";
import { useTranslation } from "./i18n";
import { api } from "./services/tauri";
import type { AccountDto, InstanceDto, Page } from "./types";

type Theme = "dark" | "light";

function initialTheme(): Theme {
  try {
    return window.localStorage.getItem("stratus-theme") === "light"
      ? "light"
      : "dark";
  } catch {
    return "dark";
  }
}

export default function App() {
  const [page, setPage] = useState<Page>("library");
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<InstanceDto | null>(null);
  const [theme, setTheme] = useState<Theme>(initialTheme);
  const { instances, refresh: refreshInstances } = useInstances();
  const { jobs, activeCount, refresh: refreshJobs } = useJobs();
  const [defaultAccount, setDefaultAccount] = useState<AccountDto | null>(null);
  const updater = useUpdater();
  const { t } = useTranslation();

  // Auto-updater: silent check on startup — only an update that
  // is actually found surfaces (as a banner); no update or an
  // error stays invisible. The check is shared with the About
  // page through the hook, so it runs once per session.
  useEffect(() => {
    void checkForUpdates({ silent: true });
  }, []);

  // The header shows the default account's player name (or
  // "Convidado" with no account). Refreshed when leaving the
  // Accounts page, so a newly added account shows up.
  useEffect(() => {
    api
      .getDefaultAccount()
      .then(setDefaultAccount)
      .catch(() => setDefaultAccount(null));
  }, [page]);

  const [paletteOpen, setPaletteOpen] = useState(false);

  // Ctrl+K (ou Cmd+K) abre a paleta de busca global: instâncias
  // locais, modpacks nos cinco provedores e mods no Modrinth e
  // no CurseForge. Clicar (ou focar) no campo de busca do
  // cabeçalho abre a mesma paleta; o campo não filtra mais a
  // Biblioteca ao digitar — a busca acontece dentro da paleta.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setPaletteOpen((open) => !open);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    try {
      window.localStorage.setItem("stratus-theme", theme);
    } catch {
      // Theme preference is best-effort.
    }
  }, [theme]);

  // Settings applies the theme immediately on save (it writes
  // localStorage and fires this event); the sidebar toggle flips
  // the state above, which this effect persists.
  useEffect(() => {
    const onThemeChanged = () => setTheme(initialTheme());
    window.addEventListener("stratus-theme-changed", onThemeChanged);
    return () =>
      window.removeEventListener("stratus-theme-changed", onThemeChanged);
  }, []);

  // Keep the selected instance in sync when the list reloads.
  useEffect(() => {
    if (!selected) return;
    const fresh = instances.find((i) => i.id === selected.id);
    if (!fresh) setSelected(null);
    else if (fresh.updated_at !== selected.updated_at) setSelected(fresh);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [instances]);

  async function handleInstanceChanged() {
    await refreshInstances();
    await refreshJobs();
  }

  return (
    <MainLayout
      page={page}
      onNavigate={(p) => {
        setPage(p);
        if (p !== "library") setSelected(null);
      }}
      query={query}
      onQueryChange={setQuery}
      onOpenPalette={() => setPaletteOpen(true)}
      activeJobCount={activeCount}
      jobs={jobs}
      onJobsChanged={refreshJobs}
      currentInstance={selected ?? instances[0] ?? null}
      selectedInstance={selected}
      onInstanceChanged={handleInstanceChanged}
      onCloseDetails={() => setSelected(null)}
      theme={theme}
      onToggleTheme={() =>
        setTheme((t) => (t === "dark" ? "light" : "dark"))
      }
      account={defaultAccount}
    >
      {page !== "about" &&
        updater.status === "available" &&
        updater.availableVersion && (
          <div
            className="card"
            style={{
              marginBottom: 20,
              display: "flex",
              alignItems: "center",
              gap: 12,
            }}
          >
            <p style={{ flex: 1, margin: 0 }}>
              {t("updater.available", { version: updater.availableVersion })}
            </p>
            <Button variant="primary" size="small" onClick={() => setPage("about")}>
              {t("updater.view")}
            </Button>
            <Button
              variant="default"
              size="small"
              onClick={() => updater.dismissUpdate()}
            >
              {t("updater.dismiss")}
            </Button>
          </div>
        )}
      {page === "library" && (
        <Library
          query={query}
          selected={selected}
          onSelect={setSelected}
          onNavigate={setPage}
          jobs={jobs}
        />
      )}
      {page === "modpacks" && <Modpacks />}
      {page === "mods" && <Mods />}
      {page === "downloads" && <Downloads />}
      {page === "accounts" && <Accounts />}
      {page === "logs" && <Logs />}
      {page === "settings" && <Settings />}
      {page === "about" && <About />}
      <GlobalSearchPalette
        open={paletteOpen}
        instances={instances}
        onClose={() => setPaletteOpen(false)}
        onSelectInstance={(instance) => {
          // Clear the header filter so the chosen instance is
          // visible in the Library list, not just in the
          // details panel.
          setQuery("");
          setPage("library");
          setSelected(instance);
        }}
      />
    </MainLayout>
  );
}
