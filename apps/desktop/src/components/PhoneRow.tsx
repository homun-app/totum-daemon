// Una riga della tabella «Phones»: nome, stato, impronta a gruppi di 4,
// permessi, quando è stato associato e «Revoke», che apre il foglio di
// conferma sopra la finestra (`RevokeDialog`).
//
// Da AD-070 una voce può essere `pending` — associata al commit della
// cerimonia, in attesa che il telefono si presenti al canale — e si mostra
// «Waiting for the phone…»: non è un telefono attivo, e scade da sola. Da
// AD-071 i permessi si cambiano a caldo con «Edit permissions…» — lo stesso
// controllo del foglio di pairing — e il nome con «Rename…», senza fermare il
// daemon. Il controller di prova locale non è un telefono: ai suoi grant e al
// suo nome fissi non si tocca nulla, e non si revoca col daemon acceso.

import { useTranslation } from "react-i18next";
import type { ControllerEntry } from "../daemon/types";
import { formatFirstContact, groupHex } from "../daemon/format";
import { StatusDot } from "./Icons";
import { tablePermissions } from "./summaries";

export type PhoneRowProps = {
  phone: ControllerEntry;
  busy: boolean;
  /** «Revoke»: apre il foglio di conferma. */
  onRevoke: () => void;
  /** «Edit permissions…»: apre il foglio dei permessi (AD-071). */
  onEditPermissions: () => void;
  /** «Rename…»: apre il dialogo del nome (AD-071). */
  onRename: () => void;
  /** La lingua con cui si scrivono le date; nelle prove è fissata. */
  locale?: string;
};

export function PhoneRow({
  phone,
  busy,
  onRevoke,
  onEditPermissions,
  onRename,
  locale,
}: PhoneRowProps) {
  const { t, i18n } = useTranslation();
  const revoked = phone.state === "revoked";
  const pending = phone.state === "pending";
  // Il controller di prova locale non è un telefono e non si amministra con
  // il daemon acceso: il daemon lo rifiuterebbe.
  const manageable = !revoked && !phone.localTest;
  const permissions = revoked ? null : tablePermissions(phone, t);

  return (
    <tr className={revoked || pending ? "table__row table__row--muted" : "table__row"}>
      <th scope="row">{phone.name}</th>
      <td>
        {revoked ? (
          t("phones.status.revoked")
        ) : phone.localTest ? (
          <span className="badge">{t("phones.localTest")}</span>
        ) : pending ? (
          <span className="state state--pending">
            <StatusDot tone="pending" />
            {t("phones.status.pending")}
          </span>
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
            {manageable && (
              <div className="table__note table__note--actions">
                <button
                  type="button"
                  className="linkbutton linkbutton--accent"
                  disabled={busy}
                  onClick={onEditPermissions}
                >
                  {t("phones.permissions.action")}
                </button>
                <button type="button" className="linkbutton" disabled={busy} onClick={onRename}>
                  {t("phones.rename.action")}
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
        {manageable && (
          <button
            type="button"
            className="button button--small button--danger"
            disabled={busy}
            onClick={onRevoke}
          >
            {t("phones.revoke")}
          </button>
        )}
      </td>
    </tr>
  );
}
