// Una riga della tabella «Phones»: nome, stato, impronta a gruppi di 4,
// permessi, prima connessione e la revoca con la sua conferma. La conferma è
// inline: un clic su «Revoke» chiede, il secondo conferma.
//
// Da N6 (AD-059) fra i permessi c'è anche l'azione `startSession`, e un
// telefono attivo che non è il controller di prova può riceverla o perderla: la
// conferma sta nel foglio che la finestra apre, perché entrambe le modifiche
// fermano e riavviano il daemon.

import { useTranslation } from "react-i18next";
import type { ControllerEntry } from "../daemon/types";
import { formatFirstContact, groupHex } from "../daemon/format";
import { tablePermissions } from "./summaries";

export type PhoneRowProps = {
  phone: ControllerEntry;
  /** La revoca di questo telefono attende la conferma. */
  confirming: boolean;
  busy: boolean;
  onRevoke: () => void;
  onConfirm: () => void;
  onCancel: () => void;
  /** Apre il foglio che concede al telefono l'avvio delle sessioni. */
  onAllowStart: () => void;
  /** Apre il foglio che glielo toglie. */
  onWithholdStart: () => void;
  /** La lingua con cui si scrivono le date; nelle prove è fissata. */
  locale?: string;
};

export function PhoneRow({
  phone,
  confirming,
  busy,
  onRevoke,
  onConfirm,
  onCancel,
  onAllowStart,
  onWithholdStart,
  locale,
}: PhoneRowProps) {
  const { t, i18n } = useTranslation();
  const revoked = phone.state === "revoked";
  // Il controller di prova locale non è un telefono e non si revoca con il
  // daemon acceso: il daemon lo rifiuterebbe. Ai suoi grant fissi non si
  // tocca un'azione, come a quelli di un telefono revocato.
  const revocable = !revoked && !phone.localTest;
  const starting = phone.actions.includes("startSession");
  const permissions = revoked ? null : tablePermissions(phone, t);

  return (
    <tr className={revoked ? "table__row table__row--muted" : "table__row"}>
      <th scope="row">{phone.name}</th>
      <td>
        {revoked ? (
          t("phones.status.revoked")
        ) : phone.localTest ? (
          <span className="badge">{t("phones.localTest")}</span>
        ) : (
          <span className="state state--active">
            <span className="dot dot--running" aria-hidden="true" />
            {t("phones.status.active")}
          </span>
        )}
      </td>
      <td className="table__mono">
        {phone.fingerprint === null ? t("common.empty") : groupHex(phone.fingerprint)}
      </td>
      <td>
        {permissions === null ? (
          t("common.empty")
        ) : (
          <>
            <div>{permissions.headline}</div>
            {permissions.detail !== "" && <div className="table__note">{permissions.detail}</div>}
            {revocable && (
              <div className="table__note">
                <button
                  type="button"
                  className="linkbutton"
                  disabled={busy}
                  onClick={starting ? onWithholdStart : onAllowStart}
                >
                  {starting ? t("phones.startSessions.withhold") : t("phones.startSessions.allow")}
                </button>
              </div>
            )}
          </>
        )}
      </td>
      <td className="table__muted">
        {phone.firstContactMs === null
          ? t("phones.never")
          : formatFirstContact(phone.firstContactMs, locale ?? i18n.language)}
      </td>
      <td className="table__actions">
        {revocable &&
          (confirming ? (
            <span className="confirm">
              <span className="confirm__text">{t("phones.confirm")}</span>
              <button
                type="button"
                className="button button--small button--danger"
                disabled={busy}
                onClick={onConfirm}
              >
                {t("phones.confirmYes")}
              </button>
              <button type="button" className="button button--small" disabled={busy} onClick={onCancel}>
                {t("phones.confirmNo")}
              </button>
            </span>
          ) : (
            <button
              type="button"
              className="button button--small button--danger"
              disabled={busy}
              onClick={onRevoke}
            >
              {t("phones.revoke")}
            </button>
          ))}
      </td>
    </tr>
  );
}
