// La conferma dell'azzeramento dell'identità (DA4): un dialogo distruttivo in
// cui il pulsante rosso resta spento finché l'utente non scrive `reset`. Il
// focus entra nel campo, così si scrive subito; `Escape` annulla.

import { useId } from "react";
import { useTranslation } from "react-i18next";
import { RESET_CONFIRMATION, resetConfirmed } from "../settings/format";
import { ConfirmDialog } from "./ConfirmDialog";

export type ResetDialogProps = {
  /** Ciò che l'utente ha scritto: il campo è controllato da chi mostra il dialogo. */
  typed: string;
  onTyped: (typed: string) => void;
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
};

export function ResetDialog({ typed, onTyped, busy, onConfirm, onCancel }: ResetDialogProps) {
  const { t } = useTranslation();
  const id = useId();
  return (
    <ConfirmDialog
      title={t("settings.reset.dialog.title")}
      body={t("settings.reset.dialog.body")}
      confirmLabel={t("settings.reset.dialog.confirm")}
      danger
      busy={busy}
      disabled={!resetConfirmed(typed)}
      initialFocus="none"
      onConfirm={onConfirm}
      onCancel={onCancel}
    >
      <label className="dialog__field" htmlFor={`${id}-word`}>
        <span className="dialog__fieldLabel">
          {t("settings.reset.dialog.prompt", { word: RESET_CONFIRMATION })}
        </span>
        <input
          id={`${id}-word`}
          className="input"
          autoFocus
          autoComplete="off"
          spellCheck={false}
          value={typed}
          disabled={busy}
          onChange={(event) => onTyped(event.target.value)}
        />
      </label>
    </ConfirmDialog>
  );
}
