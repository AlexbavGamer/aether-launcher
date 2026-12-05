import { useCallback, useEffect, useState } from "react";
import { Check, RefreshCw, Trash2, User, UserPlus } from "lucide-react";
import { api, invokeErrorMessage } from "../services/tauri";
import type { AccountDto, LoginStartDto } from "../types";

/**
 * Contas Microsoft (Fase 4).
 *
 * The login is two steps, because the registered redirect URI is
 * the fixed native-client value (not a loopback address, so no
 * local listener can receive the code): "Adicionar conta" opens
 * the Microsoft sign-in in the system browser; after signing in,
 * Microsoft sends the browser to the native-client page whose URL
 * carries `?code=...&state=...`, and the user pastes that full URL
 * here. The pasted URL must carry the same `state` returned by
 * `begin_login` (shown below); a bare code is rejected so the
 * CSRF check cannot be skipped. No token is ever shown or stored
 * in the UI — the refresh token lives in the OS keyring only.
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
  const [pasted, setPasted] = useState("");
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
    setBusy("begin");
    try {
      const start = await api.beginAccountLogin();
      setLogin(start);
      setPasted("");
    } catch (err) {
      setError(invokeErrorMessage(err));
    } finally {
      setBusy(null);
    }
  }

  async function handleComplete() {
    if (!pasted.trim()) return;
    setError(null);
    setAwaitingApproval(false);
    setBusy("complete");
    try {
      await api.completeAccountLogin(pasted.trim());
      setLogin(null);
      setPasted("");
      await refresh();
    } catch (err) {
      const message = invokeErrorMessage(err);
      if (message.includes("minecraft_not_approved")) {
        setAwaitingApproval(true);
      } else {
        setError(message);
      }
    } finally {
      setBusy(null);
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
            <a href="https://aka.ms/mce-reviewappid" target="_blank" rel="noreferrer">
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
                {account.skin_url ? (
                  <img
                    src={account.skin_url}
                    alt=""
                    width={48}
                    height={48}
                    style={{ borderRadius: 8 }}
                  />
                ) : (
                  <span className="avatar" aria-hidden="true">
                    <User size={24} />
                  </span>
                )}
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

        <div style={{ marginTop: 20 }}>
          <button
            className="btn btn-primary"
            disabled={busy !== null}
            onClick={() => void handleBegin()}
          >
            <UserPlus size={16} /> Adicionar conta Microsoft
          </button>
        </div>

        {login && (
          <div className="card state-box" style={{ marginTop: 20 }}>
            <h2>Concluir o login</h2>
            <p>
              O login foi aberto no navegador. Depois de entrar com a
              conta Microsoft, o navegador vai para a página do
              launcher — copie a URL completa da barra de endereços
              (ela contém o código e o estado) e cole abaixo. Só o
              código não é aceito: a URL precisa trazer o mesmo
              estado desta tentativa.
            </p>
            <p style={{ wordBreak: "break-all", fontSize: 13 }}>
              Estado esperado (state): <code>{login.state}</code>
            </p>
            <p style={{ wordBreak: "break-all", fontSize: 13 }}>
              URL de autorização:{" "}
              <a href={login.auth_url} target="_blank" rel="noreferrer">
                {login.auth_url}
              </a>
            </p>
            <div style={{ display: "flex", gap: 8, marginTop: 12 }}>
              <input
                type="text"
                value={pasted}
                onChange={(e) => setPasted(e.target.value)}
                placeholder="Cole aqui a URL completa de retorno"
                aria-label="URL completa de retorno com código e estado"
                style={{ flex: 1 }}
              />
              <button
                className="btn btn-primary"
                disabled={busy !== null || !pasted.trim()}
                onClick={() => void handleComplete()}
              >
                Concluir login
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
