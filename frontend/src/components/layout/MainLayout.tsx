import type { ReactNode } from "react";
import type { AccountDto, InstanceDto, JobDto, Page } from "../../types";
import { Header } from "./Header";
import { Sidebar } from "./Sidebar";
import { DownloadBar } from "../downloads/DownloadBar";
import { DetailsPanel } from "../instances/DetailsPanel";

export function MainLayout({
  page,
  onNavigate,
  query,
  onQueryChange,
  onOpenPalette,
  activeJobCount,
  jobs,
  onJobsChanged,
  currentInstance,
  selectedInstance,
  onInstanceChanged,
  onCloseDetails,
  theme,
  onToggleTheme,
  account,
  children,
}: {
  page: Page;
  onNavigate: (page: Page) => void;
  query: string;
  onQueryChange: (value: string) => void;
  /** Clicar no campo de busca do cabeçalho abre a paleta. */
  onOpenPalette: () => void;
  activeJobCount: number;
  jobs: JobDto[];
  onJobsChanged: () => void;
  currentInstance: InstanceDto | null;
  selectedInstance: InstanceDto | null;
  onInstanceChanged: () => void;
  onCloseDetails: () => void;
  theme: "dark" | "light";
  onToggleTheme: () => void;
  /** Default Microsoft account, if any. */
  account?: AccountDto | null;
  children: ReactNode;
}) {
  const showDetails = page === "library" && selectedInstance !== null;
  const runningInstanceId =
    jobs.find(
      (j) =>
        j.job_type === "launch" &&
        (j.state === "queued" || j.state === "running") &&
        j.instance_id,
    )?.instance_id ?? null;
  return (
    <div className="layout" onContextMenu={(event) => event.preventDefault()}>
      <Sidebar
        page={page}
        onNavigate={onNavigate}
        activeJobCount={activeJobCount}
        currentInstance={currentInstance}
        runningInstanceId={runningInstanceId}
        theme={theme}
        onToggleTheme={onToggleTheme}
      />
      <div className="main">
        <Header
          query={query}
          onQueryChange={onQueryChange}
          onOpenPalette={onOpenPalette}
          account={account}
        />
        <main className="content">{children}</main>
        <DownloadBar jobs={jobs} onChanged={onJobsChanged} />
      </div>
      {showDetails && selectedInstance && (
        <DetailsPanel
          instance={selectedInstance}
          jobs={jobs}
          onChanged={onInstanceChanged}
          onClose={onCloseDetails}
        />
      )}
    </div>
  );
}
