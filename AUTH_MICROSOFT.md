# Stratus Launcher — Registro do app Microsoft/Entra (Fase 4)

Decisão fixada em 2026-12-05, antes da implementação do `auth-manager`.
**Não mude o redirect URI sem avisar o usuário: ele já está criando o app com estes valores.**

Em 2026-12-05 o login mudou do redirect nativo (com cópia manual da
URL) para **OAuth loopback** (servidor temporário em `127.0.0.1`, sem
nada para copiar). O `http://localhost` já estava registrado no Entra
(verificado em 2026-12-05 ~12:04, junto com o redirect nativo), então
a migração **não exigiu nenhuma mudança no portal**. O client ID não
mudou. Depois, em 2026-12-05, foi acrescentado um segundo método,
**device code** (ver abaixo), como alternativa ao loopback — ele
também **não exigiu nenhuma mudança no portal** (não usa redirect
URI) e não mudou o client ID.

## Valores exatos para preencher no portal (Microsoft Entra admin center)

- **Nome (Name):** `Stratus Launcher`
- **Tipos de conta suportados (Supported account types):** `Personal Microsoft accounts only`
  (Contas pessoais Microsoft — é o que o Minecraft exige; contas corporativas/escolares não funcionam para o Minecraft.)
- **Plataforma (Platform configurations > Add a platform):** `Mobile and desktop applications`
  (NÃO usar Web nem Single-page application.)
- **Redirect URI — selecionar o sugerido pela plataforma:**
  `http://localhost`
  (A plataforma sugere esse valor para loopback. O launcher usa
  `http://localhost:<porta>` com uma porta livre por tentativa de
  login — o Entra aceita qualquer porta efêmera para um redirect
  `http://localhost`, então **não** é preciso registrar cada porta.
  Verificado: já estava registrado em 2026-12-05 ~12:04.)
- **Client secret:** NÃO criar. O app é um cliente público (public client) de desktop.
- **Allow public client flows:** `Yes` (Authentication > Advanced settings)
- **Application (client) ID:** `3f7878b8-0689-4b1e-89b4-44e468963294` — novo app criado pelo usuário em 2026-12-05, substituindo o ID anterior `db66914b-72d1-49a8-8551-a818706f4631`, que falhou no teste ao vivo (`unauthorized_client: The client does not exist or is not enabled for consumers`). O ID novo passou no mesmo teste ao vivo em 2026-12-05 ~06:37 -03: a página de autorização carregou o formulário "Entrar" da Microsoft, sem erro — nenhum login foi feito, só a página foi observada. É um identificador público, não um segredo: não há client secret, e nenhum foi criado ou compartilhado. O `auth-manager` (Fase 4) deve usar exatamente este ID como valor padrão configurável (o usuário pode trocá-lo nas configurações se recriar o app), e nunca publicá-lo fora do projeto dele.
- **Tipos de conta registrados:** somente contas pessoais Microsoft, conforme o registro feito pelo usuário.

## Redirect antigo (compatibilidade)

O redirect `https://login.microsoftonline.com/common/oauth2/nativeclient`
continua registrado no Entra (Mobile and desktop applications), **só
para versões antigas do launcher** — o código atual não o envia mais.
**Não remover** enquanto houver versões antigas em uso: removê-lo
quebraria o login dessas versões. Nenhuma versão nova depende dele.

## Como o login funciona agora (OAuth loopback)

1. O launcher abre um servidor HTTP temporário em `127.0.0.1` com
   uma porta livre (`crates/auth-manager/src/loopback.rs`).
2. A URL de autorização é aberta no navegador do sistema com
   `redirect_uri=http://localhost:<porta>`, PKCE S256 e `state`
   aleatório.
3. Depois do login, a Microsoft devolve o navegador para
   `http://localhost:<porta>?code=...&state=...` e o servidor
   local recebe o código diretamente — sem copiar/colar nada.
4. O servidor valida o `state`, responde uma página simples
   ("Login concluído") e se encerra (também se encerra por
   timeout de 10 minutos ou cancelamento).
5. O launcher troca o código pelo token usando **o mesmo**
   `redirect_uri`, e segue a cadeia Xbox Live → XSTS → Minecraft
   Services → perfil, como antes.

## Login alternativo: device code (quando o loopback não funciona)

Na tela de Contas, "Entrar com código" é a alternativa ao loopback
(`crates/auth-manager/src/device_code.rs`). Use quando o login pelo
navegador falhar — por exemplo, se o navegador não conseguir abrir
o endereço local, se o `http://localhost` estiver bloqueado, ou se o
usuário estiver num aparelho sem navegador disponível para o
launcher.

1. O launcher pede um device code à Microsoft em
   `POST https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode`
   (só `client_id` + `scope`; **não** usa redirect URI e **não**
   usa PKCE — PKCE é do authorization code flow).
2. A Microsoft devolve `user_code` (ex.: `ABCD-EFGH`),
   `verification_uri` (`https://www.microsoft.com/link`),
   `verification_uri_complete` (a mesma URL com o código
   pré-preenchido), `expires_in` (geralmente 900 s) e `interval`
   (geralmente 5 s). A tela mostra o código grande, com botão de
   copiar e botão "Abrir microsoft.com/link".
3. O usuário digita o código em `microsoft.com/link` em outro
   aparelho ou aba do navegador e autoriza o app.
4. Enquanto isso, o launcher consulta
   `POST https://login.microsoftonline.com/consumers/oauth2/v2.0/token`
   com `grant_type=urn:ietf:params:oauth:grant-type:device_code` a
   cada `interval` segundos: `authorization_pending` continua
   consultando, `slow_down` aumenta o intervalo em 5 s,
   `expired_token` e `access_denied` encerram o login com erro
   (o usuário começa de novo). O `device_code` em si nunca aparece
   na tela nem nos logs — ele fica só na memória do login em
   andamento.
5. Quando a Microsoft devolve os tokens, a cadeia é **a mesma** do
   loopback (Xbox Live → XSTS → Minecraft Services → perfil) —
   o erro 403 de "aguardando aprovação" continua valendo aqui
   também. O login pode ser cancelado a qualquer momento, e um
   novo login (de qualquer dos dois métodos) cancela o anterior.

Nenhuma mudança no portal do Entra é necessária para o device
code: o endpoint não precisa de redirect URI registrado, e o
client ID e o escopo são os mesmos do loopback.

## Permissões / escopo

- Escopo pedido em tempo de execução pelo `auth-manager`:
  `XboxLive.signin offline_access`
- Permissão delegada correspondente (API permissions, se o portal exigir):
  `XboxLive.signin` (API Xbox Live). `offline_access` é um escopo padrão para obter refresh token.
- Não é necessário Microsoft Graph `User.Read` para o fluxo do Minecraft.

## Endpoints que o auth-manager vai usar (fixos)

- Autorização: `https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize`
- Token: `https://login.microsoftonline.com/consumers/oauth2/v2.0/token`
- Device code (início): `https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode`
  (a consulta usa o endpoint de token acima, com o grant
  `urn:ietf:params:oauth:grant-type:device_code`)
- Redirect URI enviado em cada requisição (deve ser idêntico ao registrado):
  `http://localhost:<porta>` — a porta efêmera do servidor temporário
  daquela tentativa de login; o mesmo valor na autorização e na
  troca do código, ou a Microsoft recusa a troca.
- Fluxo: Authorization Code com PKCE, cliente público, sem secret.
- Depois do token Microsoft: Xbox Live
  `POST https://user.auth.xboxlive.com/user/authenticate`, XSTS
  `POST https://xsts.auth.xboxlive.com/xsts/authorize`, Minecraft
  `POST https://api.minecraftservices.com/authentication/login_with_xbox`,
  perfil `GET https://api.minecraftservices.com/minecraft/profile`.

Por que `consumers` e não `common` nos endpoints: o escopo `XboxLive.signin`
só funciona com contas pessoais Microsoft; usar `common` com esse escopo
retorna erro. O redirect URI é o loopback `http://localhost` da
plataforma Mobile and desktop — o valor que o portal sugere para
esse tipo de app. O redirect nativo antigo
(`https://login.microsoftonline.com/common/oauth2/nativeclient`)
continua registrado só por compatibilidade com versões antigas
(ver acima) e não é mais enviado.

## Passo crítico após o registro (bloqueia o login até ser aprovado)

Apps novos **não** são aprovados automaticamente para a API do Minecraft.
É preciso solicitar aprovação em: `https://aka.ms/mce-reviewappid`
Até a aprovação, `api.minecraftservices.com` retorna **403** — isso não é
erro de código do launcher. O prazo de aprovação é da Microsoft/Mojang e
não é controlável pelo projeto. Sem essa aprovação, a tela de Contas fica
com o estado honesto "não configurado / aguardando aprovação".

**Atualização 2026-12-08:** o formulário foi enviado em 2026-12-05
~20:14 -03 e os logs do launcher no Windows indicam que a aprovação
veio — `aether.log` registra "account added" 6 vezes, a última em
2026-12-06 12:46 -03 (ou seja, o login chegou a completar a cadeia
até o perfil do Minecraft). Falta a confirmação do usuário e o
e-mail da Mojang. Se um login voltar a responder 403 em
`api.minecraftservices.com`, esta seção continua sendo a explicação
e o formulário não deve ser reenviado sem antes conferir o erro
(`AuthError::MinecraftNotApproved`, testado em
`crates/auth-manager/tests/flow_fixtures.rs`).

## Verificação contra o código (2026-12-08)

Valores conferidos em `crates/auth-manager/src/config.rs` (constantes
`DEFAULT_MICROSOFT_CLIENT_ID`, `AUTHORIZE_URL`, `TOKEN_URL`,
`DEVICECODE_URL`, `XBOX_LIVE_URL`, `XSTS_URL`, `MINECRAFT_LOGIN_URL`,
`MINECRAFT_PROFILE_URL`, `SCOPE`, `REDIRECT_URI`,
`LOOPBACK_REDIRECT_BASE`, `MINECRAFT_API_APPROVAL_URL`): todos
idênticos a este documento. Timeout do login pendente: 10 minutos
(`PENDING_LOGIN_TIMEOUT`, `crates/auth-manager/src/accounts.rs`).
Página de sucesso do loopback: "Login concluído"
(`SUCCESS_PAGE`, `crates/auth-manager/src/loopback.rs`). Device
code: `expired_token`/`access_denied` encerram o login
(`AuthError::DeviceCodeExpired`/`DeviceCodeDenied`,
`crates/auth-manager/src/device_code.rs`); `slow_down` soma 5 s ao
intervalo. O redirect do XErr (ex.: `signup.live.com`) chega ao
usuário como ação (`crates/auth-manager/src/flow.rs`).

## Fontes

- Microsoft Learn, "How to add a redirect URI": plataforma Mobile and
  desktop, redirect loopback `http://localhost` (qualquer porta
  efêmera) — e o redirect nativo antigo
  `https://login.microsoftonline.com/common/oauth2/nativeclient`,
  hoje só por compatibilidade.
- Microsoft Learn, "Register an app": opção "Personal Microsoft accounts".
- Fluxo Minecraft (Microsoft → Xbox Live → XSTS → Minecraft Services):
  tenant `consumers`, escopo `XboxLive.signin offline_access`,
  endpoints acima, e aprovação via `aka.ms/mce-reviewappid`.
