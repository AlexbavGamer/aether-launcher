import { useState } from "react";
import { ExternalLink } from "lucide-react";
import { api, invokeErrorMessage } from "../../services/tauri";
import { useTranslation } from "../../i18n";
import { Button } from "./Button";

/**
 * Fallback para um mod cuja versão não tem URL de download
 * direto (o autor bloqueou a distribuição no CurseForge): em
 * vez de falhar, mostra como baixar o arquivo pelo navegador
 * — a página do arquivo no CurseForge — e deixa o usuário
 * adicionar o JAR manualmente à instância depois. Usado pelo
 * modal de mods da página de Mods e pelo modal de mods da
 * busca global (Ctrl+K).
 */
export function BlockedDownloadFallback({ url }: { url: string }) {
  const { t } = useTranslation();
  const [browserError, setBrowserError] = useState<string | null>(null);
  const [opening, setOpening] = useState(false);

  async function handleOpen() {
    setOpening(true);
    setBrowserError(null);
    try {
      await api.openUrl(url);
    } catch (err) {
      setBrowserError(invokeErrorMessage(err));
    } finally {
      setOpening(false);
    }
  }

  return (
    <div className="card state-box">
      <p>{t("mods.download_blocked_note")}</p>
      <div className="modal-actions">
        <Button variant="primary" disabled={opening} onClick={() => void handleOpen()}>
          <ExternalLink size={15} />{" "}
          {opening ? t("mods.opening_browser") : t("mods.download_in_browser")}
        </Button>
      </div>
      {browserError && (
        <div className="card state-box error" role="alert">
          {t("mods.open_browser_error", { error: browserError })}
        </div>
      )}
    </div>
  );
}
