import { MoreVertical, Play } from "lucide-react";
import type { InstanceDto } from "../../types";
import { InstanceIcon } from "./InstanceIcon";
import { installStatusLabel } from "./instanceStatus";
import { useTranslation } from "../../i18n";

export function InstanceCard({
  instance,
  selected,
  running,
  onSelect,
  onOpenMenu,
  onPlay,
}: {
  instance: InstanceDto;
  selected: boolean;
  running: boolean;
  onSelect: (instance: InstanceDto) => void;
  onOpenMenu: (instance: InstanceDto, x: number, y: number) => void;
  onPlay: (instance: InstanceDto) => void;
}) {
  const { t } = useTranslation();
  const status = installStatusLabel(instance.install_status);
  return (
    <article
      className={`card instance-card${selected ? " selected" : ""}`}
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
      <button
        type="button"
        className="instance-card-menu"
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
      <InstanceIcon instance={instance} size={40} />
      <h3>{instance.name}</h3>
      <p className="instance-meta">
        {instance.loader_type ? instance.loader_label : "Vanilla"} ·
        Minecraft {instance.game_version}
      </p>
      <p>
        <span className={`badge ${status.badge}`}>{status.label}</span>
      </p>
      {instance.modpack_name && (
        <p className="instance-meta">
          {t("instances.modpack", { name: instance.modpack_name })}
        </p>
      )}
      <div className="play-split">
        <button
          type="button"
          className="btn btn-primary"
          disabled={
            instance.install_status !== "installed" ||
            (!!instance.loader_type &&
              instance.loader_install_status !== "installed") ||
            running
          }
          title={
            running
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
          <Play size={14} /> {running ? t("instances.running") : t("instances.play")}
        </button>
        {/* U-4: the split chevron (launch options) is hidden
            until the feature exists — no dead control is shown. */}
      </div>
    </article>
  );
}
