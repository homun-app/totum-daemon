// Le righe sotto l'interruttore dell'avvio al login (DA5): ciò che lo stato
// letto dal sistema aggiunge alla nota di sempre — l'impostazione parziale con
// «Repair», l'elemento spento nelle impostazioni di sistema con il pulsante
// che le apre, la registrazione non disponibile qui, l'elemento di una
// versione precedente ancora al suo posto (DA7e), una diagnosi. Le usano le
// impostazioni e il secondo passo del benvenuto.

import { useTranslation } from "react-i18next";
import type { AutostartNote } from "../autostart/format";

export type AutostartNotesProps = {
  notes: AutostartNote[];
  /** Un'azione è in corso: i pulsanti attendono. */
  busy: boolean;
  /** Rifà la registrazione che manca. Assente dove un altro pulsante lo fa:
   * il «Continue» del benvenuto. */
  onRepair?: () => void;
  onOpenLoginItems: () => void;
};

export function AutostartNotes({ notes, busy, onRepair, onOpenLoginItems }: AutostartNotesProps) {
  const { t } = useTranslation();
  return (
    <>
      {notes.map((note, index) => {
        switch (note.key) {
          case "partial":
            return (
              <div className="autostart__line" key={`partial-${index}`}>
                <span>{t("autostart.partial")}</span>
                {onRepair !== undefined && (
                  <button type="button" className="linkbutton" disabled={busy} onClick={onRepair}>
                    {t("autostart.repair")}
                  </button>
                )}
              </div>
            );
          case "requiresApproval":
            return (
              <div className="autostart__line" key={`approval-${index}`}>
                <span>{t("autostart.requiresApproval")}</span>
                <button
                  type="button"
                  className="linkbutton"
                  disabled={busy}
                  onClick={onOpenLoginItems}
                >
                  {t("autostart.openLoginItems")}
                </button>
              </div>
            );
          case "notInBundle":
            return (
              <div className="autostart__line" key={`bundle-${index}`}>
                {t("autostart.notInBundle")}
              </div>
            );
          case "unsupportedSystem":
            return (
              <div className="autostart__line" key={`system-${index}`}>
                {t("errors.unsupported")}
              </div>
            );
          case "incompatible":
            return (
              <div className="autostart__line" key={`incompatible-${index}`}>
                {t("autostart.incompatible")}
                <span className="autostart__detail">{note.detail}</span>
              </div>
            );
          case "legacy":
            return (
              <div className="autostart__line" key={`legacy-${index}`}>
                {t("autostart.legacy")}
                <span className="autostart__detail">{note.detail}</span>
              </div>
            );
          case "failed":
            return (
              <div className="autostart__line autostart__line--error" key={`failed-${index}`}>
                {t(`errors.${note.error.kind}`)}
                {note.error.message !== "" && (
                  <span className="autostart__detail">{note.error.message}</span>
                )}
              </div>
            );
        }
      })}
    </>
  );
}
