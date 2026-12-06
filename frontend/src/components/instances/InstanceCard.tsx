import { ChevronDown, MoreVertical, Play } from "lucide-react";
import type { InstanceDto } from "../../types";
import { InstanceIcon } from "./InstanceIcon";
import { installStatusLabel } from "./instanceStatus";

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
  const status = installStatusLabel(instance.install_status);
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
      onContextMenu={(e) => {
        e.preventDefault();
        e.stopPropagation();
        onOpenMenu(instance, e.clientX, e.clientY);
      }}
    >
      <button
        type="button"
        className="instance-card-menu"
        aria-label={`Ações de ${instance.name}`}
        title={`Ações de ${instance.name}`}
        onClick={(e) => {
          e.stopPropagation();
          const bounds = e.currentTarget.getBoundingClientRect();
          onOpenMenu(instance, bounds.right - 210, bounds.bottom);
        }}
      >
        <MoreVertical size={16} />
      </button>
      <InstanceIcon instance={instance} size={36} />
      <h3>{instance.name}</h3>
      <p className="instance-meta">
        {instance.modpack_name
          ? "Modpack"
          : instance.loader_type
            ? instance.loader_label
            : "Vanilla"}
      </p>
      <p>
        <span className={`badge ${status.badge}`}>{status.label}</span>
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
        {/* Split chevron: a visual button that opens the same
            context menu as the ⋮ button — no new actions, it
            just reuses the existing menu (Jogar, Abrir pasta,
            Editar, Exportar, Duplicar, Excluir). */}
        <button
          type="button"
          className="btn btn-primary btn-split"
          aria-label={`Opções de ${instance.name}`}
          title="Mais opções"
          onClick={(e) => {
            e.stopPropagation();
            const bounds = e.currentTarget.getBoundingClientRect();
            onOpenMenu(instance, bounds.right - 210, bounds.bottom);
          }}
        >
          <ChevronDown size={16} />
        </button>
      </div>
    </article>
  );
}
