import { ChevronDown, Search, User } from "lucide-react";
import type { AccountDto } from "../../types";
import { AccountAvatar } from "../common/AccountAvatar";

/**
 * Top bar (mockup): centred search, the default Microsoft
 * account's player name on the right — or "Convidado" when no
 * account is signed in (Phase 4). Window controls are
 * intentionally NOT rendered here — in the Tauri app they come
 * from the native window decorations. No fake minimise/maximise/
 * close buttons, and no fake username.
 */
export function Header({
  query,
  onQueryChange,
  account,
}: {
  query: string;
  onQueryChange: (value: string) => void;
  /** Default Microsoft account, if any. */
  account?: AccountDto | null;
}) {
  return (
    <header className="header">
      <div className="header-search">
        <Search size={16} />
        <input
          id="global-search"
          type="search"
          value={query}
          onChange={(e) => onQueryChange(e.target.value)}
          placeholder="Buscar instâncias, modpacks ou versões..."
          aria-label="Buscar instâncias, modpacks ou versões"
        />
        <kbd
          className="search-kbd"
          title="Atalho: Ctrl+K (ou Cmd+K) foca a busca"
        >
          Ctrl K
        </kbd>
      </div>
      <div className="header-user">
        {account ? (
          <AccountAvatar account={account} size={36} />
        ) : (
          <span className="avatar" aria-hidden="true">
            <User size={18} />
          </span>
        )}
        <span>{account?.minecraft_name ?? "Convidado"}</span>
        <ChevronDown
          size={16}
          className="header-chevron"
          aria-hidden="true"
        />
      </div>
    </header>
  );
}
