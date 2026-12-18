// La conferma di «Stop daemon»: un dialogo modale sopra la finestra
// Connections. «Quit Totum» lascia il daemon acceso, dunque fermarlo è un
// comando esplicito e si chiede prima: gli agenti smettono di raggiungere i
// telefoni finché il daemon non viene riavviato.
//
// La finestra sotto è `inert` finché il dialogo è aperto — lo decide chi lo
// mostra — così il focus non la raggiunge; qui il focus entra nel dialogo,
// sull'azione sicura, e `Escape` annulla.

import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";

export type StopDaemonDialogProps = {
  /** Un'azione è in corso: i pulsanti attendono il suo esito. */
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
};

export function StopDaemonDialog({ busy, onConfirm, onCancel }: StopDaemonDialogProps) {
  const { t } = useTranslation();
  const cancel = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    cancel.current?.focus();
  }, []);

  return (
    <div className="overlay">
      <div
        className="dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="stop-daemon-title"
        aria-describedby="stop-daemon-body"
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.stopPropagation();
            onCancel();
          }
        }}
      >
        <h2 className="dialog__title" id="stop-daemon-title">
          {t("daemon.stopConfirm.title")}
        </h2>
        <p className="dialog__body" id="stop-daemon-body">
          {t("daemon.stopConfirm.body")}
        </p>
        <div className="dialog__actions">
          <button type="button" className="button" ref={cancel} disabled={busy} onClick={onCancel}>
            {t("daemon.stopConfirm.cancel")}
          </button>
          <button
            type="button"
            className="button button--danger"
            disabled={busy}
            onClick={onConfirm}
          >
            {t("daemon.stop")}
          </button>
        </div>
      </div>
    </div>
  );
}
