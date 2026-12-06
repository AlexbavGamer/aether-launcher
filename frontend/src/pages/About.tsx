import { APP_VERSION } from "../version";
import { useTranslation } from "../i18n";

export function About() {
  const { t } = useTranslation();
  return (
    <div>
      <p>{t("about.title")}</p>
      <div className="card" style={{ marginTop: 20 }}>
        <h2>Aether Launcher</h2>
        <p>{t("about.version", { version: APP_VERSION })}</p>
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
