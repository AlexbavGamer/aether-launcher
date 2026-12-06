# i18n — tradução por arquivos JSON

## Adicionar um idioma novo

1. Copie `locales/pt-BR.json` para `locales/<código>.json`
   (ex.: `de-DE.json`).
2. Traduza **os valores** — nunca as chaves. Ajuste o nome de
   exibição em `"_meta": { "label": "..." }`.
3. Rode `node scripts/check-i18n.mjs` (na pasta `frontend/`) para
   conferir que nenhuma chave ficou faltando ou sobrando.
4. Pronto: o idioma aparece sozinho no seletor de Configurações —
   nenhum código precisa mudar. Os arquivos são descobertos com
   `import.meta.glob("./locales/*.json")`.

## Usar numa página ou componente

```tsx
import { useTranslation } from "../i18n"; // "../i18n" a partir de pages/; "../../i18n" a partir de components/*/

export function Library() {
  const { t } = useTranslation();
  return <h1>{t("library.title")}</h1>;
}
```

- Chaves planas com pontos, com namespace por página/componente:
  `library.*`, `settings.*`, `details.*`, `accounts.*`, ...
- Variáveis com `{nome}` no JSON e `t("chave", { nome: valor })`.
- Frases com elementos JSX no meio (ex.: `<strong>`) devem ser
  quebradas em várias chaves (`key.prefix`, `key.strong`,
  `key.suffix`) — nunca coloque HTML dentro do JSON.
- Contagens: prefira frases neutras; quando a gramática exigir,
  use `key.one` / `key.other` e escolha por `count === 1`.
- Não traduza nomes próprios nem termos técnicos: Minecraft,
  modpack, Forge, Fabric, NeoForge, Quilt, Java, SHA-1.

## Regras de fallback

Chave ausente no idioma atual → cai para o pt-BR. Ausente até no
pt-BR → o último segmento da chave é mostrado de forma legível e
um aviso vai para o console (não aparece chave crua na tela).

## O que NÃO é traduzido

- Textos que vêm do backend (mensagens de erro do Rust, nomes de
  arquivos, versões, caminhos).
- Datas e números (mantêm o formato atual por enquanto).
