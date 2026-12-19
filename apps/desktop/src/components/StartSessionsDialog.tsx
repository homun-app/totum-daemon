// Il foglio con cui un telefono riceve l'azione `startSession`, o la perde
// (N6, AD-059), dalla tabella dei telefoni di Connections. Concedere è un
// ampliamento dei grant e chiede la conferma esplicita che la libreria
// pretenderebbe; toglierla è una riduzione, rossa, e chiede soltanto che il
// daemon riparta. È un dialogo come quello dell'arresto del daemon: la finestra
// sotto è `inert` e il focus entra su «Cancel».

import { useTranslation } from "react-i18next";
import type { ControllerEntry } from "../daemon/types";
import { ConfirmDialog } from "./ConfirmDialog";

export type StartSessionsDialogProps = {
  phone: ControllerEntry;
  /** Il telefono ha l'azione: il foglio è quello che gliela toglie. */
  withholding: boolean;
  /** Il daemon è in esecuzione: la modifica lo riavvia. */
  running: boolean;
  /** Un'azione è in corso: i pulsanti attendono il suo esito. */
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
};

export function StartSessionsDialog({
  phone,
  withholding,
  running,
  busy,
  onConfirm,
  onCancel,
}: StartSessionsDialogProps) {
  const { t } = useTranslation();
  const kind = withholding ? "withhold" : "allow";
  const daemon = running
    ? t("settings.channel.confirmRestart")
    : t("settings.channel.confirmNextStart");

  return (
    <ConfirmDialog
      wide
      danger={withholding}
      busy={busy}
      confirmLabel={t(`phones.startSessions.${kind}Confirm`)}
      title={t(`phones.startSessions.${kind}Title`, { name: phone.name })}
      body={t(`phones.startSessions.${kind}Body`)}
      onConfirm={onConfirm}
      onCancel={onCancel}
    >
      <div className="sheet">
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
