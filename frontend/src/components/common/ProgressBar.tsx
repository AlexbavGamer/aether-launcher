import { useTranslation } from "../../i18n";

export function ProgressBar({ percent }: { percent: number | null }) {
  const { t } = useTranslation();
  if (percent === null || percent === undefined) {
    return <p>{t("common.progress_indeterminate")}</p>;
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
