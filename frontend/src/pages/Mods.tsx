import { useState } from "react";
import { useInstances } from "../hooks/useInstances";
import { ContentManager } from "../components/instances/ContentManager";

/**
 * Mods page (Fase 7): pick an instance and manage its real
 * content — mods, resource packs, shaders and worlds. The same
 * manager lives in the instance details panel.
 */
export function Mods() {
  const { instances, status, error } = useInstances();
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const selected =
    instances.find((i) => i.id === selectedId) ?? instances[0] ?? null;

  return (
    <div>
      <p>Mods instalados por instância.</p>
      {status === "loading" && <p>Carregando instâncias…</p>}
      {status === "error" && (
        <p style={{ color: "var(--error)" }}>
          Não foi possível listar as instâncias: {error}
        </p>
      )}
      {status === "empty" && (
        <div className="card state-box" style={{ marginTop: 20 }}>
          <h2>Mods</h2>
          <p>
            Nenhuma instância ainda. Crie uma instância na Biblioteca
            para gerenciar mods, resource packs, shaders e mundos.
          </p>
        </div>
      )}
      {selected && (
        <div className="card" style={{ marginTop: 20 }}>
          <div className="form-field">
            <label htmlFor="mods-instance">Instância</label>
            <select
              id="mods-instance"
              value={selected.id}
              onChange={(e) => setSelectedId(e.target.value)}
            >
              {instances.map((i) => (
                <option key={i.id} value={i.id}>
                  {i.name} — {i.loader_label} {i.game_version}
                </option>
              ))}
            </select>
          </div>
          <ContentManager instanceId={selected.id} running={false} />
        </div>
      )}
    </div>
  );
}
