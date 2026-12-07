# Stratus Launcher

Launcher independente para Minecraft: Java Edition, com backend em
Rust e interface desktop em Tauri 2 + React + TypeScript.

> **Estado: Fase 8 — Lançamento, concluída (versão 0.1.0-dev).** O aplicativo
> abre, persiste configurações, gerencia instâncias, instala o
> Minecraft Vanilla de verdade (manifesto da Mojang, client JAR,
> bibliotecas, natives e assets, com validação SHA-1 e instalação
> transacional) e **lança o jogo**: usa só os runtimes Java
> baixados pelo próprio launcher (e baixa o necessário ao clicar
> em Jogar, com progresso no job), valida a versão exigida, monta
> o comando a partir do version JSON e executa o processo com
> logs em tempo real e botão Parar.
> A sessão de lançamento usa a **conta Microsoft padrão**
> (nome, UUID e token reais do Minecraft) quando há uma conta
> selecionada, e continua **offline** quando não há. A Fase 5
> adiciona **loaders**: Fabric e Quilt instalam de verdade a
> partir das APIs oficiais (perfil, bibliotecas e argumentos
> mesclados no lançamento), e Forge e NeoForge instalam de
> verdade via Meta do PrismLauncher (ver "Forge e NeoForge via
> Meta do PrismLauncher" abaixo). A Fase 6
> adiciona **modpacks**: pesquisa real em Modrinth e CurseForge,
> importação de arquivos `.mrpack` e ZIPs de exportação
> CurseForge (com resolução dos arquivos do manifesto, arquivos
> indisponíveis reportados em vez de interromper a importação,
> e instalação do jogo + loader + arquivos do pacote numa nova
> instância) e exportação nos dois formatos. A Fase 7 adiciona
> **gestão avançada**: mods, resource packs, shaders e mundos
> por instância (listar, habilitar/desabilitar, remover,
> adicionar arquivos locais validados), duplicação de
> instâncias, backup e restauração em ZIP, e exportação de
> diagnóstico sem dados sensíveis. O extra da Fase 7 adiciona
> **compartilhamento de modpacks por código e link
> (`stratus://modpack?code=…`)**, sem servidor: o código leva o
> nome do pacote, a versão do jogo, o loader e a lista de
> arquivos — sem overrides/configs (a fidelidade total continua
> sendo a exportação `.mrpack`). O login real com
> uma conta Microsoft **não** foi testado neste VM (sem
> navegador com sessão Microsoft e sem Secret Service — ver
> "Limitação conhecida" abaixo); o fluxo completo foi provado
> contra um servidor local de fixtures. A Fase 8 fecha o
> lançamento: regressão completa registrada abaixo, documentação
> de release, builds por plataforma, atualizador, assinatura e
> privacidade/licenças documentados (ver a seção da Fase 8).
> Nada foi assinado nem publicado: não há certificados nem
> repositório público ainda.

## Estabilização pós-auditoria (2026-12-05)

Após a Fase 8, o projeto passou por uma auditoria técnica
completa (`AUDIT.md`, 57 achados) e por uma rodada de
correções na ordem priorizada do relatório, sem
funcionalidades novas além das decididas abaixo. Estado após
as correções: **51 achados corrigidos, 5 parciais, 1 não
corrigido** (AU-1, validação ao vivo do login, que depende de
aprovação da Microsoft e de máquina real — ver abaixo).

- **Testes:** `cargo test --workspace --exclude
  stratus-launcher-desktop` — **283 passando, 0 falhando, 5
  ignorados** (eram 203 na auditoria). `npm run build`
  passando (1612 módulos). `cargo fmt --check` passando.
  `cargo clippy --all-targets` sem erros e **sem warnings**
  (eram 12).
- **Persistência:** `instance.json` é de fato a fonte da
  verdade (SQLite como índice): reconciliação na startup,
  `persist_instance` único e atômico (JSON com `fsync` e
  depois SQLite), delete correto (recusa com jogo rodando, DB
  antes do diretório), reset de `Installing` após crash,
  migração v3 (tabela `settings` removida).
- **Segurança:** traversal por nome de arquivo do provedor
  bloqueado; argumentos JVM de `instance.json` restaurado
  sanitizados (bloqueados `-javaagent`/`-agentlib`/
  `-Xbootclasspath` e similares; args digitados pelo usuário
  na UI continuam permitidos e são marcados como confiáveis);
  redirects https-only; tetos de tamanho; staging revalidado
  por hash; arquivos sem SHA-1 marcados `unverified`.
- **Forge/NeoForge:** instalam via Meta do PrismLauncher, sem
  instalador (ver a seção abaixo). **Java runtimes:** download
  implementado (ver Fase 3). **Settings:** comandos
  `get_config`/`update_config` reais + formulário na UI.
- **Auth:** refresh sem token rotacionado, `state` obrigatório
  no callback loopback, `uhs` conferido, mapa XErr completo,
  tokens redigidos em `Debug`, `accounts.json` com migração e
  backup de corrompido. Falta só a validação ao vivo (AU-1).
- **Desktop:** `cargo check -p stratus-launcher-desktop`
  continua bloqueado neste VM (faltam `gdk`/`webkit`; apt com
  pacotes quebrados — ver "Limitação conhecida" abaixo), mas
  os 59 comandos, DTOs e `AppState` foram verificados por
  compilação num crate temporário com as dependências reais.
- **Dependências:** `cargo audit` rodado (7 vulnerabilidades:
  `libsqlite3-sys` e `zip` 4.6.1; 4 "unmaintained" sem
  correção disponível) — upgrades pendentes por exigirem major
  bumps; exposição analisada como baixa (ver AUDIT.md, A-8).

Pendências que só se resolvem fora deste VM: build Tauri
real, login Microsoft ao vivo, instalação/launch reais
(1.21.1, Fabric, Forge/NeoForge via Meta, modpack), download
real de runtime Java, aprovação da API do Minecraft e
confirmação do CSP da skin no WebView real.

## O que está pronto (Fase 1)

- Workspace Cargo com `launcher-core`, `launcher-config`,
  `launcher-storage`, `instance-manager` e `apps/desktop`.
- Configuração global versionada (`schema_version = 1`), salva em
  JSON com escrita atômica e migração explícita.
- SQLite com migrações (`user_version = 1`): tabelas `instances`,
  `settings` e `download_jobs`. A configuração detalhada de cada
  instância fica em `instance.json` versionado; o SQLite mantém o
  índice.
- CRUD de instâncias: criar, listar, renomear e excluir, com
  validação (nome, versão `1.21.1`, memória, loader) e diretório
  isolado por instância.
- Gerenciador de jobs com estados queued / running / cancelling /
  completed / failed / cancelled, progresso opcional, erro
  estruturado e cancelamento. Jobs interrompidos por fechamento do
  app são marcados como falhados na reabertura.
- Eventos Tauri: `job-created`, `job-progress`, `job-stage-changed`,
  `job-completed`, `job-failed`, `job-cancelled`, `instance-changed`.
- Comandos Tauri (Fase 1): `get_instances`, `create_instance`,
  `rename_instance`, `delete_instance`, `get_download_jobs`,
  `cancel_job`, `clear_finished_jobs` — com DTOs versionados (`api_version = 1`).
- Frontend seguindo o mockup oficial do usuário (ver
  `docs/14-ui-design-specification.md` no planejamento e a preview
  em `preview/preview-1672x941.png`): sidebar em português, hero,
  Biblioteca, painel de detalhes e barra de download.

## O que está pronto (Fase 2 — Vanilla)

- Novos crates de domínio (sem dependência de Tauri/frontend):
  `version-manager`, `metadata-parser`, `download-manager`,
  `library-resolver` e `asset-manager`.
- `version-manager`: manifesto oficial da Mojang
  (`launchermeta.mojang.com/mc/game/version_manifest_v2.json`),
  releases e snapshots, metadados de versão com cache em disco
  (manifesto válido por 1 h; sem rede, usa o cache; sem cache, erro
  honesto) e verificação do SHA-1 do metadado quando o manifesto o
  fornece.
- `metadata-parser`: parsing/validação do version JSON (client JAR,
  asset index, Java, bibliotecas, argumentos), regras de
  bibliotecas por SO/arquitetura (semântica real da Mojang: sem
  regra correspondente, a biblioteca não é usada) e expansão de
  argumentos JVM/jogo com substituição de placeholders.
- `download-manager`: downloads com retry (1 tentativa + 3
  retries — 4 no total, backoff exponencial, só para erros
  transitórios), retomada com `Range`,
  cache por hash/tamanho (destino válido não é baixado de novo),
  validação SHA-1/tamanho e escrita atômica via `.part`.
- `library-resolver`: bibliotecas aplicáveis à plataforma, natives
  por classificador, classpath na ordem do version JSON e extração
  de natives com exclusões e proteção contra zip-slip.
- `asset-manager`: índice de assets com cache, objetos por hash
  (`assets/objects/<2 hex>/<hash>`), download só do que falta,
  com até 4 downloads concorrentes (o índice da 1.21 tem ~3900
  objetos; sequencial seria lento demais).
- Instalação transacional (`install_vanilla`): staging em
  `staging/<instance-id>`, download e validação de tudo, extração
  de natives, verificação do staging, promoção para as
  raízes compartilhadas (`meta/versions/`, `libraries/`,
  `assets/`) e só então a instância é marcada como
  `Installed` — com registro de cada arquivo em `installed_files`.
  Falha ou cancelamento não marca a instância como instalada; o
  staging é mantido (com marcador de versão) para que uma nova
  tentativa retome os arquivos já baixados e validados em vez de
  recomeçar do zero, e é removido só no sucesso.
- SQLite migrado para `user_version = 2` (tabela `installed_files`),
  com backup automático do banco v1 (`stratus.db.v1.bak`) antes da
  migração — migração testada com banco v1 real.
- Comandos Tauri (Fase 2): `get_game_versions` e `install_vanilla`,
  com progresso real via o `JobManager` da Fase 1 (estágios +
  bytes, atualizados no máximo a cada 250 ms).
- Frontend: estado de instalação no painel de detalhes (não
  instalada / instalando com progresso e estágio reais / instalada
  / falha com erro e retry), botão Instalar Vanilla, e lista de
  versões do manifesto (releases + snapshots) no formulário de
  criação — sem versões fixas no código; sem rede, estado de erro
  com retry. A sidebar mostra o estado real da instância atual.

## O que está pronto (Fase 3 — Java e execução)

- Novos crates de domínio (sem dependência de Tauri/frontend):
  `java-manager` e `launch-engine`.
- `java-manager`: detecção de Java instalado (PATH, `JAVA_HOME` e
  diretórios comuns do SO: `/usr/lib/jvm`, `/opt/java`,
  `%ProgramFiles%\Java`, `/Library/Java/JavaVirtualMachines`,
  `~/.sdkman/candidates/java`, …), identificação de versão
  (parse de `java -version`), fornecedor (Temurin, Zulu, Oracle,
  GraalVM, Microsoft, Corretto, OpenJDK) e arquitetura (via
  `-XshowSettings:properties`, `os.arch`), validação de versão /
  arquitetura contra o `javaVersion` do version JSON, e seleção do
  melhor Java (match exato de major, depois o menor major acima do
  exigido). A detecção do sistema continua existindo como API da
  biblioteca, mas **o lançamento nunca usa o Java do computador**:
  só entram os runtimes gerenciados pelo launcher (abaixo). A
  escolha por instância é persistida em `instance.json` / SQLite
  e nunca é substituída sem confirmação — e só aceita um runtime
  gerenciado; um caminho fora de `<data-root>/java/` é ignorado
  no lançamento (com aviso no log) em vez de executado.
  **Download de runtimes**: novo crate `java-runtime` baixa os
  runtimes da Mojang a partir do índice público
  (`launchermeta.mojang.com/v1/products/java-runtime/…/all.json`,
  o mesmo do launcher oficial), com validação SHA-1/tamanho por
  arquivo, em `<data-root>/java/<componente>/<versão>/`. O
  `java-manager` detecta os runtimes gerenciados
  (`JavaSource::Managed`). **Auto-download no Jogar**: quando a
  versão exige um Java que ainda não está instalado, o lançamento
  baixa o runtime da Mojang (`javaVersion.component` do version
  JSON, ou o componente do major) dentro do job `Launch`, com
  estágio ("Baixando Java 17…") e progresso em bytes — e só
  depois inicia o jogo. Um runtime já instalado e válido nunca é
  re-baixado. Sem internet na primeira vez, o job falha com erro
  claro em português e o jogo não inicia. Os comandos
  `list_java_runtimes` / `install_java_runtime` /
  `install_java_runtime_for_instance` / `remove_java_runtime`
  pré-baixam, listam e removem runtimes (seção própria em
  Configurações, com botões de baixar/remover por major); a
  remoção é recusada enquanto um jogo usa o runtime.
- `launch-engine`: montagem do comando Java a partir do version
  JSON instalado (classpath = client JAR + bibliotecas na ordem do
  version JSON, via `library-resolver`; argumentos JVM do
  metadado com `${placeholders}` substituídos +
  `-Xms`/`-Xmx` da instância + JVM args customizados; argumentos
  do jogo com `auth_player_name`, `version_name`,
  `game_directory`, `assets_root`, `assets_index_name`,
  `auth_uuid`, `auth_access_token`, `user_type`, `version_type` +
  game args customizados + `--width`/`--height` quando há
  resolução), sempre como vetor de argumentos — nunca como string
  de shell. O processo é iniciado com stdout/stderr capturados em
  tempo real, monitorado por PID/handle (nunca por nome) e pode
  ser parado (SIGTERM, com SIGKILL após 5 s de tolerância); o
  código de saída é reportado (`None` quando terminado por sinal).
- Sessão **offline** até a Fase 4: nome `Player`, UUID offline
  padrão (MD5 de `OfflinePlayer:<nome>`, a mesma construção do
  servidor Vanilla em modo offline) e token `"0"`. Nenhum token
  Microsoft é inventado: a interface diz que a sessão é offline,
  e servidores que exigem autenticação vão recusá-la.
- Integração em `instance-manager`: `launch_instance` (só Vanilla
  instalada, só um jogo por instância, Java válido obrigatório),
  `stop_instance`, `launch_status`, `game_logs`,
  `set_instance_java` (só runtimes gerenciados) e
  `remove_java_runtime`, com o job `Launch`
  (concluído com código 0, falhado com código diferente de zero,
  cancelado quando o usuário para o jogo) e eventos `game-log` /
  `game-exited` (novos em `launcher-core`).
- Comandos Tauri (Fase 3): `set_instance_java`,
  `launch_instance`, `stop_instance`, `get_launch_status` e
  `get_game_logs`; runtimes: `list_java_runtimes`,
  `install_java_runtime`, `install_java_runtime_for_instance` e
  `remove_java_runtime`.
- Frontend: botão Jogar habilitado de verdade nas condições reais
  (Vanilla instalada + Java válido), botão Parar enquanto o jogo
  roda, estado de execução (rodando/parado, na sidebar, no card e
  no painel), seletor de Java por instância com o requisito da
  versão, e tela de logs em tempo real na instância (stdout/stderr,
  com rolagem automática). Sem dados fictícios. O visual segue o
  mockup (doc 14 v1.1).

## O que está pronto (Fase 4 — Contas)

- Novo crate de domínio (sem dependência de Tauri/frontend):
  `auth-manager`.
- Fluxo completo Microsoft → Xbox Live → XSTS → Minecraft
  Services → perfil, implementado a partir das specs públicas
  (sem copiar código de outros launchers): Authorization Code
  com PKCE (verifier de 32 bytes, challenge S256 — vetor de
  teste da RFC 7636 verificado), cliente público, sem secret.
  Valores fixos do app registrado (ver `AUTH_MICROSOFT.md`):
  client ID `3f7878b8-0689-4b1e-89b4-44e468963294`, redirect URI
  loopback `http://localhost` (qualquer porta efêmera; registrado
  no Entra em Mobile and desktop applications), endpoints
  `consumers` de autorização/token, escopo
  `XboxLive.signin offline_access`. O client ID é configurável
  por instalação em `config.json` (`auth.microsoft_client_id`)
  caso o app seja recriado no Entra — o redirect registrado tem
  que continuar sendo o mesmo. O redirect antigo
  (`https://login.microsoftonline.com/common/oauth2/nativeclient`)
  continua registrado no Entra só para versões antigas do
  launcher; o código atual não o envia mais.
- **Como o código volta (OAuth loopback):** cada tentativa de
  login abre um servidor HTTP temporário em `127.0.0.1` com uma
  porta livre e usa `http://localhost:<porta>` como redirect URI
  — o mesmo valor na URL de autorização e na troca do código.
  A URL de autorização é aberta no **navegador do sistema** e,
  depois do login, a Microsoft devolve o navegador para o
  endereço local, onde o servidor recebe o `?code=...&state=...`
  diretamente: não há nada para copiar ou colar. O `state` é
  conferido com o do login pendente (que expira em 10 minutos),
  callbacks com `state` errado são ignorados, só o primeiro
  callback válido é aceito e o servidor é encerrado depois dele
  (ou por timeout/cancelamento). O verifier PKCE fica só na
  memória do login pendente. Essa abordagem está documentada no
  `auth-manager` (`src/lib.rs`, `src/loopback.rs`).
- **Login por device code (alternativa):** se o login pelo
  navegador não funcionar (por exemplo, se o endereço local
  estiver bloqueado), a tela de Contas oferece "Entrar com
  código": o launcher mostra um código curto, você o digita em
  `microsoft.com/link` em outro aparelho ou aba do navegador e
  autoriza o app — o login completa sozinho. Não usa redirect
  URI nem PKCE, e a cadeia de login (Xbox Live → XSTS →
  Minecraft Services → perfil) é a mesma do login pelo
  navegador. O erro 403 de "aguardando aprovação" da API do
  Minecraft vale para os dois métodos. Implementação em
  `auth-manager` (`src/device_code.rs`).
- Erros XSTS (`XErr`) mapeados para mensagens legíveis — conta
  sem Xbox Live (2148916233), região sem Xbox Live
  (2148916235), conta infantil precisando de permissão de adulto
  (2148916236/2148916237/2148916238) — e perfil 404 tratado
  como "a conta não possui Minecraft: Java Edition".
- **Tokens:** o refresh token Microsoft fica **somente** no
  armazenamento seguro do SO (crate `keyring`: Credential
  Manager no Windows, Keychain no macOS, Secret Service no
  Linux). O access token do Minecraft fica só em memória, num
  cache que expira com ele. Nada de token vai para o SQLite, o
  arquivo de contas, logs ou diagnósticos — os testes verificam
  que o arquivo de contas não contém nenhum token. Metadados da
  conta (nome, UUID, URL da skin, status) ficam em
  `<data-root>/accounts/accounts.json` (escrita atômica).
- Renovação automática: a sessão de lançamento usa o token em
  cache enquanto válido e renova pelo refresh token antes de
  expirar; o refresh gira o refresh token quando o serviço
  devolve um novo. Logout (`remove_account`) apaga o refresh
  token do keyring e o registro local — não existe endpoint de
  revogação para este fluxo de cliente público; a autorização
  no site da Microsoft pode ser revogada em
  account.microsoft.com, e a tela de Contas diz isso.
- Integração ao lançamento: com uma conta padrão, o
  `launch_instance` usa `AuthInfo::microsoft` (nome, UUID e
  token reais, `user_type = "msa"`); sem conta, mantém a sessão
  offline honesta da Fase 3. Se a conta padrão existe mas o
  login não pode ser renovado, o lançamento falha com erro
  explicativo em vez de cair silenciosamente para offline.
- Comandos Tauri (Fase 4): `begin_account_login`,
  `finish_account_login`, `cancel_account_login`, `list_accounts`,
  `get_default_account`, `set_default_account`, `remove_account`,
  `refresh_account`.
- Frontend: tela Contas com avatar (skin do perfil), nome,
  UUID, tipo de conta e estado da autenticação, adicionar /
  remover / renovar conta e escolher a conta padrão, e estado
  honesto sem conta. O topo mostra o nome do jogador da conta
  padrão (ou "Convidado" sem conta), e o painel de detalhes
  mostra qual sessão o Jogar vai usar. Tokens nunca são
  exibidos. O visual segue o mockup (doc 14 v1.1).
- **Aprovação da Microsoft:** apps novos precisam de aprovação
  para a API do Minecraft (`https://aka.ms/mce-reviewappid`);
  sem ela, `api.minecraftservices.com` retorna **403**. Isso é
  tratado como estado próprio — `AuthError::MinecraftNotApproved`
  (`minecraft_not_approved: ...`) — e a tela de Contas mostra
  "Aguardando aprovação da Microsoft", explicando que não é
  erro do launcher. Documentado também em `AUTH_MICROSOFT.md`.

## O que está pronto (Fase 5 — Loaders)

- Novo crate `loader-manager` (adaptadores isolados por loader,
  sem depender de Tauri/frontend no domínio): cada loader tem
  seu parsing e validação próprios — nenhum formato de perfil é
  presumido igual ao dos outros.
- **Fabric** — lista de versões da meta API oficial
  (`meta.fabricmc.net/v2/versions/loader/{mc}`) e perfil
  (`…/profile/json`): instalação completa e transacional
  (staging → validação → promoção, nunca marca como instalado
  antes), com bibliotecas baixadas e validadas por SHA-1,
  natives extraídos e perfil persistido.
- **Quilt** — mesma forma, via meta API oficial
  (`meta.quiltmc.org/v3/versions/loader/{mc}`); os perfis da
  Quilt não trazem hash/tamanho, então o instalador verifica
  via sidecar `.sha1` do Maven quando existe e registra o hash
  real após o download.
- **Forge e NeoForge** — instalação automática via **Meta do
  PrismLauncher** (`https://meta.prismlauncher.org/v1/`,
  pacotes `net.minecraftforge` / `net.neoforged`): o launcher
  baixa o JSON da versão e, a partir dele, baixa cada
  biblioteca do Maven oficial com validação SHA-1/tamanho,
  mais o instalador e as ferramentas do `mavenFiles`, e copia
  o jar do cliente Vanilla para o caminho Maven que o
  ForgeWrapper espera
  (`<data-root>/libraries/com/mojang/minecraft/<mc>/minecraft-<mc>-client.jar`).
  O jogo é lançado *através* do ForgeWrapper, que roda o código
  do instalador do Forge no primeiro lançamento (como o Prism
  Launcher faz) e depois invoca o `BootstrapLauncher`. O
  instalador oficial standalone nunca é executado. O Meta do
  Prism é uma dependência externa de terceiros; se ele estiver
  fora do ar ou a versão não existir lá, a instalação falha
  honestamente ("serviço de metadados indisponível") — sem
  fallback para o instalador. O instalador do Forge pede
  explicitamente para não automatizar o download e a instalação
  ("Please do not automate the download and installation of
  Forge"): o instalador standalone nunca roda, mas o seu código
  é executado dentro do ForgeWrapper no lançamento — é a única
  forma que o Meta foi desenhado para funcionar — e quem quiser
  apoiar o projeto pode fazê-lo em https://www.patreon.com/LexManos/.
  `verify_loader_install` confere o perfil e as bibliotecas
  (id, `inheritsFrom`, mainClass comparada com a conhecida do
  loader e SHA-1 de cada biblioteca com hash) e, para
  Forge/NeoForge lançados pelo ForgeWrapper, os pré-requisitos
  do wrapper (instalador e jar do cliente nos caminhos Maven,
  argumentos `--fml.*`) antes de marcar o loader como instalado.
- Validação de combinação Minecraft / loader / Java na
  instalação: o Java exigido é o maior entre o do version JSON
  do Minecraft e o `min_java_version` publicado pelo loader;
  sem Java utilizável, a instalação falha com erro acionável.
- Lançamento com loader: o `launch-engine` mescla o perfil do
  loader instalado (mainClass, bibliotecas e argumentos JVM/do
  jogo do loader depois dos da Vanilla) e mantém o id Vanilla
  (para o client JAR e os natives); sem loader instalado, o
  lançamento é Vanilla. Instância com loader selecionado mas
  não instalado não lança.
- `remove_loader` exclui o perfil e os registros do loader,
  mantendo o jogo Vanilla; a instância pode instalar outro
  loader depois.
- Comandos Tauri (Fase 5): `get_loader_versions`,
  `install_loader`, `verify_loader_install`, `remove_loader`.
  O job `install_loader` tem progresso real via o `JobManager`
  da Fase 1 (estágios + bytes).
- Frontend: no formulário de criação, a versão do loader é um
  `<select>` alimentado pelas versões reais da API oficial do
  loader escolhido (com estado de carregamento, erro honesto e
  botão de tentar novamente; padrão: recomendada, senão a mais
  nova estável, senão a mais nova); a criação é bloqueada
  enquanto as versões não carregam. O painel de detalhes tem
  uma seção Loader com o estado de instalação (instalado /
  instalando com progresso / não instalado / falhou, com o erro
  em texto), botões **Instalar Loader**, **Verificar instalação**
  e **Remover loader**, e o aviso de que Forge/NeoForge exigem
  o instalador oficial. O botão Jogar fica habilitado quando o
  jogo está instalado **e** (Vanilla ou loader instalado), com
  o motivo quando desabilitado. Sem dados fictícios: se a rede
  ou a API do loader falhar, a interface mostra o erro. O
  visual segue o mockup (doc 14 v1.1).
- Testes da Fase 5: 34 testes (22 unitários + 4 de integração no
  `loader-manager`, contra um servidor local de fixtures com
  perfis reais — Fabric 0.16.9, Quilt 0.27.1, Forge 47.2.0 e
  NeoForge 21.1.133 extraídos dos instaladores/perfis oficiais —
  e 8 de integração no `instance-manager`, com instalação
  Fabric/Quilt completa, instalação de Forge/NeoForge via Meta
  do Prism, remoção de loader e lançamento com perfil
  mesclado). Um teste de rede
  (`live_loader_apis`, ignorado por padrão) bate nas APIs reais
  dos quatro loaders e **passa**. Nenhum teste baixa loaders ou
  o jogo de verdade fora do teste ignorado.

## O que está pronto (Fase 6 — Modpacks e provedores)

- Novos crates de domínio (sem dependência de Tauri/frontend):
  `modpack-manager`, `provider-modrinth` e `provider-curseforge`.
  Os provedores implementam o contrato `ModpackProvider`
  (definido em `modpack-manager`): pesquisa, detalhes do projeto,
  versões e resolução de arquivo por projeto/arquivo. A camada de
  instância só conhece o contrato, nunca a API de um provedor.
- **Modrinth** — API pública v2 (`api.modrinth.com`, sem chave):
  pesquisa de modpacks (faceta `project_type:modpack`, com filtros
  de versão do Minecraft e loader; consulta vazia lista os mais
  baixados), detalhes do projeto e versões (arquivos `.mrpack`
  com URL direta e SHA-1). `User-Agent` descritivo, como a
  documentação pede. O teste de rede (`live_modrinth_search`,
  ignorado por padrão) bate na API real e **passa**.
- **CurseForge** — API Core v1 (`api.curseforge.com`,
  `gameId=432`, `classId=4471`): pesquisa, detalhes do projeto,
  arquivos/versões (cada arquivo é uma versão do pacote, com
  `downloadUrl`) e resolução de um arquivo do manifesto
  (`GET /v1/mods/{id}/files/{fileId}` → URL, nome e SHA-1). A
  chave de API é lida, nesta ordem, da variável de ambiente
  `CURSEFORGE_API_KEY` e de `providers.curseforge_api_key` no
  `config.json` (obtenha uma no console do desenvolvedor
  CurseForge); **nenhuma chave é inventada ou embutida**. Sem
  chave, o provedor fica honestamente "não configurado"
  (`provider_not_configured`): pesquisa, versões e resolução
  pela API ficam indisponíveis, mas a importação de ZIPs continua
  funcionando. Share Links CurseForge (`…/minecraft/share/{code}`)
  **não são suportados**: o endpoint `shared-profile` observado
  em implementações comunitárias é indocumentado e não confirmado
  (docs/07, ADR-007); a importação de ZIP é o fallback suportado.
- **Importação ZIP** (`modpack-manager`): Modrinth (`.mrpack` —
  `modrinth.index.json` com `formatVersion: 1`, `versionId`,
  `dependencies` e `files[]` com URLs, hashes e regras de ambiente)
  e CurseForge (ZIP de exportação —
  `manifest.json` com `manifestType: "minecraftModpack"`,
  `minecraft.modLoaders` e `files[]` com `projectID`/`fileID`,
  mais `modlist.html` lido só para exibição). O arquivo é
  inspecionado **antes** de extrair: caminhos absolutos e `..`
  são rejeitados, há limites de entradas (10.000), tamanho total
  (1 GiB), tamanho por entrada (512 MiB) e taxa de expansão
  (100x, contra zip bomb), symlinks são ignorados, e **nada do
  pacote é executado** — a importação só escreve arquivos.
- **Resolução de arquivos**: arquivos Modrinth resolvem pelas
  URLs do manifesto; arquivos CurseForge resolvem pela API (nome
  real do arquivo vira `mods/<nome>`). Arquivos que não podem ser
  resolvidos (sem chave, arquivo removido, sem URL de download)
  são **reportados, não fatais**: a importação continua com os
  arquivos que tem, e os indisponíveis ficam registrados em
  `<instância>/modpack.json` e visíveis pela interface.
- **Importação em nova instância** (`import_modpack`): o
  manifesto é lido antes de criar a instância (um arquivo inválido
  não deixa instância órfã); depois, num job `InstallModpack` com
  progresso real, o jogo Vanilla é instalado como job filho
  `InstallGame` (o mesmo instalador transacional da Fase 2, com
  staging e retomada), o loader como job filho `InstallLoader`
  (Fabric/Quilt e Forge/NeoForge via Meta do Prism), os arquivos do manifesto são
  baixados com validação SHA-1/tamanho, e os overrides são
  extraídos para o diretório do jogo (`minecraft/`). A falha do jogo falha a
  importação; a falha do loader não (o erro fica visível na
  instância). A origem do pacote fica em `instance.json`
  (`modpack`) e o registro completo em `modpack.json`.
- **Exportação** (`export_modpack`): gera `.mrpack` (Modrinth) ou
  ZIP CurseForge (`manifest.json` + `modlist.html`) a partir do
  registro de importação, **referenciando** os arquivos (URLs de
  download / ids de projeto e arquivo) em vez de redistribuir
  JARs de mods; só a configuração do pacote vai para `overrides`
  (`config/`, `resourcepacks/`, `shaderpacks/`, `kubejs/`,
  `options.txt`, `servers.dat`). Arquivos que o formato de destino
  não consegue representar são listados em `skipped`, não
  descartados em silêncio.
- Comandos Tauri (Fase 6): `get_provider_status`,
  `search_modpacks`, `get_modpack_project`, `get_modpack_versions`,
  `import_modpack`, `export_modpack` e `get_instance_modpack`.
- Frontend: página **Modpacks** com abas Modrinth/CurseForge,
  pesquisa real (termo, versão do Minecraft, loader), detalhes e
  versões com compatibilidade, instalação em nova instância,
  importação por ZIP com seletor de arquivo
  (`@tauri-apps/plugin-dialog`, com campo de caminho como
  fallback), e estados honestos (sem provedor configurado, sem
  resultados, erro de rede com retry). A Biblioteca mostra
  "Modpacks em Destaque" com os modpacks mais baixados do
  Modrinth, de verdade. Sem dados fictícios: nenhum modpack de
  exemplo. O visual segue o mockup (doc 14 v1.1).
- Testes da Fase 6: 34 testes (20 unitários no
  `modpack-manager` — parsing dos dois manifests, `modlist.html`,
  validação de ZIP e de caminhos, exportação com round-trip —
  4 unitários no `provider-modrinth` + 4 no
  `provider-curseforge` — parsing das respostas das APIs e o
  estado não-configurado — 2 de integração no `modpack-manager`,
  2 no `provider-modrinth` e 2 no `provider-curseforge` contra
  servidores locais de fixtures, e 4 de integração no
  `instance-manager` — importação `.mrpack` e de versão Modrinth
  de ponta a ponta contra fixtures, manifesto CurseForge sem chave
  com arquivo indisponível reportado, ZIP com path traversal
  rejeitado antes de criar a instância, e exportação nos dois
  formatos). Um teste de rede (`live_modrinth_search`, ignorado
  por padrão) bate na API real do Modrinth e **passa**. Nenhum
  teste baixa modpacks ou o jogo de verdade fora do teste
  ignorado, e nenhum teste da CurseForge bate na API real (ela
  exige uma chave, que o repositório não inventa nem embute).

## O que está pronto (Fase 7 — Gestão avançada)

- Novo crate de domínio (sem dependência de Tauri/frontend):
  `mod-manager`.
- **Mods** — lista os mods de `mods/` com nome, versão, autor e
  descrição lidos do JAR quando há metadados (`fabric.mod.json`,
  `quilt.mod.json` ou `META-INF/mods.toml` para Forge/NeoForge;
  um JAR sem metadados legíveis aparece com o nome do arquivo —
  o mod nunca é executado). Habilitar/desabilitar renomeia o
  arquivo entre `.jar` e `.jar.disabled`; remover apaga o
  arquivo; adicionar copia um `.jar` local validado (precisa
  abrir como ZIP, até 512 MiB). Nomes com separadores de caminho
  são rejeitados.
- **Resource packs** — lista `resourcepacks/` (`.zip` e pastas,
  com descrição do `pack.mcmeta` quando legível) e
  habilita/desabilita pela lista `resourcePacks` do
  `options.txt`, que é reescrito preservando as outras linhas.
- **Shaders** — lista `shaderpacks/` e habilita/desabilita pela
  chave `shaderPack` do `options.txt` (convenção OptiFine: um
  único shader selecionado). O Iris guarda a seleção em
  `config/iris.properties`, então um shader escolhido só no Iris
  aparece como desabilitado aqui — a interface diz isso.
- **Mundos** — lista `saves/` (nome, tamanho, data de
  modificação, se tem `level.dat`), remove o diretório do mundo
  e adiciona um mundo a partir de um `.zip` local com
  `level.dat` na raiz ou numa única pasta de nível superior,
  validado com as mesmas regras do importador de modpacks
  (sem path traversal, limites de entradas/tamanho/expansão,
  symlinks ignorados, nada executado). Mundos não têm
  ativar/desativar — o Minecraft os escolhe dentro do jogo.
- **Duplicação** — copia o diretório inteiro da instância para
  uma nova instância (novo UUID, nome `<nome> (cópia)`, com
  número quando preciso), mantendo o estado de instalação.
- **Backup e restauração** — exporta a instância para um ZIP
  (`backup.json` + `instance.json` + dados do usuário:
  `saves/`, `mods/`, `resourcepacks/`, `shaderpacks/`,
  `config/`, `options.txt`; os arquivos do jogo — que ficam nas
  raízes compartilhadas (`meta/versions/`, `libraries/`,
  `assets/`) — **não** vão no backup e são
  baixados de novo com "Instalar Vanilla" depois da
  restauração). A restauração inspeciona o ZIP antes de criar
  qualquer coisa (mesmas validações da Fase 6) e cria uma nova
  instância, que começa como não instalada. O botão Duplicar,
  antes desabilitado, funciona de verdade.
- **Diagnóstico** — exporta um relatório JSON
  (`<data-root>/diagnostics/stratus-diagnostics-<data>.json`)
  com versões do launcher/Java/SO, instâncias, jobs recentes e
  um resumo da configuração. Antes de escrever, o relatório é
  redigido: valores sob chaves de segredo (`token`, `secret`,
  `password`, `api_key`, …) viram `[redacted]`, o diretório
  pessoal vira `~` e sequências longas parecidas com token são
  mascaradas. Nenhum token, senha ou chave de API é incluído.
- Mutações de conteúdo são recusadas enquanto o jogo roda na
  instância (o jogo pode estar lendo esses arquivos).
- Comandos Tauri (Fase 7): `list_mods`, `set_mod_enabled`,
  `remove_mod`, `add_mod`, `list_resource_packs`,
  `set_resource_pack_enabled`, `remove_resource_pack`,
  `add_resource_pack`, `list_shaders`, `set_shader_enabled`,
  `remove_shader`, `add_shader`, `list_worlds`, `remove_world`,
  `add_world`, `duplicate_instance`, `backup_instance`,
  `restore_instance` e `export_diagnostics`.
- Frontend: abas Mods / Resource Packs / Shaders / Mundos no
  painel de detalhes da instância (com contagens reais) e na
  página Mods, com as ações reais (habilitar/desabilitar,
  remover com confirmação, adicionar por seletor de arquivo
  com campo de caminho como fallback); botões Duplicar, Backup
  e Restaurar no painel de detalhes; seção Diagnóstico em
  Configurações, com exportação. Sem dados fictícios. O visual
  segue o mockup (doc 14 v1.1).
- Testes da Fase 7: 31 testes (26 unitários no `mod-manager` —
  metadados Fabric/Quilt/Forge, `options.txt`, packs/shaders/
  mundos, backup com traversal rejeitado, redação de
  diagnóstico — 3 de integração no `mod-manager` — ciclo de
  conteúdo completo, backup/restauração com round-trip,
  diagnóstico sem segredos — e 2 de integração no
  `instance-manager` — ciclo de mods pelo gerenciador,
  duplicar + backup + restaurar + diagnóstico). Nenhum teste
  baixa mods ou o jogo de verdade; os `.jar` de teste são ZIPs
  mínimos com um `fabric.mod.json`.

## O que está pronto (Extra da Fase 7 — Compartilhamento de modpacks por código)

- **Sem servidor, sem código curto**: o código é autocontido
  (`modpack-manager/src/share.rs`). Formato versionado
  `STRATUS1-<base64url(deflate(JSON compacto))>`, com
  `format_version: 1` dentro do JSON; o JSON é comprimido com
  DEFLATE (`flate2`, já dependência transitiva via `zip`) para
  o código continuar copiável mesmo com muitos arquivos. O
  link é `stratus://modpack?code=<código>`; a importação aceita
  o código cru ou o link (inclusive com o parâmetro
  percent-encoded). Nenhum domínio `https` próprio foi
  inventado e nenhum protocolo foi registrado fora do que o
  Tauri já suporta. O Share Link oficial da CurseForge continua
  **não** suportado (ADR-007).
- **Conteúdo do código**: só o nome do pacote, a versão do
  jogo, o loader + versão e a lista de arquivos — cada arquivo
  com provedor (`modrinth`/`curseforge`), `project_id` e
  `file_id` (CurseForge) ou `url` + `sha1` + `size` + `path`
  (Modrinth; arquivos CurseForge guardam a URL resolvida
  quando conhecida, para resolverem mesmo sem chave de API).
- **Limite honesto**: overrides/configs **não** vão no código.
  A geração avisa e a interface diz isso; a fidelidade total
  continua sendo a exportação `.mrpack` da Fase 6. Arquivos do
  registro de importação sem URL nem ids de projeto/arquivo
  ficam em `skipped`, não são descartados em silêncio. Um
  código pode ficar longo em pacotes grandes (o JSON é limitado
  a 256 KiB e a 500 arquivos).
- **Validação na decodificação** (antes de criar instância ou
  baixar qualquer coisa): prefixo, base64url, DEFLATE, JSON ≤
  256 KiB, ≤ 500 arquivos, sem caminhos absolutos nem `..`,
  SHA-1 em hex válido quando presente, provedor só
  `modrinth`/`curseforge`, loader válido. Código inválido é um
  erro estruturado (`modpack_share_code`) e não deixa instância
  órfã. Nada do código é executado.
- **Importação** (`import_modpack_from_code`): constrói o
  equivalente a `ParsedModpack` em memória a partir do código
  decodificado e segue o mesmo job `InstallModpack` da Fase 6
  (filhos `InstallGame`/`InstallLoader`, `resolve_files`,
  validação SHA-1, indisponíveis reportados) — exceto a
  extração de overrides, que não existe sem arquivo. A origem
  fica registrada em `instance.json` (`modpack.provider:
  "share-code"`) e em `modpack.json` (`source: "share-code"`),
  sem guardar o código cru.
- Comandos Tauri (extra): `generate_modpack_share_code` e
  `import_modpack_from_code` (DTOs com `api_version = 1`).
- Frontend: na página **Modpacks**, seção Compartilhar (gera o
  código e o link de uma instância importada de modpack, com
  copiar código / copiar link e o aviso sobre overrides) e
  seção Importar por código (código ou link `stratus://`, com
  nome opcional). Sem dados fictícios. O visual segue o mockup
  (doc 14 v1.1).
- Testes do extra: 14 unitários no `modpack-manager`
  (round-trip código ↔ payload, link `stratus://` e
  percent-encoded, rejeição de prefixo errado, código truncado
  e adulterado, payload grande demais, mais de 500 arquivos,
  path traversal, provedor desconhecido, SHA-1 inválido,
  loader inválido, arquivo Modrinth sem URL e CurseForge sem
  ids, geração a partir do registro com `skipped`) e 4 de
  integração no `instance-manager` (importação por código e por
  link contra fixtures locais, código inválido sem criar
  instância, round-trip exportar → gerar código → importar
  preservando jogo/loader/arquivos e provando que os overrides
  não acompanham o código, e geração recusada para instância
  sem registro de modpack).

## O que está pronto (Fase 8 — Lançamento)

- **Testes de regressão** (2026-12-05, ver "Resultado verificado
  — Fase 8" em Testar): **199 testes Rust passando, 4 ignorados**,
  nos 17 crates; `npm run build` passando (1610 módulos);
  `cargo fmt --check` passando; `cargo clippy --all-targets` sem
  erros (só avisos pré-existentes das Fases 1/2/6/7).
  `crates/instance-manager/tests/import_modpack.rs` tinha ficado
  de fora da regressão por um aviso de segurança do sistema
  durante o extra de compartilhamento; o usuário confirmou a
  execução em 2026-12-05 ~06:51 -03 e os **4 testes passaram**
  (ver "Resultado verificado — Fase 8" em Testar).
- **Preview atualizada**: `preview/preview-1672x941.png` foi
  gerada de novo a partir do build atual do frontend (servido
  localmente, com o backend substituído apenas por um stub de
  estado limpo — zero instâncias, zero jobs, sem conta — que vive
  só em `/tmp`, nunca no repositório; mesma técnica da Fase 1).
  O frontend mudou desde a preview da Fase 1 (páginas Modpacks/
  Mods/Contas e o compartilhamento por código), então a captura
  antiga estava desatualizada.
- **Atualizador (documentado, não configurado)**: o mecanismo
  escolhido é o **plugin updater do Tauri 2**
  (`tauri-plugin-updater`): o app consulta um manifesto JSON de
  atualização por HTTPS, verifica a assinatura da atualização
  (assinatura Ed25519 do artefato, chave pública embutida em
  `tauri.conf.json`) e baixa/instala a nova versão. Ele **não
  está configurado nesta versão**: não há dependência do plugin
  em `apps/desktop/Cargo.toml`, não há endpoint nem chave, e
  nenhuma URL foi inventada — não existe servidor de updates do
  Stratus. Para ativar, é preciso: (1) um lugar público para
  hospedar os artefatos e o manifesto (ex.: GitHub Releases, que
  o plugin suporta com endpoint configurável); (2) gerar o par
  de chaves com `cargo tauri signer generate`; (3) guardar a
  chave privada fora do repositório; (4) colocar a chave pública
  e a URL do manifesto em `tauri.conf.json` (`plugins.updater`)
  e assinar cada release com `cargo tauri signer sign`. Até lá,
  atualizar é baixar o instalador novo e rodar por cima — o
  diretório de dados e as instâncias são preservados.
- **Builds por plataforma**: o alvo inicial é o **Windows**; o
  build de **Linux** foi validado neste VM em 2026-12-05 (ver
  "Build no Linux") e o de macOS usa o mesmo `cargo tauri
  build`, cada um na sua máquina (ou num runner de CI por
  plataforma — ver `.github/workflows/build.yml`). Não foi
  tentada compilação cruzada. Pré-requisitos e saídas por
  plataforma:
  - **Windows** (alvo inicial): Rust estável via rustup, Node
    24, Visual Studio Build Tools (ferramentas de build C++) e
    WebView2 (já vem no Windows 10/11). `cd apps/desktop &&
    cargo tauri build` gera o instalador NSIS (`.exe`) e, com o
    WiX Toolset 3.x instalado, o MSI. Artefato esperado:
    `target/release/bundle/nsis/Stratus Launcher_0.1.0_x64-setup.exe`.
  - **Linux**: Rust, Node 24, `cargo tauri` (CLI 2.x, ver
    "Build no Linux") e as bibliotecas de sistema do Tauri 2
    (`libwebkit2gtk-4.1-dev`, `libgtk-3-dev`,
    `libayatana-appindicator3-dev`, `librsvg2-dev`, `libssl-dev`,
    `libsoup-3.0-dev`, `pkg-config`, `build-essential` — as
    mesmas listadas em Instalar). `cargo tauri build --bundles
    deb,appimage` gera o `.deb` e o `.AppImage` em
    `target/release/bundle/`. Para rodar o AppImage no Ubuntu
    24.04 é preciso `libfuse2t64` (o sistema não o traz por
    padrão).
  - **macOS**: Rust, Node 24 e Xcode Command Line Tools.
    `cargo tauri build` gera o `.app` e o `.dmg` em
    `target/release/bundle/`. Assinatura/notarização exigem uma
    conta Apple Developer (ver Assinatura abaixo).
  - Em todas as plataformas, `cargo tauri build` roda
    `npm run build` do frontend antes (ver `tauri.conf.json`).
- **Assinatura de artefatos (não feita)**: nenhum artefato foi
  assinado — não há certificados disponíveis. O que seria
  necessário para assinar de verdade: no **Windows**, um
  certificado de assinatura de código (OV ou EV) e o
  `signtool`, configurado em `tauri.conf.json`
  (`bundle.windows.certificateThumbprint` / senha); sem ele, o
  Windows SmartScreen avisa na primeira instalação. No
  **macOS**, um certificado Developer ID Application + Apple
  Developer ID e notarização (`bundle.macos.signingIdentity`,
  `notarize` no CI); sem isso, o Gatekeeper bloqueia o `.app`
  baixado. No **Linux**, não há assinatura de binário exigida
  (o `.deb` pode ser assinado com GPG, opcional). As chaves e
  certificados nunca entram no repositório.
- **Página de releases e documentação**: este README é a
  documentação de release da versão **0.1.0-dev** (o que está
  pronto por fase, limitações conhecidas, como instalar/rodar/
  testar, privacidade e licenças). **Não há página de releases
  pública ainda**: não existe repositório Git deste projeto
  neste workspace nem hospedagem escolhida — para publicar uma
  release seria preciso criar o repositório, subir o código
  (sem `target/`, `node_modules/`, `frontend/dist/` e sem
  segredos) e anexar os instaladores assinados de cada
  plataforma, com as notas de versão resumindo as Fases 1–8.
  O zip de entrega do código-fonte está em
  `~/workspace/your_files/stratus-launcher.zip` (ver
  `FINAL_DELIVERY.md`).
- **Política de privacidade e licenças**: `PRIVACY.md` (sem
  telemetria; tokens só no keyring do SO; dados locais; rede só
  com Mojang/Microsoft, loaders, Modrinth e CurseForge, por ação
  do usuário) e `LICENSE` (MIT) — resumo na seção "Privacidade
  e licenças" abaixo. Licenças das dependências principais
  verificadas no registro local: Tauri Apache-2.0/MIT, Tokio
  MIT, reqwest MIT/Apache-2.0, rusqlite MIT, serde MIT/
  Apache-2.0, `zip` MIT, `keyring` MIT/Apache-2.0, React MIT,
  Vite MIT, lucide-react ISC, `@tauri-apps/api`
  Apache-2.0/MIT. A lista completa de dependências está em
  `Cargo.lock` / `frontend/package-lock.json`.
- **Consistência com os docs de planejamento**: conferido que
  `AUTH_MICROSOFT.md` e o código usam o mesmo client ID
  (`3f7878b8-0689-4b1e-89b4-44e468963294`) e redirect URI
  loopback (`http://localhost`, porta efêmera por tentativa) —
  o client ID **não foi alterado**; o redirect mudou do valor
  nativo antigo para o loopback em 2026-12-05 (ver
  `AUTH_MICROSOFT.md`). O frontend segue o doc 14 v1.1
  (sidebar PT-BR, hero com arte própria, estados honestos). A
  versão exibida vem de fonte única (`__APP_VERSION__`,
  `0.1.0`) — a divergência antiga (`v1.0.0-dev` na sidebar vs
  `0.1.0` no pacote) foi corrigida na estabilização.

## Privacidade e licenças

- **Privacidade** (`PRIVACY.md`): o launcher não tem telemetria,
  conta própria, servidor próprio nem publicidade. Dados de
  configuração, instâncias e contas ficam só na máquina do
  usuário; o refresh token Microsoft fica somente no keyring do
  SO e o access token do Minecraft somente em memória — nenhum
  token vai para arquivos, logs ou diagnósticos (o diagnóstico
  é redigido antes de escrever). Rede só com Mojang, Microsoft/
  Xbox/Minecraft Services, APIs de loaders, Meta do
  PrismLauncher (versões Forge/NeoForge), Modrinth e CurseForge,
  sempre por ação do usuário. A chave de API da CurseForge, quando
  informada, fica no `config.json` local em texto puro (ou só na
  variável de ambiente `CURSEFORGE_API_KEY`, se preferir).
- **Licença do projeto**: MIT (`LICENSE`, copyright 2026
  Alexsandre). O código é independente — nada foi copiado do
  PrismLauncher (ADR-004).
- **Minecraft**: marca da Mojang/Microsoft. O Stratus Launcher
  não é afiliado à Mojang ou à Microsoft, não redistribui o jogo
  (o client é baixado dos servidores da Mojang pela conta do
  usuário) e não inclui texturas, sons ou outros assets do
  Minecraft — a arte da interface é própria (gradientes e SVG).
- **Mods e modpacks**: pertencem aos seus autores; o launcher
  baixa os arquivos dos provedores oficiais (Modrinth,
  CurseForge) e respeita os termos deles — a exportação
  referencia os arquivos em vez de redistribuir JARs.
- **Dependências**: licenças permissivas (MIT/Apache-2.0/ISC,
  ver a seção da Fase 8); nenhuma dependência copyleft forte no
  grafo direto.

## Pendente de confirmação do usuário

- `crates/instance-manager/tests/import_modpack.rs` (Fase 6,
  importação de modpacks) tinha ficado fora da regressão da
  Fase 8 por um aviso de segurança do sistema durante o extra de
  compartilhamento. O usuário confirmou a execução em
  2026-12-05 ~06:51 -03 e os **4 testes passaram** — nada mais
  pendente neste item.

## Depois do lançamento (próximos passos)

- Criar o repositório Git e a CI por plataforma (doc 10:
  `cargo fmt --check`, `cargo clippy --workspace --all-targets`,
  `cargo test --workspace`, build do frontend, build Tauri por
  plataforma, auditoria de dependências e licenças).
- Configurar o atualizador (endpoint + chaves) e assinar os
  artefatos quando houver certificados.
- Validação em máquina real (Windows, alvo inicial): instalar
  Vanilla 1.21.1, login Microsoft com a conta do usuário,
  lançar o jogo (offline e com sessão Microsoft), instalar um
  loader Fabric, importar um modpack real — tudo pendente
  porque neste VM não há Java, navegador com sessão Microsoft
  nem Secret Service (ver "Limitação conhecida" abaixo).
- Aguardar a aprovação da API do Minecraft pela Microsoft
  (`https://aka.ms/mce-reviewappid`) para o login funcionar de
  ponta a ponta.
- Atualizar as dependências com advisories do `cargo audit`
  (ver AUDIT.md, A-8): `zip` 4→9 e `rusqlite`/`libsqlite3-sys`
  (major bumps, com revisão de API); exposição atual analisada
  como baixa.

## Instalar

Pré-requisitos:

- Rust estável via rustup (`~/.cargo/bin/cargo`) — versão usada:
  cargo/rustc **1.100.1**.
- Node **v24.22.1** e npm **10.9.4**.
- Para compilar o app Tauri no Linux, as bibliotecas de sistema do
  Tauri 2: `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`,
  `libayatana-appindicator3-dev`, `librsvg2-dev`, `libssl-dev`,
  `libsoup-3.0-dev`, `pkg-config`, `build-essential`, `curl`,
  `wget`, `file`, `libxdo-dev`, `patchelf`.

```sh
git clone <repositório> stratus-launcher
cd stratus-launcher
cd frontend && npm install && cd ..
```

## Rodar

Desenvolvimento (Tauri + Vite):

```sh
cd apps/desktop
cargo tauri dev
```

Ou, só o frontend no navegador (sem backend — os comandos Tauri
falham e a interface mostra o estado de erro; no app real, com
zero instâncias, ela mostra o estado vazio):

```sh
cd frontend && npm run dev   # http://localhost:1420
```

Diretório de dados: por padrão, o diretório de dados do SO
(`~/.local/share/stratus-launcher` no Linux). Para desenvolvimento,
defina `STRATUS_DATA_DIR=/tmp/stratus-dev` — o app nunca toca o
diretório real do usuário quando essa variável está definida.

## Build no Linux

Validado em 2026-12-05 num Ubuntu 24.04 (sem GPU), com Rust
1.100.1, Node v24.22.1 e Tauri CLI 2.13.0.

Dependências de sistema (Tauri 2):

```sh
sudo apt-get update
sudo apt-get install -y libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev libgtk-3-dev libsoup-3.0-dev pkg-config patchelf
```

O `cargo tauri` (CLI 2.x) não vem com o toolchain — instale uma
vez:

```sh
cargo install tauri-cli --version "^2" --locked
```

Build (o `cargo tauri build` precisa rodar de dentro de
`apps/desktop`, mas a saída vai para o `target/` da raiz do
workspace):

```sh
cd frontend && npm run build && cd ..
cd apps/desktop && cargo tauri build --bundles deb,appimage
```

Artefatos:

- `target/release/stratus-launcher` — o executável.
- `target/release/bundle/deb/Stratus Launcher_0.1.0_amd64.deb`
- `target/release/bundle/appimage/Stratus Launcher_0.1.0_amd64.AppImage`

Os bundles são escolhidos na linha de comando (`--bundles`); o
`tauri.conf.json` não fixa `bundle.targets`, então o build de
Windows (MSI/NSIS) não muda. Para rodar o AppImage no Ubuntu
24.04 é preciso `libfuse2t64` (`sudo apt-get install -y
libfuse2t64`) — sem ele o AppImage não monta (ou rode com
`APPIMAGE_EXTRACT_AND_RUN=1`). O `.deb` depende de
`libwebkit2gtk-4.1-0` e `libgtk-3-0`.

Integração contínua: `.github/workflows/build.yml` roda em todo
push para `main` e em pull requests — `build-linux`
(ubuntu-24.04: testes, clippy, fmt, build `.deb` + `.AppImage`)
e `build-windows` (windows-latest: MSI + NSIS). Os artefatos de
cada run ficam em Actions → Artifacts. O workflow ainda não
rodou nenhuma vez — a primeira run (no primeiro push depois
dele) é o que valida o arquivo de verdade.

## Logs e relatórios de crash

O app registra tudo em `<diretório-de-dados>/logs/`:

- `stratus.log` — log contínuo (rotação por tamanho: 10 MiB por
  arquivo, 2 arquivos antigos mantidos). No Windows o diretório
  de dados é `%APPDATA%\stratus-launcher`, então o log fica em
  `%APPDATA%\stratus-launcher\logs\stratus.log`.
- `crash-<milissegundos>.log` — um arquivo por crash, com hora,
  thread, mensagem do panic, localização e backtrace. Se o app
  fechar sozinho, este é o primeiro arquivo a olhar; envie ele
  junto com o `stratus.log` no relato do bug.
- `alloc-error-<milissegundos>.log` — falha de alocação de
  memória (o processo aborta sem unwind, então o hook de pânico
  não a vê): hora, thread, tamanho e alinhamento da alocação que
  falhou. É o relatório que cobre o crash de "o app fechou sem
  erro" por falta de memória.
- `unexpected-exit-<milissegundos>.log` — a sessão anterior
  terminou sem desligamento limpo: hora e o último passo de job
  registrado (qual job, qual etapa). Gerado na abertura seguinte,
  junto com uma linha `ERROR` no `stratus.log`.
- `last-step.json` — último passo de job registrado (job, tipo,
  etapa, instância, hora). É sobrescrito a cada mudança de etapa;
  serve de base para o relatório acima. Não é um log de erro por
  si só.
- `shutdown-clean` — marcador interno: existe apenas se a última
  sessão fechou normalmente. Não é um log; a ausência dele junto
  com um `last-step.json` é o que caracteriza uma saída
  inesperada.

Ao reportar um crash, envie os arquivos `crash-*.log`,
`alloc-error-*.log` ou `unexpected-exit-*.log` que existirem,
junto com o `stratus.log` da mesma pasta.

Nem o log nem o relatório de crash contêm tokens, senhas ou
chaves de API — o launcher nunca registra credenciais.

## Testar

```sh
# Rust — crates de domínio (não exigem GUI; só os testes marcados
# `#[ignore]` usam a rede da Mojang/Modrinth)
cargo test -p launcher-core -p launcher-config -p launcher-storage \
  -p version-manager -p metadata-parser \
  -p download-manager -p library-resolver -p asset-manager \
  -p java-manager -p launch-engine -p auth-manager -p loader-manager \
  -p mod-manager -p modpack-manager -p provider-modrinth -p provider-curseforge
cargo test -p instance-manager --lib --test advanced --test import_modpack --test import_share_code \
  --test install_loader --test install_vanilla --test instance_crud --test launch

# Testes de rede (ignorados por padrão): manifesto real + instalação
# real completa da 1.21.1 contra a Mojang (baixa o jogo inteiro),
# e pesquisa real na API do Modrinth
cargo test -p version-manager -- --ignored live_manifest_fetch
cargo test -p loader-manager -- --ignored live_loader_apis
cargo test -p provider-modrinth -- --ignored live_modrinth_search
cargo test -p instance-manager --test install_vanilla -- --ignored --exact install_real_1_21_1

# Frontend — TypeScript + Vite
cd frontend && npm run build

# Qualidade (rustfmt/clippy instalados via `rustup component add rustfmt clippy`)
cargo fmt --all -- --check
cargo clippy -p launcher-core -p launcher-config -p launcher-storage \
  -p instance-manager -p version-manager -p metadata-parser \
  -p download-manager -p library-resolver -p asset-manager \
  -p java-manager -p launch-engine -p auth-manager -p loader-manager \
  -p mod-manager -p modpack-manager -p provider-modrinth -p provider-curseforge --all-targets
```

Resultado verificado — Fase 8 (2026-12-05):

- `cargo test` nos dezessete crates: **203 testes passando, 4 ignorados**
  (16 crates: 173 passando, 3 ignorados; `instance-manager` nos
  7 alvos listados: 30 passando, 1 ignorado — o
  `install_real_1_21_1`, de instalação real). Na regressão da
  Fase 8 eram 199; os 4 de `import_modpack.rs` tinham ficado de
  fora por um aviso de segurança do sistema e foram executados
  com confirmação do usuário em 2026-12-05 ~06:51 -03 — **4
  passando, 0 falhando**. Total anterior era
  185; o extra de compartilhamento somou 18 (14 unitários no
  `modpack-manager` + 4 de integração no `instance-manager`).
- `crates/instance-manager/tests/import_modpack.rs`: **4 testes,
  todos passando** (executado em 2026-12-05 ~06:51 -03 com
  confirmação do usuário; antes pendente por proibição de um
  aviso de segurança do sistema durante o extra de
  compartilhamento).
- `npm run build`: **passando** (`tsc -b && vite build`,
  1610 módulos).
- `cargo fmt --all -- --check`: **passando**.
- `cargo clippy --all-targets` nos crates de domínio: **sem
  erros**; 12 avisos pré-existentes (Fases 1/2/6/7: testes de
  `instance-manager` e `library-resolver`).
- **Flake observado uma vez**: na primeira execução da suíte
  completa em paralelo, `java-manager::detect_with_fake_java_home`
  falhou (`found.len()` 0 em vez de 1); passou em todas as
  re-execuções — isolado, por crate e na suíte completa de novo.
  Causa não identificada; o teste usa um diretório fixo em
  `/tmp` e pode ser sensível à carga paralela. Registrado aqui
  para acompanhar, não escondido.
- Preview regenerada a partir do build atual do frontend (ver a
  seção da Fase 8).

Resultado verificado nesta máquina (2026-12-05):

- `cargo test` nos dezessete crates: **185 testes, todos passando**
  (4 ignorados: `live_manifest_fetch`, `live_loader_apis`,
  `live_modrinth_search`, todos de rede, e 1 teste de instalação
  real) — contagem anterior ao extra de compartilhamento; o total
  atual (199) está na seção "Resultado verificado — Fase 8" acima.
  `mod-manager`, 3 de integração no `mod-manager` e 2 de
  integração no `instance-manager` (ver a seção da Fase 7).
  `modpack-manager` (parsing dos manifests Modrinth e CurseForge,
  `modlist.html`, ids de loader CurseForge, validação de ZIP e de
  caminhos, resolução com provedor falso, exportação com
  round-trip), 4 unitários no `provider-modrinth` e 4 no
  `provider-curseforge` (parsing das respostas das APIs, estado
  não-configurado), 2 de integração no `modpack-manager`
  (inspecionar + extrair + resolver um `.mrpack` real, ZIP com
  traversal rejeitado), 2 no `provider-modrinth` e 2 no
  `provider-curseforge` (pesquisa, projeto, versões e resolução de
  arquivo contra servidores locais de fixtures) e 4 de integração
  no `instance-manager` (importação `.mrpack` e de versão Modrinth
  de ponta a ponta, manifesto CurseForge sem chave com arquivo
  indisponível reportado, ZIP com traversal rejeitado antes de
  criar a instância, exportação nos dois formatos). Nenhum teste
  baixa modpacks ou o jogo de verdade fora dos testes ignorados.
- `live_modrinth_search` executado separadamente: **passando** —
  pesquisa e versões reais foram consultadas na API do Modrinth
  e validadas. Não há teste ao vivo da CurseForge: a API exige
  uma chave, e o repositório não inventa nem embute uma.
- A Fase 5 contribui com 34 testes: 22 unitários no
  `loader-manager` (parsing de perfis e de `maven-metadata.xml`,
  ids de perfil, mesclagem de version JSON, cache) e 4 de
  integração contra um servidor local de fixtures (listas e perfis
  reais dos quatro loaders), mais 8 de integração no
  `instance-manager` (instalação Fabric/Quilt completa,
  instalação de Forge/NeoForge via Meta do Prism, remoção de
  loader, lançamento com perfil mesclado). Nenhum teste bate em
  serviços reais fora dos testes ignorados.
- `live_loader_apis` executado separadamente: **passando** —
  as APIs reais de Fabric, Quilt, Forge e NeoForge foram
  consultadas e validadas (listas e perfis).
- A Fase 4 contribui com 19 testes:
  12 unitários no `auth-manager` (PKCE com o vetor da RFC 7636,
  URL de autorização com os valores fixos, extração do código,
  `XErr`, UUID do perfil, mensagem de não-aprovação) e 7 de
  integração contra um servidor local de fixtures (login
  completo com armazenamento do refresh token e ausência de
  tokens no arquivo de contas, `XErr` 2148916233, 403 de
  não-aprovação, 404 sem posse do jogo, rotação de tokens no
  refresh, login sem início e `state` errado). Nenhum teste
  bate em serviços reais da Microsoft/Xbox/Minecraft.
- Lançamento provado com um Java falso (script shell) nos testes
  de `launch-engine` (logs stdout/stderr, código de saída 0 e 3,
  parar um processo rodando) e de `instance-manager` (lançar uma
  instância instalada, rejeitar instância não instalada e Java
  velho demais, parar e cancelar o job). O Minecraft de verdade
  **não** foi executado neste VM: não há Java instalado aqui e a
  instalação real da 1.21.1 não foi concluída (ver "Limitação
  conhecida" abaixo) — ver "Limitação conhecida: lançamento real
  do jogo neste VM".
- `live_manifest_fetch` executado separadamente: **passando** —
  manifesto e metadados reais da Mojang foram buscados e validados.
- Instalação real da 1.21.1 contra a Mojang
  (`install_real_1_21_1`, ignorado por padrão): **não concluída
  neste VM — ver "Limitação conhecida" abaixo**. Duas tentativas
  chegaram longe: ~250 MB baixados e validados (client JAR,
  bibliotecas, natives e 1250+ objetos de assets) com progresso e
  estágios reais; a primeira falhou por erro de rede do proxy
  (`error sending request` em `resources.download.minecraft.net`,
  após os retries) e a segunda foi interrompida por um reboot do
  VM. Em ambos os casos o comportamento de falha foi o projetado:
  job marcado como falhado com o erro estruturado, instância
  marcada como `Failed` (nunca como instalada) e staging mantido
  para retomada. A instalação completa contra um servidor local de
  fixtures (mesmo pipeline, sem a rede da Mojang) **passa** e é o
  que o `cargo test` padrão verifica.
- `npm run build`: **passando** (`tsc -b && vite build`,
  1609 módulos).
- `cargo fmt --check` e `cargo clippy --all-targets` nos crates de
  domínio: **passando** (`mod-manager` sem avisos; só
  avisos pré-existentes das Fases 1/2 em `instance-manager`).
- `cargo check -p stratus-launcher-desktop`: **bloqueado neste
  ambiente** — ver "Limitação conhecida" abaixo. Os comandos IPC
  novos (`list_mods`, `set_mod_enabled`, `remove_mod`, `add_mod`,
  `list_resource_packs`, `set_resource_pack_enabled`,
  `remove_resource_pack`, `add_resource_pack`, `list_shaders`,
  `set_shader_enabled`, `remove_shader`, `add_shader`,
  `list_worlds`, `remove_world`, `add_world`,
  `duplicate_instance`, `backup_instance`, `restore_instance`,
  `export_diagnostics`) são exercitados pelos testes de
  integração de `instance-manager` (o mesmo caminho que os
  comandos Tauri usam, exceto a camada fina de IPC);
  `commands/mod.rs` (59 comandos), `dto.rs` e `state.rs` foram
  verificados por compilação num crate temporário com as mesmas
  dependências (harness em `/tmp/aether-desktop-typecheck/`,
  após a estabilização) — o que falta provar é só a macro
  `#[tauri::command]`, o `invoke_handler` e o `lib.rs` em si.

## Limitação conhecida: build Tauri sem GUI neste VM

`cargo check -p stratus-launcher-desktop` falha na compilação de
`gdk-sys`: `Package gdk-3.0 was not found` — faltam as bibliotecas
de sistema do Tauri no VM. A tentativa de instalá-las com apt
falhou: `apt-get install` retornou
`E: Unable to correct problems, you have held broken packages`
e `webkit2gtk-4.1` / `gtk+-3.0` continuam ausentes. Em uma máquina
com as dependências do Tauri 2 instaladas (ou no Windows, alvo
inicial do projeto), o `cargo tauri dev` deve funcionar; aqui, a
janela do app não foi aberta. Isso não afeta os crates de domínio
nem o build do frontend, ambos verificados acima. Consequência
para as Fases 2, 3, 4, 5, 6 e 7: os comandos novos (`get_game_versions`,
`install_vanilla`, `set_instance_java`,
`launch_instance`, `stop_instance`, `get_launch_status`,
`get_game_logs`, `begin_account_login`, `finish_account_login`,
`cancel_account_login`,
`list_accounts`, `get_default_account`, `set_default_account`,
`remove_account`, `refresh_account`, `get_loader_versions`,
`install_loader`, `verify_loader_install`, `remove_loader`,
`get_provider_status`, `search_modpacks`, `get_modpack_project`,
`get_modpack_versions`, `import_modpack`, `export_modpack`,
`get_instance_modpack`, `list_mods`, `set_mod_enabled`,
`remove_mod`, `add_mod`, `list_resource_packs`,
`set_resource_pack_enabled`, `remove_resource_pack`,
`add_resource_pack`, `list_shaders`, `set_shader_enabled`,
`remove_shader`, `add_shader`, `list_worlds`, `remove_world`,
`add_world`, `duplicate_instance`, `backup_instance`,
`restore_instance`, `export_diagnostics`,
`generate_modpack_share_code`, `import_modpack_from_code`) não puderam ser compilados
neste VM — só verificados por `cargo fmt` (parse) e revisão,
mais a compilação de `commands/mod.rs`, `dto.rs` e `state.rs`
num crate temporário (harness, após a estabilização); o
caminho que eles usam (`InstanceManager::get_game_versions` /
`install_vanilla` / `launch_instance` / `get_loader_versions` /
`install_loader` / `search_modpacks` / `import_modpack` /
`export_modpack` / `list_mods` / `duplicate_instance` /
`backup_instance` / `restore_instance` / `export_diagnostics` /
… e
`AccountManager::begin_login` / `finish_login` / `cancel_login` / …) é
exercitado pelos testes de integração.

## Limitação conhecida: gestão de conteúdo com o jogo real neste VM

A gestão de conteúdo da Fase 7 (habilitar/desabilitar um mod e
abrir o jogo com ele, selecionar um resource pack ou shader e
ver o efeito no jogo) **não foi verificada com o Minecraft de
verdade** aqui: não há Java nem instalação real do jogo neste VM
(ver as seções de lançamento real acima). O que está provado:
a leitura de metadados de JARs reais em formato Fabric/Quilt/
Forge (fixtures), a escrita do `options.txt` no formato que o
jogo lê (`resourcePacks`, `shaderPack`), o ciclo completo de
backup/restauração e a redação do diagnóstico. Numa máquina com
Java 21+ e o jogo instalado, o próximo passo é adicionar um mod
real, habilitá-lo e confirmar que o jogo o carrega — e que um
shader selecionado aparece no jogo com OptiFine/Iris.

## Limitação conhecida: login real com conta Microsoft neste VM

O fluxo de login **não foi executado de ponta a ponta com uma
conta Microsoft real** aqui, por três motivos que se somam:

1. **Não há navegador com sessão Microsoft neste VM** (o
   `xdg-open` não encontra nenhum navegador) — a etapa de
   autorização no navegador do sistema não pôde acontecer.
2. **Não há Secret Service / D-Bus de sessão neste VM** — o
   armazenamento seguro do SO (`keyring`) falha aqui com erro
   de D-Bus. O crate `keyring` foi compilado com o recurso
   `vendored` (libdbus embutida) e o erro em runtime é o
   projetado: sem um serviço de segredos, o login falha
   honestamente com "secure storage is unavailable" em vez de
   cair para um arquivo em texto puro. Numa máquina de usuário
   real (Windows, macOS ou Linux com GNOME Keyring/KWallet), o
   keyring funciona.
3. **A aprovação da API do Minecraft ainda não foi concedida**
   (ver "Aprovação da Microsoft" na seção da Fase 4): mesmo com
   o login Microsoft funcionando, `api.minecraftservices.com`
   responderia 403 até a aprovação em
   `https://aka.ms/mce-reviewappid`.

O que está provado sem o login real: o fluxo completo contra
fixtures locais (código → token Microsoft → Xbox Live → XSTS →
login Minecraft → perfil), incluindo os corpos de erro XErr, o
403 de não-aprovação e o 404 de conta sem o jogo; a geração de
PKCE (vetor da RFC 7636); a montagem do comando de lançamento
com a sessão Microsoft (teste em `launch-engine`); e a ausência
de tokens no arquivo de contas. Numa máquina com navegador,
Secret Service e a aprovação concedida, o próximo passo é fazer
o login de verdade e confirmar que o jogo abre com a sessão
Microsoft.

## Limitação conhecida: lançamento real do jogo neste VM

O lançamento real do Minecraft não foi executado aqui, por dois
motivos que se somam:

1. **Não há Java instalado neste VM** (`java` não existe no
   PATH, não há `/usr/lib/jvm` nem `JAVA_HOME`). Sem um Java, o
   `launch_instance` falha honestamente com "no Java 21 or newer
   was found" — esse é o comportamento projetado, e é o que os
   testes cobrem com o Java falso. Numa máquina com Java 21+
   instalado, a detecção deve encontrá-lo.
2. **A instalação real da 1.21.1 não foi concluída aqui** (ver
   acima): sem os arquivos do jogo instalados, não há instância
   instalada para lançar.

O que está provado sem o jogo real: a montagem do comando a
partir do version JSON da 1.21.1 (testes unitários com o fixture),
a captura de logs e o código de saída, e o parar (testes de
integração com um Java falso). Numa máquina com Java 21+ e a
instalação completa, o próximo passo é abrir o jogo de verdade e
confirmar a janela — a Fase 4 (contas) depende disso para o modo
online, mas o modo offline já deve funcionar.

## Forge e NeoForge via Meta do PrismLauncher (ForgeWrapper)

Forge e NeoForge instalam no Stratus via o serviço Meta do
PrismLauncher (`https://meta.prismlauncher.org/v1/`, pacotes
`net.minecraftforge` / `net.neoforged`, público e gratuito):
o launcher baixa o JSON da versão escolhida e, a partir dele,
baixa cada biblioteca do Maven oficial
(`maven.minecraftforge.net` / `maven.neoforged.net`) com
validação SHA-1/tamanho — o mesmo fluxo transacional (staging
→ validação → promoção) de Fabric/Quilt — **mais** o instalador
e as ferramentas do `mavenFiles` do JSON, e uma cópia do jar do
cliente Vanilla no caminho Maven que o ForgeWrapper espera
(`libraries/com/mojang/minecraft/<mc>/minecraft-<mc>-client.jar`).
O jogo é lançado *através* do ForgeWrapper
(`io.github.zekerzhayard.forgewrapper.installer.Main`, a
mainClass do perfil instalado): no primeiro lançamento ele
localiza o instalador e o jar do cliente, lê o
`install_profile.json` do instalador e roda o código do
instalador do Forge (processadores, mapeamentos, bibliotecas),
depois invoca o `BootstrapLauncher`. O instalador oficial
standalone nunca é executado em nenhum caminho; se o Meta
estiver fora do ar ou a versão não existir lá, a instalação
falha honestamente ("serviço de metadados indisponível").

Ao lançar uma instância Forge/NeoForge, o Stratus **não** coloca
o cliente Vanilla (`meta/versions/<mc>/<mc>.jar`) no classpath. O
jar do jogo é o cliente patchado produzido pelo instalador do
Forge (`forge-<mc>-<versão>-client.jar`), que o FML localiza
pelo marcador `.forge_patched_minecraft` e registra como o
módulo `minecraft`. O cliente Vanilla continuaria no classpath
como o módulo JPMS `_1._20._1` (nome automático derivado do
nome do arquivo), e as classes do jogo existiriam em dois
módulos ao mesmo tempo — o primeiro mod que lesse um pacote
`net.minecraft.*` abortaria o lançamento com
`ResolutionException: Modules minecraft and _1._20._1 export
package ...`. O cliente Vanilla continua instalado e continua
sendo copiado para o caminho Maven
(`<data-root>/libraries/com/mojang/minecraft/<mc>/minecraft-<mc>-client.jar`),
onde o ForgeWrapper o encontra como insumo do instalador.
Vanilla, Fabric e Quilt não mudam: neles o cliente Vanilla é o
jar do jogo e continua no classpath.

O instalador do Forge traz um pedido explícito para não
automatizar o download e a instalação ("Please do not automate
the download and installation of Forge"); o instalador
standalone nunca roda, mas o seu código é executado dentro do
ForgeWrapper no lançamento, como o Prism Launcher faz — é a
única forma que o Meta foi desenhado para funcionar (o
ForgeWrapper atual nem tem mais um modo de instalação
separado). Quem quiser apoiar o projeto Forge pode fazê-lo em
https://www.patreon.com/LexManos/.

O Meta do Prism é uma **dependência externa de terceiros**:
as listas de versões e os perfis vêm dele; as bibliotecas vêm
do Maven oficial. A instalação de Forge/NeoForge de ponta a
ponta **não foi testada neste VM** (sem Java e sem instalação
real do jogo); o que está provado são a listagem de versões
reais, a instalação via Meta contra fixtures locais (JSONs
verbatim ao vivo: Forge 47.2.0 com 30 bibliotecas + 47 arquivos
do instalador, NeoForge 21.1.133 com 45 + 86) e a verificação
dos pré-requisitos do ForgeWrapper antes da promoção. Numa
máquina com Java e o jogo instalado, o próximo passo é instalar
Forge/NeoForge de verdade e confirmar o lançamento — o primeiro
lançamento precisa de rede (o instalador baixa mapeamentos e
bibliotecas do jogo) e os seguintes reutilizam os arquivos.

## Limitação conhecida: instalação e lançamento reais de loaders neste VM

Pelos mesmos motivos da seção de lançamento real acima (sem
Java neste VM e sem instalação real da 1.21.1 concluída), a
instalação real de um loader (Fabric/Quilt) contra as APIs
oficiais e o lançamento do jogo com loader **não foram
executados de ponta a ponta** aqui. O que está provado: o
pipeline completo contra fixtures locais (perfil e bibliotecas
reais, download com validação SHA-1, staging → validação →
promoção, mesclagem do perfil no comando de lançamento com um
Java falso) e a consulta às APIs reais dos quatro loaders
(`live_loader_apis`, passando). Numa máquina com Java 21+ e a
instalação Vanilla completa, o próximo passo é instalar um
loader Fabric de verdade e abrir o jogo com ele.

## Limitação conhecida: importação real de modpack neste VM

A importação de um modpack de verdade (baixado do Modrinth ou
da CurseForge) **não foi executada de ponta a ponta** aqui,
pelos mesmos motivos das seções acima: sem Java e sem a
instalação real da 1.21.1 concluída, o jogo não pode ser
instalado nem lançado. O que está provado: o pipeline completo
contra fixtures locais (manifesto Mojang + versão + client +
bibliotecas + assets servidos localmente, arquivo `.mrpack`
real com manifesto, arquivo de mod e overrides, importação de
versão Modrinth com o arquivo do pacote servido localmente, e
manifesto CurseForge sem chave com o arquivo indisponível
reportado) e a consulta à API real do Modrinth
(`live_modrinth_search`, passando). A CurseForge real **não**
foi consultada: a API exige uma chave e este repositório não
inventa nem embute uma — sem chave, a pesquisa CurseForge mostra
o estado "não configurado" e a importação de ZIPs CurseForge
deixa os arquivos do manifesto como indisponíveis (com o motivo
explicado). Numa máquina com Java 21+, a instalação Vanilla
completa e, para a CurseForge, uma chave de API válida, o próximo
passo é importar um modpack real (Modrinth e CurseForge) e abrir
o jogo com ele.

## Limitação conhecida: download completo do jogo neste VM

A instalação real da 1.21.1 baixa ~918 MB (índice de assets da
1.21: 3913 objetos, 829 MB). Neste VM o caminho até
`resources.download.minecraft.net` passa por um proxy lento e
instável: duas tentativas de `install_real_1_21_1` chegaram a
~250 MB validados e depois pararam (a primeira por erro de rede
após os retries; a segunda por um reboot do VM que limpou o
`/tmp`). O pipeline em si está provado contra fixtures locais e
contra o manifesto real; numa rede estável, o mesmo teste
(`cargo test -p instance-manager --test install_vanilla --
--ignored --exact install_real_1_21_1`) deve concluir. O staging
é mantido após falha/cancelamento, então uma nova tentativa
retoma os arquivos já baixados em vez de recomeçar do zero.

## Visual: o que foi substituído em relação ao mockup (e por quê)

O mockup de referência (`ui-reference-mockup.png`, no planejamento)
usa arte de terceiros que não está no repositório, e dados de
exemplo. Nada disso foi copiado:

| No mockup | Na implementação | Motivo |
|---|---|---|
| Foto de paisagem do Minecraft ao pôr do sol (hero) | Gradiente roxo/laranja + paisagem em SVG desenhada para o launcher (sol, montanhas, água, pinheiros) | Arte de terceiros, fora do repositório |
| Capas de All The Mods 10, Better Minecraft, StoneBlock 3 | Seção "Modpacks em Destaque" com os modpacks mais baixados do Modrinth, de verdade (Fase 6) | Dados fictícios são proibidos na interface final; modpacks só na Fase 6, com dados reais |
| Cards DMZ Ultra, Forge 1.20.1, NeoForge 1.21.1 | Só aparecem instâncias reais; com zero instâncias, estado vazio no mesmo estilo | Exemplos do mockup não são dados do usuário |
| Ícones de bloco de grama, ametista, bigorna | Glifo Lucide sobre gradiente por loader (arte própria) | Texturas do Minecraft não estão no repositório |
| "AlexbavGamer" + status Online | Nome do jogador da conta Microsoft padrão, ou "Convidado" sem conta | Sem contas antes da Fase 4; sem nome inventado |
| Botão Jogar ativo | Habilitado quando a instância está instalada (Vanilla, ou com loader instalado) e há Java válido; mostra o motivo quando desabilitado | Lançamento existe desde a Fase 3; loaders desde a Fase 5 |
| Botão Duplicar desabilitado | Habilitado de verdade: duplica a instância inteira | Duplicação existe desde a Fase 7 |
| "O gerenciamento de conteúdo chega na Fase 7" | Abas Mods / Resource Packs / Shaders / Mundos com ações reais no painel de detalhes e na página Mods | Gestão de conteúdo existe desde a Fase 7 |
| Barra de download com pausa | Só aparece com job ativo real; botão X cancela | Pausar não existe na Fase 1 |
| Controles de janela desenhados | Controles nativos do Tauri | Não inventar comportamento de janela |

A preview em `preview/preview-1672x941.png` foi gerada do build
real servido localmente, com o backend substituído apenas por um
stub de estado de instalação limpa (zero instâncias, zero jobs) —
o stub vive só em `/tmp`, nunca no repositório.

## Estrutura

```text
stratus-launcher/
├── apps/desktop/          # Tauri 2: comandos, eventos, estado (camada fina)
├── crates/
│   ├── launcher-core/     # tipos, erros, instâncias, jobs, eventos, plataforma
│   ├── launcher-config/   # configuração global versionada
│   ├── launcher-storage/  # SQLite, migrações, repositórios
│   ├── instance-manager/  # ciclo de vida de instâncias + jobs + instalação Vanilla
│   ├── version-manager/   # manifesto e metadados da Mojang, com cache
│   ├── metadata-parser/   # parsing/validação do version JSON, regras, argumentos
│   ├── download-manager/  # downloads com retry, retomada e validação SHA-1
│   ├── java-manager/      # detecção, probe e validação de runtimes Java
│   ├── java-runtime/      # download de runtimes Java da Mojang (índice público)
│   ├── launch-engine/     # montagem do comando Java e execução do jogo
│   ├── auth-manager/      # contas Microsoft: PKCE, Xbox Live, XSTS, Minecraft Services
│   ├── loader-manager/    # loaders: Fabric, Quilt, Forge e NeoForge (APIs/manifestos oficiais)
│   ├── mod-manager/       # gestão avançada: mods, resource packs, shaders, mundos, duplicação/backup, diagnóstico
│   ├── modpack-manager/   # modpacks: manifests, ZIP seguro, resolução, exportação, contrato de provedores
│   ├── provider-modrinth/ # API pública v2 do Modrinth (sem chave)
│   ├── provider-curseforge/ # API Core v1 da CurseForge (chave configurável)
│   ├── library-resolver/  # bibliotecas por plataforma, natives, classpath
│   └── asset-manager/     # índice e objetos de assets
├── frontend/              # React + TypeScript + Vite
├── tests/fixtures/        # instance.json v1, manifesto, version JSON e índice de assets
├── preview/               # captura da interface (1672x941, regenerada na Fase 8)
├── LICENSE                # MIT
├── PRIVACY.md             # política de privacidade
├── AUTH_MICROSOFT.md      # registro do app Microsoft/Entra (Fase 4)
├── SHARE_CODE_SPEC.md     # especificação do código de compartilhamento
└── FINAL_DELIVERY.md      # instruções da entrega final (zip do código-fonte)
```

Versões fixadas pelo `Cargo.lock` / `package-lock.json`:
Tauri **2.13.0**, React **19**, Vite **6**, TypeScript **5.7**,
`@tauri-apps/api` **2**.

## Layout de dados (compartilhado, estilo PrismLauncher)

Os arquivos do jogo são **compartilhados** na raiz dos dados
(`%APPDATA%\stratus-launcher` no Windows) — uma única cópia por
versão/biblioteca, usada por todas as instâncias:

```text
<data-root>/
├── libraries/           # bibliotecas Maven (Vanilla + loaders)
├── meta/versions/       # version JSONs: <id>/<id>.json (+ natives em <mc>/<mc>-natives/)
├── assets/              # índice e objetos de assets
├── java/                # runtimes Java baixados da Mojang
├── instances/<slug>/
│   ├── instance.json    # fonte da verdade da instância
│   └── minecraft/       # diretório do jogo: mods, saves, config, worlds
├── staging/             # instalações em andamento (descartável)
├── migration-conflicts/ # cópias em conflito encontradas na migração
└── logs/                # stratus.log, crash-*.log, last-step.json
```

A instância **não** tem mais `versions/` nem `libraries/` dentro
dela. Remover um loader apaga o perfil compartilhado só quando
nenhuma outra instância o usa; remover uma instância nunca apaga
as bibliotecas compartilhadas.

**Migração de instâncias antigas:** na inicialização, o launcher
move `versions/` → `meta/versions/`, `libraries/` →
`libraries/` e `assets/` → `assets/`, dedupando por hash (o mesmo
artefato em duas instâncias vira uma cópia só; se o conteúdo
diferir, vale o hash publicado no version JSON e a cópia
divergente vai para `migration-conflicts/<id>/`, nunca é apagada).
O resto de `.minecraft/` (mods, saves, config, worlds) vira
`minecraft/`. Nada de mundo/mod/config é apagado. Se o version
JSON não estiver no local compartilhado depois da migração, a
instância é marcada como `Failed` com um aviso para reinstalar —
em vez de quebrar no lançamento.
