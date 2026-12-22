// «Edit permissions» di un telefono già associato (AD-071): dalla tabella
// «Phones» di Connections, lo stesso controllo del foglio di pairing, con la
// scelta corrente del telefono. Il daemon resta acceso: la modifica passa dal
// canale amministrativo e l'hub la applica subito. Quando i permessi che il
// telefono ha non sono quelli che il controllo sa produrre — concessi dalla
// riga di comando — un avviso dice che salvare li sostituisce. Il clic su
// «Save» è la conferma esplicita che un ampliamento richiede (ADR-035).
//
// È un dialogo come quello della revoca: la finestra sotto è `inert` e il
// focus entra su «Cancel».

import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { ControllerEntry } from "../daemon/types";
import { choiceOf } from "../permissions/grants";
import type { PermissionChoice } from "../permissions/types";
import { ConfirmDialog } from "./ConfirmDialog";
import { GrantsControl } from "./GrantsControl";

export type PermissionsDialogProps = {
  phone: ControllerEntry;
  /** Un'azione è in corso: i pulsanti attendono il suo esito. */
  busy: boolean;
  onConfirm: (choice: PermissionChoice) => void;
  onCancel: () => void;
};

export function PermissionsDialog({ phone, busy, onConfirm, onCancel }: PermissionsDialogProps) {
  const { t } = useTranslation();
  const current = choiceOf(phone);
  const [choice, setChoice] = useState<PermissionChoice>(current.choice);
  return (
    <ConfirmDialog
      wide
      title={t("phones.permissions.title", { name: phone.name })}
      body={t("phones.permissions.body")}
      confirmLabel={t("phones.permissions.save")}
      busy={busy}
      onConfirm={() => onConfirm(choice)}
      onCancel={onCancel}
    >
      <div className="permissions">
        <GrantsControl choice={choice} disabled={busy} onChange={setChoice} />
        {current.custom && (
          <p className="permissions__warning" role="alert">
            {t("phones.permissions.custom")}
          </p>
        )}
        <p className="permissions__note">{t("phones.permissions.appliesNow")}</p>
      </div>
    </ConfirmDialog>
  );
}
