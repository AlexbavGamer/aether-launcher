import { useCallback, useEffect, useState } from "react";
import { Check, Copy, RefreshCw, Trash2, UserPlus } from "lucide-react";
import { api, invokeErrorMessage } from "../services/tauri";
import { useTranslation } from "../i18n";
import { AccountAvatar } from "../components/common/AccountAvatar";
import type { AccountDto, DeviceCodeStartDto, LoginStartDto } from "../types";

/**
 * Contas (Fase 4, login por OAuth loopback, com
 * device code como alternativa) e contas offline.
 *
 * "Entrar pelo navegador" (primário) abre o login da Microsoft
 * no navegador do sistema; depois do login, a Microsoft devolve
 * o navegador para o endereço local do launcher
 * (`http://localhost:<porta>`) e o launcher completa o login
 * sozinho — não há nada para copiar ou colar.
 *
 * "Entrar com código" (alternativa, para quando o loopback não
 * funciona) mostra um código curto: o usuário digita o código em
 * microsoft.com/link em outro aparelho ou aba, e o launcher
 * completa o login sozinho quando a autorização chega. Não usa
 * redirect URI nem PKCE.
 *
 * "Criar conta offline" pede só um nome de jogador: sem senha,
 * sem token, sem keyring. O UUID é o padrão offline do
 * Minecraft para o nome, e a conta só funciona em singleplayer,
 * LAN e servidores com `online-mode=false`.
 *
 * Nenhum token é exibido ou guardado na UI: o refresh token
 * fica só no keyring do sistema.
 *
 * A 403 from api.minecraftservices.com is shown as
 * "aguardando aprovação": new apps need Microsoft/Mojang approval
 * (https://aka.ms/mce-reviewappid) and that is not a launcher bug.
 */
export function Accounts() {
  const { t } = useTranslation();
  const [accounts, setAccounts] = useState<AccountDto[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [awaitingApproval, setAwaitingApproval] = useState(false);
  const [login, setLogin] = useState<LoginStartDto | null>(null);
  const [deviceCode, setDeviceCode] = useState<DeviceCodeStartDto | null>(null);
  const [codeCopied, setCodeCopied] = useState(false);
  const [loginSuccess, setLoginSuccess] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [offlineName, setOfflineName] = useState("");

  const refresh = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      setAccounts(await api.listAccounts());
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  async function handleBegin() {
    setError(null);
    setAwaitingApproval(false);
    setLoginSuccess(null);
    setBusy("login");
    try {
      const start = await api.beginAccountLogin();
      setLogin(start);
      // Waits for the browser callback (code or error) and runs
      // the whole Microsoft -> Xbox -> XSTS -> Minecraft chain.
      // The call only returns when the login finishes, is
      // cancelled or times out.
      const account = await api.finishAccountLogin();
      setLogin(null);
      setLoginSuccess(t("accounts.login_success", { name: account.minecraft_name }));
      await refresh();
    } catch (err) {
      const message = invokeErrorMessage(err);
      setLogin(null);
      if (message.includes("minecraft_not_approved")) {
        setAwaitingApproval(true);
      } else if (
        message.includes("cancelado") ||
        message.includes("cancelled") ||
        message.includes("LoginCancelled")
      ) {
        // Cancelled by the user: no error box, just back to idle.
      } else {
        setError(message);
      }
    } finally {
      setBusy(null);
    }
  }

  async function handleCancelLogin() {
    try {
      await api.cancelAccountLogin();
    } catch {
      // The waiting `finishAccountLogin` call reports the
      // cancellation itself; a failure here is not shown.
    }
  }

  async function handleBeginDeviceCode() {
    setError(null);
    setAwaitingApproval(false);
    setLoginSuccess(null);
    setCodeCopied(false);
    setBusy("device-code");
    try {
      const start = await api.beginDeviceCodeLogin();
      setDeviceCode(start);
      // Waits for the user to type the code at
      // microsoft.com/link, then runs the whole Microsoft ->
      // Xbox -> XSTS -> Minecraft chain. The call only returns
      // when the login finishes, is cancelled or the code
      // expires (usually 15 minutes).
      const account = await api.finishDeviceCodeLogin();
      setDeviceCode(null);
      setLoginSuccess(t("accounts.login_success", { name: account.minecraft_name }));
      await refresh();
    } catch (err) {
      const message = invokeErrorMessage(err);
      setDeviceCode(null);
      if (message.includes("minecraft_not_approved")) {
        setAwaitingApproval(true);
      } else if (
        message.includes("cancelado") ||
        message.includes("cancelled") ||
        message.includes("LoginCancelled")
      ) {
        // Cancelled by the user: no error box, just back to idle.
      } else {
        setError(message);
      }
    } finally {
      setBusy(null);
    }
  }

  async function handleCancelDeviceCode() {
    try {
      await api.cancelDeviceCodeLogin();
    } catch {
      // The waiting `finishDeviceCodeLogin` call reports the
      // cancellation itself; a failure here is not shown.
    }
  }

  async function handleCopyCode() {
    if (!deviceCode) return;
    try {
      await navigator.clipboard.writeText(deviceCode.user_code);
      setCodeCopied(true);
      window.setTimeout(() => setCodeCopied(false), 2000);
    } catch {
      // Clipboard unavailable (e.g. permissions): the code is
      // still visible on screen to type by hand.
    }
  }

  // Links must go through the backend opener: a plain
  // `<a target="_blank">` does nothing inside the Tauri webview.
  async function handleOpenUrl(url: string) {
    try {
      await api.openUrl(url);
    } catch (err) {
      setError(
        t("accounts.open_browser_error", { error: invokeErrorMessage(err) }),
      );
    }
  }

  async function handleSetDefault(id: string) {
    setBusy(`default-${id}`);
    try {
      await api.setDefaultAccount(id);
      await refresh();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(null);
    }
  }

  async function handleRefresh(id: string) {
    setError(null);
    setBusy(`refresh-${id}`);
    try {
      await api.refreshAccount(id);
      await refresh();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(null);
    }
  }

  async function handleRemove(id: string, name: string) {
    if (!window.confirm(t("accounts.remove_confirm", { name }))) {
      return;
    }
    setBusy(`remove-${id}`);
    try {
      await api.removeAccount(id);
      await refresh();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(null);
    }
  }

  async function handleAddOffline() {
    const name = offlineName.trim();
    if (!name) return;
    setError(null);
    setLoginSuccess(null);
    setBusy("offline");
    try {
      const account = await api.addOfflineAccount(name);
      setOfflineName("");
      setLoginSuccess(
        t("accounts.offline_success", { name: account.minecraft_name }),
      );
      await refresh();
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(null);
    }
  }

  return (
    <div>
      <p>{t("accounts.title")}</p>

      {awaitingApproval && (
        <div className="card state-box" style={{ marginTop: 20 }}>
          <h2>{t("accounts.approval_title")}</h2>
          <p>
            {t("accounts.approval_text_prefix")}{" "}
            <a
              href="#"
              onClick={(e) => {
                e.preventDefault();
                void handleOpenUrl("https://aka.ms/mce-reviewappid");
              }}
            >
              {t("accounts.approval_text_link")}
            </a>{" "}
            {t("accounts.approval_text_suffix")}
          </p>
        </div>
      )}

      {error && (
        <div className="card state-box error" style={{ marginTop: 20 }}>
          <h2>{t("accounts.error_title")}</h2>
          <p>{error}</p>
        </div>
      )}

      {loginSuccess && (
        <div className="card state-box" style={{ marginTop: 20 }}>
          <h2>{t("accounts.success_title")}</h2>
          <p>{loginSuccess}</p>
        </div>
      )}

      <div className="card" style={{ marginTop: 20 }}>
        <h2>{t("accounts.list_title")}</h2>
        {loading ? (
          <p>{t("accounts.loading")}</p>
        ) : accounts.length === 0 ? (
          <p>{t("accounts.empty")}</p>
        ) : (
          <ul style={{ listStyle: "none", padding: 0, margin: 0 }}>
            {accounts.map((account) => (
              <li
                key={account.id}
                className="card"
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 16,
                  marginTop: 12,
                }}
              >
                <AccountAvatar account={account} size={48} />
                <div style={{ flex: 1, minWidth: 0 }}>
                  <strong>{account.minecraft_name}</strong>{" "}
                  {account.is_default && <span className="badge">{t("accounts.badge_default")}</span>}
                  {account.account_type === "offline" && (
                    <span className="badge">{t("accounts.offline_badge")}</span>
                  )}
                  {account.status === "refresh_failed" && (
                    <span className="badge error">{t("accounts.badge_refresh_failed")}</span>
                  )}
                  <div style={{ opacity: 0.75, fontSize: 13 }}>
                    {account.account_type === "offline"
                      ? t("accounts.offline_uuid", { uuid: account.minecraft_uuid })
                      : t("accounts.microsoft_uuid", { uuid: account.minecraft_uuid })}
                  </div>
                  <div style={{ opacity: 0.75, fontSize: 13 }}>
                    {account.status === "active"
                      ? t("accounts.status_active")
                      : t("accounts.status_refresh_failed")}
                  </div>
                </div>
                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                  {!account.is_default && (
                    <button
                      className="btn btn-small"
                      disabled={busy !== null}
                      onClick={() => void handleSetDefault(account.id)}
                    >
                      <Check size={14} /> {t("accounts.use_as_default")}
                    </button>
                  )}
                  {account.account_type !== "offline" && (
                    <button
                      className="btn btn-small"
                      disabled={busy !== null}
                      onClick={() => void handleRefresh(account.id)}
                    >
                      <RefreshCw size={14} /> {t("accounts.refresh")}
                    </button>
                  )}
                  <button
                    className="btn btn-small btn-danger"
                    disabled={busy !== null}
                    onClick={() => void handleRemove(account.id, account.minecraft_name)}
                  >
                    <Trash2 size={14} /> {t("accounts.remove")}
                  </button>
                </div>
              </li>
            ))}
          </ul>
        )}

        <div style={{ marginTop: 20, display: "flex", gap: 8, flexWrap: "wrap" }}>
          <button
            className="btn btn-primary"
            disabled={busy !== null}
            onClick={() => void handleBegin()}
          >
            <UserPlus size={16} /> {t("accounts.login_browser")}
          </button>
          <button
            className="btn"
            disabled={busy !== null}
            onClick={() => void handleBeginDeviceCode()}
          >
            {t("accounts.login_device_code")}
          </button>
        </div>

        <div style={{ marginTop: 24 }}>
          <h3>{t("accounts.offline_title")}</h3>
          <p style={{ opacity: 0.75, fontSize: 13 }}>
            {t("accounts.offline_note")}
          </p>
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void handleAddOffline();
            }}
          >
            <div className="form-row">
              <div className="form-field">
                <label htmlFor="offline-name">{t("accounts.offline_name_label")}</label>
                <input
                  id="offline-name"
                  value={offlineName}
                  maxLength={16}
                  onChange={(e) => setOfflineName(e.target.value)}
                  placeholder={t("accounts.offline_name_placeholder")}
                  disabled={busy !== null}
                />
              </div>
            </div>
            <div style={{ marginTop: 12, display: "flex", gap: 8, flexWrap: "wrap" }}>
              <button
                type="submit"
                className="btn"
                disabled={busy !== null || !offlineName.trim()}
              >
                <UserPlus size={16} /> {t("accounts.offline_create")}
              </button>
            </div>
          </form>
        </div>

        {deviceCode && (
          <div className="card state-box" style={{ marginTop: 20 }}>
            <h2>{t("accounts.login_device_code")}</h2>
            <p>
              {t("accounts.device_code_text_prefix")}{" "}
              <a
                href="#"
                onClick={(e) => {
                  e.preventDefault();
                  void handleOpenUrl(deviceCode.verification_uri_complete);
                }}
              >
                {t("accounts.device_code_text_link")}
              </a>{" "}
              {t("accounts.device_code_text_suffix")}
            </p>
            <div
              style={{
                fontSize: 32,
                fontWeight: 700,
                letterSpacing: 4,
                textAlign: "center",
                margin: "16px 0 8px",
                fontFamily: "monospace",
                userSelect: "all",
              }}
            >
              {deviceCode.user_code}
            </div>
            <p style={{ textAlign: "center", opacity: 0.75, fontSize: 13 }}>
              {(() => {
                const minutes = Math.max(1, Math.round(deviceCode.expires_in / 60));
                return minutes === 1
                  ? t("accounts.device_code_expires.one")
                  : t("accounts.device_code_expires.other", { minutes });
              })()}
            </p>
            <div
              style={{
                display: "flex",
                gap: 8,
                marginTop: 12,
                flexWrap: "wrap",
              }}
            >
              <button
                className="btn btn-primary"
                onClick={() =>
                  void handleOpenUrl(deviceCode.verification_uri_complete)
                }
              >
                {t("accounts.open_device_code_link")}
              </button>
              <button className="btn" onClick={() => void handleCopyCode()}>
                <Copy size={14} /> {codeCopied ? t("accounts.copied") : t("accounts.copy_code")}
              </button>
              <button
                className="btn"
                disabled={busy === null}
                onClick={() => void handleCancelDeviceCode()}
              >
                {t("accounts.cancel_login")}
              </button>
            </div>
            <p style={{ marginTop: 12, opacity: 0.75, fontSize: 13 }}>
              {t("accounts.device_code_waiting")}
            </p>
          </div>
        )}

        {login && (
          <div className="card state-box" style={{ marginTop: 20 }}>
            <h2>{t("accounts.waiting_auth_title")}</h2>
            <p>{t("accounts.waiting_auth_text")}</p>
            <p style={{ wordBreak: "break-all", fontSize: 13 }}>
              {t("accounts.browser_not_opened_prefix")}{" "}
              <a
                href="#"
                onClick={(e) => {
                  e.preventDefault();
                  void handleOpenUrl(login.auth_url);
                }}
              >
                {t("accounts.browser_not_opened_link")}
              </a>
              {t("accounts.browser_not_opened_suffix")}
            </p>
            <div style={{ display: "flex", gap: 8, marginTop: 12 }}>
              <button
                className="btn"
                disabled={busy === null}
                onClick={() => void handleCancelLogin()}
              >
                {t("accounts.cancel_login")}
              </button>
            </div>
          </div>
        )}

        <p style={{ marginTop: 20, opacity: 0.75, fontSize: 13 }}>
          {t("accounts.footer_note")}
        </p>
      </div>
    </div>
  );
}
