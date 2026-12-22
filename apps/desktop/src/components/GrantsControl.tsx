// I due interruttori dei permessi di un telefono (AD-071): la sola scelta che
// il foglio di pairing propone al passo del codice di verifica e lo stesso
// controllo che «Edit permissions» apre da Connections. Il primo, «See and
// answer my agents», è acceso per default; il secondo, l'avvio delle sessioni,
// dipende dal primo — `startSession` senza una destinazione non copre nessun
// progetto — e spento il primo si spegne anche lui.
//
// È un controllo controllato: la scelta vive in chi lo mostra, che la manda
// alla conferma. Nessun testo dei permessi in più: ciò che la scelta produce
// lo dicono le note sotto i due nomi.

import { useId } from "react";
import { useTranslation } from "react-i18next";
import { withSeeAndAnswer } from "../permissions/grants";
import type { PermissionChoice } from "../permissions/types";
import { Switch } from "./Switch";

export type GrantsControlProps = {
  choice: PermissionChoice;
  disabled?: boolean;
  onChange: (choice: PermissionChoice) => void;
};

export function GrantsControl({ choice, disabled = false, onChange }: GrantsControlProps) {
  const { t } = useTranslation();
  const id = useId();
  return (
    <div className="grants">
      <div className="grants__row">
        <label className="grants__text" htmlFor={`${id}-see`}>
          <span className="grants__label">{t("permissions.seeAndAnswer")}</span>
          <span className="grants__note">{t("permissions.seeAndAnswerNote")}</span>
        </label>
        <Switch
          id={`${id}-see`}
          checked={choice.seeAndAnswer}
          disabled={disabled}
          onChange={(on) => onChange(withSeeAndAnswer(choice, on))}
        />
      </div>
      <div className="grants__row">
        <label className="grants__text" htmlFor={`${id}-start`}>
          <span className="grants__label">{t("permissions.startSessionsSwitch")}</span>
          <span className="grants__note">{t("permissions.startSessionsNote")}</span>
        </label>
        <Switch
          id={`${id}-start`}
          checked={choice.startSessions}
          disabled={disabled || !choice.seeAndAnswer}
          onChange={(on) => onChange({ ...choice, startSessions: on })}
        />
      </div>
    </div>
  );
}
