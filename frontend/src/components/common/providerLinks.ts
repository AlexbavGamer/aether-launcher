/**
 * Links para as páginas dos provedores no navegador.
 *
 * O launcher só abre URLs pelo comando `open_url` do backend,
 * que aceita apenas hosts na allowlist (ver `OPEN_URL_HOSTS`
 * em `apps/desktop/src/commands/mod.rs`).
 */

/**
 * Página do arquivo de um mod no CurseForge:
 * `https://www.curseforge.com/minecraft/mc-mods/{projeto}/files/{arquivo}`.
 *
 * É o fallback quando o autor bloqueou o download direto
 * (o arquivo da versão vem sem URL): o usuário baixa o JAR
 * pelo navegador e adiciona manualmente à instância. Os ids
 * são os numéricos que a API do CurseForge devolve
 * (`project_id` e `version_id` do DTO); qualquer outra coisa
 * devolve `null` em vez de montar um link quebrado.
 */
export function curseforgeFileUrl(
  projectId: string,
  fileId: string,
): string | null {
  if (!/^\d+$/.test(projectId) || !/^\d+$/.test(fileId)) return null;
  return `https://www.curseforge.com/minecraft/mc-mods/${projectId}/files/${fileId}`;
}
