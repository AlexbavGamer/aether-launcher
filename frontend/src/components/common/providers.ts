/**
 * Shared modpack-provider metadata for the frontend: the five
 * providers, their display names and their order in tabs and
 * in the global search palette. The order matches the Modpacks
 * page tabs.
 */
export type ModpackProvider =
  | "modrinth"
  | "curseforge"
  | "atlauncher"
  | "ftb"
  | "technic";

export const PROVIDER_LABELS: Record<ModpackProvider, string> = {
  modrinth: "Modrinth",
  curseforge: "CurseForge",
  atlauncher: "ATLauncher",
  ftb: "FTB",
  technic: "Technic",
};

export const PROVIDER_ORDER: ModpackProvider[] = [
  "modrinth",
  "curseforge",
  "atlauncher",
  "ftb",
  "technic",
];
