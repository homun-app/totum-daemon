import { invoke } from "@tauri-apps/api/core";
import { useTranslation } from "react-i18next";

// Popover di DA1: in questo passo non chiama il daemon. «Quit» esegue il
// comando Tauri `quit_app`, che chiude soltanto l'applicazione.
export default function App() {
  const { t } = useTranslation();

  const quit = () => {
    invoke("quit_app").catch((error: unknown) => {
      console.error(error);
    });
  };

  return (
    <main className="popover">
      <header className="popover__header">
        <h1 className="popover__title">{t("popover.title")}</h1>
        <p className="popover__tagline">{t("popover.tagline")}</p>
      </header>

      <section className="popover__body">
        <p className="popover__status">
          <span className="popover__status-dot" aria-hidden="true" />
          {t("popover.daemon.status", { status: t("popover.daemon.unknown") })}
        </p>
      </section>

      <footer className="popover__footer">
        <button type="button" className="popover__quit" onClick={quit}>
          {t("popover.quit")}
        </button>
      </footer>
    </main>
  );
}
