import { MoreVertical, Play } from "lucide-react";
import type { InstanceDto } from "../../types";
import { InstanceIcon } from "./InstanceIcon";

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
  onOpenMenu: (instance: InstanceDto) => void;
  onPlay: (instance: InstanceDto) => void;
}) {
  return (
    <article
      className={`card instance-card${selected ? " selected" : ""}`}
      onClick={() => onSelect(instance)}
      role="button"
      tabIndex={0}
      aria-label={`Instância ${instance.name}`}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") onSelect(instance);
      }}
    >
      <button
        type="button"
        className="instance-card-menu"
        aria-label={`Ações de ${instance.name}`}
        onClick={(e) => {
          e.stopPropagation();
          onOpenMenu(instance);
        }}
      >
        <MoreVertical size={16} />
      </button>
      <InstanceIcon instance={instance} size={40} />
      <h3>{instance.name}</h3>
      <p className="instance-meta">
        {instance.loader_type ? instance.loader_label : "Vanilla"}
      </p>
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
              ? "O jogo já está rodando"
              : instance.loader_type &&
                  instance.loader_install_status !== "installed"
                ? "Instale o loader antes de jogar"
                : instance.install_status !== "installed"
                  ? "Instale o jogo antes de jogar"
                  : "Jogar"
          }
          onClick={(e) => {
            e.stopPropagation();
            onPlay(instance);
          }}
        >
          <Play size={14} /> {running ? "Rodando…" : "Jogar"}
        </button>
        {/* U-4: the split chevron (launch options) is hidden
            until the feature exists — no dead control is shown. */}
      </div>
    </article>
  );
}
