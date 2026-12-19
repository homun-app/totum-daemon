// La conferma della revoca di un telefono (D14): un foglio modale sopra la
// finestra Connections, come nella bozza — la piastrella con la croce, il nome
// del telefono, ciò che si perde, l'impronta e il giorno dell'associazione, e
// le due azioni eguali, con quella distruttiva piena.
//
// La finestra sotto è `inert` finché il foglio è aperto — lo decide chi lo
// mostra — così il focus non la raggiunge; qui il focus entra sull'azione
// sicura e `Escape` annulla. La revoca non dice mai «fatto» per conto suo:
// chi lo mostra lo dice soltanto quando il daemon l'ha applicata.

import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import type { ControllerEntry } from "../daemon/types";
import { formatFirstContact, groupHex } from "../daemon/format";
import { PhoneOffIcon } from "./Icons";
import { tablePermissions } from "./summaries";

export type RevokeDialogProps = {
  phone: ControllerEntry;
  /** La revoca è stata consegnata e la finestra attende l'esito. */
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
};

export function RevokeDialog({ phone, busy, onConfirm, onCancel }: RevokeDialogProps) {
  const { t, i18n } = useTranslation();
  const cancel = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    cancel.current?.focus();
  }, []);

  const permissions = tablePermissions(phone, t).headline;

  return (
    <div className="overlay">
      <div
        className="dialog dialog--revoke"
        role="dialog"
        aria-modal="true"
        aria-labelledby="revoke-title"
        aria-describedby="revoke-body"
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.stopPropagation();
            onCancel();
          }
        }}
      >
        <span className="revoke__tile" aria-hidden="true">
          <PhoneOffIcon />
        </span>
        <h2 className="dialog__title" id="revoke-title">
          {t("phones.revokeDialog.title", { name: phone.name })}
        </h2>
        <p className="dialog__body" id="revoke-body">
          {t("phones.revokeDialog.body")}
        </p>
        <div className="revoke__detail">
          <div>
            {t("pairing.confirm.fingerprint")}{" "}
            <span className="pairing__mono">
              {phone.fingerprint === null ? t("common.empty") : groupHex(phone.fingerprint)}
            </span>
          </div>
          <div>
            {phone.firstContactMs === null
              ? t("phones.revokeDialog.neverPaired", { permissions })
              : t("phones.revokeDialog.paired", {
                  date: formatFirstContact(phone.firstContactMs, i18n.language),
                  permissions,
                })}
          </div>
        </div>
        <div className="dialog__actions dialog__actions--split">
          <button type="button" className="button" ref={cancel} disabled={busy} onClick={onCancel}>
            {t("common.cancel")}
          </button>
          <button
            type="button"
            className="button button--danger-fill"
            disabled={busy}
            onClick={onConfirm}
          >
            {t("phones.revoke")}
          </button>
        </div>
      </div>
    </div>
  );
}
