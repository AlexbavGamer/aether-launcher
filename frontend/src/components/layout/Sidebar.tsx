import {
  Download,
  Gem,
  Info,
  Library,
  Moon,
  Package,
  ScrollText,
  Settings,
  Sun,
  User,
} from "lucide-react";
import type { InstanceDto, Page } from "../../types";
import { APP_VERSION } from "../../version";
import { InstanceIcon } from "../instances/InstanceIcon";

const NAV: { id: Page; label: string; icon: typeof Library }[] = [
  { id: "library", label: "Biblioteca", icon: Library },
  { id: "modpacks", label: "Modpacks", icon: Package },
  { id: "mods", label: "Mods", icon: Gem },
  { id: "downloads", label: "Downloads", icon: Download },
  { id: "accounts", label: "Contas", icon: User },
  { id: "logs", label: "Logs", icon: ScrollText },
  { id: "settings", label: "Configurações", icon: Settings },
  { id: "about", label: "Sobre", icon: Info },
];

export function Sidebar({
  page,
  onNavigate,
  activeJobCount,
  currentInstance,
  runningInstanceId,
  theme,
  onToggleTheme,
}: {
  page: Page;
  onNavigate: (page: Page) => void;
  activeJobCount: number;
  currentInstance: InstanceDto | null;
  runningInstanceId: string | null;
  theme: "dark" | "light";
  onToggleTheme: () => void;
}) {
  return (
    <aside className="sidebar" aria-label="Navegação principal">
      <div className="logo">
        <span className="logo-mark" aria-hidden="true">
          <Gem size={22} />
        </span>
        <div className="logo-text">
          <strong>
            Aether
            <br />
            Launcher
          </strong>
          <span>v{APP_VERSION}</span>
        </div>
      </div>
      <nav className="nav">
        {NAV.map(({ id, label, icon: Icon }) => (
          <button
            key={id}
            type="button"
            className={`nav-item${page === id ? " selected" : ""}`}
            aria-current={page === id ? "page" : undefined}
            onClick={() => onNavigate(id)}
          >
            <Icon size={20} />
            {label}
            {id === "downloads" && activeJobCount > 0 && (
              <span className="nav-badge">{activeJobCount}</span>
            )}
          </button>
        ))}
      </nav>
      <div className="sidebar-bottom">
        <div className="current-instance">
          {currentInstance ? (
            <>
              <InstanceIcon instance={currentInstance} size={20} />
              <div>
                <strong>{currentInstance.name}</strong>
                <span>
                  <span
                    className={`status-dot${
                      currentInstance.id === runningInstanceId
                        ? ""
                        : currentInstance.install_status === "installed"
                          ? ""
                          : currentInstance.install_status === "installing"
                            ? " warning"
                            : currentInstance.install_status === "failed"
                              ? " error"
                              : " grey"
                    }`}
                  />
                  {currentInstance.id === runningInstanceId
                    ? "Rodando"
                    : currentInstance.install_status === "installed"
                      ? "Instalada"
                      : currentInstance.install_status === "installing"
                        ? "Instalando…"
                        : currentInstance.install_status === "failed"
                          ? "Falha na instalação"
                          : "Não instalada"}
                </span>
              </div>
            </>
          ) : (
            <div>
              <strong>Nenhuma instância</strong>
              <span>Crie a primeira na Biblioteca.</span>
            </div>
          )}
        </div>
        <div className="theme-toggle">
          <span>Tema</span>
          <div className="theme-switch" role="group" aria-label="Tema">
            <button
              type="button"
              className={theme === "dark" ? "active" : ""}
              aria-label="Tema escuro"
              aria-pressed={theme === "dark"}
              onClick={() => theme !== "dark" && onToggleTheme()}
            >
              <Moon size={15} />
            </button>
            <button
              type="button"
              className={theme === "light" ? "active" : ""}
              aria-label="Tema claro"
              aria-pressed={theme === "light"}
              onClick={() => theme !== "light" && onToggleTheme()}
            >
              <Sun size={15} />
            </button>
          </div>
        </div>
      </div>
    </aside>
  );
}
