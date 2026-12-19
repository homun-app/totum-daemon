// Il passo di un collegamento o di uno scollegamento che non è riuscito, sulla
// riga dell'agente nella pagina Agents come sulla scheda di un'integrazione in
// «What's new»: cosa non è riuscito, il dettaglio del processo e «Try again»,
// che ripete l'azione da quel passo. L'errore senza passo va nell'avviso della
// pagina, non qui.

import { useTranslation } from "react-i18next";
import type { AgentFailure as AgentFailureState } from "./Agents";
import { CloseIcon, WarningIcon } from "./Icons";

export type AgentFailureProps = {
  failure: AgentFailureState;
  /** Un'azione lunga è in corso: anche «Try again» attende. */
  busy: boolean;
  onRetry: () => void;
  onDismiss: () => void;
};

export function AgentFailure({ failure, busy, onRetry, onDismiss }: AgentFailureProps) {
  const { t } = useTranslation();
  // Il passo da mostrare: uno senza passo non arriva qui.
  const step = failure.error.step ?? null;
  if (step === null) {
    return null;
  }
  return (
    <div className="agentRow__failure" role="alert">
      <WarningIcon />
      <div className="agentRow__failureText">
        <div>{t("agentsPage.stepFailed", { step: t(`agentsPage.step.${step}`) })}</div>
        {failure.error.message !== "" && (
          <div className="agentRow__failureDetail">{failure.error.message}</div>
        )}
      </div>
      <button type="button" className="button button--small" disabled={busy} onClick={onRetry}>
        {t("agentsPage.tryAgain")}
      </button>
      <button
        type="button"
        className="notice__dismiss"
        aria-label={t("errors.dismiss")}
        onClick={onDismiss}
      >
        <CloseIcon />
      </button>
    </div>
  );
}
