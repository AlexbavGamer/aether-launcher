# Aether Launcher — Registro do app Microsoft/Entra (Fase 4)

Decisão fixada em 2026-12-05, antes da implementação do `auth-manager`.
**Não mude o redirect URI sem avisar o usuário: ele já está criando o app com estes valores.**

## Valores exatos para preencher no portal (Microsoft Entra admin center)

- **Nome (Name):** `Aether Launcher`
- **Tipos de conta suportados (Supported account types):** `Personal Microsoft accounts only`
  (Contas pessoais Microsoft — é o que o Minecraft exige; contas corporativas/escolares não funcionam para o Minecraft.)
- **Plataforma (Platform configurations > Add a platform):** `Mobile and desktop applications`
  (NÃO usar Web nem Single-page application.)
- **Redirect URI — selecionar o sugerido pela plataforma:**
  `https://login.microsoftonline.com/common/oauth2/nativeclient`
- **Client secret:** NÃO criar. O app é um cliente público (public client) de desktop.
- **Allow public client flows:** `Yes` (Authentication > Advanced settings)
- **Application (client) ID:** `3f7878b8-0689-4b1e-89b4-44e468963294` — novo app criado pelo usuário em 2026-12-05, substituindo o ID anterior `db66914b-72d1-49a8-8551-a818706f4631`, que falhou no teste ao vivo (`unauthorized_client: The client does not exist or is not enabled for consumers`). O ID novo passou no mesmo teste ao vivo em 2026-12-05 ~06:37 -03: a página de autorização carregou o formulário "Entrar" da Microsoft, sem erro — nenhum login foi feito, só a página foi observada. É um identificador público, não um segredo: não há client secret, e nenhum foi criado ou compartilhado. O `auth-manager` (Fase 4) deve usar exatamente este ID como valor padrão configurável (o usuário pode trocá-lo nas configurações se recriar o app), e nunca publicá-lo fora do projeto dele.
- **Tipos de conta registrados:** somente contas pessoais Microsoft, conforme o registro feito pelo usuário.

## Permissões / escopo

- Escopo pedido em tempo de execução pelo `auth-manager`:
  `XboxLive.signin offline_access`
- Permissão delegada correspondente (API permissions, se o portal exigir):
  `XboxLive.signin` (API Xbox Live). `offline_access` é um escopo padrão para obter refresh token.
- Não é necessário Microsoft Graph `User.Read` para o fluxo do Minecraft.

## Endpoints que o auth-manager vai usar (fixos)

- Autorização: `https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize`
- Token: `https://login.microsoftonline.com/consumers/oauth2/v2.0/token`
- Redirect URI enviado em cada requisição (deve ser idêntico ao registrado):
  `https://login.microsoftonline.com/common/oauth2/nativeclient`
- Fluxo: Authorization Code com PKCE, cliente público, sem secret.
- Depois do token Microsoft: Xbox Live
  `POST https://user.auth.xboxlive.com/user/authenticate`, XSTS
  `POST https://xsts.auth.xboxlive.com/xsts/authorize`, Minecraft
  `POST https://api.minecraftservices.com/authentication/login_with_xbox`,
  perfil `GET https://api.minecraftservices.com/minecraft/profile`.

Por que `consumers` e não `common` nos endpoints: o escopo `XboxLive.signin`
só funciona com contas pessoais Microsoft; usar `common` com esse escopo
retorna erro. O redirect URI registrado continua sendo o `/common/oauth2/nativeclient`
sugerido pela plataforma Mobile and desktop — é o valor que o portal gera/seleciona.

## Passo crítico após o registro (bloqueia o login até ser aprovado)

Apps novos **não** são aprovados automaticamente para a API do Minecraft.
É preciso solicitar aprovação em: `https://aka.ms/mce-reviewappid`
Até a aprovação, `api.minecraftservices.com` retorna **403** — isso não é
erro de código do launcher. O prazo de aprovação é da Microsoft/Mojang e
não é controlável pelo projeto. Sem essa aprovação, a tela de Contas fica
com o estado honesto "não configurado / aguardando aprovação".

## Fontes

- Microsoft Learn, "How to add a redirect URI": plataforma Mobile and
  desktop, redirect sugerido `https://login.microsoftonline.com/common/oauth2/nativeclient`.
- Microsoft Learn, "Register an app": opção "Personal Microsoft accounts".
- Fluxo Minecraft (Microsoft → Xbox Live → XSTS → Minecraft Services):
  tenant `consumers`, escopo `XboxLive.signin offline_access`,
  endpoints acima, e aprovação via `aka.ms/mce-reviewappid`.
