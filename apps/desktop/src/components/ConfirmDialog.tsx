// Un dialogo di conferma sopra la finestra. Chi lo mostra rende `inert` la
// cornice e lo passa fuori da essa — vedi `Shell` — così il focus non la
// raggiunge; qui il focus entra sull'azione sicura e `Escape` annulla. Il
// contenuto extra va fra il corpo e le azioni: la conferma scritta
// dell'azzeramento, per esempio.
//
// Un dialogo che mostra soltanto — le modifiche esatte di DA5 — non ha
// un'azione sicura: con `cancel` falso resta il solo pulsante, che chiude.

import { useEffect, useId, useRef, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

export type ConfirmDialogProps = {
  title: ReactNode;
  body: ReactNode;
  /** L'etichetta dell'azione confermata. */
  confirmLabel: string;
  /** L'azione è distruttiva: la colora di rosso e la stacca dall'azione sicura. */
  danger?: boolean;
  /** L'azione distruttiva è piena, nel rosso della bozza: revocare,
   * disinstallare. Vale soltanto con `danger`. */
  dangerFill?: boolean;
  /** Il dialogo ha contenuto da leggere — comandi e percorsi: è più largo. */
  wide?: boolean;
  /** Il foglio di collegamento di un agente: largo come nella bozza. */
  sheet?: boolean;
  /** Le due azioni, eguali e a tutta larghezza, come nei fogli della bozza. */
  split?: boolean;
  /** Un'azione è in corso: i pulsanti attendono il suo esito. */
  busy?: boolean;
  /** L'azione confermata resta spenta finché chi mostra il dialogo non lo
   * permette. */
  disabled?: boolean;
  /** Dove il focus entra: sull'azione sicura, oppure lo decide chi mostra il
   * dialogo con un proprio controllo. */
  initialFocus?: "cancel" | "none";
  /** Mostra anche l'azione sicura, «Cancel»: il posto dove il focus entra per
   * primo. Un dialogo che non chiede una scelta lo omette. */
  cancel?: boolean;
  /** Una classe in più per il foglio, quando una tavola della bozza ne fissa
   * la larghezza. */
  className?: string;
  onConfirm: () => void;
  onCancel: () => void;
  children?: ReactNode;
};

export function ConfirmDialog({
  title,
  body,
  confirmLabel,
  danger = false,
  dangerFill = false,
  wide = false,
  sheet = false,
  split = false,
  busy = false,
  disabled = false,
  initialFocus = "cancel",
  cancel = true,
  className,
  onConfirm,
  onCancel,
  children,
}: ConfirmDialogProps) {
  const { t } = useTranslation();
  const safe = useRef<HTMLButtonElement>(null);
  const other = useRef<HTMLButtonElement>(null);
  const id = useId();

  useEffect(() => {
    if (initialFocus === "cancel") {
      (cancel ? safe.current : other.current)?.focus();
    }
  }, [initialFocus, cancel]);

  return (
    <div className="overlay">
      <div
        className={`dialog${wide ? " dialog--wide" : ""}${sheet ? " dialog--sheet" : ""}${className ? ` ${className}` : ""}`}
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        aria-describedby={`${id}-body`}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.stopPropagation();
            onCancel();
          }
        }}
      >
        <h2 className="dialog__title" id={`${id}-title`}>
          {title}
        </h2>
        <div id={`${id}-body`}>
          <p className="dialog__body">{body}</p>
          {children}
        </div>
        <div className={`dialog__actions${split ? " dialog__actions--split" : ""}`}>
          {cancel && (
            <button type="button" className="button" ref={safe} disabled={busy} onClick={onCancel}>
              {t("common.cancel")}
            </button>
          )}
          <button
            type="button"
            ref={other}
            className={`button${
              danger ? (dangerFill ? " button--danger-fill" : " button--danger") : " button--primary"
            }`}
            disabled={busy || disabled}
            onClick={onConfirm}
          >
            {confirmLabel}
          </button>
        </div>
      </div>
    </div>
  );
}
