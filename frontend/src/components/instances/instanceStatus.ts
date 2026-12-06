/**
 * Install status as shown on instance cards and list rows. The
 * label and the `.badge` class come from the backend
 * `install_status` — nothing here is invented.
 *
 * Uses the module-level `t`: callers render through components
 * that subscribe to language changes, so the label is re-read
 * on every render.
 */
import { t } from "../../i18n";

export function installStatusLabel(status: string): {
  label: string;
  /** `success` | `warning` | `error` | "" (default badge). */
  badge: string;
} {
  switch (status) {
    case "installed":
      return { label: t("instances.status_installed"), badge: "success" };
    case "installing":
      return { label: t("instances.status_installing"), badge: "warning" };
    case "failed":
      return { label: t("instances.status_failed"), badge: "error" };
    default:
      return { label: t("instances.status_not_installed"), badge: "" };
  }
}

/** "512 MB" or "4 GB", for memory values in MB. */
export function formatMemoryMb(mb: number): string {
  if (mb >= 1024) return `${Math.round(mb / 1024)} GB`;
  return `${mb} MB`;
}
