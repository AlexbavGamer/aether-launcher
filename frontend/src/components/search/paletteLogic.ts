import type { InstanceDto, ModpackSummaryDto } from "../../types";

/**
 * Pure helpers for the global search palette (Ctrl+K). Kept
 * free of React and of the Tauri API so the logic can be
 * checked without a browser or a backend: instance filtering,
 * flattening the grouped results into one keyboard-navigable
 * list, and the active-item movement.
 */

/** One keyboard-navigable row in the palette. */
export type PaletteItem =
  | { kind: "instance"; instance: InstanceDto }
  | { kind: "modpack"; pack: ModpackSummaryDto }
  | { kind: "mod"; mod: ModpackSummaryDto };

/**
 * Local instances matching the query — the same rule the
 * Library list uses (name, game version or loader label).
 * Empty query matches everything (the palette shows the
 * instances as a starting point).
 */
export function filterInstances(
  instances: InstanceDto[],
  query: string,
): InstanceDto[] {
  const q = query.trim().toLowerCase();
  if (!q) return instances;
  return instances.filter((i) =>
    `${i.name} ${i.game_version} ${i.loader_label}`
      .toLowerCase()
      .includes(q),
  );
}

/**
 * Flatten the palette sections into a single list, in display
 * order: instances first, then modpacks in provider order,
 * then mods in provider order. Only groups that actually have
 * results contribute items.
 */
export function flattenPaletteItems(
  instances: InstanceDto[],
  modpacksByProvider: Map<string, ModpackSummaryDto[]>,
  providerOrder: string[],
  modsByProvider: Map<string, ModpackSummaryDto[]> = new Map(),
  modProviderOrder: string[] = [],
): PaletteItem[] {
  const items: PaletteItem[] = instances.map((instance) => ({
    kind: "instance",
    instance,
  }));
  for (const provider of providerOrder) {
    for (const pack of modpacksByProvider.get(provider) ?? []) {
      items.push({ kind: "modpack", pack });
    }
  }
  for (const provider of modProviderOrder) {
    for (const mod of modsByProvider.get(provider) ?? []) {
      items.push({ kind: "mod", mod });
    }
  }
  return items;
}

/**
 * Move the active index by `delta` (usually ±1), wrapping
 * around at the ends. Returns -1 when there is nothing to
 * navigate (no items) or when `active` is -1 and `delta` is
 * negative — the caller keeps -1 in that case.
 */
export function moveActive(
  active: number,
  delta: number,
  count: number,
): number {
  if (count <= 0) return -1;
  if (active < 0) return delta > 0 ? 0 : count - 1;
  return (active + delta + count) % count;
}
