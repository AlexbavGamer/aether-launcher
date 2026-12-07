import { APP_VERSION, APP_COMMIT, APP_COMMIT_DATE } from "../version";
import { useTranslation } from "../i18n";

export function About() {
  const { t } = useTranslation();
  // Build info is only shown when the build came from a git checkout
  // (scripts/sync-version.mjs); dev builds without git hide the line.
  const commitDate = Number.isNaN(Date.parse(APP_COMMIT_DATE))
    ? null
    : new Date(APP_COMMIT_DATE).toLocaleString(undefined, {
        day: "2-digit",
        month: "2-digit",
        year: "numeric",
        hour: "2-digit",
        minute: "2-digit",
      });
  return (
    <div>
      <p>{t("about.title")}</p>
      <div className="card" style={{ marginTop: 20 }}>
        <h2>Stratus Launcher</h2>
        <p>{t("about.version", { version: APP_VERSION })}</p>
        {APP_COMMIT !== "unknown" && commitDate !== null && (
          <p>{t("about.build_info", { commit: APP_COMMIT, date: commitDate })}</p>
        )}
        <p style={{ marginTop: 12 }}>{t("about.description")}</p>
        <p style={{ marginTop: 12 }}>{t("about.ready_title")}</p>
        <p>
          • {t("about.workspace")}
          <br />• {t("about.instances")}
          <br />• {t("about.jobs")}
          <br />• {t("about.library")}
          <br />• {t("about.manifest")}
          <br />• {t("about.vanilla")}
          <br />• {t("about.java")}
          <br />• {t("about.launch")}
          <br />• {t("about.accounts")}
          <br />• {t("about.loaders")}
          <br />• {t("about.modpacks")}
          <br />• {t("about.advanced")}
          <br />• {t("about.runtimes")}
        </p>
        <p style={{ marginTop: 12 }}>{t("about.version_note")}</p>
      </div>
    </div>
  );
}
