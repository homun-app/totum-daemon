// «Rename» di un telefono dalla tabella «Phones» di Connections (AD-071): il
// nome resta quello dichiarato dal telefono finché l'utente non lo cambia. La
// modifica passa dal canale amministrativo, col daemon acceso. È un dialogo
// come quello della revoca: la finestra sotto è `inert`, il focus entra nel
// campo e `Escape` annulla.

import { useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { CommandError, ControllerEntry } from "../daemon/types";
import { ErrorNotice } from "./ErrorNotice";

/** Quanto può essere lungo un nome, come nel contratto. */
export const NAME_LIMIT = 64;

export type RenameDialogProps = {
  phone: ControllerEntry;
  /** Un'azione è in corso: i pulsanti attendono il suo esito. */
  busy: boolean;
  /** La modifica non è stata accettata: lo dice dentro il dialogo, che copre
   * l'avviso della pagina. */
  error?: CommandError | null;
  onConfirm: (name: string) => void;
  onCancel: () => void;
};

export function RenameDialog({ phone, busy, error = null, onConfirm, onCancel }: RenameDialogProps) {
  const { t } = useTranslation();
  const id = useId();
  const field = useRef<HTMLInputElement>(null);
  const [name, setName] = useState(phone.name);
  useEffect(() => {
    field.current?.select();
  }, []);
  const trimmed = name.trim();
  const valid = trimmed.length > 0 && [...trimmed].length <= NAME_LIMIT;
  return (
    <div className="overlay">
      <div
        className="dialog dialog--rename"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.stopPropagation();
            onCancel();
          }
          if (event.key === "Enter" && valid && !busy) {
            event.preventDefault();
            onConfirm(trimmed);
          }
        }}
      >
        <h2 className="dialog__title" id={`${id}-title`}>
          {t("phones.rename.title", { name: phone.name })}
        </h2>
        <p className="dialog__body">{t("phones.rename.body")}</p>
        <form
          className="rename"
          onSubmit={(event) => {
            event.preventDefault();
            if (valid && !busy) {
              onConfirm(trimmed);
            }
          }}
        >
          <label className="rename__label" htmlFor={`${id}-name`}>
            {t("phones.column.name")}
          </label>
          <input
            id={`${id}-name`}
            ref={field}
            className="input rename__input"
            type="text"
            value={name}
            maxLength={NAME_LIMIT}
            autoComplete="off"
            spellCheck={false}
            disabled={busy}
            onChange={(event) => setName(event.target.value)}
          />
          {name.trim().length > 0 && !valid && (
            <p className="rename__hint" role="alert">
              {t("phones.rename.tooLong")}
            </p>
          )}
        </form>
        {error !== null && <ErrorNotice error={error} />}
        <div className="dialog__actions dialog__actions--split">
          <button type="button" className="button" disabled={busy} onClick={onCancel}>
            {t("common.cancel")}
          </button>
          <button
            type="button"
            className="button button--primary"
            disabled={busy || !valid || trimmed === phone.name}
            onClick={() => onConfirm(trimmed)}
          >
            {t("phones.rename.save")}
          </button>
        </div>
      </div>
    </div>
  );
}
