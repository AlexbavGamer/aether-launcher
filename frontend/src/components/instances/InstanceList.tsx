import { MoreVertical, Play } from "lucide-react";
import type { InstanceDto } from "../../types";
import { InstanceIcon } from "./InstanceIcon";
import { installStatusLabel } from "./instanceStatus";
import { useTranslation } from "../../i18n";

/**
 * Compact list view for the Library (alternative to the card
 * grid): one row per instance with name, game version, loader
 * and real install status — all from the backend model.
 */
export function InstanceList({
  instances,
  selectedId,
  runningIds,
  onSelect,
  onOpenMenu,
  onPlay,
}: {
  instances: InstanceDto[];
  selectedId: string | null;
  runningIds: ReadonlySet<string>;
  onSelect: (instance: InstanceDto) => void;
  onOpenMenu: (instance: InstanceDto, x: number, y: number) => void;
  onPlay: (instance: InstanceDto) => void;
}) {
  const { t } = useTranslation();
  return (
    <div className="instance-list">
      {instances.map((instance) => {
        const status = installStatusLabel(instance.install_status);
        const canPlay =
          instance.install_status === "installed" &&
          (!instance.loader_type ||
            instance.loader_install_status === "installed") &&
          !runningIds.has(instance.id);
        return (
          <article
            key={instance.id}
            className={`card instance-row${instance.id === selectedId ? " selected" : ""}`}
            onClick={() => onSelect(instance)}
            role="button"
            tabIndex={0}
            aria-label={t("instances.card_aria", { name: instance.name })}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") onSelect(instance);
            }}
            onContextMenu={(e) => {
              e.preventDefault();
              e.stopPropagation();
              onOpenMenu(instance, e.clientX, e.clientY);
            }}
          >
            <span className="instance-row-icon">
              <InstanceIcon instance={instance} size={20} />
            </span>
            <span className="instance-row-main">
              <span className="instance-row-name">{instance.name}</span>
              <span className="instance-row-meta">
                Minecraft {instance.game_version} ·{" "}
                {instance.loader_type
                  ? instance.loader_label
                  : "Vanilla"}
                {instance.modpack_name
                  ? ` · ${t("instances.modpack", { name: instance.modpack_name })}`
                  : ""}
              </span>
            </span>
            <span className={`badge ${status.badge}`}>{status.label}</span>
            <button
              type="button"
              className="btn btn-primary btn-small"
              disabled={!canPlay}
              title={
                runningIds.has(instance.id)
                  ? t("instances.play_title_running")
                  : instance.loader_type &&
                      instance.loader_install_status !== "installed"
                    ? t("instances.play_title_install_loader")
                    : instance.install_status !== "installed"
                      ? t("instances.play_title_install_game")
                      : t("instances.play")
              }
              onClick={(e) => {
                e.stopPropagation();
                onPlay(instance);
              }}
            >
              <Play size={14} />{" "}
              {runningIds.has(instance.id) ? t("instances.running") : t("instances.play")}
            </button>
            <button
              type="button"
              className="instance-row-menu"
              aria-label={t("instances.actions_aria", { name: instance.name })}
              title={t("instances.actions_aria", { name: instance.name })}
              onClick={(e) => {
                e.stopPropagation();
                const bounds = e.currentTarget.getBoundingClientRect();
                onOpenMenu(instance, bounds.right - 210, bounds.bottom);
              }}
            >
              <MoreVertical size={16} />
            </button>
          </article>
        );
      })}
    </div>
  );
}
