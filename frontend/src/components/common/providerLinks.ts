/**
 * Links para as páginas dos provedores no navegador.
 *
 * O launcher só abre URLs pelo comando `open_url` do backend,
 * que aceita apenas hosts na allowlist (ver `OPEN_URL_HOSTS`
 * em `apps/desktop/src/commands/mod.rs`).
 */

/**
 * Download direto de um arquivo de mod no CurseForge:
 * `https://www.curseforge.com/minecraft/mc-mods/{slug}/download/{arquivo}`.
 *
 * É o fallback quando o autor bloqueou o download direto
 * (o arquivo da versão vem sem URL): o usuário baixa o JAR
 * pelo navegador e adiciona manualmente à instância.
 *
 * O link precisa do slug do projeto — a URL com o id
 * numérico (`/mc-mods/{id}/files/{arquivo}`) cai numa página
 * de erro da CurseForge ("no one around", 404). O slug vem
 * no DTO do projeto (`ModpackSummaryDto.slug`, preenchido
 * pela API do CurseForge tanto na busca quanto nos detalhes);
 * sem slug, devolve `null` em vez de montar um link quebrado.
 * O id do arquivo é o `version_id` do DTO (o id do arquivo
 * na CurseForge, numérico).
 */
export function curseforgeDownloadUrl(
  slug: string | null | undefined,
  fileId: string,
): string | null {
  if (!slug || !/^[a-z0-9-]+$/.test(slug)) return null;
  if (!/^\d+$/.test(fileId)) return null;
  return `https://www.curseforge.com/minecraft/mc-mods/${slug}/download/${fileId}`;
}
