import { APP_VERSION } from "../version";

export function About() {
  return (
    <div>
      <p>Sobre o Aether Launcher.</p>
      <div className="card" style={{ marginTop: 20 }}>
        <h2>Aether Launcher</h2>
        <p>Versão {APP_VERSION}</p>
        <p style={{ marginTop: 12 }}>
          Launcher independente para Minecraft: Java Edition, com
          backend em Rust e interface em Tauri 2 + React + TypeScript.
        </p>
        <p style={{ marginTop: 12 }}>Pronto nesta fase:</p>
        <p>
          • Workspace Cargo, configuração versionada e SQLite
          <br />• Criar, renomear e excluir instâncias (vazias)
          <br />• Gerenciador de jobs e eventos em tempo real
          <br />• Biblioteca com o visual do mockup
          <br />• Manifesto de versões da Mojang (releases e snapshots)
          <br />• Instalação Vanilla transacional: client JAR,
          bibliotecas, natives e assets, com validação SHA-1
          <br />• Detecção de Java (PATH, JAVA_HOME, diretórios
          comuns), validação da versão e seleção por instância
          <br />• Lançamento do jogo: classpath, argumentos JVM e do
          jogo a partir do version JSON, logs em tempo real, botão
          Parar e código de saída — com a conta Microsoft padrão
          quando há uma, ou sessão offline quando não há
          <br />• Contas Microsoft (Fase 4): login com PKCE no
          navegador, Xbox Live, XSTS e Minecraft Services, refresh
          token no armazenamento seguro do sistema e renovação
          automática
          <br />• Loaders (Fase 5): Fabric e Quilt com instalação
          completa a partir das APIs oficiais (perfil, bibliotecas
          e argumentos mesclados no lançamento); Forge e NeoForge
          com instalação a partir dos dados prontos do Prism Meta
          (bibliotecas do Maven oficial, validadas por hash) e
          verificação da instalação — nenhum instalador oficial é
          executado
          <br />• Modpacks (Fase 6): Modrinth e CurseForge com busca,
          importação (.mrpack/.zip), exportação e compartilhamento
          por código
          <br />• Gestão avançada (Fase 7): mods, resource packs,
          shaders, mundos, duplicação, backup e restauração de
          instâncias, diagnóstico
          <br />• Runtimes Java (Fase 8): download do runtime que a
          versão pede, a partir do índice público da Mojang
        </p>
        <p style={{ marginTop: 12 }}>
          A versão exibida aqui (e na barra lateral) é a versão do
          pacote — uma única fonte de verdade.
        </p>
      </div>
    </div>
  );
}
