import {
  Box,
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
import { useTranslation } from "../../i18n";

const NAV: { id: Page; label: string; icon: typeof Library }[] = [
  { id: "library", label: "sidebar.nav_library", icon: Library },
  { id: "modpacks", label: "sidebar.nav_modpacks", icon: Package },
  { id: "mods", label: "sidebar.nav_mods", icon: Gem },
  { id: "downloads", label: "sidebar.nav_downloads", icon: Download },
  { id: "accounts", label: "sidebar.nav_accounts", icon: User },
  { id: "logs", label: "sidebar.nav_logs", icon: ScrollText },
  { id: "settings", label: "sidebar.nav_settings", icon: Settings },
  { id: "about", label: "sidebar.nav_about", icon: Info },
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
  const { t } = useTranslation();
  return (
    <aside className="sidebar" aria-label={t("sidebar.nav_label")}>
      <div className="logo">
        <span className="logo-mark" aria-hidden="true">
          <Box size={22} />
        </span>
        <div className="logo-text">
          <strong>Stratus Launcher</strong>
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
            <Icon size={18} />
            {t(label)}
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
              <span className="current-instance-icon">
                <Box size={20} />
              </span>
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
                    ? t("sidebar.status_running")
                    : currentInstance.install_status === "installed"
                      ? t("sidebar.status_installed")
                      : currentInstance.install_status === "installing"
                        ? t("sidebar.status_installing")
                        : currentInstance.install_status === "failed"
                          ? t("sidebar.status_failed")
                          : t("sidebar.status_not_installed")}
                </span>
              </div>
            </>
          ) : (
            <div>
              <strong>{t("sidebar.no_instance")}</strong>
              <span>{t("sidebar.no_instance_hint")}</span>
            </div>
          )}
        </div>
        <div className="theme-toggle">
          <span>{t("sidebar.theme")}</span>
          <div className="theme-switch" role="group" aria-label={t("sidebar.theme")}>
            <button
              type="button"
              className={theme === "dark" ? "active" : ""}
              aria-label={t("sidebar.theme_dark")}
              aria-pressed={theme === "dark"}
              onClick={() => theme !== "dark" && onToggleTheme()}
            >
              <Moon size={15} />
            </button>
            <button
              type="button"
              className={theme === "light" ? "active" : ""}
              aria-label={t("sidebar.theme_light")}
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
