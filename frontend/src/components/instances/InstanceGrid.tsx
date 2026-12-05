import type { InstanceDto } from "../../types";
import { InstanceCard } from "./InstanceCard";

export function InstanceGrid({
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
  return (
    <div className="grid">
      {instances.map((instance) => (
        <InstanceCard
          key={instance.id}
          instance={instance}
          selected={instance.id === selectedId}
          running={runningIds.has(instance.id)}
          onSelect={onSelect}
          onOpenMenu={onOpenMenu}
          onPlay={onPlay}
        />
      ))}
    </div>
  );
}
