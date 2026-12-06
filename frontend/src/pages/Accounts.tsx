import { useCallback, useEffect, useState } from "react";
import { Check, Copy, RefreshCw, Trash2, UserPlus } from "lucide-react";
import { api, invokeErrorMessage } from "../services/tauri";
import { AccountAvatar } from "../components/common/AccountAvatar";
import type { AccountDto, DeviceCodeStartDto, LoginStartDto } from "../types";

/**
 * Contas Microsoft (Fase 4, login por OAuth loopback, com
 * device code como alternativa).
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
 * Nenhum token é exibido ou guardado na UI: o refresh token
 * fica só no keyring do sistema.
 *
 * A 403 from api.minecraftservices.com is shown as
 * "aguardando aprovação": new apps need Microsoft/Mojang approval
 * (https://aka.ms/mce-reviewappid) and that is not a launcher bug.
 */
export function Accounts() {
  const [accounts, setAccounts] = useState<AccountDto[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [awaitingApproval, setAwaitingApproval] = useState(false);
  const [login, setLogin] = useState<LoginStartDto | null>(null);
  const [deviceCode, setDeviceCode] = useState<DeviceCodeStartDto | null>(null);
  const [codeCopied, setCodeCopied] = useState(false);
  const [loginSuccess, setLoginSuccess] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);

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
      setLoginSuccess(`Conta ${account.minecraft_name} adicionada.`);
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
      setLoginSuccess(`Conta ${account.minecraft_name} adicionada.`);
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
        `Não foi possível abrir o navegador (${invokeErrorMessage(err)}). Copie o link e abra manualmente.`,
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
    if (!window.confirm(`Remover a conta ${name}? O login será apagado deste computador.`)) {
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

  return (
    <div>
      <p>Contas Microsoft.</p>

      {awaitingApproval && (
        <div className="card state-box" style={{ marginTop: 20 }}>
          <h2>Aguardando aprovação da Microsoft</h2>
          <p>
            O login chegou até o Minecraft Services, mas a API
            respondeu 403: o app Aether Launcher ainda não foi
            aprovado pela Microsoft/Mojang para a API do Minecraft.
            Isso não é um erro do launcher. A aprovação é solicitada
            em{" "}
            <a
              href="#"
              onClick={(e) => {
                e.preventDefault();
                void handleOpenUrl("https://aka.ms/mce-reviewappid");
              }}
            >
              aka.ms/mce-reviewappid
            </a>{" "}
            e, quando for concedida, o mesmo login passa a funcionar
            sem nenhuma mudança no launcher.
          </p>
        </div>
      )}

      {error && (
        <div className="card state-box error" style={{ marginTop: 20 }}>
          <h2>Não foi possível concluir</h2>
          <p>{error}</p>
        </div>
      )}

      {loginSuccess && (
        <div className="card state-box" style={{ marginTop: 20 }}>
          <h2>Login concluído</h2>
          <p>{loginSuccess}</p>
        </div>
      )}

      <div className="card" style={{ marginTop: 20 }}>
        <h2>Contas</h2>
        {loading ? (
          <p>Carregando contas…</p>
        ) : accounts.length === 0 ? (
          <p>
            Nenhuma conta conectada. Sem uma conta, o jogo lança em
            modo offline (jogador “Player”) e servidores que exigem
            autenticação vão recusar a sessão. O topo mostra
            “Convidado” até uma conta ser adicionada.
          </p>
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
                  {account.is_default && <span className="badge">Padrão</span>}
                  {account.status === "refresh_failed" && (
                    <span className="badge error">Falha ao renovar</span>
                  )}
                  <div style={{ opacity: 0.75, fontSize: 13 }}>
                    Microsoft · UUID {account.minecraft_uuid}
                  </div>
                  <div style={{ opacity: 0.75, fontSize: 13 }}>
                    {account.status === "active"
                      ? "Autenticada"
                      : "A renovação do login falhou — entre de novo ou remova a conta."}
                  </div>
                </div>
                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                  {!account.is_default && (
                    <button
                      className="btn btn-small"
                      disabled={busy !== null}
                      onClick={() => void handleSetDefault(account.id)}
                    >
                      <Check size={14} /> Usar como padrão
                    </button>
                  )}
                  <button
                    className="btn btn-small"
                    disabled={busy !== null}
                    onClick={() => void handleRefresh(account.id)}
                  >
                    <RefreshCw size={14} /> Renovar
                  </button>
                  <button
                    className="btn btn-small btn-danger"
                    disabled={busy !== null}
                    onClick={() => void handleRemove(account.id, account.minecraft_name)}
                  >
                    <Trash2 size={14} /> Remover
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
            <UserPlus size={16} /> Entrar pelo navegador
          </button>
          <button
            className="btn"
            disabled={busy !== null}
            onClick={() => void handleBeginDeviceCode()}
          >
            Entrar com código
          </button>
        </div>

        {deviceCode && (
          <div className="card state-box" style={{ marginTop: 20 }}>
            <h2>Entrar com código</h2>
            <p>
              Em outro aparelho (ou em outra aba do navegador), abra{" "}
              <a
                href="#"
                onClick={(e) => {
                  e.preventDefault();
                  void handleOpenUrl(deviceCode.verification_uri_complete);
                }}
              >
                microsoft.com/link
              </a>{" "}
              e digite o código abaixo. O login completa sozinho
              quando você autorizar — não precisa copiar nada para
              cá.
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
              O código expira em{" "}
              {Math.max(1, Math.round(deviceCode.expires_in / 60))}{" "}
              minutos.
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
                Abrir microsoft.com/link
              </button>
              <button className="btn" onClick={() => void handleCopyCode()}>
                <Copy size={14} /> {codeCopied ? "Copiado!" : "Copiar código"}
              </button>
              <button
                className="btn"
                disabled={busy === null}
                onClick={() => void handleCancelDeviceCode()}
              >
                Cancelar login
              </button>
            </div>
            <p style={{ marginTop: 12, opacity: 0.75, fontSize: 13 }}>
              Aguardando a autorização… Se o código expirar ou a
              autorização for negada, comece de novo com “Entrar com
              código”. Use este método quando o login pelo navegador
              não funcionar: ele não depende do endereço local.
            </p>
          </div>
        )}

        {login && (
          <div className="card state-box" style={{ marginTop: 20 }}>
            <h2>Aguardando a autenticação…</h2>
            <p>
              O login foi aberto no navegador. Entre com a conta
              Microsoft e autorize o aplicativo; o launcher completa
              o login sozinho quando você voltar — não precisa
              copiar nada.
            </p>
            <p style={{ wordBreak: "break-all", fontSize: 13 }}>
              Se o navegador não abriu,{" "}
              <a
                href="#"
                onClick={(e) => {
                  e.preventDefault();
                  void handleOpenUrl(login.auth_url);
                }}
              >
                clique aqui para abrir o login
              </a>
              .
            </p>
            <div style={{ display: "flex", gap: 8, marginTop: 12 }}>
              <button
                className="btn"
                disabled={busy === null}
                onClick={() => void handleCancelLogin()}
              >
                Cancelar login
              </button>
            </div>
          </div>
        )}

        <p style={{ marginTop: 20, opacity: 0.75, fontSize: 13 }}>
          O refresh token fica guardado no armazenamento seguro do
          sistema (Gerenciador de Credenciais / Chaves / Secret
          Service) e nunca é exibido aqui. Remover a conta apaga o
          login deste computador; a autorização no site da Microsoft
          pode ser revogada em account.microsoft.com.
        </p>
      </div>
    </div>
  );
}
