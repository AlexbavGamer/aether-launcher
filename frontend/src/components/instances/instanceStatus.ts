/**
 * Install status as shown on instance cards and list rows. The
 * label and the `.badge` class come from the backend
 * `install_status` — nothing here is invented.
 */
export function installStatusLabel(status: string): {
  label: string;
  /** `success` | `warning` | `error` | "" (default badge). */
  badge: string;
} {
  switch (status) {
    case "installed":
      return { label: "Instalada", badge: "success" };
    case "installing":
      return { label: "Instalando…", badge: "warning" };
    case "failed":
      return { label: "Falha na instalação", badge: "error" };
    default:
      return { label: "Não instalada", badge: "" };
  }
}

/** "512 MB" or "4 GB", for memory values in MB. */
export function formatMemoryMb(mb: number): string {
  if (mb >= 1024) return `${Math.round(mb / 1024)} GB`;
  return `${mb} MB`;
}
