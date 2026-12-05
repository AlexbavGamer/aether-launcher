export function ProgressBar({ percent }: { percent: number | null }) {
  if (percent === null || percent === undefined) {
    return <p>Progresso indeterminado</p>;
  }
  const clamped = Math.max(0, Math.min(100, percent));
  return (
    <div
      className="progress"
      role="progressbar"
      aria-valuenow={Math.round(clamped)}
      aria-valuemin={0}
      aria-valuemax={100}
    >
      <div style={{ width: `${clamped}%` }} />
    </div>
  );
}
