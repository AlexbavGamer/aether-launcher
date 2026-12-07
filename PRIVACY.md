# Política de privacidade — Stratus Launcher (0.1.0-dev)

Versão: 2026-12-05. Este documento descreve o que o Stratus Launcher
coleta, armazena e transmite. Resumo curto: **o launcher não tem
telemetria, não tem conta própria, não tem servidor próprio e não
envia dados seus para ninguém além dos serviços que você usa
diretamente (Mojang/Microsoft, Meta do PrismLauncher, Modrinth,
CurseForge) quando você pede uma ação que precisa deles.**

## Dados armazenados localmente (só na sua máquina)

Tudo abaixo fica no diretório de dados do SO
(`~/.local/share/stratus-launcher` no Linux, equivalente no Windows
e no macOS), ou no caminho de `STRATUS_DATA_DIR` quando definido.
Nada disso sai da máquina, exceto nas transmissões descritas em
"Dados transmitidos".

- **Configuração global** (`config.json`): preferências do
  aplicativo (tema, diretório de dados, conta padrão, chave de API
  da CurseForge quando você informa uma — ver abaixo).
- **Banco SQLite** (`stratus.db`): índice de instâncias, jobs de
  download e arquivos instalados. Não contém tokens nem senhas.
- **Instâncias** (`instances/<id>/`): `instance.json` com as
  configurações da instância, o `.minecraft` com o jogo, mods,
  mundos e configurações — seus dados de jogo, sob seu controle.
- **Contas** (`accounts/accounts.json`): metadados da conta
  Microsoft — nome de jogador, UUID, URL da skin, tipo e estado.
  **Não contém nenhum token.**
- **Caches**: manifesto e metadados da Mojang, índices de assets,
  listas de versões de loaders e respostas de pesquisa de
  modpacks — dados públicos, para evitar baixar tudo de novo.
- **Logs e diagnóstico**: logs de execução do jogo e relatórios
  de diagnóstico exportados por você. Antes de escrever um
  diagnóstico, valores sob chaves de segredo (`token`, `secret`,
  `password`, `api_key`, …) viram `[redacted]`, o diretório
  pessoal vira `~` e sequências longas parecidas com token são
  mascaradas.

## Credenciais e tokens

- O **refresh token Microsoft** fica **somente** no armazenamento
  seguro do sistema operacional (Credential Manager no Windows,
  Keychain no macOS, Secret Service no Linux, via o crate
  `keyring`). Ele nunca é escrito em arquivo, log ou diagnóstico.
- O **access token do Minecraft** fica **somente em memória**,
  num cache que expira com ele, e é usado só para montar o comando
  de lançamento.
- O logout (`remove_account`) apaga o refresh token do keyring e
  o registro local. Não existe endpoint de revogação para este
  fluxo de cliente público; a autorização pode ser revogada em
  `account.microsoft.com`.
- A **chave de API da CurseForge**, quando você informa uma (em
  `CURSEFORGE_API_KEY` ou em `config.json`), fica no arquivo de
  configuração local, em texto puro — é uma chave sua, de
  desenvolvedor CurseForge, e o launcher não a envia para nenhum
  lugar além da API da CurseForge. Se preferir, use só a variável
  de ambiente em vez de guardá-la no arquivo.

## Dados transmitidos (só quando você pede a ação)

O launcher só faz requisições de rede como consequência direta de
uma ação sua (listar versões, instalar, lançar, pesquisar
modpacks, entrar com a conta). Os destinos são:

| Serviço | Para quê | O que é enviado |
|---|---|---|
| Mojang (`launchermeta.mojang.com`, `resources.download.minecraft.net`, `piston-data.mojang.com`) | Manifesto de versões, metadados, client JAR, bibliotecas, assets | Nada pessoal; requisições de download |
| Microsoft / Xbox Live / Minecraft Services | Login, renovação de sessão, perfil | Código de autorização, tokens e identificadores da sua conta Microsoft — só no fluxo de login que você inicia |
| Fabric / Quilt (meta APIs e Maven); Forge / NeoForge (Meta do PrismLauncher — `meta.prismlauncher.org` — e Maven oficial) | Listar e baixar loaders | Nada pessoal |
| Modrinth (`api.modrinth.com`) | Pesquisar e importar modpacks | Termo de pesquisa e filtros que você digitou |
| CurseForge (`api.curseforge.com`) | Pesquisar e resolver arquivos de modpacks | Termo de pesquisa e sua chave de API (quando configurada) |

Nenhum desses serviços recebe dados do launcher além do necessário
para a ação pedida. O launcher não adiciona identificadores de
rastreamento às requisições.

## O que o launcher NÃO faz

- **Sem telemetria, analytics ou rastreamento.** Nenhum evento
  de uso, erro ou crash é enviado para lugar nenhum.
- **Sem conta Stratus.** Não há cadastro, login próprio nem
  sincronização em nuvem.
- **Sem publicidade.**
- **Sem execução de código de terceiros.** Modpacks, mods e
  instaladores de loaders não são executados pelo launcher — a
  importação só escreve arquivos, e Forge/NeoForge exigem o
  instalador oficial rodado por você.

## Seus direitos e controle

Todos os dados do launcher estão nos arquivos acima, na sua
máquina: você pode inspecioná-los, apagá-los (remover uma
instância, remover uma conta, apagar o diretório de dados) e
desinstalar o aplicativo sem deixar nada em servidor nenhum —
porque não há servidor. O código-fonte é aberto (licença MIT) e
o comportamento de rede pode ser auditado nele.

## Mudanças nesta política

Se uma versão futura passar a coletar ou transmitir algo novo
(telemetria opcional, por exemplo), esta política será atualizada
antes, e a coleta só acontecerá com o seu consentimento
explícito. A versão 0.1.0-dev não coleta nada além do descrito
acima.
