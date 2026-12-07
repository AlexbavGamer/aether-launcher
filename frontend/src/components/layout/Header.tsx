import { Search, User } from "lucide-react";
import type { AccountDto } from "../../types";
import { AccountAvatar } from "../common/AccountAvatar";
import { useTranslation } from "../../i18n";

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
  onOpenPalette,
  account,
}: {
  query: string;
  onQueryChange: (value: string) => void;
  /**
   * Clicar (ou focar) no campo de busca abre a paleta de
   * busca global — a mesma do Ctrl+K — em vez de filtrar a
   * Biblioteca. O campo mostra o filtro atual, mas não aceita
   * digitação: a busca acontece dentro da paleta.
   */
  onOpenPalette: () => void;
  /** Default Microsoft account, if any. */
  account?: AccountDto | null;
}) {
  const { t } = useTranslation();
  return (
    <header className="header">
      <div className="header-search">
        <Search size={16} />
        <input
          id="global-search"
          type="search"
          value={query}
          readOnly
          onFocus={() => onOpenPalette()}
          onChange={(e) => onQueryChange(e.target.value)}
          placeholder={t("header.search_placeholder")}
          aria-label={t("header.search_label")}
        />
        <kbd
          className="search-kbd"
          title={t("header.search_shortcut_hint")}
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
        <span>{account?.minecraft_name ?? t("header.guest")}</span>
      </div>
    </header>
  );
}
