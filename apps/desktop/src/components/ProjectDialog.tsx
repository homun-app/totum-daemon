// Il foglio di conferma di un'aggiunta alla pagina Projects (N6): la cartella
// scelta col selettore di sistema, con il suo percorso esatto, l'avviso per gli
// agenti che da lì non possono partire e la riga sul daemon — riparte, se era
// in esecuzione, oppure la modifica vale dal prossimo avvio. Aggiungere è un
// ampliamento: la conferma esplicita che la libreria pretenderrebbe è questa.

import { useTranslation } from "react-i18next";
import { outsideNotes } from "../projects/format";
import type { PickedProject } from "../projects/types";
import { ConfirmDialog } from "./ConfirmDialog";

export type ProjectDialogProps = {
  picked: PickedProject;
  /** Il daemon è in esecuzione: la modifica lo riavvia. */
  running: boolean;
  /** L'aggiunta è in corso, oppure un'altra azione sul daemon: i pulsanti attendono. */
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
};

export function ProjectDialog({ picked, running, busy, onConfirm, onCancel }: ProjectDialogProps) {
  const { t } = useTranslation();
  const notes = outsideNotes(picked.outside, t);
  const daemon = running
    ? t("settings.channel.confirmRestart")
    : t("settings.channel.confirmNextStart");

  return (
    <ConfirmDialog
      wide
      busy={busy}
      confirmLabel={busy ? t("projectsPage.sheet.adding") : t("projectsPage.sheet.add")}
      title={t("projectsPage.sheet.title", { name: picked.label })}
      body={t("projectsPage.sheet.body")}
      onConfirm={onConfirm}
      onCancel={onCancel}
    >
      <div className="sheet">
        <div className="sheet__caption">{t("projectsPage.sheet.folder")}</div>
        <div className="sheet__code">{picked.path}</div>
        {notes.length > 0 && (
          <>
            <div className="sheet__caption">{t("projectsPage.sheet.warning")}</div>
            <ul className="sheet__changes">
              {notes.map((note) => (
                <li key={note} className="sheet__line">
                  <span className="sheet__marker sheet__marker--warning" aria-hidden="true">
                    !
                  </span>
                  <span>{note}</span>
                </li>
              ))}
            </ul>
          </>
        )}
        <ul className="sheet__changes">
          <li className="sheet__line">
            <span className="sheet__marker sheet__marker--daemon" aria-hidden="true">
              ↺
            </span>
            <span>{daemon}</span>
          </li>
        </ul>
      </div>
    </ConfirmDialog>
  );
}
