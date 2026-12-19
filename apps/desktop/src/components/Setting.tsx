// Le righe e le schede della pagina delle impostazioni (DA4), condivise fra
// le sezioni: un titolo e righe separate da un filetto, ciascuna con il testo
// a sinistra — con la sua nota, e ciò che lo stato aggiunge sotto — e il
// controllo a destra.

import type { ReactNode } from "react";

/** Una scheda della pagina: un titolo e le righe separate da un filetto. */
export function Section({
  id,
  title,
  danger = false,
  children,
}: {
  id: string;
  title: string;
  danger?: boolean;
  children?: ReactNode;
}) {
  return (
    <section className={`card card--settings${danger ? " card--danger" : ""}`} aria-labelledby={id}>
      <h2 className="card__heading" id={id}>
        {title}
      </h2>
      {children}
    </section>
  );
}

/** Una riga: il testo a sinistra — con la sua nota, e ciò che lo stato
 * aggiunge sotto — e il controllo a destra. `muted` per una riga che soltanto
 * dice qualcosa, nel colore delle note. */
export function Row({
  label,
  note,
  htmlFor,
  muted = false,
  children,
}: {
  label: string;
  note?: ReactNode;
  htmlFor?: string;
  muted?: boolean;
  children?: ReactNode;
}) {
  const className = `setting-row__label${muted ? " setting-row__label--muted" : ""}`;
  return (
    <div className="setting-row">
      <div className="setting-row__text">
        {htmlFor === undefined ? (
          <span className={className}>{label}</span>
        ) : (
          <label className={className} htmlFor={htmlFor}>
            {label}
          </label>
        )}
        {note !== undefined && <div className="setting-row__note">{note}</div>}
      </div>
      {children !== undefined && <div className="setting-row__control">{children}</div>}
    </div>
  );
}
